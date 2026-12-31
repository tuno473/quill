//! Minimal Language Server Protocol server for Quill (JSON-RPC 2.0 over stdio).
//!
//! Zero external dependencies. Provides:
//! - live parse/typecheck/HIR-verify diagnostics plus `quill verify` lints
//!   on open and changed buffers (unsaved overlays),
//! - hover for keywords and declared functions,
//! - keyword/type/function completion.
//!
//! The server never writes diagnostics to stdout: stdout is reserved for LSP
//! frames (Content-Length headers + JSON bodies).

use crate::ast::{Expr, ExprKind, FnDecl, Pat, PatFields, Program, Stmt, Ty};
use crate::codegen::Diagnostic;
use crate::lint::Lint;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/* ---------------- tiny JSON parser ---------------- */

#[derive(Clone, Debug)]
pub(crate) enum J {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub(crate) fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(v) => v.iter().find(|(n, _)| n == k).map(|(_, x)| x),
            _ => None,
        }
    }
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }
    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            J::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub(crate) fn as_obj(&self) -> Option<&[(String, J)]> {
        match self {
            J::Obj(v) => Some(v),
            _ => None,
        }
    }
    pub(crate) fn as_arr(&self) -> Option<&[J]> {
        match self {
            J::Arr(v) => Some(v),
            _ => None,
        }
    }
    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            J::Num(s) => s.parse().ok(),
            _ => None,
        }
    }
    pub(crate) fn raw(&self) -> String {
        match self {
            J::Null => "null".to_string(),
            J::Bool(b) => b.to_string(),
            J::Num(n) => n.clone(),
            J::Str(s) => jstr(s),
            J::Arr(v) => format!("[{}]", v.iter().map(|x| x.raw()).collect::<Vec<_>>().join(",")),
            J::Obj(v) => format!(
                "{{{}}}",
                v.iter()
                    .map(|(k, x)| format!("{}:{}", jstr(k), x.raw()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

pub(crate) fn jstr(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

struct JParser<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

fn valid_json_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && b[i] == b'-' {
        i += 1;
    }
    if i >= b.len() {
        return false;
    }
    if b[i] == b'0' {
        i += 1;
    } else if (b'1'..=b'9').contains(&b[i]) {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    } else {
        return false;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if i >= b.len() || !b[i].is_ascii_digit() {
            return false;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        if i >= b.len() || !b[i].is_ascii_digit() {
            return false;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    i == b.len()
}

/// Strict top-level parse: rejects trailing data and excessive nesting.
pub(crate) fn parse_json(s: &str) -> Result<J, String> {
    let mut p = JParser::new(s);
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err("trailing data after JSON value".into());
    }
    Ok(v)
}

impl<'a> JParser<'a> {
    fn new(s: &'a str) -> Self {
        JParser { b: s.as_bytes(), i: 0, depth: 0 }
    }
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn value(&mut self) -> Result<J, String> {
        if self.depth >= 128 {
            return Err("JSON nesting too deep".into());
        }
        self.depth += 1;
        let r = self.value_inner();
        self.depth -= 1;
        r
    }
    fn value_inner(&mut self) -> Result<J, String> {
        self.ws();
        let c = *self.b.get(self.i).ok_or("unexpected end of JSON")?;
        match c {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(J::Obj(v));
                }
                loop {
                    self.ws();
                    let k = self.string()?;
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') {
                        return Err("expected ':'".into());
                    }
                    self.i += 1;
                    let x = self.value()?;
                    v.push((k, x));
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err("expected ',' or '}'".into()),
                    }
                }
                Ok(J::Obj(v))
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(J::Arr(v));
                }
                loop {
                    let x = self.value()?;
                    v.push(x);
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err("expected ',' or ']'".into()),
                    }
                }
                Ok(J::Arr(v))
            }
            b'"' => Ok(J::Str(self.string()?)),
            b't' => {
                self.lit("true")?;
                Ok(J::Bool(true))
            }
            b'f' => {
                self.lit("false")?;
                Ok(J::Bool(false))
            }
            b'n' => {
                self.lit("null")?;
                Ok(J::Null)
            }
            _ => {
                let st = self.i;
                while self.i < self.b.len()
                    && !matches!(self.b[self.i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
                {
                    self.i += 1;
                }
                if self.i == st {
                    return Err("invalid JSON value".into());
                }
                let num = String::from_utf8_lossy(&self.b[st..self.i]).into_owned();
                if !valid_json_number(&num) {
                    return Err("invalid JSON number".into());
                }
                Ok(J::Num(num))
            }
        }
    }
    fn lit(&mut self, s: &str) -> Result<(), String> {
        if self.b[self.i..].starts_with(s.as_bytes()) {
            self.i += s.len();
            Ok(())
        } else {
            Err(format!("expected {}", s))
        }
    }
    fn string(&mut self) -> Result<String, String> {
        if self.b.get(self.i) != Some(&b'"') {
            return Err("expected string".into());
        }
        self.i += 1;
        let mut o = String::new();
        loop {
            let c = *self.b.get(self.i).ok_or("unterminated string")?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.b.get(self.i).ok_or("bad escape")?;
                    self.i += 1;
                    match e {
                        b'"' => o.push('"'),
                        b'\\' => o.push('\\'),
                        b'/' => o.push('/'),
                        b'b' => o.push('\u{0008}'),
                        b'f' => o.push('\u{000c}'),
                        b'n' => o.push('\n'),
                        b'r' => o.push('\r'),
                        b't' => o.push('\t'),
                        b'u' => {
                            let cp = self.hex4()?;
                            let cp = if (0xD800..=0xDBFF).contains(&cp) {
                                if self.b.get(self.i..self.i + 2) != Some(b"\\u") {
                                    return Err("unpaired high surrogate".into());
                                }
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err("unpaired high surrogate".into());
                                }
                                0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00)
                            } else if (0xDC00..=0xDFFF).contains(&cp) {
                                return Err("unpaired low surrogate".into());
                            } else {
                                cp
                            };
                            let ch = char::from_u32(cp).ok_or("bad \\u escape")?;
                            o.push(ch);
                        }
                        _ => return Err("bad escape".into()),
                    }
                }
                _ => {
                    // Preserve UTF-8 multi-byte sequences.
                    if c < 0x20 {
                        return Err("unescaped control character in string".into());
                    }
                    let start = self.i - 1;
                    let len = utf8_len(c);
                    let end = start.checked_add(len).filter(|&e| e <= self.b.len()).ok_or("bad utf8")?;
                    self.i = end;
                    let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "bad utf8")?;
                    o.push_str(s);
                }
            }
        }
        Ok(o)
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let hex = self.b.get(self.i..self.i + 4).ok_or("bad \\u escape")?;
        let mut cp = 0u32;
        for &h in hex {
            let d = match h {
                b'0'..=b'9' => (h - b'0') as u32,
                b'a'..=b'f' => (h - b'a' + 10) as u32,
                b'A'..=b'F' => (h - b'A' + 10) as u32,
                _ => return Err("bad \\u escape".into()),
            };
            cp = (cp << 4) | d;
        }
        self.i += 4;
        Ok(cp)
    }
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/* ---------------- transport ---------------- */

const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODULE_BYTES: u64 = 16 * 1024 * 1024;

fn protocol_err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

// Read one CRLF/LF-terminated header line without letting a peer grow memory
// past `max` bytes; fill_buf/consume keeps the bound effective before copying.
fn read_header_line<R: BufRead>(r: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let (take, done) = {
            let buf = r.fill_buf()?;
            if buf.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Err(protocol_err("unexpected EOF in LSP header"));
            }
            match buf.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    if line.len() + i + 1 > max {
                        return Err(protocol_err("LSP header line too large"));
                    }
                    line.extend_from_slice(&buf[..=i]);
                    (i + 1, true)
                }
                None => {
                    if line.len() + buf.len() > max {
                        return Err(protocol_err("LSP header line too large"));
                    }
                    line.extend_from_slice(buf);
                    (buf.len(), false)
                }
            }
        };
        r.consume(take);
        if done {
            return Ok(Some(line));
        }
    }
}

fn read_message<R: BufRead>(r: &mut R) -> io::Result<Option<String>> {
    let mut len: Option<usize> = None;
    let mut total = 0usize;
    let mut saw_header = false;
    loop {
        let Some(raw) = read_header_line(r, MAX_HEADER_LINE_BYTES)? else {
            if !saw_header {
                return Ok(None);
            }
            return Err(protocol_err("unexpected EOF in LSP header"));
        };
        saw_header = true;
        total = total
            .checked_add(raw.len())
            .filter(|&n| n <= MAX_HEADER_BYTES)
            .ok_or_else(|| protocol_err("LSP headers too large"))?;
        let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let s = std::str::from_utf8(line).map_err(|_| protocol_err("non-UTF-8 LSP header"))?;
        let Some((k, v)) = s.split_once(':') else {
            return Err(protocol_err("malformed LSP header"));
        };
        if k.trim().eq_ignore_ascii_case("content-length") {
            let v = v.trim();
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(protocol_err("invalid Content-Length header"));
            }
            let parsed: usize = v.parse().map_err(|_| protocol_err("invalid Content-Length header"))?;
            if parsed > MAX_MESSAGE_BYTES {
                return Err(protocol_err("Content-Length exceeds limit"));
            }
            if let Some(prev) = len {
                if prev != parsed {
                    return Err(protocol_err("conflicting Content-Length headers"));
                }
            } else {
                len = Some(parsed);
            }
        }
    }
    let Some(len) = len else {
        return Err(protocol_err("missing Content-Length header"));
    };
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn send<W: Write>(w: &mut W, body: &str) {
    let _ = write!(w, "Content-Length: {}\r\n\r\n{}", body.len(), body);
    let _ = w.flush();
}

fn send_result<W: Write>(w: &mut W, id: &J, result: &str) {
    let body = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}", id.raw(), result);
    send(w, &body);
}

fn send_error<W: Write>(w: &mut W, id: &J, code: i32, msg: &str) {
    let body = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":{}}}}}",
        id.raw(),
        code,
        jstr(msg)
    );
    send(w, &body);
}

fn send_notification<W: Write>(w: &mut W, method: &str, params: &str) {
    let body = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":{},\"params\":{}}}",
        jstr(method),
        params
    );
    send(w, &body);
}

/* ---------------- documents & diagnostics ---------------- */

#[derive(Clone)]
struct Doc {
    uri: String,
    path: PathBuf,
    canon: PathBuf,
    text: String,
}

struct Workspace {
    root: Option<PathBuf>,
    explicit: bool,
}

impl Workspace {
    fn from_initialize(params: Option<&J>) -> Workspace {
        let mut root_path: Option<PathBuf> = None;
        let mut explicit = false;
        if let Some(p) = params {
            if let Some(u) = p.get("rootUri").and_then(|x| x.as_str()) {
                root_path = uri_to_raw_path(u);
                explicit = true;
            }
            if !explicit {
                if let Some(folders) = p.get("workspaceFolders").and_then(|x| x.as_arr()) {
                    if let Some(u) = folders
                        .first()
                        .and_then(|f| f.get("uri"))
                        .and_then(|x| x.as_str())
                    {
                        root_path = uri_to_raw_path(u);
                        explicit = true;
                    }
                }
            }
            if !explicit {
                if let Some(rp) = p.get("rootPath").and_then(|x| x.as_str()) {
                    if !rp.is_empty() {
                        root_path = Some(PathBuf::from(rp));
                        explicit = true;
                    }
                }
            }
        }
        if explicit {
            let root = root_path
                .and_then(|p| std::fs::canonicalize(&p).ok())
                .filter(|p| p.is_dir());
            Workspace { root, explicit: true }
        } else {
            // Legacy clients omit rootUri: anchor once at the first document's
            // directory (localize_doc) instead of guessing cwd or re-anchoring.
            Workspace { root: None, explicit: false }
        }
    }
}

