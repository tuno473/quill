//! Minimal concurrent HTTP/1.1 server (std only, no external crates).
//!
//! Usage: server_rs [port]      (default port 8080, binds 0.0.0.0:port)
//!
//! Four worker threads share one TcpListener through an Arc and accept in a
//! loop. Each connection is handled inline: the request head is read up to
//! \r\n\r\n with a hard 8192-byte limit, then a body of at most 8192 bytes
//! (per Content-Length). A 5 second read timeout keeps slow clients from
//! holding a worker forever. Every response carries "Connection: close" and
//! the connection is closed afterwards.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const WORKERS: usize = 4;
const DEFAULT_PORT: u16 = 8080;
const MAX_HEADER_BYTES: usize = 8192;
const MAX_BODY_BYTES: usize = 8192;
const READ_DEADLINE: Duration = Duration::from_millis(2000);
const JSON_DEPTH_LIMIT: usize = 400;

struct Response {
    code: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn json(code: u16, reason: &'static str, body: Vec<u8>) -> Response {
        Response { code, reason, content_type: "application/json", body }
    }

    fn error(code: u16, reason: &'static str, message: &str) -> Response {
        let body = format!("{{\"error\":\"{}\"}}\n", message);
        Response::json(code, reason, body.into_bytes())
    }
}

