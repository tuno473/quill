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

use crate::ast::{Program, Ty};
use crate::codegen::Diagnostic;
use crate::lint::Lint;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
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

fn read_message<R: BufRead>(r: &mut R) -> io::Result<Option<String>> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok();
            }
        }
    }
    let Some(len) = len else {
        return Ok(None);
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

fn lsp_diagnostics_for(doc: &Doc, root: &Path, overlay: &HashMap<PathBuf, String>) -> Vec<String> {
    let path_str = doc.path.to_string_lossy().to_string();
    let mut diags: Vec<String> = Vec::new();
    match crate::load_programs_overlay(&doc.path, root, overlay) {
        Err(errs) => {
            for e in &errs {
                if e.file == path_str || e.file.is_empty() {
                    diags.push(diag_to_lsp(&doc.text, e));
                }
            }
        }
        Ok(loaded) => match crate::check_loaded(&loaded) {
            Err(errs) => {
                for e in &errs {
                    if e.file == path_str || e.file.is_empty() {
                        diags.push(diag_to_lsp(&doc.text, e));
                    }
                }
            }
            Ok(_prog) => {
                if let Some((_, prog, _)) = loaded.iter().find(|(m, _, _)| m.is_empty()) {
                    let lints: Vec<Lint> = crate::lint::lint_program(prog, &path_str);
                    for l in &lints {
                        diags.push(l.to_lsp_json(&doc.text));
                    }
                }
            }
        },
    }
    diags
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

fn module_texts(doc: &Doc, root: &Path, overlay: &HashMap<PathBuf, String>) -> Vec<ModuleText> {
    match crate::load_programs_overlay(&doc.path, root, overlay) {
        Ok(loaded) => loaded
            .into_iter()
            .filter_map(|(_name, _transformed, file)| {
                let path = PathBuf::from(&file);
                let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                let text = overlay
                    .get(&canon)
                    .cloned()
                    .or_else(|| std::fs::read_to_string(&path).ok())
                    .unwrap_or_default();
                // Navigation needs user-facing names/spans; the loaded
                // programs are monomorphized/closure-converted.
                let prog = crate::lex_and_parse(&text, &file).ok()?;
                Some(ModuleText { file: path, prog, text })
            })
            .collect(),
        Err(_) => parse_doc_program(doc)
            .map(|prog| {
                vec![ModuleText {
                    file: doc.path.clone(),
                    prog,
                    text: doc.text.clone(),
                }]
            })
            .unwrap_or_default(),
    }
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

fn qualifier_at(text: &str, line: usize, character: usize) -> Option<String> {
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
    let mut p = s;
    while p > 0 && chars[p - 1].is_whitespace() {
        p -= 1;
    }
    if p == 0 || chars[p - 1] != '.' {
        return None;
    }
    p -= 1;
    while p > 0 && chars[p - 1].is_whitespace() {
        p -= 1;
    }
    let end = p;
    while p > 0 && is_id(chars[p - 1]) {
        p -= 1;
    }
    if p == end {
        return None;
    }
    Some(chars[p..end].iter().collect())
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

fn definition_json(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
    line: usize,
    ch: usize,
    docs: &HashMap<String, Doc>,
) -> Option<String> {
    let word = word_at(&doc.text, line, ch)?;
    let mods = module_texts(doc, root, overlay);
    let cur = mods.iter().find(|m| m.file == doc.path).or_else(|| mods.first());
    if let Some(cur) = cur {
        if let Some(q) = qualifier_at(&doc.text, line, ch) {
            if let Some(target) = imported_module(&cur.prog, &mods, &q) {
                if let Some((_, span)) = decl_span(&target.prog, &word) {
                    return Some(location_json(
                        &target.file,
                        &target.text,
                        &target.prog,
                        span.start,
                        docs,
                    ));
                }
            }
        }
        if let Some(target) = imported_module(&cur.prog, &mods, &word) {
            let uri_s = uri_for_path(&target.file, docs);
            let range = range_from_offsets(&target.text, 0, 0);
            return Some(format!("{{\"uri\":{},\"range\":{}}}", jstr(&uri_s), range));
        }
        if let Some((_, span)) = decl_span(&cur.prog, &word) {
            return Some(location_json(
                &cur.file,
                &cur.text,
                &cur.prog,
                span.start,
                docs,
            ));
        }
    }
    for m in &mods {
        if let Some((_, span)) = decl_span(&m.prog, &word) {
            return Some(location_json(
                &m.file,
                &m.text,
                &m.prog,
                span.start,
                docs,
            ));
        }
    }
    None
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
    let mods = module_texts(doc, root, overlay);
    let mut locs: Vec<String> = Vec::new();
    for m in &mods {
        let Ok(toks) = crate::lexer::Lexer::new(&m.text).lex() else {
            continue;
        };
        for t in &toks {
            if let crate::lexer::Tok::Ident(n) = &t.tok {
                if n == &word {
                    let uri_s = uri_for_path(&m.file, docs);
                    let range = range_from_offsets(&m.text, t.span.start, t.span.end);
                    locs.push(format!(
                        "{{\"uri\":{},\"range\":{}}}",
                        jstr(&uri_s),
                        range
                    ));
                }
            }
        }
    }
    format!("[{}]", locs.join(","))
}

fn document_symbols_json(
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
) -> String {
    let mods = module_texts(doc, root, overlay);
    let Some(cur) = mods.iter().find(|m| m.file == doc.path).or_else(|| mods.first()) else {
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
                        "{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"definitionProvider\":true,\"referencesProvider\":true,\"documentSymbolProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\",\":\"]}}}},\"serverInfo\":{{\"name\":\"quill-lsp\",\"version\":{}}}}}",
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
                            publish(&mut out, &docs[&uri], root, &overlay);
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
                    if let Some(doc) = docs.get(&uri) {
                        if let Some(root) = ws.root.as_deref() {
                            publish(&mut out, doc, root, &overlay);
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
                if let Some(doc) = docs.get(&uri) {
                    if let Some(root) = ws.root.as_deref() {
                        publish(&mut out, doc, root, &overlay);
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
                let p = format!(
                    "{{\"uri\":{},\"diagnostics\":[]}}",
                    jstr(&uri)
                );
                send_notification(&mut out, "textDocument/publishDiagnostics", &p);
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
                                result = document_symbols_json(doc, root, &overlay);
                            }
                        }
                    }
                }
                if let Some(id) = &id {
                    send_result(&mut out, id, &result);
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

fn publish<W: Write>(
    out: &mut W,
    doc: &Doc,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
) {
    let diags = lsp_diagnostics_for(doc, root, overlay);
    let params = format!(
        "{{\"uri\":{},\"diagnostics\":[{}]}}",
        jstr(&doc.uri),
        diags.join(",")
    );
    send_notification(out, "textDocument/publishDiagnostics", &params);
}
