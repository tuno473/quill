use std::collections::HashMap;
use std::fmt::Write;

enum JVal {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<JVal>),
    Obj(HashMap<String, JVal>),
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\n' | b'\r' | b'\t') {
            self.pos += 1;
        }
    }

    fn parse_str(&mut self) -> String {
        assert_eq!(self.bytes[self.pos], b'"');
        self.pos += 1;
        let st = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'"' {
            if self.bytes[self.pos] == b'\\' {
                self.pos += 1;
            }
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[st..self.pos]).unwrap().to_string();
        self.pos += 1;
        s
    }

    fn parse_val(&mut self) -> JVal {
        self.skip_ws();
        match self.bytes[self.pos] {
            b'"' => JVal::Str(self.parse_str()),
            b'{' => {
                self.pos += 1;
                let mut m = HashMap::new();
                self.skip_ws();
                if self.bytes[self.pos] == b'}' {
                    self.pos += 1;
                    return JVal::Obj(m);
                }
                loop {
                    self.skip_ws();
                    let k = self.parse_str();
                    self.skip_ws();
                    assert_eq!(self.bytes[self.pos], b':');
                    self.pos += 1;
                    let v = self.parse_val();
                    m.insert(k, v);
                    self.skip_ws();
                    match self.bytes[self.pos] {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return JVal::Obj(m);
                        }
                        _ => panic!("bad object"),
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut a = Vec::new();
                self.skip_ws();
                if self.bytes[self.pos] == b']' {
                    self.pos += 1;
                    return JVal::Arr(a);
                }
                loop {
                    a.push(self.parse_val());
                    self.skip_ws();
                    match self.bytes[self.pos] {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return JVal::Arr(a);
                        }
                        _ => panic!("bad array"),
                    }
                }
            }
            b't' => { self.pos += 4; JVal::Bool(true) }
            b'f' => { self.pos += 5; JVal::Bool(false) }
            b'n' => { self.pos += 4; JVal::Null }
            _ => {
                let st = self.pos;
                if self.bytes[self.pos] == b'-' { self.pos += 1; }
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[st..self.pos]).unwrap();
                JVal::Int(s.parse().unwrap())
            }
        }
    }
}

fn jser(out: &mut String, v: &JVal) {
    match v {
        JVal::Null => out.push_str("null"),
        JVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JVal::Int(i) => { let _ = write!(out, "{}", i); }
        JVal::Str(s) => { out.push('"'); out.push_str(s); out.push('"'); }
        JVal::Arr(a) => {
            out.push('[');
            for (i, el) in a.iter().enumerate() {
                if i > 0 { out.push(','); }
                jser(out, el);
            }
            out.push(']');
        }
        JVal::Obj(m) => {
            out.push('{');
            let mut first = true;
            for (k, val) in m {
                if !first { out.push(','); }
                first = false;
                out.push('"');
                out.push_str(k);
                out.push_str("\":");
                jser(out, val);
            }
            out.push('}');
        }
    }
}

fn main() {
    let doc = br#"{"name":"quill","version":1,"items":[1,2,3,4,5],"meta":{"ok":true,"tags":["sys","ai"]}}"#;
    let mut total: i64 = 0;
    let mut last_len: usize = 0;
    for _ in 0..10000 {
        let mut p = Parser { bytes: doc, pos: 0 };
        let j = p.parse_val();
        if let JVal::Obj(ref m) = j {
            let ver = match m["version"] { JVal::Int(v) => v, _ => panic!() };
            let ilen = match m["items"] { JVal::Arr(ref a) => a.len() as i64, _ => panic!() };
            total += ver + ilen;
        }
        let mut enc = String::with_capacity(128);
        jser(&mut enc, &j);
        last_len = enc.len();
    }
    println!("{} {}", total, last_len);
}