fn bad_request() -> Response {
    Response::error(400, "Bad Request", "bad request")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(b, b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~')
}

fn parse_request_line(line: &[u8]) -> Result<(&str, &str, &str), Response> {
    let mut parts = line.split(|&b| b == b' ');
    let method = parts.next().ok_or_else(bad_request)?;
    let target = parts.next().ok_or_else(bad_request)?;
    let version = parts.next().ok_or_else(bad_request)?;
    if parts.next().is_some() {
        return Err(bad_request());
    }
    if method.is_empty() || !method.iter().all(|&b| is_token_char(b)) {
        return Err(bad_request());
    }
    if target.is_empty()
        || target[0] != b'/'
        || !target.iter().all(|&b| b > 0x20 && b < 0x7f)
    {
        return Err(bad_request());
    }
    if version != b"HTTP/1.1" && version != b"HTTP/1.0" {
        return Err(bad_request());
    }
    // Method, target and version were restricted to visible ASCII above.
    let method = std::str::from_utf8(method).map_err(|_| bad_request())?;
    let target = std::str::from_utf8(target).map_err(|_| bad_request())?;
    let version = std::str::from_utf8(version).map_err(|_| bad_request())?;
    Ok((method, target, version))
}

/* Split an HTTP head on CRLF without requiring UTF-8: field values may carry
   obs-text bytes (0x80-0xff), which C and Quill accept. */
fn split_crlf_lines(head: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut rest = head;
    while let Some(pos) = find(rest, b"\r\n") {
        lines.push(&rest[..pos]);
        rest = &rest[pos + 2..];
    }
    lines.push(rest);
    lines
}

fn trim_http_ws(mut v: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = v.split_first() {
        if b == b' ' || b == b'\t' {
            v = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = v.split_last() {
        if b == b' ' || b == b'\t' {
            v = rest;
        } else {
            break;
        }
    }
    v
}

fn write_response(stream: &mut TcpStream, resp: &Response) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.code,
        resp.reason,
        resp.content_type,
        resp.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

enum ReadOutcome {
    Data(usize),
    Eof,
    Timeout,
    Error,
}

fn timeout_response() -> Response {
    Response::error(408, "Request Timeout", "request timeout")
}

// Bounds the total time a client can hold a worker: the socket read timeout
// only limits each individual read, so a peer trickling bytes could otherwise
// keep the connection alive indefinitely.
fn read_deadline(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> ReadOutcome {
    let now = Instant::now();
    if now >= deadline {
        return ReadOutcome::Timeout;
    }
    let _ = stream.set_read_timeout(Some(deadline - now));
    match stream.read(buf) {
        Ok(0) => ReadOutcome::Eof,
        Ok(n) => ReadOutcome::Data(n),
        Err(ref e)
            if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
        {
            ReadOutcome::Timeout
        }
        Err(_) => ReadOutcome::Error,
    }
}

fn read_request(stream: &mut TcpStream) -> Result<(String, String, Vec<u8>), Response> {
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let deadline = Instant::now() + READ_DEADLINE;

    // ---- request head: read until \r\n\r\n, at most MAX_HEADER_BYTES ----
    let header_end: usize;
    loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        // A head terminated with bare LF is malformed HTTP: reject it now
        // instead of waiting for more bytes or the read timeout.
        if find(&buf, b"\n\n").is_some() {
            return Err(bad_request());
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(Response::error(413, "Payload Too Large", "payload too large"));
        }
        let want = (MAX_HEADER_BYTES - buf.len()).min(tmp.len());
        match read_deadline(stream, &mut tmp[..want], deadline) {
            ReadOutcome::Data(n) => buf.extend_from_slice(&tmp[..n]),
            ReadOutcome::Eof | ReadOutcome::Error => return Err(bad_request()),
            ReadOutcome::Timeout => return Err(timeout_response()),
        }
    }

    let lines = split_crlf_lines(&buf[..header_end - 4]);
    let request_line = lines.first().copied().unwrap_or(b"");
    let (method, target, _version) = parse_request_line(request_line)?;

    let mut content_length: u64 = 0;
    let mut saw_content_length = false;
    let mut content_too_large = false;
    let mut saw_transfer_encoding = false;
    let mut te_empty = false;
    let mut te_non_identity = false;
    for line in lines.iter().skip(1) {
        let colon = match line.iter().position(|&b| b == b':') {
            Some(p) => p,
            None => return Err(bad_request()),
        };
        let name = &line[..colon];
        if name.is_empty() || !name.iter().all(|&b| is_token_char(b)) {
            return Err(bad_request());
        }
        let value = &line[colon + 1..];
        if value.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err(bad_request());
        }
        let value = trim_http_ws(value);
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            if saw_transfer_encoding {
                return Err(bad_request());
            }
            saw_transfer_encoding = true;
            if value.is_empty() {
                te_empty = true;
            } else if !value.eq_ignore_ascii_case(b"identity") {
                te_non_identity = true;
            }
        }
        if name.eq_ignore_ascii_case(b"content-length") {
            if saw_content_length {
                return Err(bad_request());
            }
            saw_content_length = true;
            if value.is_empty() || !value.iter().all(|b| b.is_ascii_digit()) {
                return Err(bad_request());
            }
            let text = std::str::from_utf8(value).map_err(|_| bad_request())?;
            match text.parse::<u64>() {
                Ok(n) => content_length = n,
                Err(_) => content_too_large = true,
            }
        }
    }

    // Transfer-Encoding must never accompany Content-Length: a proxy could
    // frame the body differently from this server (request smuggling).
    if saw_transfer_encoding && saw_content_length {
        return Err(bad_request());
    }
    if saw_transfer_encoding {
        if te_empty {
            return Err(bad_request());
        }
        if te_non_identity {
            return Err(Response::error(
                501,
                "Not Implemented",
                "transfer encoding not supported",
            ));
        }
    }

    // Apply the size limit only after syntax/framing validation so malformed
    // requests consistently get 400 even when Content-Length is huge.
    if content_too_large || content_length > MAX_BODY_BYTES as u64 {
        return Err(Response::error(413, "Payload Too Large", "payload too large"));
    }
    let body_len = content_length as usize;

    // ---- body: bytes already buffered after the head + remaining reads ----
    let mut body: Vec<u8> = buf[header_end..].to_vec();
    if body.len() > body_len {
        body.truncate(body_len);
    }
    while body.len() < body_len {
        let want = (body_len - body.len()).min(tmp.len());
        match read_deadline(stream, &mut tmp[..want], deadline) {
            ReadOutcome::Data(n) => body.extend_from_slice(&tmp[..n]),
            ReadOutcome::Eof | ReadOutcome::Error => return Err(bad_request()),
            ReadOutcome::Timeout => return Err(timeout_response()),
        }
    }

    Ok((method.to_string(), target.to_string(), body))
}

fn route(method: &str, target: &str, body: Vec<u8>) -> Response {
    let path = target;
    match (method, path) {
        ("GET", "/health") => {
            Response::json(200, "OK", b"{\"status\":\"ok\"}\n".to_vec())
        }
        ("GET", "/json") => Response::json(
            200,
            "OK",
            b"{\"ok\":true,\"service\":\"http-server\"}\n".to_vec(),
        ),
        ("GET", "/hello") => Response {
            code: 200,
            reason: "OK",
            content_type: "text/plain",
            body: b"hello\n".to_vec(),
        },
        ("POST", "/echo") => {
            if is_valid_json(&body) {
                Response {
                    code: 200,
                    reason: "OK",
                    content_type: "application/json",
                    body,
                }
            } else {
                Response::error(400, "Bad Request", "invalid json")
            }
        }
        (_, "/health") | (_, "/json") | (_, "/hello") | (_, "/echo") => {
            Response::error(405, "Method Not Allowed", "method not allowed")
        }
        _ => Response::error(404, "Not Found", "not found"),
    }
}

/// Sends FIN after the response and briefly drains anything the client is still
/// sending (for example the body of a request rejected with 413). Closing a
/// socket that still has unread input queued makes the kernel send a RST, which
/// can make the client lose the response it has not read yet.
fn graceful_close(stream: &mut TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let deadline = Instant::now() + Duration::from_millis(300);
    let mut drained = 0usize;
    let mut sink = [0u8; 4096];
    while drained < 1_048_576 && Instant::now() < deadline {
        match stream.read(&mut sink) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(_) => break,
        }
    }
}

