// Quill lexer: UTF-8 source to token stream with byte spans.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    /// Integer magnitude that does not fit in i64 (only i64::MIN's magnitude is legal,
    /// and only under unary minus).
    BigInt(u64),
    Float(f64),
    Str(String),
    // keywords
    Fn, Let, Var, If, Else, While, For, In, Loop, Break, Continue, Return,
    Struct, Enum, Match, Import, As, Requires, Ensures, True, False, Extern,
    Macro, Trait, Impl,
    // punct / ops
    LParen, RParen, LBrace, RBrace, LBracket, RBracket,
    Comma, Colon, Semi, Dot, DotDot, DotDotEq, Arrow, FatArrow,
    Plus, Minus, Star, Slash, Percent,
    EqEq, NotEq, Lt, Le, Gt, Ge, AndAnd, OrOr, Bang,
    Eq, PlusEq, MinusEq, StarEq, SlashEq,
    Amp, Pipe, Question,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
    col: u32,
}

#[derive(Debug)]
pub struct LexError {
    pub msg: String,
    pub span: Span,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Lexer { src: src.as_bytes(), pos: 0, line: 1, col: 1 }
    }

    fn peek(&self) -> u8 {
        *self.src.get(self.pos).unwrap_or(&0)
    }
    fn peek2(&self) -> u8 {
        *self.src.get(self.pos + 1).unwrap_or(&0)
    }
    fn bump(&mut self) -> u8 {
        let c = self.peek();
        self.pos += 1;
        if c == b'\n' {
            self.line += 1;
            self.col = 1;
        } else if (c & 0xC0) != 0x80 {
            // Columns count Unicode scalar values, not UTF-8 continuation bytes.
            self.col += 1;
        }
        c
    }
    fn span(&self, start: usize, line: u32, col: u32) -> Span {
        Span { start, end: self.pos, line, col }
    }

    /// Consume bytes matching `f` (ASCII, no newlines) and return the slice.
    fn scan_ascii(&mut self, mut f: impl FnMut(u8) -> bool) -> &'a [u8] {
        let start = self.pos;
        let mut p = start;
        while p < self.src.len() && f(self.src[p]) {
            p += 1;
        }
        self.col += (p - start) as u32;
        self.pos = p;
        &self.src[start..p]
    }

    pub fn lex(&mut self) -> Result<Vec<Token>, LexError> {
        let mut out = Vec::with_capacity(self.src.len() / 4 + 8);
        if let Some(nul) = self.src.iter().position(|&b| b == 0) {
            let mut line = 1u32;
            let mut col = 1u32;
            for &b in &self.src[..nul] {
                if b == b'\n' {
                    line += 1;
                    col = 1;
                } else if (b & 0xC0) != 0x80 {
                    col += 1;
                }
            }
            return Err(LexError {
                msg: "unexpected NUL byte in source".into(),
                span: Span { start: nul, end: nul + 1, line, col },
            });
        }
        loop {
            self.skip_trivia()?;
            let (start, line, col) = (self.pos, self.line, self.col);
            let c = self.peek();
            if c == 0 {
                out.push(Token { tok: Tok::Eof, span: self.span(start, line, col) });
                break;
            }
            let tok = if c.is_ascii_alphabetic() || c == b'_' {
                self.lex_ident()
            } else if c.is_ascii_digit() {
                self.lex_number()?
            } else if c == b'"' {
                self.lex_string()?
            } else {
                self.lex_punct()?
            };
            out.push(Token { tok, span: self.span(start, line, col) });
        }
        Ok(out)
    }

    fn skip_trivia(&mut self) -> Result<(), LexError> {
        loop {
            let c = self.peek();
            if c == b' ' || c == b'\t' || c == b'\r' {
                let mut p = self.pos;
                while p < self.src.len()
                    && matches!(self.src[p], b' ' | b'\t' | b'\r')
                {
                    p += 1;
                }
                self.col += (p - self.pos) as u32;
                self.pos = p;
            } else if c == b'\n' {
                let mut p = self.pos;
                while p < self.src.len() && self.src[p] == b'\n' {
                    p += 1;
                }
                self.line += (p - self.pos) as u32;
                self.col = 1;
                self.pos = p;
            } else if c == b'/' && self.peek2() == b'/' {
                let start = self.pos;
                let mut p = start;
                while p < self.src.len() && self.src[p] != b'\n' && self.src[p] != 0 {
                    p += 1;
                }
                for &b in &self.src[start..p] {
                    if (b & 0xC0) != 0x80 {
                        self.col += 1;
                    }
                }
                self.pos = p;
            } else if c == b'/' && self.peek2() == b'*' {
                let (start, line, col) = (self.pos, self.line, self.col);
                self.bump();
                self.bump();
                let mut depth = 1;
                while depth > 0 {
                    if self.peek() == 0 {
                        return Err(LexError {
                            msg: "unterminated block comment".into(),
                            span: self.span(start, line, col),
                        });
                    }
                    if self.peek() == b'/' && self.peek2() == b'*' {
                        self.bump();
                        self.bump();
                        depth += 1;
                    } else if self.peek() == b'*' && self.peek2() == b'/' {
                        self.bump();
                        self.bump();
                        depth -= 1;
                    } else {
                        self.bump();
                    }
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    fn lex_ident(&mut self) -> Tok {
        let bytes = self.scan_ascii(|b| b.is_ascii_alphanumeric() || b == b'_');
        let s = std::str::from_utf8(bytes).unwrap_or("");
        match s {
            "fn" => Tok::Fn, "let" => Tok::Let, "var" => Tok::Var, "if" => Tok::If,
            "else" => Tok::Else, "while" => Tok::While, "for" => Tok::For,
            "in" => Tok::In, "loop" => Tok::Loop, "break" => Tok::Break,
            "continue" => Tok::Continue, "return" => Tok::Return,
            "struct" => Tok::Struct, "enum" => Tok::Enum, "match" => Tok::Match,
            "import" => Tok::Import, "as" => Tok::As, "requires" => Tok::Requires,
            "ensures" => Tok::Ensures, "true" => Tok::True, "false" => Tok::False,
            "extern" => Tok::Extern,
            "macro" => Tok::Macro,
            "trait" => Tok::Trait,
            "impl" => Tok::Impl,
            _ => Tok::Ident(s.to_string()),
        }
    }

    fn lex_number(&mut self) -> Result<Tok, LexError> {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        if self.peek() == b'0' && (self.peek2() == b'x' || self.peek2() == b'X') {
            self.bump();
            self.bump();
            let raw = self.scan_ascii(|b| b.is_ascii_hexdigit() || b == b'_');
            let s = clean_digits(raw);
            match i64::from_str_radix(&s, 16) {
                Ok(v) => return Ok(Tok::Int(v)),
                Err(_) => {
                    return u64::from_str_radix(&s, 16)
                        .map(Tok::BigInt)
                        .map_err(|_| LexError {
                            msg: format!("hex literal '{}' overflows i64", s),
                            span: self.span(start, line, col),
                        })
                }
            }
        }
        let mut is_float = false;
        self.scan_ascii(|b| b.is_ascii_digit() || b == b'_');
        if self.peek() == b'.' && self.peek2().is_ascii_digit() {
            is_float = true;
            self.bump();
            self.scan_ascii(|b| b.is_ascii_digit() || b == b'_');
        }
        if self.peek() == b'e' || self.peek() == b'E' {
            is_float = true;
            self.bump();
            if self.peek() == b'+' || self.peek() == b'-' {
                self.bump();
            }
            self.scan_ascii(|b| b.is_ascii_digit());
        }
        let s = clean_digits(&self.src[start..self.pos]);
        if is_float {
            let v: f64 = s.parse().map_err(|_| LexError {
                msg: format!("invalid float literal '{}'", s),
                span: self.span(start, line, col),
            })?;
            if !v.is_finite() {
                return Err(LexError {
                    msg: format!("float literal '{}' is out of range", s),
                    span: self.span(start, line, col),
                });
            }
            Ok(Tok::Float(v))
        } else {
            match s.parse::<i64>() {
                Ok(v) => Ok(Tok::Int(v)),
                Err(_) => match s.parse::<u64>() {
                    Ok(v) => Ok(Tok::BigInt(v)),
                    Err(_) => Err(LexError {
                        msg: format!("integer literal '{}' overflows i64", s),
                        span: self.span(start, line, col),
                    }),
                },
            }
        }
    }

    fn lex_string(&mut self) -> Result<Tok, LexError> {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        self.bump(); // opening quote
        let mut out = String::new();
        loop {
            let c = self.peek();
            if c == 0 || c == b'\n' {
                return Err(LexError {
                    msg: "unterminated string literal".into(),
                    span: self.span(start, line, col),
                });
            }
            if c == b'"' {
                self.bump();
                break;
            }
            if c == b'\\' {
                self.bump();
                let e = self.bump();
                match e {
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'0' => out.push('\0'),
                    b'x' => {
                        let h = self.take_hex(2, start, line, col)?;
                        out.push(char::from_u32(h).unwrap_or('\u{FFFD}'));
                    }
                    b'u' => {
                        if self.bump() != b'{' {
                            return Err(LexError {
                                msg: "expected '{' after \\u".into(),
                                span: self.span(start, line, col),
                            });
                        }
                        let hs = self.pos;
                        while self.peek() != b'}' && self.peek() != 0 {
                            self.bump();
                        }
                        let s = std::str::from_utf8(&self.src[hs..self.pos]).unwrap_or("");
                        let cp = u32::from_str_radix(s, 16).map_err(|_| LexError {
                            msg: "invalid unicode escape".into(),
                            span: self.span(start, line, col),
                        })?;
                        if self.peek() != b'}' {
                            return Err(LexError {
                                msg: "expected '}' after unicode escape".into(),
                                span: self.span(start, line, col),
                            });
                        }
                        self.bump();
                        let ch = char::from_u32(cp).ok_or_else(|| LexError {
                            msg: format!("invalid unicode scalar value U+{:X}", cp),
                            span: self.span(start, line, col),
                        })?;
                        out.push(ch);
                    }
                    _ => {
                        return Err(LexError {
                            msg: format!("unknown escape '\\{}'", e as char),
                            span: self.span(start, line, col),
                        })
                    }
                }
            } else {
                // Copy a whole run of plain UTF-8 bytes in one push.
                let seg_start = self.pos;
                let src = self.src;
                let mut p = self.pos;
                let mut cols = 0u32;
                while p < src.len() {
                    let b = src[p];
                    if b == b'"' || b == b'\\' || b == b'\n' || b == 0 {
                        break;
                    }
                    if (b & 0xC0) != 0x80 {
                        cols += 1;
                    }
                    p += 1;
                }
                self.pos = p;
                self.col += cols;
                let chunk = std::str::from_utf8(&src[seg_start..p]).unwrap_or("\u{FFFD}");
                out.push_str(chunk);
            }
        }
        Ok(Tok::Str(out))
    }

    fn take_hex(&mut self, n: usize, s: usize, l: u32, c: u32) -> Result<u32, LexError> {
        let mut v = 0u32;
        for _ in 0..n {
            let ch = self.bump();
            let d = (ch as char).to_digit(16).ok_or_else(|| LexError {
                msg: "invalid hex escape".into(),
                span: self.span(s, l, c),
            })?;
            v = v * 16 + d;
        }
        Ok(v)
    }

    fn lex_punct(&mut self) -> Result<Tok, LexError> {
        let (start, line, col) = (self.pos, self.line, self.col);
        let c = self.bump();
        let tok = match c {
            b'(' => Tok::LParen, b')' => Tok::RParen,
            b'{' => Tok::LBrace, b'}' => Tok::RBrace,
            b'[' => Tok::LBracket, b']' => Tok::RBracket,
            b',' => Tok::Comma, b';' => Tok::Semi, b'?' => Tok::Question,
            b':' => Tok::Colon,
            b'.' => {
                if self.peek() == b'.' {
                    self.bump();
                    if self.peek() == b'=' {
                        self.bump();
                        Tok::DotDotEq
                    } else {
                        Tok::DotDot
                    }
                } else {
                    Tok::Dot
                }
            }
            b'+' => if self.peek() == b'=' { self.bump(); Tok::PlusEq } else { Tok::Plus },
            b'-' => {
                if self.peek() == b'>' {
                    self.bump();
                    Tok::Arrow
                } else if self.peek() == b'=' {
                    self.bump();
                    Tok::MinusEq
                } else {
                    Tok::Minus
                }
            }
            b'*' => if self.peek() == b'=' { self.bump(); Tok::StarEq } else { Tok::Star },
            b'/' => if self.peek() == b'=' { self.bump(); Tok::SlashEq } else { Tok::Slash },
            b'%' => Tok::Percent,
            b'=' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::EqEq
                } else if self.peek() == b'>' {
                    self.bump();
                    Tok::FatArrow
                } else {
                    Tok::Eq
                }
            }
            b'!' => if self.peek() == b'=' { self.bump(); Tok::NotEq } else { Tok::Bang },
            b'<' => if self.peek() == b'=' { self.bump(); Tok::Le } else { Tok::Lt },
            b'>' => if self.peek() == b'=' { self.bump(); Tok::Ge } else { Tok::Gt },
            b'&' => if self.peek() == b'&' { self.bump(); Tok::AndAnd } else { Tok::Amp },
            b'|' => if self.peek() == b'|' { self.bump(); Tok::OrOr } else { Tok::Pipe },
            _ => {
                return Err(LexError {
                    msg: format!("unexpected character '{}'", c as char),
                    span: self.span(start, line, col),
                })
            }
        };
        Ok(tok)
    }
}

/// Strip `_` digit separators, borrowing the input when there are none.
fn clean_digits(raw: &[u8]) -> std::borrow::Cow<'_, str> {
    let s = std::str::from_utf8(raw).unwrap_or("");
    if !raw.contains(&b'_') {
        return std::borrow::Cow::Borrowed(s);
    }
    let cleaned: String = s.bytes().filter(|&b| b != b'_').map(char::from).collect();
    std::borrow::Cow::Owned(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nul_byte_in_source() {
        let err = Lexer::new("fn main() {}\0fn main() {}").lex().unwrap_err();
        assert!(err.msg.contains("NUL"), "{}", err.msg);
        assert_eq!(err.span.line, 1);
        assert_eq!(err.span.col, 13);
    }

    #[test]
    fn rejects_unicode_escape_out_of_range_or_surrogate() {
        for src in ["fn main() { let s = \"\\u{110000}\"; }", "fn main() { let s = \"\\u{D800}\"; }"] {
            let err = Lexer::new(src).lex().unwrap_err();
            assert!(err.msg.contains("unicode scalar"), "{}", err.msg);
        }
        assert!(Lexer::new("fn main() { let s = \"\\u{1F600}\"; }").lex().is_ok());
    }

    #[test]
    fn rejects_unterminated_unicode_escape() {
        let err = Lexer::new("fn main() { let s = \"\\u{41\"; }").lex().unwrap_err();
        assert!(err.msg.contains("unicode"), "{}", err.msg);
    }

    #[test]
    fn scans_numbers_strings_and_columns() {
        let toks = Lexer::new("1_000 0xFF_FF 1_2.3_4e2 \"aé\\n\\t\\\"\" \"plain run\" // café\nx").lex().unwrap();
        assert_eq!(toks[0].tok, Tok::Int(1000));
        assert_eq!(toks[1].tok, Tok::Int(65535));
        assert_eq!(toks[2].tok, Tok::Float(1234.0));
        assert_eq!(toks[3].tok, Tok::Str("aé\n\t\"".to_string()));
        assert_eq!(toks[4].tok, Tok::Str("plain run".to_string()));
        // Column counts scalar values through the string, comment, newline.
        assert_eq!((toks[5].span.line, toks[5].span.col), (2, 1));
        assert_eq!(toks[5].tok, Tok::Ident("x".to_string()));

        let err = Lexer::new("9_999_999_999_999_999_999_999_999_999_999").lex().unwrap_err();
        assert_eq!(err.msg, "integer literal '9999999999999999999999999999999' overflows i64");
        let err = Lexer::new("0x1_0000_0000_0000_0000_0000").lex().unwrap_err();
        assert!(err.msg.starts_with("hex literal '100000000000000000000'"), "{}", err.msg);
        let toks = Lexer::new("/* a\nb */\t  x").lex().unwrap();
        assert_eq!((toks[0].span.line, toks[0].span.col), (2, 8));
    }
}