/// Parse a `file://` URI into an absolute path without touching the filesystem.
/// Rejects other schemes, NULs, percent-encoded separators/dots and `..`.
fn uri_to_raw_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    if rest.is_empty() || rest.contains('\0') {
        return None;
    }
    let p = if rest.starts_with('/') {
        rest
    } else {
        let idx = rest.find('/')?;
        let host = &rest[..idx];
        if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
            return None;
        }
        &rest[idx..]
    };
    let bytes = p.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let h = hexval(bytes[i + 1])?;
            let l = hexval(bytes[i + 2])?;
            let v = (h << 4) | l;
            // Encoded separators/dots/NUL can smuggle traversal past path checks.
            if v == 0 || v == b'/' || v == b'\\' || v == b'.' || v < 0x20 || v == 0x7f {
                return None;
            }
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    if s.contains('\0') {
        return None;
    }
    #[cfg(windows)]
    let s = {
        let mut s = s;
        let b = s.as_bytes();
        // Standard file:///C:/... decodes to /C:/...; drop the URI root slash.
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            s.remove(0);
        }
        s
    };
    let path = PathBuf::from(s);
    if !path.is_absolute() {
        return None;
    }
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }
    Some(path)
}

/// Resolve `raw` to a canonical path, tolerating a missing final component
/// (unsaved file) while still rejecting dangling symlinks and symlink escapes.
fn resolve_canonical(raw: &Path) -> Option<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(raw) {
        return Some(real);
    }
    let mut cur = raw.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return None;
                }
                if !tail.is_empty() && !meta.is_dir() {
                    return None;
                }
                let mut base = std::fs::canonicalize(&cur).ok()?;
                for seg in tail.into_iter().rev() {
                    base.push(seg);
                }
                return Some(base);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let name = cur.file_name()?.to_os_string();
                tail.push(name);
                if !cur.pop() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

fn validate_within(raw: &Path, root: &Path) -> Option<PathBuf> {
    let resolved = resolve_canonical(raw)?;
    if resolved.starts_with(root) {
        Some(resolved)
    } else {
        None
    }
}

fn localize_doc(ws: &mut Workspace, uri: &str) -> Option<PathBuf> {
    let raw = uri_to_raw_path(uri)?;
    if let Some(root) = ws.root.as_ref() {
        return validate_within(&raw, root);
    }
    if ws.explicit {
        return None;
    }
    // Legacy clients that omit rootUri: anchor the workspace once at the
    // first accepted document's directory; later documents must stay inside.
    let parent = raw.parent()?;
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    if !canon_parent.is_dir() {
        return None;
    }
    let path = validate_within(&raw, &canon_parent)?;
    ws.root = Some(canon_parent);
    Some(path)
}