fn handle_connection(mut stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let resp = match read_request(&mut stream) {
        Ok((method, target, body)) => route(&method, &target, body),
        Err(resp) => resp,
    };
    write_response(&mut stream, &resp);
    graceful_close(&mut stream);
}

// ---------------------------------------------------------------------------
// Minimal strict JSON validator (RFC 8259) used for POST /echo.
// ---------------------------------------------------------------------------

struct JsonValidator<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonValidator<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')) {
            self.i += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> bool {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => self.parse_string(),
            Some(b't') => self.parse_literal(b"true"),
            Some(b'f') => self.parse_literal(b"false"),
            Some(b'n') => self.parse_literal(b"null"),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.parse_number(),
            _ => false,
        }
    }

    fn parse_literal(&mut self, lit: &[u8]) -> bool {
        if self.b[self.i..].starts_with(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_object(&mut self, depth: usize) -> bool {
        if depth >= JSON_DEPTH_LIMIT {
            return false;
        }
        self.i += 1; // '{'
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return true;
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') || !self.parse_string() {
                return false;
            }
            self.skip_ws();
            if self.peek() != Some(b':') {
                return false;
            }
            self.i += 1;
            if !self.parse_value(depth + 1) {
                return false;
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return true;
                }
                _ => return false,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> bool {
        if depth >= JSON_DEPTH_LIMIT {
            return false;
        }
        self.i += 1; // '['
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return true;
        }
        loop {
            if !self.parse_value(depth + 1) {
                return false;
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return true;
                }
                _ => return false,
            }
        }
    }

    fn read_hex4(&mut self) -> Option<u32> {
        if self.i + 4 > self.b.len() {
            return None;
        }
        let mut v: u32 = 0;
        for k in 0..4 {
            let c = self.b[self.i + k];
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u32,
                b'a'..=b'f' => (c - b'a' + 10) as u32,
                b'A'..=b'F' => (c - b'A' + 10) as u32,
                _ => return None,
            };
            v = (v << 4) | d;
        }
        self.i += 4;
        Some(v)
    }

    fn parse_string(&mut self) -> bool {
        self.i += 1; // opening quote
        loop {
            let c = match self.peek() {
                Some(c) => c,
                None => return false,
            };
            match c {
                b'"' => {
                    self.i += 1;
                    return true;
                }
                b'\\' => {
                    self.i += 1;
                    match self.peek() {
                        Some(b'"') | Some(b'\\') | Some(b'/') | Some(b'b') | Some(b'f') | Some(b'n')
                        | Some(b'r') | Some(b't') => self.i += 1,
                        Some(b'u') => {
                            self.i += 1;
                            let u = match self.read_hex4() {
                                Some(v) => v,
                                None => return false,
                            };
                            if (0xD800..=0xDBFF).contains(&u) {
                                // High surrogate: must be followed by a low surrogate escape.
                                if self.peek() != Some(b'\\') {
                                    return false;
                                }
                                self.i += 1;
                                if self.peek() != Some(b'u') {
                                    return false;
                                }
                                self.i += 1;
                                let low = match self.read_hex4() {
                                    Some(v) => v,
                                    None => return false,
                                };
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return false;
                                }
                            } else if (0xDC00..=0xDFFF).contains(&u) {
                                return false; // lone low surrogate
                            }
                        }
                        _ => return false,
                    }
                }
                c if c < 0x20 => return false, // raw control characters are not allowed
                _ => self.i += 1,
            }
        }
    }

    fn parse_number(&mut self) -> bool {
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(c) if (b'1'..=b'9').contains(&c) => {
                self.i += 1;
                while matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                    self.i += 1;
                }
            }
            _ => return false,
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                return false;
            }
            while matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            if !matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                return false;
            }
            while matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                self.i += 1;
            }
        }
        true
    }
}

fn is_valid_json(body: &[u8]) -> bool {
    if body.is_empty() || std::str::from_utf8(body).is_err() {
        return false;
    }
    let mut p = JsonValidator { b: body, i: 0 };
    if !p.parse_value(0) {
        return false;
    }
    p.skip_ws();
    p.i == body.len()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() > 1 {
        eprintln!("usage: server_rs [port]");
        process::exit(1);
    }
    let port: u16 = if args.is_empty() {
        DEFAULT_PORT
    } else {
        match args[0].parse::<u16>() {
            Ok(p) => p,
            Err(_) => {
                eprintln!("error: invalid port '{}'", args[0]);
                process::exit(1);
            }
        }
    };

    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: cannot bind 0.0.0.0:{}: {}", port, e);
            process::exit(1);
        }
    };
    let listener = Arc::new(listener);
    println!("listening on 0.0.0.0:{}", port);
    let _ = std::io::stdout().flush();

    let mut handles = Vec::with_capacity(WORKERS);
    for _ in 0..WORKERS {
        let listener = Arc::clone(&listener);
        handles.push(thread::spawn(move || loop {
            match listener.accept() {
                Ok((stream, _addr)) => handle_connection(stream),
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
}