fn hexval(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn diag_to_lsp(text: &str, d: &Diagnostic) -> String {
    let l = d.span.line.saturating_sub(1);
    let line = text.split('\n').nth(l as usize).unwrap_or("");
    let col = |c1: u32| -> u32 {
        line.chars()
            .take(c1.saturating_sub(1) as usize)
            .map(|c| c.len_utf16() as u32)
            .sum()
    };
    let c = col(d.span.col);
    let e = col(d.span.col.saturating_add(1));
    let mut s = format!(
        "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":1,\"code\":\"{}\",\"source\":\"quill\",\"message\":{}",
        l, c, l, e, d.code, jstr(&d.msg)
    );
    if let Some(h) = &d.hint {
        s.push_str(&format!(",\"hint\":{}", jstr(h)));
    }
    s.push('}');
    s
}

fn canonical_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn push_unique(diags: &mut Vec<String>, json: String) {
    if !diags.contains(&json) {
        diags.push(json);
    }
}

// Map a diagnostic `file` string back to the canonical module path used by
// module_texts/docs, preferring one of the actually loaded modules.
fn diag_target_path(
    file: &str,
    fallback: &Path,
    loaded_paths: &[(PathBuf, String)],
) -> PathBuf {
    if file.is_empty() {
        return fallback.to_path_buf();
    }
    let raw = PathBuf::from(file);
    let canon = std::fs::canonicalize(&raw).unwrap_or_else(|_| raw.clone());
    if let Some((p, _)) = loaded_paths
        .iter()
        .find(|(p, f)| *p == canon || *p == raw || f == file || p.to_string_lossy() == file)
    {
        return p.clone();
    }
    if !raw.is_absolute() && file.ends_with(".quill") {
        if let Some((p, _)) = loaded_paths.iter().find(|(p, _)| p.ends_with(file)) {
            return p.clone();
        }
    }
    canon
}

fn text_for_diag(
    path: &Path,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    open_texts: &HashMap<PathBuf, String>,
) -> String {
    if let Some(t) = open_texts.get(path) {
        return t.clone();
    }
    if let Some(t) = overlay.get(path) {
        return t.clone();
    }
    read_source_safe(path, root).map(|(_, s)| s).unwrap_or_default()
}

// Check one entry (with all open buffers overlaid) and attribute every
// diagnostic to the real module file it belongs to, including imports that
// are not open in the editor.
fn diagnose_entry(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    open_texts: &HashMap<PathBuf, String>,
) -> HashMap<PathBuf, Vec<String>> {
    let mut out: HashMap<PathBuf, Vec<String>> = HashMap::new();
    match crate::load_programs_overlay(&doc.path, root, overlay) {
        Err(errs) => {
            for e in &errs {
                let target = diag_target_path(&e.file, &doc.path, &[]);
                let text = text_for_diag(&target, root, overlay, open_texts);
                let slot = out.entry(target).or_default();
                push_unique(slot, diag_to_lsp(&text, e));
            }
        }
        Ok(loaded) => {
            let mut loaded_paths: Vec<(PathBuf, String)> = Vec::new();
            let mut loaded_texts: HashMap<PathBuf, String> = HashMap::new();
            for (_name, _prog, file) in &loaded {
                let raw = PathBuf::from(file);
                let canon = canonical_key(&raw);
                let text = open_texts
                    .get(&canon)
                    .cloned()
                    .or_else(|| overlay.get(&canon).cloned())
                    .or_else(|| read_source_safe(&raw, root).ok().map(|(_, s)| s))
                    .unwrap_or_default();
                loaded_texts.insert(canon.clone(), text);
                loaded_paths.push((canon, file.clone()));
            }
            match crate::check_loaded(&loaded) {
                Err(errs) => {
                    for e in &errs {
                        let target = diag_target_path(&e.file, &doc.path, &loaded_paths);
                        let text = loaded_texts
                            .get(&target)
                            .cloned()
                            .unwrap_or_else(|| text_for_diag(&target, root, overlay, open_texts));
                        let slot = out.entry(target).or_default();
                        push_unique(slot, diag_to_lsp(&text, e));
                    }
                }
                Ok(_prog) => {
                    for (name, prog, file) in &loaded {
                        let canon = canonical_key(Path::new(file));
                        let is_open = open_texts.contains_key(&canon);
                        if name.is_empty() || is_open {
                            let text = loaded_texts
                                .get(&canon)
                                .cloned()
                                .unwrap_or_else(|| text_for_diag(&canon, root, overlay, open_texts));
                            let lints: Vec<Lint> = crate::lint::lint_program(prog, file);
                            let slot = out.entry(canon).or_default();
                            for l in &lints {
                                push_unique(slot, l.to_lsp_json(&text));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

// Run the project check once per open entry with the shared overlay, then
// merge diagnostics by canonical file so every open document and diagnostic
// owner gets a single consistent view.
fn compute_diagnostics(
    docs: &HashMap<String, Doc>,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
) -> HashMap<PathBuf, Vec<String>> {
    let mut open_texts: HashMap<PathBuf, String> = HashMap::new();
    for doc in docs.values() {
        open_texts.insert(doc.canon.clone(), doc.text.clone());
    }
    let mut merged: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for doc in docs.values() {
        merged.entry(doc.canon.clone()).or_default();
    }
    for doc in docs.values() {
        for (file, diags) in diagnose_entry(doc, root, overlay, &open_texts) {
            let slot = merged.entry(file).or_default();
            for d in diags {
                push_unique(slot, d);
            }
        }
    }
    merged
}

#[derive(Default)]
struct Publisher {
    sent: HashMap<String, String>,
}

impl Publisher {
    fn send_empty<W: Write>(&mut self, out: &mut W, uri: &str) {
        let params = format!("{{\"uri\":{},\"diagnostics\":[]}}", jstr(uri));
        send_notification(out, "textDocument/publishDiagnostics", &params);
    }

    fn close<W: Write>(&mut self, out: &mut W, uri: &str) {
        self.sent.remove(uri);
        self.send_empty(out, uri);
    }

    // Recompute project diagnostics once and publish only changed URIs. Stale
    // diagnostics for closed documents or unopened imported files (fixed or no
    // longer imported) are cleared explicitly.
    fn publish_all<W: Write>(
        &mut self,
        out: &mut W,
        docs: &HashMap<String, Doc>,
        root: &Path,
        overlay: &HashMap<PathBuf, String>,
        force_uri: Option<&str>,
    ) {
        let merged = compute_diagnostics(docs, root, overlay);
        let mut canon_uri: HashMap<PathBuf, String> = HashMap::new();
        for d in docs.values() {
            canon_uri
                .entry(d.canon.clone())
                .or_insert_with(|| d.uri.clone());
        }
        let mut targets: HashMap<String, String> = HashMap::new();
        for (path, diags) in &merged {
            if diags.is_empty() {
                continue;
            }
            let uri = canon_uri
                .get(path)
                .cloned()
                .unwrap_or_else(|| path_to_uri(path));
            targets
                .entry(uri)
                .or_insert_with(|| format!("[{}]", diags.join(",")));
        }
        for d in docs.values() {
            let body = merged
                .get(&d.canon)
                .map(|v| format!("[{}]", v.join(",")))
                .unwrap_or_else(|| "[]".to_string());
            targets.entry(d.uri.clone()).or_insert(body);
        }
        let stale: Vec<String> = self
            .sent
            .keys()
            .filter(|u| !targets.contains_key(*u))
            .cloned()
            .collect();
        for u in stale {
            self.sent.remove(&u);
            self.send_empty(out, &u);
        }
        let mut uris: Vec<String> = targets.keys().cloned().collect();
        uris.sort();
        if let Some(f) = force_uri {
            if let Some(pos) = uris.iter().position(|u| u == f) {
                let x = uris.remove(pos);
                uris.insert(0, x);
            }
        }
        for u in uris {
            let body = &targets[&u];
            let force = force_uri == Some(u.as_str());
            if !force && self.sent.get(&u).map(String::as_str) == Some(body.as_str()) {
                continue;
            }
            let params = format!("{{\"uri\":{},\"diagnostics\":{}}}", jstr(&u), body);
            send_notification(out, "textDocument/publishDiagnostics", &params);
            self.sent.insert(u, body.clone());
        }
    }
}

/* ---------------- hover & completion ---------------- */

const KEYWORDS: &[(&str, &str)] = &[
    ("fn", "Declares a function: `fn name(param: Type) -> Ret { ... }`."),
    ("let", "Declares an immutable local binding."),
    ("var", "Declares a mutable local binding."),
    ("if", "Conditional expression/statement."),
    ("else", "Alternative branch of an `if`."),
    ("while", "Conditional loop."),
    ("for", "Range or iterator loop: `for i in from..to { ... }`."),
    ("in", "Introduces the iterator/range of a `for` loop."),
    ("loop", "Infinite loop; exit with `break`."),
    ("break", "Exits the innermost loop."),
    ("continue", "Jumps to the next loop iteration."),
    ("return", "Returns a value from the current function."),
    ("struct", "Declares a product type with named fields."),
    ("enum", "Declares a sum type with variants."),
    ("match", "Pattern-matching expression."),
    ("import", "Imports another module file."),
    ("as", "Alias or cast."),
    ("requires", "Precondition contract checked at entry."),
    ("ensures", "Postcondition contract checked at return."),
    ("true", "Boolean literal true."),
    ("false", "Boolean literal false."),
    ("extern", "Declares or exports a C ABI function (`extern fn`)."),
];

const TYPES: &[(&str, &str)] = &[
    ("int", "64-bit signed integer."),
    ("float", "64-bit IEEE-754 floating point."),
    ("bool", "Boolean (`true`/`false`)."),
    ("str", "Reference-counted UTF-8 string."),
    ("i32", "32-bit signed integer."),
    ("i64", "64-bit signed integer alias."),
    ("u8", "8-bit unsigned integer."),
    ("u32", "32-bit unsigned integer."),
    ("u64", "64-bit unsigned integer."),
    ("f32", "32-bit float."),
    ("Option", "Built-in optional value `Option[T]`."),
    ("Result", "Built-in fallible value `Result[T, E]`."),
    ("Map", "Built-in hash map `Map[K, V]`."),
];

fn char_index_at_utf16(line: &str, character: usize) -> usize {
    let mut units = 0usize;
    for (i, c) in line.chars().enumerate() {
        if units >= character {
            return i;
        }
        let w = c.len_utf16();
        if units + w > character {
            return i;
        }
        units += w;
    }
    line.chars().count()
}

fn word_at(text: &str, line: usize, character: usize) -> Option<String> {
    let l = text.split('\n').nth(line)?;
    let chars: Vec<char> = l.chars().collect();
    let is_id = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if chars.is_empty() {
        return None;
    }
    let mut idx = char_index_at_utf16(l, character).min(chars.len());
    if idx == chars.len() || !is_id(chars[idx]) {
        if idx > 0 && is_id(chars[idx - 1]) {
            idx -= 1;
        } else {
            return None;
        }
    }
    let mut s = idx;
    while s > 0 && is_id(chars[s - 1]) {
        s -= 1;
    }
    let mut e = idx + 1;
    while e < chars.len() && is_id(chars[e]) {
        e += 1;
    }
    Some(chars[s..e].iter().collect())
}

fn parse_doc_program(doc: &Doc) -> Option<Program> {
    crate::lex_and_parse(&doc.text, &doc.path.to_string_lossy()).ok()
}

fn fn_signature(f: &crate::ast::FnDecl) -> String {
    let params: Vec<String> = f.params.iter().map(|(n, t)| format!("{}: {}", n, t)).collect();
    let ret = match &f.ret {
        Ty::Unit => String::new(),
        t => format!(" -> {}", t),
    };
    format!("fn {}({}){}", f.name, params.join(", "), ret)
}

fn hover_text(doc: &Doc, line: usize, character: usize) -> Option<String> {
    let word = word_at(&doc.text, line, character)?;
    if let Some((_, d)) = KEYWORDS.iter().find(|(k, _)| *k == word) {
        return Some(format!("`{}` — {}", word, d));
    }
    if let Some((_, d)) = TYPES.iter().find(|(k, _)| *k == word) {
        return Some(format!("`{}` — {}", word, d));
    }
    if let Some(prog) = parse_doc_program(doc) {
        if let Some(f) = prog.fns.iter().find(|f| f.name == word) {
            return Some(format!("```quill\n{}\n```", fn_signature(f)));
        }
        if let Some(s) = prog.structs.iter().find(|s| s.name == word) {
            let fields: Vec<String> = s.fields.iter().map(|(n, t)| format!("{}: {}", n, t)).collect();
            return Some(format!("```quill\nstruct {} {{ {} }}\n```", s.name, fields.join(", ")));
        }
        if let Some(e) = prog.enums.iter().find(|e| e.name == word) {
            let vs: Vec<String> = e.variants.iter().map(|v| v.name.clone()).collect();
            return Some(format!("```quill\nenum {} {{ {} }}\n```", e.name, vs.join(", ")));
        }
    }
    None
}

fn completion_json(doc: Option<&Doc>) -> String {
    let mut items: Vec<String> = Vec::new();
    for (k, d) in KEYWORDS {
        items.push(format!("{{\"label\":{},\"kind\":14,\"detail\":{}}}", jstr(k), jstr(d)));
    }
    for (k, d) in TYPES {
        items.push(format!("{{\"label\":{},\"kind\":7,\"detail\":{}}}", jstr(k), jstr(d)));
    }
    if let Some(doc) = doc {
        if let Some(prog) = parse_doc_program(doc) {
            for f in &prog.fns {
                items.push(format!(
                    "{{\"label\":{},\"kind\":3,\"detail\":{}}}",
                    jstr(&f.name),
                    jstr(&fn_signature(f))
                ));
            }
            for s in &prog.structs {
                items.push(format!("{{\"label\":{},\"kind\":22,\"detail\":\"struct\"}}", jstr(&s.name)));
            }
            for e in &prog.enums {
                items.push(format!("{{\"label\":{},\"kind\":22,\"detail\":\"enum\"}}", jstr(&e.name)));
            }
        }
    }
    format!("{{\"isIncomplete\":false,\"items\":[{}]}}", items.join(","))
}

/* ---------------- navigation ---------------- */

struct ModuleText {
    file: PathBuf,
    prog: Program,
    text: String,
}

// Safe single-open reader for module navigation: no symlink following
// (O_NOFOLLOW + lstat), non-blocking open so a FIFO cannot hang the LSP,
// regular-file-only fstat, nlink == 1 on Unix, 16 MiB cap before reading, and
// confirmation that the opened fd resolves inside the canonical root.
fn read_source_safe(path: &Path, root: &Path) -> io::Result<(PathBuf, String)> {
    let md = std::fs::symlink_metadata(path)?;
    if md.file_type().is_symlink() || !md.is_file() {
        return Err(protocol_err("refusing non-regular or symbolic link source"));
    }
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(
                crate::cache::O_NOFOLLOW | crate::cache::O_NONBLOCK | crate::cache::O_CLOEXEC,
            )
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::File::open(path)?;
    let fmd = file.metadata()?;
    if !fmd.is_file() {
        return Err(protocol_err("refusing non-regular source"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmd.nlink() != 1 {
            return Err(protocol_err("refusing hard-linked source"));
        }
    }
    if fmd.len() > MAX_MODULE_BYTES {
        return Err(protocol_err("refusing oversized source"));
    }
    let root_canon = canonical_key(root);
    #[cfg(target_os = "linux")]
    let real = {
        use std::os::unix::io::AsRawFd;
        let link = format!("/proc/self/fd/{}", file.as_raw_fd());
        match std::fs::read_link(&link) {
            Ok(real) => canonical_key(&real),
            Err(_) => canonical_key(path),
        }
    };
    #[cfg(not(target_os = "linux"))]
    let real = canonical_key(path);
    if !real.starts_with(&root_canon) {
        return Err(protocol_err("refusing source outside project root"));
    }
    let mut buf = Vec::new();
    (&mut file).take(MAX_MODULE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_MODULE_BYTES {
        return Err(protocol_err("refusing oversized source"));
    }
    let text = String::from_utf8(buf).map_err(|_| protocol_err("refusing non-UTF-8 source"))?;
    Ok((real, text))
}

fn module_texts(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    docs: &HashMap<String, Doc>,
) -> Vec<ModuleText> {
    let mut entries: Vec<PathBuf> = vec![doc.path.clone()];
    for d in docs.values() {
        if d.path != doc.path {
            entries.push(d.path.clone());
        }
    }
    let mut out: Vec<ModuleText> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut doc_fallback: Vec<ModuleText> = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        match crate::load_programs_overlay(entry, root, overlay) {
            Ok(loaded) => {
                for (_name, _transformed, file) in loaded {
                    let mut path = PathBuf::from(&file);
                    let canon = canonical_key(&path);
                    let text = if let Some(buf) =
                        overlay.get(&canon).or_else(|| overlay.get(&path))
                    {
                        buf.clone()
                    } else {
                        match read_source_safe(&path, root) {
                            Ok((real, s)) => {
                                path = real;
                                s
                            }
                            Err(_) => continue,
                        }
                    };
                    let key = canonical_key(&path);
                    if !seen.insert(key) {
                        continue;
                    }
                    // Navigation needs user-facing names/spans; the loaded
                    // programs are monomorphized/closure-converted.
                    if let Ok(prog) = crate::lex_and_parse(&text, &file) {
                        out.push(ModuleText { file: path, prog, text });
                    }
                }
            }
            Err(_) if idx == 0 => {
                if let Some(prog) = parse_doc_program(doc) {
                    doc_fallback.push(ModuleText {
                        file: doc.path.clone(),
                        prog,
                        text: doc.text.clone(),
                    });
                }
            }
            Err(_) => {}
        }
    }
    if out.is_empty()
        || (doc_fallback.len() == 1 && !seen.contains(&canonical_key(&doc.path)))
    {
        // Preserve the entry document even when its project failed to load,
        // without adding fallback text for other failed entries.
        for fb in doc_fallback {
            if seen.insert(canonical_key(&fb.file)) {
                out.push(fb);
            }
        }
    }
    out
}

fn offset_pos(src: &str, mut off: usize) -> (u32, u32) {
    off = off.min(src.len());
    while off > 0 && !src.is_char_boundary(off) {
        off -= 1;
    }
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, c) in src.char_indices() {
        if i >= off {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += c.len_utf16() as u32;
        }
    }
    (line, col)
}

fn range_from_offsets(src: &str, start: usize, end: usize) -> String {
    let start = start.min(src.len());
    let end = end.max(start).min(src.len());
    let (sl, sc) = offset_pos(src, start);
    let (el, ec) = offset_pos(src, end);
    format!(
        "{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}",
        sl, sc, el, ec
    )
}

fn item_range(src: &str, prog: &Program, start: usize) -> (usize, usize) {
    let start = start.min(src.len());
    let mut starts: Vec<usize> = Vec::new();
    for f in &prog.fns {
        starts.push(f.span.start);
    }
    for s in &prog.structs {
        starts.push(s.span.start);
    }
    for e in &prog.enums {
        starts.push(e.span.start);
    }
    for t in &prog.traits {
        starts.push(t.span.start);
    }
    for i in &prog.impls {
        starts.push(i.span.start);
    }
    for m in &prog.macros {
        starts.push(m.span.start);
    }
    for (_, _, sp) in &prog.imports {
        starts.push(sp.start);
    }
    starts.sort_unstable();
    let next = starts
        .into_iter()
        .find(|&s| s > start)
        .unwrap_or(src.len())
        .min(src.len());
    let mut end = next;
    while end > start
        && src
            .as_bytes()
            .get(end - 1)
            .map(|b| b.is_ascii_whitespace())
            .unwrap_or(false)
    {
        end -= 1;
    }
    (start, end.max(start))
}

fn path_to_uri(path: &Path) -> String {
    #[cfg(windows)]
    let raw = {
        let mut s = path.to_string_lossy().replace('\\', "/");
        if !s.starts_with('/') {
            s.insert(0, '/');
        }
        s
    };
    #[cfg(not(windows))]
    let raw = path.to_string_lossy().into_owned();
    let mut out = String::from("file://");
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn uri_for_path(path: &Path, docs: &HashMap<String, Doc>) -> String {
    for d in docs.values() {
        if d.path == path {
            return d.uri.clone();
        }
    }
    path_to_uri(path)
}

fn decl_span(prog: &Program, name: &str) -> Option<(u8, crate::lexer::Span)> {
    if let Some(f) = prog.fns.iter().find(|f| f.name == name) {
        return Some((12, f.span));
    }
    if let Some(s) = prog.structs.iter().find(|s| s.name == name) {
        return Some((23, s.span));
    }
    if let Some(e) = prog.enums.iter().find(|e| e.name == name) {
        return Some((10, e.span));
    }
    None
}

fn location_json(
    file: &Path,
    src: &str,
    prog: &Program,
    start: usize,
    docs: &HashMap<String, Doc>,
) -> String {
    let (s, e) = item_range(src, prog, start);
    let uri_s = uri_for_path(file, docs);
    format!(
        "{{\"uri\":{},\"range\":{}}}",
        jstr(&uri_s),
        range_from_offsets(src, s, e)
    )
}

fn cursor_byte_offset(text: &str, line: usize, character: usize) -> Option<usize> {
    let mut start = 0usize;
    for (i, l) in text.split('\n').enumerate() {
        if i == line {
            let ci = char_index_at_utf16(l, character);
            let bytes: usize = l.chars().take(ci).map(|c| c.len_utf8()).sum();
            return Some((start + bytes).min(text.len()));
        }
        start += l.len() + 1;
    }
    None
}

fn ident_token_at(toks: &[crate::lexer::Token], off: usize, word: &str) -> Option<usize> {
    let mut at_end = None;
    for (i, t) in toks.iter().enumerate() {
        if let crate::lexer::Tok::Ident(n) = &t.tok {
            if n == word {
                if t.span.start <= off && off < t.span.end {
                    return Some(i);
                }
                if t.span.end == off && at_end.is_none() {
                    at_end = Some(i);
                }
            }
        }
    }
    at_end
}

fn qualifier_token(toks: &[crate::lexer::Token], ti: usize) -> Option<(usize, String)> {
    if ti < 2 || !matches!(toks[ti - 1].tok, crate::lexer::Tok::Dot) {
        return None;
    }
    if let crate::lexer::Tok::Ident(q) = &toks[ti - 2].tok {
        return Some((ti - 2, q.clone()));
    }
    None
}

fn all_fns(prog: &Program) -> impl Iterator<Item = &FnDecl> {
    prog.fns
        .iter()
        .chain(prog.impls.iter().flat_map(|i| i.methods.iter()))
}

fn collect_pat_bindings(p: &Pat, out: &mut HashSet<String>) {
    match p {
        Pat::Ident(n) => {
            out.insert(n.clone());
        }
        Pat::Variant { fields: PatFields::Tuple(ps), .. } => {
            for p in ps {
                collect_pat_bindings(p, out);
            }
        }
        Pat::Variant { fields: PatFields::Named(fs), .. } => {
            for (_, p) in fs {
                collect_pat_bindings(p, out);
            }
        }
        _ => {}
    }
}

fn collect_expr_bindings(e: &Expr, out: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Lambda { params, body, .. } => {
            for (n, _) in params {
                out.insert(n.clone());
            }
            collect_block_bindings(body, out);
        }
        ExprKind::If { cond, then, else_ } => {
            collect_expr_bindings(cond, out);
            collect_block_bindings(then, out);
            if let Some(el) = else_ {
                collect_expr_bindings(el, out);
            }
        }
        ExprKind::Block(b) => collect_block_bindings(b, out),
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_bindings(scrutinee, out);
            for a in arms {
                collect_pat_bindings(&a.pat, out);
                if let Some(g) = &a.guard {
                    collect_expr_bindings(g, out);
                }
                collect_expr_bindings(&a.body, out);
            }
        }
        ExprKind::Unary(_, x) | ExprKind::Try { expr: x, .. } | ExprKind::Cast(x, _, _) => {
            collect_expr_bindings(x, out);
        }
        ExprKind::Binary(_, a, b, _) => {
            collect_expr_bindings(a, out);
            collect_expr_bindings(b, out);
        }
        ExprKind::Call { args, .. }
        | ExprKind::GenericCall { args, .. }
        | ExprKind::MacroCall { args, .. } => {
            for a in args {
                collect_expr_bindings(a, out);
            }
        }
        ExprKind::MethodCall { recv, args, .. } => {
            collect_expr_bindings(recv, out);
            for a in args {
                collect_expr_bindings(a, out);
            }
        }
        ExprKind::Index { base, index } => {
            collect_expr_bindings(base, out);
            collect_expr_bindings(index, out);
        }
        ExprKind::Field { base, .. } => collect_expr_bindings(base, out),
        ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
            for (_, v) in fields {
                collect_expr_bindings(v, out);
            }
        }
        ExprKind::ArrayLit(xs) => {
            for x in xs {
                collect_expr_bindings(x, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_expr_bindings(value, out);
            collect_expr_bindings(count, out);
        }
        ExprKind::Assign { target, value, .. } => {
            collect_expr_bindings(target, out);
            collect_expr_bindings(value, out);
        }
        ExprKind::Return(Some(x)) => collect_expr_bindings(x, out),
        _ => {}
    }
}

fn collect_block_bindings(b: &[Stmt], out: &mut HashSet<String>) {
    for s in b {
        match s {
            Stmt::Let { name, init, .. } => {
                out.insert(name.clone());
                collect_expr_bindings(init, out);
            }
            Stmt::Assign { target, value, .. } => {
                collect_expr_bindings(target, out);
                collect_expr_bindings(value, out);
            }
            Stmt::Expr { expr, .. } => collect_expr_bindings(expr, out),
            Stmt::Return { value: Some(v), .. } => collect_expr_bindings(v, out),
            Stmt::While { cond, body, .. } => {
                collect_expr_bindings(cond, out);
                collect_block_bindings(body, out);
            }
            Stmt::For { name, from, to, iter, body, .. } => {
                out.insert(name.clone());
                collect_expr_bindings(from, out);
                if let Some(t) = to {
                    collect_expr_bindings(t, out);
                }
                if let Some(i) = iter {
                    collect_expr_bindings(i, out);
                }
                collect_block_bindings(body, out);
            }
            Stmt::Loop { body, .. } => collect_block_bindings(body, out),
            Stmt::If { cond, then, else_, .. } => {
                collect_expr_bindings(cond, out);
                collect_block_bindings(then, out);
                if let Some(el) = else_ {
                    collect_block_bindings(el, out);
                }
            }
            Stmt::Block { body, .. } => collect_block_bindings(body, out),
            _ => {}
        }
    }
}

struct FnScope {
    start: usize,
    end: usize,
    name_start: Option<usize>,
    locals: HashSet<String>,
}

fn item_starts(prog: &Program) -> Vec<usize> {
    let mut v: Vec<usize> = Vec::new();
    for f in all_fns(prog) {
        v.push(f.span.start);
    }
    for s in &prog.structs {
        v.push(s.span.start);
    }
    for e in &prog.enums {
        v.push(e.span.start);
    }
    for t in &prog.traits {
        v.push(t.span.start);
    }
    for i in &prog.impls {
        v.push(i.span.start);
    }
    for m in &prog.macros {
        v.push(m.span.start);
    }
    for (_, _, sp) in &prog.imports {
        v.push(sp.start);
    }
    v.sort_unstable();
    v.dedup();
    v
}

// FnDecl/StructDecl/EnumDecl spans are single-token spans (the keyword), so
// the item's real extent ends where the next top-level item begins.
fn item_extent(starts: &[usize], start: usize, src_len: usize) -> usize {
    match starts.binary_search(&start) {
        Ok(i) => starts.get(i + 1).copied().unwrap_or(src_len),
        Err(i) => starts.get(i).copied().unwrap_or(src_len),
    }
}

// Conservative per-function binding set used to avoid resolving a shadowed
// local to a module declaration (and to keep rename/references off locals).
struct ScopeInfo {
    fns: Vec<FnScope>,
}

impl ScopeInfo {
    fn build(prog: &Program, toks: &[crate::lexer::Token]) -> ScopeInfo {
        let starts = item_starts(prog);
        let src_len = toks.iter().map(|t| t.span.end).max().unwrap_or(0);
        let mut fns = Vec::new();
        for f in all_fns(prog) {
            let start = f.span.start;
            let end = item_extent(&starts, start, src_len);
            let mut locals: HashSet<String> =
                f.params.iter().map(|(n, _)| n.clone()).collect();
            if let Some(body) = &f.body {
                collect_block_bindings(body, &mut locals);
            }
            let name_start = toks
                .iter()
                .find(|t| {
                    t.span.start >= start
                        && t.span.end <= end
                        && matches!(&t.tok, crate::lexer::Tok::Ident(n) if *n == f.name)
                })
                .map(|t| t.span.start);
            fns.push(FnScope { start, end, name_start, locals });
        }
        ScopeInfo { fns }
    }

    fn enclosing(&self, off: usize) -> Option<&FnScope> {
        self.fns
            .iter()
            .filter(|f| f.start <= off && off <= f.end)
            .max_by_key(|f| f.start)
    }

    fn is_local(&self, off: usize, name: &str) -> bool {
        let Some(f) = self.enclosing(off) else {
            return false;
        };
        if f.name_start == Some(off) {
            return false;
        }
        f.locals.contains(name)
    }
}

fn find_current<'a>(mods: &'a [ModuleText], doc: &Doc) -> Option<&'a ModuleText> {
    mods.iter()
        .find(|m| canonical_key(&m.file) == doc.canon)
        .or_else(|| mods.iter().find(|m| m.file == doc.path))
}

fn imported_module<'a>(cur: &Program, mods: &'a [ModuleText], alias: &str) -> Option<&'a ModuleText> {
    let (path, _, _) = cur.imports.iter().find(|(_, a, _)| a == alias)?;
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_end_matches(".quill");
    mods.iter()
        .find(|m| m.file.file_stem().and_then(|s| s.to_str()) == Some(stem))
}

fn decl_offsets(prog: &Program, toks: &[crate::lexer::Token], name: &str) -> HashSet<usize> {
    let starts = item_starts(prog);
    let src_len = toks.iter().map(|t| t.span.end).max().unwrap_or(0);
    let mut out = HashSet::new();
    let mut spans: Vec<usize> = Vec::new();
    for f in prog.fns.iter().filter(|f| f.name == name) {
        spans.push(f.span.start);
    }
    for s in prog.structs.iter().filter(|s| s.name == name) {
        spans.push(s.span.start);
    }
    for e in prog.enums.iter().filter(|e| e.name == name) {
        spans.push(e.span.start);
    }
    for start in spans {
        let end = item_extent(&starts, start, src_len);
        if let Some(t) = toks.iter().find(|t| {
            t.span.start >= start
                && t.span.end <= end
                && matches!(&t.tok, crate::lexer::Tok::Ident(n) if n == name)
        }) {
            out.insert(t.span.start);
        }
    }
    out
}

fn symbol_ref_ranges(
    mods: &[ModuleText],
    sym_file: &Path,
    name: &str,
) -> Vec<(usize, usize, usize)> {
    let sym_canon = canonical_key(sym_file);
    let mut out: Vec<(usize, usize, usize)> = Vec::new();
    for (mi, m) in mods.iter().enumerate() {
        let Ok(toks) = crate::lexer::Lexer::new(&m.text).lex() else {
            continue;
        };
        let scopes = ScopeInfo::build(&m.prog, &toks);
        let starts = item_starts(&m.prog);
        let src_len = m.text.len();
        let import_ranges: Vec<(usize, usize)> = m
            .prog
            .imports
            .iter()
            .map(|(_, _, sp)| {
                let s = sp.start;
                (s, item_extent(&starts, s, src_len))
            })
            .collect();
        let is_sym_mod = canonical_key(&m.file) == sym_canon;
        let decl = if is_sym_mod {
            decl_offsets(&m.prog, &toks, name)
        } else {
            HashSet::new()
        };
        for (i, t) in toks.iter().enumerate() {
            if let crate::lexer::Tok::Ident(n) = &t.tok {
                if n != name {
                    continue;
                }
                // Import lines name files/aliases, never references to a symbol
                // declared in another (or the same) module.
                if import_ranges
                    .iter()
                    .any(|(s, e)| t.span.start >= *s && t.span.start < *e)
                {
                    continue;
                }
                // `name: ...` is a parameter, struct/enum field or pattern
                // label, never an unqualified reference to a module symbol.
                if matches!(
                    toks.get(i + 1).map(|next| &next.tok),
                    Some(crate::lexer::Tok::Colon)
                ) {
                    continue;
                }
                let after_dot = i > 0 && matches!(toks[i - 1].tok, crate::lexer::Tok::Dot);
                if is_sym_mod {
                    if after_dot {
                        continue;
                    }
                    if scopes.is_local(t.span.start, name) && !decl.contains(&t.span.start) {
                        continue;
                    }
                    out.push((mi, t.span.start, t.span.end));
                } else {
                    if !after_dot || i < 2 {
                        continue;
                    }
                    let crate::lexer::Tok::Ident(alias) = &toks[i - 2].tok else {
                        continue;
                    };
                    if scopes.is_local(toks[i - 2].span.start, alias) {
                        continue;
                    }
                    let Some(target) = imported_module(&m.prog, mods, alias) else {
                        continue;
                    };
                    if canonical_key(&target.file) == sym_canon {
                        out.push((mi, t.span.start, t.span.end));
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn refs_result_json(
    mods: &[ModuleText],
    sym_file: &Path,
    name: &str,
    docs: &HashMap<String, Doc>,
) -> String {
    let mut seen: HashSet<(String, usize, usize)> = HashSet::new();
    let mut locs: Vec<String> = Vec::new();
    for (mi, s, e) in symbol_ref_ranges(mods, sym_file, name) {
        let m = &mods[mi];
        let uri_s = uri_for_path(&m.file, docs);
        if !seen.insert((uri_s.clone(), s, e)) {
            continue;
        }
        let range = range_from_offsets(&m.text, s, e);
        locs.push(format!("{{\"uri\":{},\"range\":{}}}", jstr(&uri_s), range));
    }
    format!("[{}]", locs.join(","))
}

fn definition_json(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    line: usize,
    ch: usize,
    docs: &HashMap<String, Doc>,
) -> Option<String> {
    let word = word_at(&doc.text, line, ch)?;
    let mods = module_texts(doc, root, overlay, docs);
    let cur = find_current(&mods, doc)?;
    let off = cursor_byte_offset(&doc.text, line, ch)?;
    let toks = crate::lexer::Lexer::new(&doc.text).lex().ok()?;
    let scopes = ScopeInfo::build(&cur.prog, &toks);
    let ti = ident_token_at(&toks, off, &word);
    let qual = ti.and_then(|i| qualifier_token(&toks, i));
    if let Some((qi, q)) = qual {
        if scopes.is_local(toks[qi].span.start, &q) {
            return None;
        }
        let target = imported_module(&cur.prog, &mods, &q)?;
        let (_, span) = decl_span(&target.prog, &word)?;
        return Some(location_json(
            &target.file,
            &target.text,
            &target.prog,
            span.start,
            docs,
        ));
    }
    // Locals never resolve to a module-level declaration.
    if scopes.is_local(off, &word) {
        return None;
    }
    if let Some(target) = imported_module(&cur.prog, &mods, &word) {
        let uri_s = uri_for_path(&target.file, docs);
        let range = range_from_offsets(&target.text, 0, 0);
        return Some(format!("{{\"uri\":{},\"range\":{}}}", jstr(&uri_s), range));
    }
    let (_, span) = decl_span(&cur.prog, &word)?;
    Some(location_json(
        &cur.file,
        &cur.text,
        &cur.prog,
        span.start,
        docs,
    ))
}

fn references_json(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    line: usize,
    ch: usize,
    docs: &HashMap<String, Doc>,
) -> String {
    let Some(word) = word_at(&doc.text, line, ch) else {
        return "[]".to_string();
    };
    let mods = module_texts(doc, root, overlay, docs);
    let Some(cur) = find_current(&mods, doc) else {
        return "[]".to_string();
    };
    let Some(off) = cursor_byte_offset(&doc.text, line, ch) else {
        return "[]".to_string();
    };
    let Ok(toks) = crate::lexer::Lexer::new(&doc.text).lex() else {
        return "[]".to_string();
    };
    let scopes = ScopeInfo::build(&cur.prog, &toks);
    let ti = ident_token_at(&toks, off, &word);
    if let Some((qi, q)) = ti.and_then(|i| qualifier_token(&toks, i)) {
        if scopes.is_local(toks[qi].span.start, &q) {
            // Field/method on a local value: method resolution is out of scope.
            return "[]".to_string();
        }
        let Some(target) = imported_module(&cur.prog, &mods, &q) else {
            return "[]".to_string();
        };
        if decl_span(&target.prog, &word).is_none() {
            return "[]".to_string();
        }
        return refs_result_json(&mods, &target.file, &word, docs);
    }
    if scopes.is_local(off, &word) {
        // Local binding: report only occurrences inside its enclosing function
        // (over-approximates nested shadows, never crosses module boundaries).
        let Some(f) = scopes.enclosing(off) else {
            return "[]".to_string();
        };
        let mut locs: Vec<String> = Vec::new();
        let mut seen: HashSet<(usize, usize)> = HashSet::new();
        for (i, t) in toks.iter().enumerate() {
            if t.span.start < f.start || t.span.end > f.end {
                continue;
            }
            if let crate::lexer::Tok::Ident(n) = &t.tok {
                if n == &word
                    && !(i > 0 && matches!(toks[i - 1].tok, crate::lexer::Tok::Dot))
                    && !matches!(
                        toks.get(i + 1).map(|next| &next.tok),
                        Some(crate::lexer::Tok::Colon)
                    )
                    && seen.insert((t.span.start, t.span.end))
                {
                    let uri_s = uri_for_path(&cur.file, docs);
                    locs.push(format!(
                        "{{\"uri\":{},\"range\":{}}}",
                        jstr(&uri_s),
                        range_from_offsets(&cur.text, t.span.start, t.span.end)
                    ));
                }
            }
        }
        return format!("[{}]", locs.join(","));
    }
    if imported_module(&cur.prog, &mods, &word).is_some() {
        return "[]".to_string();
    }
    if decl_span(&cur.prog, &word).is_none() {
        return "[]".to_string();
    }
    refs_result_json(&mods, &cur.file, &word, docs)
}

fn document_symbols_json(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    docs: &HashMap<String, Doc>,
) -> String {
    let mods = module_texts(doc, root, overlay, docs);
    let Some(cur) = find_current(&mods, doc) else {
        return "[]".to_string();
    };
    let src = if cur.file == doc.path {
        doc.text.as_str()
    } else {
        cur.text.as_str()
    };
    let mut items: Vec<(usize, String, u8)> = Vec::new();
    for f in &cur.prog.fns {
        items.push((f.span.start, f.name.clone(), 12));
    }
    for s in &cur.prog.structs {
        items.push((s.span.start, s.name.clone(), 23));
    }
    for e in &cur.prog.enums {
        items.push((e.span.start, e.name.clone(), 10));
    }
    items.sort_by_key(|x| x.0);
    let mut out = Vec::new();
    for (start, name, kind) in items {
        let (s, e) = item_range(src, &cur.prog, start);
        let range = range_from_offsets(src, s, e);
        out.push(format!(
            "{{\"name\":{},\"kind\":{},\"range\":{},\"selectionRange\":{}}}",
            jstr(&name),
            kind,
            range,
            range
        ));
    }
    format!("[{}]", out.join(","))
}

fn valid_rename_name(s: &str) -> bool {
    let mut it = s.chars();
    match it.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    it.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn reserved_rename_name(s: &str) -> bool {
    KEYWORDS.iter().any(|(k, _)| *k == s)
        || TYPES.iter().any(|(k, _)| *k == s)
        || matches!(
            s,
            "macro" | "trait" | "impl" | "self" | "Self" | "mut" | "unit" | "as"
        )
}

// WorkspaceEdit-only rename for module-level fn/struct/enum declarations.
// Locals, fields/methods, import aliases and builtins are rejected with a
// JSON-RPC error; edits are limited to the declaring module's unqualified
// references and qualified `alias.name` uses in modules that import it.
fn rename_json(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    line: usize,
    ch: usize,
    new_name: &str,
    docs: &HashMap<String, Doc>,
) -> Result<String, String> {
    if !valid_rename_name(new_name) {
        return Err(format!("invalid identifier '{}'", new_name));
    }
    if reserved_rename_name(new_name) {
        return Err(format!("'{}' is a reserved name", new_name));
    }
    let word = word_at(&doc.text, line, ch)
        .ok_or_else(|| "no renameable symbol at this position".to_string())?;
    let off = cursor_byte_offset(&doc.text, line, ch)
        .ok_or_else(|| "position is outside the document".to_string())?;
    let mods = module_texts(doc, root, overlay, docs);
    let cur = find_current(&mods, doc)
        .ok_or_else(|| "current module could not be loaded".to_string())?;
    let toks = crate::lexer::Lexer::new(&doc.text)
        .lex()
        .map_err(|_| "current document does not lex".to_string())?;
    let scopes = ScopeInfo::build(&cur.prog, &toks);
    let ti = ident_token_at(&toks, off, &word)
        .ok_or_else(|| format!("no renameable identifier '{}' at this position", word))?;
    let target: &ModuleText;
    if let Some((qi, q)) = qualifier_token(&toks, ti) {
        if scopes.is_local(toks[qi].span.start, &q) {
            return Err(format!(
                "cannot rename field or method '{}' on a local value",
                word
            ));
        }
        let Some(m) = imported_module(&cur.prog, &mods, &q) else {
            return Err(format!(
                "cannot resolve qualifier '{}' to an imported module",
                q
            ));
        };
        if decl_span(&m.prog, &word).is_none() {
            return Err(format!("'{}' is not declared in module '{}'", word, q));
        }
        target = m;
    } else {
        if scopes.is_local(off, &word) {
            return Err(format!("cannot rename local binding '{}'", word));
        }
        if imported_module(&cur.prog, &mods, &word).is_some() {
            return Err(format!(
                "cannot rename import alias '{}'; rename the symbol in its module",
                word
            ));
        }
        if decl_span(&cur.prog, &word).is_none() {
            return Err(format!(
                "'{}' is not a renameable declaration in this module (builtins and stdlib cannot be renamed)",
                word
            ));
        }
        target = cur;
    }
    let decl_count = target.prog.fns.iter().filter(|f| f.name == word).count()
        + target.prog.structs.iter().filter(|s| s.name == word).count()
        + target.prog.enums.iter().filter(|e| e.name == word).count();
    if decl_count > 1 {
        return Err(format!(
            "'{}' is ambiguous: multiple declarations share that name",
            word
        ));
    }
    if new_name != word
        && (target.prog.fns.iter().any(|f| f.name == new_name)
            || target.prog.structs.iter().any(|s| s.name == new_name)
            || target.prog.enums.iter().any(|e| e.name == new_name))
    {
        return Err(format!(
            "'{}' is already declared in the target module",
            new_name
        ));
    }
    let ranges = symbol_ref_ranges(&mods, &target.file, &word);
    if ranges.is_empty() {
        return Err(format!("could not locate declaration of '{}'", word));
    }
    let mut by_uri: BTreeMap<String, (&str, Vec<(usize, usize)>)> = BTreeMap::new();
    for (mi, s, e) in ranges {
        let m = &mods[mi];
        let uri_s = uri_for_path(&m.file, docs);
        by_uri
            .entry(uri_s)
            .or_insert_with(|| (m.text.as_str(), Vec::new()))
            .1
            .push((s, e));
    }
    let mut changes: Vec<String> = Vec::new();
    for (uri_s, (text, mut rs)) in by_uri {
        rs.sort_unstable();
        rs.dedup();
        let edits: Vec<String> = rs
            .into_iter()
            .map(|(s, e)| {
                format!(
                    "{{\"range\":{},\"newText\":{}}}",
                    range_from_offsets(text, s, e),
                    jstr(new_name)
                )
            })
            .collect();
        changes.push(format!("{}:[{}]", jstr(&uri_s), edits.join(",")));
    }
    Ok(format!("{{\"changes\":{{{}}}}}", changes.join(",")))
}

/* ---------------- main loop ---------------- */

pub fn run() -> i32 {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut docs: HashMap<String, Doc> = HashMap::new();
    let mut overlay: HashMap<PathBuf, String> = HashMap::new();
    let mut ws = Workspace { root: None, explicit: false };
    let mut shutdown = false;
    let mut publisher = Publisher::default();

    loop {
        let msg = match read_message(&mut reader) {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(_) => break,
        };
        let Ok(v) = JParser::new(&msg).value() else {
            continue;
        };
        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = v.get("id").cloned();
        let params = v.get("params");

        match method {
            "initialize" => {
                ws = Workspace::from_initialize(params);
                if let Some(id) = &id {
                    let result = format!(
                        "{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"definitionProvider\":true,\"referencesProvider\":true,\"renameProvider\":true,\"documentSymbolProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\",\":\"]}}}},\"serverInfo\":{{\"name\":\"quill-lsp\",\"version\":{}}}}}",
                        jstr(crate::VERSION)
                    );
                    send_result(&mut out, id, &result);
                }
            }
            "initialized" | "$/cancelRequest" | "workspace/didChangeConfiguration" => {}
            "shutdown" => {
                shutdown = true;
                if let Some(id) = &id {
                    send_result(&mut out, id, "null");
                }
            }
            "exit" => {
                return if shutdown { 0 } else { 1 };
            }
            "textDocument/didOpen" => {
                if let Some(td) = params.and_then(|p| p.get("textDocument")) {
                    let uri = td.get("uri").and_then(|u| u.as_str()).unwrap_or("").to_string();
                    let text = td.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
                    if let Some(path) = localize_doc(&mut ws, &uri) {
                        let canon = path.clone();
                        overlay.insert(canon.clone(), text.clone());
                        let doc = Doc { uri: uri.clone(), path, canon, text };
                        docs.insert(uri.clone(), doc);
                        if let Some(root) = ws.root.as_deref() {
                            publisher.publish_all(
                                &mut out,
                                &docs,
                                root,
                                &overlay,
                                Some(&uri),
                            );
                        }
                    }
                }
            }
            "textDocument/didChange" => {
                if let Some(p) = params {
                    let uri = p
                        .get("textDocument")
                        .and_then(|t| t.get("uri"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string();
                    if let Some(changes) = p.get("contentChanges").and_then(|c| c.as_arr()) {
                        if let Some(last) = changes.last() {
                            if let Some(text) = last.get("text").and_then(|t| t.as_str()) {
                                if let Some(doc) = docs.get_mut(&uri) {
                                    doc.text = text.to_string();
                                    overlay.insert(doc.canon.clone(), text.to_string());
                                }
                            }
                        }
                    }
                    if docs.contains_key(&uri) {
                        if let Some(root) = ws.root.as_deref() {
                            publisher.publish_all(
                                &mut out,
                                &docs,
                                root,
                                &overlay,
                                Some(&uri),
                            );
                        }
                    }
                }
            }
            "textDocument/didSave" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(text) = params
                    .and_then(|p| p.get("text"))
                    .and_then(|t| t.as_str())
                {
                    if let Some(doc) = docs.get_mut(&uri) {
                        doc.text = text.to_string();
                        overlay.insert(doc.canon.clone(), text.to_string());
                    }
                }
                if docs.contains_key(&uri) {
                    if let Some(root) = ws.root.as_deref() {
                        publisher.publish_all(
                            &mut out,
                            &docs,
                            root,
                            &overlay,
                            Some(&uri),
                        );
                    }
                }
            }
            "textDocument/didClose" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(doc) = docs.remove(&uri) {
                    if let Some(other) = docs.values().find(|d| d.canon == doc.canon) {
                        overlay.insert(doc.canon.clone(), other.text.clone());
                    } else {
                        overlay.remove(&doc.canon);
                    }
                }
                publisher.close(&mut out, &uri);
                if let Some(root) = ws.root.as_deref() {
                    publisher.publish_all(&mut out, &docs, root, &overlay, None);
                }
            }
            "textDocument/hover" => {
                let mut result = "null".to_string();
                if let Some(p) = params {
                    let uri = p
                        .get("textDocument")
                        .and_then(|t| t.get("uri"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    let line = p
                        .get("position")
                        .and_then(|q| q.get("line"))
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0);
                    let ch = p
                        .get("position")
                        .and_then(|q| q.get("character"))
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0);
                    if let Some(doc) = docs.get(uri) {
                        if let Some(text) = hover_text(doc, line as usize, ch as usize) {
                            result = format!(
                                "{{\"contents\":{{\"kind\":\"markdown\",\"value\":{}}}}}",
                                jstr(&text)
                            );
                        }
                    }
                }
                if let Some(id) = &id {
                    send_result(&mut out, id, &result);
                }
            }
            "textDocument/completion" => {
                let mut result = completion_json(None);
                if let Some(p) = params {
                    let uri = p
                        .get("textDocument")
                        .and_then(|t| t.get("uri"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    result = completion_json(docs.get(uri));
                }
                if let Some(id) = &id {
                    send_result(&mut out, id, &result);
                }
            }
            "textDocument/definition" | "textDocument/references" | "textDocument/documentSymbol" => {
                let mut result = match method {
                    "textDocument/definition" => "null".to_string(),
                    _ => "[]".to_string(),
                };
                if let Some(p) = params {
                    let uri = p
                        .get("textDocument")
                        .and_then(|t| t.get("uri"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    if let (Some(doc), Some(root)) = (docs.get(uri), ws.root.as_deref()) {
                        match method {
                            "textDocument/definition" => {
                                let line = p
                                    .get("position")
                                    .and_then(|q| q.get("line"))
                                    .and_then(|x| x.as_i64())
                                    .unwrap_or(0)
                                    .max(0) as usize;
                                let ch = p
                                    .get("position")
                                    .and_then(|q| q.get("character"))
                                    .and_then(|x| x.as_i64())
                                    .unwrap_or(0)
                                    .max(0) as usize;
                                if let Some(loc) =
                                    definition_json(doc, root, &overlay, line, ch, &docs)
                                {
                                    result = loc;
                                }
                            }
                            "textDocument/references" => {
                                let line = p
                                    .get("position")
                                    .and_then(|q| q.get("line"))
                                    .and_then(|x| x.as_i64())
                                    .unwrap_or(0)
                                    .max(0) as usize;
                                let ch = p
                                    .get("position")
                                    .and_then(|q| q.get("character"))
                                    .and_then(|x| x.as_i64())
                                    .unwrap_or(0)
                                    .max(0) as usize;
                                result = references_json(doc, root, &overlay, line, ch, &docs);
                            }
                            _ => {
                                result = document_symbols_json(doc, root, &overlay, &docs);
                            }
                        }
                    }
                }
                if let Some(id) = &id {
                    send_result(&mut out, id, &result);
                }
            }
            "textDocument/rename" => {
                let mut result: Result<String, String> =
                    Err("missing rename parameters".to_string());
                if let Some(p) = params {
                    let uri = p
                        .get("textDocument")
                        .and_then(|t| t.get("uri"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    let line = p
                        .get("position")
                        .and_then(|q| q.get("line"))
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0)
                        .max(0) as usize;
                    let ch = p
                        .get("position")
                        .and_then(|q| q.get("character"))
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0)
                        .max(0) as usize;
                    let new_name = p.get("newName").and_then(|n| n.as_str()).unwrap_or("");
                    result = match (docs.get(uri), ws.root.as_deref()) {
                        (Some(doc), Some(root)) => {
                            rename_json(doc, root, &overlay, line, ch, new_name, &docs)
                        }
                        (None, _) => Err("document is not open".to_string()),
                        (_, None) => Err("workspace root is not set".to_string()),
                    };
                }
                if let Some(id) = &id {
                    match result {
                        Ok(r) => send_result(&mut out, id, &r),
                        Err(e) => send_error(&mut out, id, -32602, &e),
                    }
                }
            }
            _ => {
                if let Some(id) = &id {
                    send_error(&mut out, id, -32601, &format!("method not found: {}", method));
                }
            }
        }
    }
    if shutdown { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TMP: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let p = std::env::temp_dir().join(format!(
                "quill-lsp-{}-{}-{}",
                std::process::id(),
                tag,
                NEXT_TMP.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }

        fn root(&self) -> PathBuf {
            std::fs::canonicalize(&self.0).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    fn make_doc(path: &Path, text: &str) -> Doc {
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Doc {
            uri: path_to_uri(&canon),
            path: canon.clone(),
            canon,
            text: text.to_string(),
        }
    }

    fn docs_of(ds: &[&Doc]) -> HashMap<String, Doc> {
        ds.iter().map(|d| (d.uri.clone(), (*d).clone())).collect()
    }

    fn overlay_of(ds: &[&Doc]) -> HashMap<PathBuf, String> {
        ds.iter().map(|d| (d.canon.clone(), d.text.clone())).collect()
    }

    fn nth_pos(text: &str, needle: &str, nth: usize, extra: usize) -> (usize, usize) {
        let off = text.match_indices(needle).nth(nth).unwrap().0 + extra;
        let (l, c) = offset_pos(text, off);
        (l as usize, c as usize)
    }

    fn edit_json(src: &str, off: usize, len: usize, new_text: &str) -> String {
        format!(
            "{{\"range\":{},\"newText\":{}}}",
            range_from_offsets(src, off, off + len),
            jstr(new_text)
        )
    }

    fn decode_messages(buf: &[u8]) -> Vec<String> {
        let mut cur = Cursor::new(buf);
        let mut out = Vec::new();
        while let Ok(Some(m)) = read_message(&mut cur) {
            out.push(m);
        }
        out
    }

    #[test]
    fn transport_rejects_oversized_and_malformed_headers() {
        let ok = b"Content-Length: 2\r\n\r\n{}";
        assert_eq!(read_message(&mut Cursor::new(&ok[..])).unwrap(), Some("{}".into()));

        // Duplicate matching Content-Length is accepted; conflicting is not.
        let dup = b"Content-Length: 2\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(read_message(&mut Cursor::new(&dup[..])).unwrap(), Some("{}".into()));
        let conflict = b"Content-Length: 2\r\nContent-Length: 3\r\n\r\n{}";
        assert!(read_message(&mut Cursor::new(&conflict[..])).is_err());
        let missing = b"X-Test: 1\r\n\r\n{}";
        assert!(read_message(&mut Cursor::new(&missing[..])).is_err());
        let invalid = b"Content-Length: 2x\r\n\r\n{}";
        assert!(read_message(&mut Cursor::new(&invalid[..])).is_err());
        let negative = b"Content-Length: -1\r\n\r\n{}";
        assert!(read_message(&mut Cursor::new(&negative[..])).is_err());
        let malformed = b"not-a-header\r\n\r\n{}";
        assert!(read_message(&mut Cursor::new(&malformed[..])).is_err());

        // Huge Content-Length is rejected before allocating or reading a body.
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE_BYTES + 1);
        let err = read_message(&mut Cursor::new(huge.as_bytes())).unwrap_err();
        assert!(err.to_string().contains("Content-Length"));

        // A single header line over the 8 KiB cap is rejected.
        let giant_line = format!("X-Huge: {}\r\n\r\n", "a".repeat(MAX_HEADER_LINE_BYTES));
        assert!(read_message(&mut Cursor::new(giant_line.as_bytes())).is_err());

        // Many individually-small headers exceeding the 64 KiB total cap.
        let mut many = String::new();
        for _ in 0..110 {
            many.push_str("X-Fill: ");
            many.push_str(&"a".repeat(600));
            many.push_str("\r\n");
        }
        many.push_str("\r\n{}");
        assert!(read_message(&mut Cursor::new(many.as_bytes())).is_err());
    }

    #[test]
    fn safe_reader_rejects_symlink_hardlink_fifo_and_oversize() {
        let tmp = TempDir::new("safe");
        let root = tmp.root();
        let inside = write_file(&root, "ok.quill", "fn ok() -> int { return 1; }\n");
        let (real, text) = read_source_safe(&inside, &root).unwrap();
        assert_eq!(real, std::fs::canonicalize(&inside).unwrap());
        assert_eq!(text, "fn ok() -> int { return 1; }\n");

        let outside = TempDir::new("outside");
        let secret = write_file(&outside.0, "secret.quill", "fn leak_symbol() {}\n");
        let link = root.join("evil.quill");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(read_source_safe(&link, &root).is_err());

        #[cfg(unix)]
        {
            let hard_src = write_file(&root, "hard_src.quill", "fn hard() {}\n");
            let hard = root.join("hard_link.quill");
            std::fs::hard_link(&hard_src, &hard).unwrap();
            assert!(read_source_safe(&hard, &root).is_err());
        }

        #[cfg(unix)]
        {
            let fifo = root.join("pipe.quill");
            let st = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
            assert!(st.success());
            let start = std::time::Instant::now();
            assert!(read_source_safe(&fifo, &root).is_err());
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
        }

        let big = root.join("big.quill");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_MODULE_BYTES + 1).unwrap();
        drop(f);
        let start = std::time::Instant::now();
        assert!(read_source_safe(&big, &root).is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn module_texts_keeps_overlay_and_does_not_follow_fifo_or_symlink() {
        let tmp = TempDir::new("modtexts");
        let root = tmp.root();
        let ov_disk = "fn disk_only() -> int { return 1; }\n";
        let ov_overlay = "fn overlay_only() -> int {\n    return 2;\n}\n";
        let ov_path = write_file(&root, "ov.quill", ov_disk);
        let main_ov_src = "import ov;\nfn main() {\n    println(ov.overlay_only());\n}\n";
        let main_ov_path = write_file(&root, "main_ov.quill", main_ov_src);
        let main_doc = make_doc(&main_ov_path, main_ov_src);
        let ov_doc = make_doc(&ov_path, ov_overlay);
        let docs = docs_of(&[&main_doc, &ov_doc]);
        let overlay = overlay_of(&[&main_doc, &ov_doc]);
        let mods = module_texts(&main_doc, &root, &overlay, &docs);
        let ov_mod = mods
            .iter()
            .find(|m| canonical_key(&m.file) == ov_doc.canon)
            .expect("overlay module loaded");
        assert_eq!(ov_mod.text, ov_overlay);
        let (line, ch) = nth_pos(main_ov_src, "ov.overlay_only", 0, 3);
        let loc = definition_json(&main_doc, &root, &overlay, line, ch, &docs)
            .expect("qualified definition in overlaid import");
        assert!(loc.contains(&jstr(&ov_doc.uri)));
        assert!(loc.contains("\"line\":0"));

        // FIFO imported on disk: module_texts must not block or include it.
        #[cfg(unix)]
        {
            let main_fifo_src = "import pipe;\nfn main() {\n    println(pipe.value());\n}\n";
            let main_fifo_path = write_file(&root, "main_fifo.quill", main_fifo_src);
            let fifo = root.join("pipe.quill");
            let st = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
            assert!(st.success());
            let d = make_doc(&main_fifo_path, main_fifo_src);
            let empty_docs: HashMap<String, Doc> = HashMap::new();
            let empty_overlay: HashMap<PathBuf, String> = HashMap::new();
            let start = std::time::Instant::now();
            let mods = module_texts(&d, &root, &empty_overlay, &empty_docs);
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
            assert!(mods.iter().all(|m| m.file.file_name() != Some(std::ffi::OsStr::new("pipe.quill"))));
            let (line, ch) = nth_pos(main_fifo_src, "pipe.value", 0, 3);
            assert!(definition_json(&d, &root, &empty_overlay, line, ch, &empty_docs).is_none());
        }

        // External symlink imported on disk: no content leak into navigation.
        let outside = TempDir::new("secret");
        let secret = write_file(
            &outside.root(),
            "secret.quill",
            "fn leak_symbol_zz() -> int {\n    let secret_marker_zz = 42;\n    return secret_marker_zz;\n}\n",
        );
        let evil = root.join("evil.quill");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, &evil).unwrap();
        let main_sym_src = "import evil;\nfn main() {\n    println(evil.leak_symbol_zz());\n}\n";
        let main_sym_path = write_file(&root, "main_sym.quill", main_sym_src);
        let d = make_doc(&main_sym_path, main_sym_src);
        let mods = module_texts(&d, &root, &empty_overlay_map(), &HashMap::new());
        assert!(mods.iter().all(|m| !m.text.contains("secret_marker_zz")));
        let (line, ch) = nth_pos(main_sym_src, "evil.leak_symbol_zz", 0, 3);
        let loc = definition_json(&d, &root, &overlay_of(&[&d]), line, ch, &docs_of(&[&d]));
        assert!(loc.map(|x| !x.contains("leak_symbol_zz")).unwrap_or(true));
    }

    fn empty_overlay_map() -> HashMap<PathBuf, String> {
        HashMap::new()
    }

    #[test]
    fn navigation_is_scope_aware_and_skips_homonyms_and_locals() {
        let tmp = TempDir::new("nav");
        let root = tmp.root();
        let lib_src = "/* ñ😀 */ fn value(x: int) -> int {\n    return x + 1;\n}\nfn caller() -> int {\n    return value(1);\n}\nfn helper() -> int {\n    let value = 2;\n    return value;\n}\n";
        let main_src = "import lib;\nfn value() -> int {\n    return 9;\n}\nfn own() -> int {\n    return value();\n}\nfn main() {\n    let value = lib.value(4);\n    println(lib.value(value));\n}\n";
        let extra_src = "fn value() -> int {\n    return 3;\n}\n";
        let lib_path = write_file(&root, "lib.quill", lib_src);
        let main_path = write_file(&root, "main.quill", main_src);
        let extra_path = write_file(&root, "extra.quill", extra_src);
        let lib_doc = make_doc(&lib_path, lib_src);
        let main_doc = make_doc(&main_path, main_src);
        let extra_doc = make_doc(&extra_path, extra_src);
        let docs = docs_of(&[&main_doc, &lib_doc, &extra_doc]);
        let overlay = overlay_of(&[&main_doc, &lib_doc, &extra_doc]);

        // Qualified use resolves only through the explicit import alias.
        let (line, ch) = nth_pos(main_src, "lib.value", 0, 4);
        let loc = definition_json(&main_doc, &root, &overlay, line, ch, &docs)
            .expect("qualified definition");
        assert!(loc.contains(&jstr(&lib_doc.uri)), "{loc}");
        assert!(loc.contains("\"start\":{\"line\":0,"), "{loc}");

        // A shadowing local never jumps to the module function.
        let (line, ch) = nth_pos(main_src, "let value", 0, 4);
        assert!(definition_json(&main_doc, &root, &overlay, line, ch, &docs).is_none());

        // Unqualified use resolves in the current module, not another homonym.
        let (line, ch) = nth_pos(main_src, "return value();", 0, 7);
        let loc = definition_json(&main_doc, &root, &overlay, line, ch, &docs)
            .expect("current-module definition");
        assert!(loc.contains(&jstr(&main_doc.uri)), "{loc}");

        // Qualified symbol references: target module decl + unqualified uses,
        // alias-qualified uses in importers, never locals or other homonyms.
        let mods = module_texts(&main_doc, &root, &overlay, &docs);
        let ranges = symbol_ref_ranges(&mods, &lib_doc.canon, "value");
        let main_lines: Vec<usize> = main_src
            .match_indices("lib.value")
            .map(|(off, _)| offset_pos(main_src, off).0 as usize)
            .collect();
        let mut lib_lines = Vec::new();
        let mut seen_main = Vec::new();
        for (mi, s, e) in &ranges {
            let m = &mods[*mi];
            assert_eq!(&m.text[*s..*e], "value");
            let (l, _) = offset_pos(&m.text, *s);
            let key = canonical_key(&m.file);
            if key == lib_doc.canon {
                lib_lines.push(l as usize);
            } else if key == main_doc.canon {
                seen_main.push(l as usize);
            } else {
                panic!("homonym module leaked into references: {:?}", m.file);
            }
        }
        lib_lines.sort_unstable();
        let caller_line = offset_pos(lib_src, lib_src.find("return value(1)").unwrap() + 7).0 as usize;
        assert_eq!(lib_lines, vec![0, caller_line]);
        assert_eq!(seen_main, main_lines);

        // references_json on the qualified use must not mention the extra homonym.
        let (line, ch) = nth_pos(main_src, "lib.value", 0, 4);
        let refs = references_json(&main_doc, &root, &overlay, line, ch, &docs);
        assert!(refs.contains(&jstr(&lib_doc.uri)) && refs.contains(&jstr(&main_doc.uri)), "{refs}");
        assert!(!refs.contains(&jstr(&extra_doc.uri)), "{refs}");

        // Local references stay inside the enclosing function and exclude
        // qualified field/method tokens with the same spelling.
        let local_off = main_src.find("let value").unwrap() + 4;
        let (line, ch) = offset_pos(main_src, local_off);
        let refs = references_json(&main_doc, &root, &overlay, line as usize, ch as usize, &docs);
        let arg_off = main_src.find("lib.value(value)").unwrap() + 10;
        let expect_binding = format!(
            "{{\"uri\":{},\"range\":{}}}",
            jstr(&main_doc.uri),
            range_from_offsets(main_src, local_off, local_off + 5)
        );
        let expect_arg = format!(
            "{{\"uri\":{},\"range\":{}}}",
            jstr(&main_doc.uri),
            range_from_offsets(main_src, arg_off, arg_off + 5)
        );
        assert!(refs.contains(&expect_binding), "{refs}");
        assert!(refs.contains(&expect_arg), "{refs}");
        assert_eq!(refs.matches("\"uri\"").count(), 2, "{refs}");
        assert!(!refs.contains(&jstr(&lib_doc.uri)) && !refs.contains(&jstr(&extra_doc.uri)));

        // A homonym in an unrelated module only references its own module.
        let (line, ch) = nth_pos(extra_src, "fn value", 0, 3);
        let refs = references_json(&extra_doc, &root, &overlay, line, ch, &docs);
        assert!(refs.contains(&jstr(&extra_doc.uri)), "{refs}");
        assert!(!refs.contains(&jstr(&lib_doc.uri)) && !refs.contains(&jstr(&main_doc.uri)));
        assert_eq!(refs.matches("\"uri\"").count(), 1, "{refs}");
    }

    #[test]
    fn imported_diagnostics_are_distributed_and_stale_entries_cleared() {
        let tmp = TempDir::new("diag");
        let root = tmp.root();
        let lib_src = "fn value() -> int {\n    return \"bad\";\n}\n";
        let main_src = "import lib;\nfn main() {\n    println(lib.value());\n}\n";
        let lib_path = write_file(&root, "lib.quill", lib_src);
        let main_path = write_file(&root, "main.quill", main_src);
        let lib_uri = path_to_uri(&canonical_key(&lib_path));
        let main_doc = make_doc(&main_path, main_src);
        let main_uri = main_doc.uri.clone();
        let main_canon = main_doc.canon.clone();
        let mut docs = docs_of(&[&main_doc]);
        let mut overlay = overlay_of(&[&main_doc]);
        let mut out: Vec<u8> = Vec::new();
        let mut publisher = Publisher::default();

        publisher.publish_all(&mut out, &docs, &root, &overlay, Some(&main_uri));
        let msgs = decode_messages(&out);
        let lib_msg = msgs
            .iter()
            .find(|m| m.contains(&jstr(&lib_uri)))
            .expect("imported lib diagnostics published");
        assert!(lib_msg.contains("\"code\":\"E121\""), "{lib_msg}");
        let main_msg = msgs
            .iter()
            .find(|m| m.contains(&jstr(&main_uri)))
            .expect("open main diagnostics published");
        assert!(main_msg.contains("\"diagnostics\":[]"), "{main_msg}");

        // Removing the import clears the unopened imported file's diagnostics.
        let fixed = "fn main() {\n    println(1);\n}\n";
        {
            let d = docs.get_mut(&main_uri).unwrap();
            d.text = fixed.to_string();
        }
        overlay.insert(main_canon.clone(), fixed.to_string());
        out.clear();
        publisher.publish_all(&mut out, &docs, &root, &overlay, Some(&main_uri));
        let msgs = decode_messages(&out);
        let lib_msg = msgs
            .iter()
            .find(|m| m.contains(&jstr(&lib_uri)))
            .expect("stale lib diagnostics cleared");
        assert!(lib_msg.contains("\"diagnostics\":[]"), "{lib_msg}");

        // Reintroducing the import republishes the imported error once.
        {
            let d = docs.get_mut(&main_uri).unwrap();
            d.text = main_src.to_string();
        }
        overlay.insert(main_canon.clone(), main_src.to_string());
        out.clear();
        publisher.publish_all(&mut out, &docs, &root, &overlay, Some(&main_uri));
        let msgs = decode_messages(&out);
        assert_eq!(
            msgs.iter().filter(|m| m.contains(&jstr(&lib_uri))).count(),
            1,
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains(&jstr(&lib_uri)) && m.contains("\"code\":\"E121\"")));

        // Closing the importer clears both the closed doc and stale imports.
        out.clear();
        docs.remove(&main_uri);
        overlay.remove(&main_canon);
        publisher.close(&mut out, &main_uri);
        publisher.publish_all(&mut out, &docs, &root, &overlay, None);
        let msgs = decode_messages(&out);
        assert!(msgs.iter().any(|m| m.contains(&jstr(&main_uri)) && m.contains("\"diagnostics\":[]")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains(&jstr(&lib_uri)) && m.contains("\"diagnostics\":[]")), "{msgs:?}");
        assert!(!msgs.iter().any(|m| m.contains("\"code\":\"E121\"")));
    }

    #[test]
    fn rename_is_scoped_utf16_correct_overlay_aware_and_rejects_bad_targets() {
        let tmp = TempDir::new("rename");
        let root = tmp.root();
        let lib_src = "/* ñ😀 */ fn value(x: int) -> int {\n    return x + 1;\n}\nfn caller() -> int {\n    return value(1);\n}\nfn helper() -> int {\n    let value = 2;\n    return value;\n}\n";
        let main_src = "import lib;\nfn value() -> int {\n    return 9;\n}\nfn own() -> int {\n    return value();\n}\nfn main() {\n    let value = lib.value(4);\n    println(lib.value(value));\n}\n";
        let extra_src = "fn value() -> int { return 3; }\n";
        let lib_path = write_file(&root, "lib.quill", lib_src);
        let main_path = write_file(&root, "main.quill", main_src);
        let extra_path = write_file(&root, "extra.quill", extra_src);
        let lib_doc = make_doc(&lib_path, lib_src);
        let main_doc = make_doc(&main_path, main_src);
        let extra_doc = make_doc(&extra_path, extra_src);
        let mut docs = docs_of(&[&main_doc, &lib_doc, &extra_doc]);
        let mut overlay = overlay_of(&[&main_doc, &lib_doc, &extra_doc]);

        // Rename from a qualified use in main edits lib's decl+use and main's
        // qualified uses only; main's own homonym fn and all locals are untouched.
        let (line, ch) = nth_pos(main_src, "lib.value", 0, 4);
        let edit = rename_json(&main_doc, &root, &overlay, line, ch, "valor", &docs)
            .expect("rename succeeds");
        let lib_decl = lib_src.find("fn value").unwrap() + 3;
        let lib_call = lib_src.find("return value(1)").unwrap() + 7;
        let lib_decl_edit = edit_json(lib_src, lib_decl, 5, "valor");
        let lib_call_edit = edit_json(lib_src, lib_call, 5, "valor");
        assert!(edit.contains(&lib_decl_edit), "{edit}");
        assert!(edit.contains(&lib_call_edit), "{edit}");
        for (off, _) in main_src.match_indices("lib.value") {
            let main_edit = edit_json(main_src, off + 4, 5, "valor");
            assert!(edit.contains(&main_edit), "{edit}");
        }
        assert_eq!(edit.matches("\"newText\"").count(), 4, "{edit}");
        assert!(edit.contains(&jstr(&lib_doc.uri)) && edit.contains(&jstr(&main_doc.uri)), "{edit}");
        assert!(!edit.contains(&jstr(&extra_doc.uri)), "{edit}");
        // The declaration edit carries UTF-16 columns, not UTF-8 byte columns.
        let (decl_line, decl_col) = offset_pos(lib_src, lib_decl);
        let expected_col = lib_src[..lib_decl].encode_utf16().count() as u32;
        assert_eq!(decl_line, 0);
        assert_ne!(decl_col, lib_decl as u32, "expected UTF-16 shift");
        assert_eq!(decl_col, expected_col);
        assert!(lib_decl_edit.contains(&format!("\"character\":{}", decl_col)), "{lib_decl_edit}");
        // Rename never writes files.
        assert_eq!(std::fs::read_to_string(&lib_path).unwrap(), lib_src);
        assert_eq!(std::fs::read_to_string(&main_path).unwrap(), main_src);

        // Overlay support: edits must use overlay text positions/offsets.
        let lib_overlay = format!("/* é */ {lib_src}");
        let main_overlay = format!("// ñ\n{main_src}");
        {
            docs.get_mut(&lib_doc.uri).unwrap().text = lib_overlay.clone();
            docs.get_mut(&main_doc.uri).unwrap().text = main_overlay.clone();
        }
        overlay.insert(lib_doc.canon.clone(), lib_overlay.clone());
        overlay.insert(main_doc.canon.clone(), main_overlay.clone());
        let main_now = docs.get(&main_doc.uri).unwrap();
        let (line, ch) = nth_pos(&main_overlay, "lib.value", 0, 4);
        let edit = rename_json(main_now, &root, &overlay, line, ch, "valor", &docs)
            .expect("overlay rename succeeds");
        let ov_decl = lib_overlay.find("fn value").unwrap() + 3;
        assert!(edit.contains(&edit_json(&lib_overlay, ov_decl, 5, "valor")), "{edit}");
        for (off, _) in main_overlay.match_indices("lib.value") {
            assert!(edit.contains(&edit_json(&main_overlay, off + 4, 5, "valor")), "{edit}");
        }
        assert_eq!(std::fs::read_to_string(&lib_path).unwrap(), lib_src);
        assert_eq!(std::fs::read_to_string(&main_path).unwrap(), main_src);

        // Rejected targets / names return JSON-RPC errors (-32602 at dispatch).
        let lib_now = docs.get(&lib_doc.uri).unwrap();
        let (line, ch) = nth_pos(&main_overlay, "let value", 0, 4);
        let err = rename_json(main_now, &root, &overlay, line, ch, "x", &docs).unwrap_err();
        assert!(err.contains("local"), "{err}");
        let (line, ch) = nth_pos(&main_overlay, "println(", 0, 1);
        let err = rename_json(main_now, &root, &overlay, line, ch, "x", &docs).unwrap_err();
        assert!(err.contains("not a renameable") || err.contains("builtins"), "{err}");
        let (line, ch) = nth_pos(&main_overlay, "import lib", 0, 7);
        let err = rename_json(main_now, &root, &overlay, line, ch, "x", &docs).unwrap_err();
        assert!(err.contains("import alias"), "{err}");
        let (line, ch) = nth_pos(&lib_overlay, "fn value", 0, 3);
        let err = rename_json(lib_now, &root, &overlay, line, ch, "fn", &docs).unwrap_err();
        assert!(err.contains("reserved"), "{err}");
        let err = rename_json(lib_now, &root, &overlay, line, ch, "1bad", &docs).unwrap_err();
        assert!(err.contains("invalid identifier"), "{err}");
        let err = rename_json(lib_now, &root, &overlay, line, ch, "caller", &docs).unwrap_err();
        assert!(err.contains("already declared"), "{err}");

        // Ambiguous old name in one module is rejected.
        let amb_src = "fn value() -> int { return 1; }\nfn value() -> int { return 2; }\n";
        let amb_path = write_file(&root, "amb.quill", amb_src);
        let amb_doc = make_doc(&amb_path, amb_src);
        let amb_docs = docs_of(&[&amb_doc]);
        let amb_overlay = overlay_of(&[&amb_doc]);
        let (line, ch) = nth_pos(amb_src, "fn value", 0, 3);
        let err = rename_json(&amb_doc, &root, &amb_overlay, line, ch, "other", &amb_docs).unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");

        // Struct and enum declarations plus their type/literal uses rename;
        // same-named field labels are untouched.
        let shapes_src = "struct Point {\n    x: int,\n    y: int,\n}\nfn origin() -> Point {\n    return Point { x: 0, y: 0 };\n}\nfn use_field(p: Point) -> int {\n    return p.x;\n}\n";
        let colors_src = "enum Color {\n    Red,\n    Green,\n}\nfn pick() -> Color {\n    return Color.Green;\n}\n";
        let shapes_path = write_file(&root, "shapes.quill", shapes_src);
        let colors_path = write_file(&root, "colors.quill", colors_src);
        let shapes_doc = make_doc(&shapes_path, shapes_src);
        let colors_doc = make_doc(&colors_path, colors_src);
        let sd = docs_of(&[&shapes_doc, &colors_doc]);
        let so = overlay_of(&[&shapes_doc, &colors_doc]);
        let (line, ch) = nth_pos(shapes_src, "struct Point", 0, 7);
        let edit = rename_json(&shapes_doc, &root, &so, line, ch, "Vec2", &sd).expect("struct rename");
        assert_eq!(edit.matches("\"newText\":\"Vec2\"").count(), 4, "{edit}");
        let (line, ch) = nth_pos(colors_src, "enum Color", 0, 5);
        let edit = rename_json(&colors_doc, &root, &so, line, ch, "Hue", &sd).expect("enum rename");
        assert_eq!(edit.matches("\"newText\":\"Hue\"").count(), 3, "{edit}");
    }
}
