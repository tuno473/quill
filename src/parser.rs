use crate::ast::*;
use crate::lexer::{Span, Tok, Token};

pub const MAX_NESTING_DEPTH: usize = 512;

pub struct ParseError {
    pub msg: String,
    pub span: Span,
    pub code: &'static str,
}

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    no_struct: bool,
    depth: usize,
}

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser { toks, pos: 0, no_struct: false, depth: 0 }
    }

    fn enter_depth(&mut self) -> Result<(), ParseError> {
        if self.depth >= MAX_NESTING_DEPTH {
            return self.err(
                "E012",
                format!("maximum nesting depth exceeded (limit: {})", MAX_NESTING_DEPTH),
            );
        }
        self.depth += 1;
        Ok(())
    }

    fn check_chain_depth(&self, chain_depth: usize, span: Span) -> Result<(), ParseError> {
        if self.depth + chain_depth > MAX_NESTING_DEPTH {
            return Err(ParseError {
                msg: format!("maximum nesting depth exceeded (limit: {})", MAX_NESTING_DEPTH),
                span,
                code: "E012",
            });
        }
        Ok(())
    }

    fn peek(&self) -> &Tok { &self.toks[self.pos.min(self.toks.len() - 1)].tok }
    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }
    fn span(&self) -> Span { self.toks[self.pos.min(self.toks.len() - 1)].span }
    fn advance(&mut self) -> Token {
        let t = self.toks[self.pos.min(self.toks.len() - 1)].clone();
        if self.pos < self.toks.len() { self.pos += 1; }
        t
    }
    fn err<T>(&self, code: &'static str, msg: impl Into<String>) -> Result<T, ParseError> {
        Err(ParseError { msg: msg.into(), span: self.span(), code })
    }
    fn expect(&mut self, tok: Tok, what: &str) -> Result<Span, ParseError> {
        if *self.peek() == tok {
            Ok(self.advance().span)
        } else {
            self.err("E001", format!("expected {}, found {}", what, describe(self.peek())))
        }
    }
    fn expect_ident(&mut self) -> Result<(String, Span), ParseError> {
        match self.peek().clone() {
            Tok::Ident(s) => { let sp = self.advance().span; Ok((s, sp)) }
            other => self.err("E002", format!("expected identifier, found {}", describe(&other))),
        }
    }
    fn eat(&mut self, tok: &Tok) -> bool {
        if self.peek() == tok { self.advance(); true } else { false }
    }

    pub fn parse_program(&mut self) -> Result<Program, ParseError> {
        let mut prog = Program::default();
        while *self.peek() != Tok::Eof {
            if self.eat(&Tok::Semi) { continue; }
            match self.peek() {
                Tok::Import => {
                    let isp = self.advance().span;
                    let path = match self.advance().tok {
                        Tok::Ident(s) | Tok::Str(s) => s,
                        other => return self.err("E003", format!("expected module name after import, found {}", describe(&other))),
                    };
                    let alias = if self.eat(&Tok::As) {
                        self.expect_ident()?.0
                    } else {
                        path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".quill").to_string()
                    };
                    self.eat(&Tok::Semi);
                    prog.imports.push((path, alias, isp));
                }
                Tok::Struct => prog.structs.push(self.parse_struct()?),
                Tok::Enum => prog.enums.push(self.parse_enum()?),
                Tok::Fn | Tok::Extern => prog.fns.push(self.parse_fn()?),
                Tok::Macro => prog.macros.push(self.parse_macro()?),
                Tok::Trait => prog.traits.push(self.parse_trait()?),
                Tok::Impl => prog.impls.push(self.parse_impl()?),
                other => return self.err("E004", format!("expected item (fn, struct, enum, import), found {}", describe(other))),
            }
        }
        Ok(prog)
    }

    fn parse_type_params(&mut self) -> Result<Vec<TypeParam>, ParseError> {
        let mut out = Vec::new();
        if !self.eat(&Tok::LBracket) {
            return Ok(out);
        }
        while *self.peek() != Tok::RBracket {
            let (name, _) = self.expect_ident()?;
            let mut bounds = Vec::new();
            if self.eat(&Tok::Colon) {
                loop {
                    let (b, _) = self.expect_ident()?;
                    bounds.push(b);
                    if !self.eat(&Tok::Plus) { break; }
                }
            }
            out.push(TypeParam { name, bounds });
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RBracket, "']'")?;
        Ok(out)
    }

    fn parse_macro(&mut self) -> Result<MacroDecl, ParseError> {
        let sp = self.advance().span;
        let (name, _) = self.expect_ident()?;
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        while *self.peek() != Tok::RParen {
            let (p, _) = self.expect_ident()?;
            params.push(p);
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RParen, "')'")?;
        self.expect(Tok::LBrace, "'{'")?;
        let body = self.parse_expr()?;
        self.expect(Tok::RBrace, "'}'")?;
        Ok(MacroDecl { name, params, body, span: sp })
    }

    fn parse_trait(&mut self) -> Result<TraitDecl, ParseError> {
        let sp = self.advance().span;
        let (name, _) = self.expect_ident()?;
        self.expect(Tok::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while *self.peek() != Tok::RBrace {
            if self.eat(&Tok::Semi) { continue; }
            let msp = self.span();
            self.expect(Tok::Fn, "'fn'")?;
            let (mname, _) = self.expect_ident()?;
            let params = self.parse_param_list()?;
            let ret = if self.eat(&Tok::Arrow) { self.parse_ty()? } else { Ty::Unit };
            self.eat(&Tok::Semi);
            methods.push(TraitMethod { name: mname, params, ret, span: msp });
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(TraitDecl { name, methods, span: sp })
    }

    fn parse_impl(&mut self) -> Result<ImplDecl, ParseError> {
        let sp = self.advance().span;
        let (trait_name, _) = self.expect_ident()?;
        self.expect(Tok::For, "'for'")?;
        let for_ty = self.parse_ty()?;
        self.expect(Tok::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while *self.peek() != Tok::RBrace {
            if self.eat(&Tok::Semi) { continue; }
            methods.push(self.parse_fn()?);
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(ImplDecl { trait_name, for_ty, methods, span: sp })
    }

    /// Parse `(p: T, self, ...)`. `self` may omit its type; it is represented
    /// as `Self` and substituted by the enclosing impl's target type.
    fn parse_param_list(&mut self) -> Result<Vec<(String, Ty)>, ParseError> {
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        while *self.peek() != Tok::RParen {
            let (pname, psp) = self.expect_ident()?;
            let ty = if *self.peek() == Tok::Colon {
                self.advance();
                self.parse_ty()?
            } else if pname == "self" {
                Ty::Named { name: "Self".to_string(), args: Vec::new(), span: psp }
            } else {
                return self.err("E001", "expected ':' after parameter name");
            };
            params.push((pname, ty));
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RParen, "')'")?;
        Ok(params)
    }

    fn parse_struct(&mut self) -> Result<StructDecl, ParseError> {
        let sp = self.advance().span;
        let (name, _) = self.expect_ident()?;
        let tps = self.parse_type_params()?;
        let type_params = tps.into_iter().map(|t| t.name).collect();
        self.expect(Tok::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while *self.peek() != Tok::RBrace {
            let (fname, _) = self.expect_ident()?;
            self.expect(Tok::Colon, "':'")?;
            let ty = self.parse_ty()?;
            fields.push((fname, ty));
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(StructDecl { name, type_params, fields, span: sp })
    }

    fn parse_enum(&mut self) -> Result<EnumDecl, ParseError> {
        let sp = self.advance().span;
        let (name, _) = self.expect_ident()?;
        let tps = self.parse_type_params()?;
        let type_params = tps.into_iter().map(|t| t.name).collect();
        self.expect(Tok::LBrace, "'{'")?;
        let mut variants = Vec::new();
        while *self.peek() != Tok::RBrace {
            let (vname, _) = self.expect_ident()?;
            let fields = if self.eat(&Tok::LParen) {
                let mut tys = Vec::new();
                while *self.peek() != Tok::RParen {
                    tys.push(self.parse_ty()?);
                    if !self.eat(&Tok::Comma) { break; }
                }
                self.expect(Tok::RParen, "')'")?;
                VariantFields::Tuple(tys)
            } else if self.eat(&Tok::LBrace) {
                let mut fs = Vec::new();
                while *self.peek() != Tok::RBrace {
                    let (fname, _) = self.expect_ident()?;
                    self.expect(Tok::Colon, "':'")?;
                    let ty = self.parse_ty()?;
                    fs.push((fname, ty));
                    if !self.eat(&Tok::Comma) { break; }
                }
                self.expect(Tok::RBrace, "'}'")?;
                VariantFields::Named(fs)
            } else {
                VariantFields::Unit
            };
            variants.push(VariantDecl { name: vname, fields });
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(EnumDecl { name, type_params, variants, span: sp })
    }

    fn parse_fn(&mut self) -> Result<FnDecl, ParseError> {
        let sp = self.span();
        let export = if self.eat(&Tok::Extern) { true } else { false };
        self.expect(Tok::Fn, "'fn'")?;
        let (name, nsp) = self.expect_ident()?;
        let type_params = self.parse_type_params()?;
        let params = self.parse_param_list()?;
        let ret = if self.eat(&Tok::Arrow) { self.parse_ty()? } else { Ty::Unit };
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        loop {
            if self.eat(&Tok::Requires) {
                self.expect(Tok::LBrace, "'{'")?;
                let e = self.parse_expr()?;
                self.expect(Tok::RBrace, "'}'")?;
                requires.push(e);
            } else if self.eat(&Tok::Ensures) {
                self.expect(Tok::LBrace, "'{'")?;
                let e = self.parse_expr()?;
                self.expect(Tok::RBrace, "'}'")?;
                ensures.push(e);
            } else {
                break;
            }
        }
        let body = if export && *self.peek() == Tok::Semi {
            self.advance();
            None
        } else {
            Some(self.parse_block()?)
        };
        let _ = nsp;
        Ok(FnDecl { name, type_params, params, ret, requires, ensures, body, span: sp, export })
    }

    fn parse_ty(&mut self) -> Result<Ty, ParseError> {
        self.enter_depth()?;
        let r = self.parse_ty_inner();
        self.depth -= 1;
        r
    }

    fn parse_ty_inner(&mut self) -> Result<Ty, ParseError> {
        let t = match self.peek().clone() {
            Tok::LBracket => {
                self.advance();
                let inner = self.parse_ty()?;
                if self.eat(&Tok::Semi) {
                    let n = match self.advance().tok {
                        Tok::Int(n) if n >= 0 => n as usize,
                        other => return self.err("E005", format!("expected array length, found {}", describe(&other))),
                    };
                    self.expect(Tok::RBracket, "']'")?;
                    Ty::Fixed(Box::new(inner), n)
                } else {
                    self.expect(Tok::RBracket, "']'")?;
                    Ty::Array(Box::new(inner))
                }
            }
            Tok::LParen => {
                self.advance();
                self.expect(Tok::RParen, "')'")?;
                Ty::Unit
            }
            Tok::Fn => {
                self.advance();
                self.expect(Tok::LParen, "'('")?;
                let mut params = Vec::new();
                while *self.peek() != Tok::RParen {
                    params.push(self.parse_ty()?);
                    if !self.eat(&Tok::Comma) { break; }
                }
                self.expect(Tok::RParen, "')'")?;
                let ret = if self.eat(&Tok::Arrow) {
                    self.parse_ty()?
                } else {
                    Ty::Unit
                };
                Ty::Fn(params, Box::new(ret))
            }
            Tok::Ident(name) => {
                let tsp = self.span();
                self.advance();
                match name.as_str() {
                    "int" | "i64" => Ty::Int,
                    "i32" => Ty::I32,
                    "u64" => Ty::U64,
                    "u32" => Ty::U32,
                    "u8" => Ty::U8,
                    "float" | "f64" => Ty::Float,
                    "f32" => Ty::F32,
                    "bool" => Ty::Bool,
                    "str" | "string" => Ty::Str,
                    _ => self.parse_named_ty(name, tsp)?,
                }
            }
            other => return self.err("E006", format!("expected type, found {}", describe(&other))),
        };
        Ok(t)
    }

    /// `Name` or `Name[T, ...]`. Kept out of `parse_ty_inner` so the recursive
    /// type-parsing frame stays small (nesting depth is bounded by stack size).
    #[inline(never)]
    fn parse_named_ty(&mut self, name: String, tsp: Span) -> Result<Ty, ParseError> {
        let mut args = Vec::new();
        if *self.peek() == Tok::LBracket {
            self.advance();
            args.push(self.parse_ty()?);
            while self.eat(&Tok::Comma) {
                if *self.peek() == Tok::RBracket { break; }
                args.push(self.parse_ty()?);
            }
            self.expect(Tok::RBracket, "']'")?;
        }
        Ok(Ty::Named { name, args, span: tsp })
    }

    fn parse_block(&mut self) -> Result<Block, ParseError> {
        self.enter_depth()?;
        let r = (|| {
            self.expect(Tok::LBrace, "'{'")?;
            let mut stmts = Vec::new();
            while *self.peek() != Tok::RBrace {
                if *self.peek() == Tok::Eof {
                    return self.err("E007", "unexpected end of file: unclosed block");
                }
                if self.eat(&Tok::Semi) { continue; }
                stmts.push(self.parse_stmt()?);
            }
            self.expect(Tok::RBrace, "'}'")?;
            Ok(stmts)
        })();
        self.depth -= 1;
        r
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        let sp = self.span();
        match self.peek().clone() {
            Tok::Let | Tok::Var => {
                let mutable = self.advance().tok == Tok::Var;
                let (name, nsp) = self.expect_ident()?;
                let ty = if self.eat(&Tok::Colon) { Some(self.parse_ty()?) } else { None };
                self.expect(Tok::Eq, "'='")?;
                let init = self.parse_expr()?;
                self.eat(&Tok::Semi);
                Ok(Stmt::Let { name, ty, mutable, init, span: nsp })
            }
            Tok::Return => {
                self.advance();
                let value = if matches!(self.peek(), Tok::Semi | Tok::RBrace) { None } else { Some(self.parse_expr()?) };
                self.eat(&Tok::Semi);
                Ok(Stmt::Return { value, span: sp })
            }
            Tok::Break => { self.advance(); self.eat(&Tok::Semi); Ok(Stmt::Break { span: sp }) }
            Tok::Continue => { self.advance(); self.eat(&Tok::Semi); Ok(Stmt::Continue { span: sp }) }
            Tok::While => {
                self.advance();
                let cond = self.parse_cond_expr()?;
                let body = self.parse_block()?;
                Ok(Stmt::While { cond, body, span: sp })
            }
            Tok::Loop => {
                self.advance();
                let body = self.parse_block()?;
                Ok(Stmt::Loop { body, span: sp })
            }
            Tok::For => self.parse_for(),
            Tok::If => {
                let (cond, then, else_) = self.parse_if_parts()?;
                Ok(Stmt::If { cond, then, else_, span: sp })
            }
            Tok::LBrace => {
                let body = self.parse_block()?;
                Ok(Stmt::Block { body, span: sp })
            }
            _ => {
                let e = self.parse_expr()?;
                let espan = e.span;
                let op = match self.peek() {
                    Tok::Eq => Some(None),
                    Tok::PlusEq => Some(Some(BinOp::Add)),
                    Tok::MinusEq => Some(Some(BinOp::Sub)),
                    Tok::StarEq => Some(Some(BinOp::Mul)),
                    Tok::SlashEq => Some(Some(BinOp::Div)),
                    _ => None,
                };
                if let Some(op) = op {
                    let op_span = self.span();
                    self.advance();
                    let value = self.parse_expr()?;
                    self.eat(&Tok::Semi);
                    Ok(Stmt::Assign { target: e, op, value, span: espan, op_span })
                } else {
                    let semi = self.eat(&Tok::Semi);
                    Ok(Stmt::Expr { expr: e, semi })
                }
            }
        }
    }

    fn parse_cond_expr(&mut self) -> Result<Expr, ParseError> {
        let saved = self.no_struct;
        self.no_struct = true;
        let e = self.parse_expr();
        self.no_struct = saved;
        e
    }

    fn parse_if_parts(&mut self) -> Result<(Expr, Block, Option<Block>), ParseError> {
        self.enter_depth()?;
        let r = (|| {
            self.expect(Tok::If, "'if'")?;
            let cond = self.parse_cond_expr()?;
            let then = self.parse_block()?;
            let else_ = if self.eat(&Tok::Else) {
                if *self.peek() == Tok::If {
                    let sp = self.span();
                    let (c2, t2, e2) = self.parse_if_parts()?;
                    Some(vec![Stmt::If { cond: c2, then: t2, else_: e2, span: sp }])
                } else {
                    Some(self.parse_block()?)
                }
            } else {
                None
            };
            Ok((cond, then, else_))
        })();
        self.depth -= 1;
        r
    }

    fn parse_for(&mut self) -> Result<Stmt, ParseError> {
        let sp = self.span();
        self.expect(Tok::For, "'for'")?;
        let (name, _) = self.expect_ident()?;
        self.expect(Tok::In, "'in'")?;
        let saved = self.no_struct;
        self.no_struct = true;
        let first_res = self.parse_expr();
        self.no_struct = saved;
        let first = first_res?;
        let (is_range, inclusive) = if self.eat(&Tok::DotDotEq) {
            (true, true)
        } else if self.eat(&Tok::DotDot) {
            (true, false)
        } else {
            (false, false)
        };
        if is_range {
            let to = self.parse_cond_expr()?;
            let body = self.parse_block()?;
            Ok(Stmt::For { name, from: first, to: Some(to), inclusive, iter: None, body, span: sp })
        } else {
            let body = self.parse_block()?;
            let dummy = self.dummy_ident(sp);
            Ok(Stmt::For { name, from: dummy, to: None, inclusive: false, iter: Some(first), body, span: sp })
        }
    }

    fn dummy_ident(&self, span: Span) -> Expr {
        Expr { kind: ExprKind::Ident(String::new()), span }
    }

    pub fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_expr_bp(0)
    }

    fn bin(&mut self, op: BinOp, l: Expr, r: Expr, op_span: Span) -> Expr {
        let span = Span { start: l.span.start, end: r.span.end, line: l.span.line, col: l.span.col };
        Expr { kind: ExprKind::Binary(op, Box::new(l), Box::new(r), op_span), span }
    }

    fn infix_bp(tok: &Tok) -> Option<(BinOp, u8, u8, bool)> {
        match tok {
            Tok::OrOr => Some((BinOp::Or, 1, 2, false)),
            Tok::AndAnd => Some((BinOp::And, 3, 4, false)),
            Tok::EqEq => Some((BinOp::Eq, 5, 6, true)),
            Tok::NotEq => Some((BinOp::NotEq, 5, 6, true)),
            Tok::Lt => Some((BinOp::Lt, 5, 6, true)),
            Tok::Le => Some((BinOp::Le, 5, 6, true)),
            Tok::Gt => Some((BinOp::Gt, 5, 6, true)),
            Tok::Ge => Some((BinOp::Ge, 5, 6, true)),
            Tok::Plus => Some((BinOp::Add, 7, 8, false)),
            Tok::Minus => Some((BinOp::Sub, 7, 8, false)),
            Tok::Star => Some((BinOp::Mul, 9, 10, false)),
            Tok::Slash => Some((BinOp::Div, 9, 10, false)),
            Tok::Percent => Some((BinOp::Rem, 9, 10, false)),
            _ => None,
        }
    }

    /// Pratt / precedence-climbing expression parser with explicit nesting and
    /// iterative chain-depth bounds so neither recursion nor deep left-leaning
    /// AST chains can overflow the stack in parsing, AST serialization, or codegen.
    fn parse_expr_bp(&mut self, min_bp: u8) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let r = self.parse_expr_bp_inner(min_bp);
        self.depth -= 1;
        r
    }

    fn parse_expr_bp_inner(&mut self, min_bp: u8) -> Result<Expr, ParseError> {
        let mut l = self.parse_unary()?;
        let mut chain_depth = 0usize;
        let mut seen_cmp = false;
        let mut max_l_bp = u8::MAX;
        while let Some((op, l_bp, r_bp, is_cmp)) = Self::infix_bp(self.peek()) {
            if l_bp < min_bp || l_bp > max_l_bp || (is_cmp && seen_cmp) {
                break;
            }
            let op_span = self.span();
            chain_depth += 1;
            self.check_chain_depth(chain_depth, op_span)?;
            self.advance();
            let r = self.parse_expr_bp(r_bp)?;
            l = self.bin(op, l, r, op_span);
            max_l_bp = l_bp;
            if is_cmp {
                seen_cmp = true;
            }
        }
        Ok(l)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        let sp = self.span();
        if self.eat(&Tok::Minus) {
            // The magnitude of i64::MIN does not fit in i64: the sign completes it.
            if let Tok::BigInt(v) = *self.peek() {
                if v == 1u64 << 63 {
                    self.advance();
                    let e = Expr { kind: ExprKind::Int(i64::MIN), span: sp };
                    return self.parse_cast_suffix(e);
                }
            }
            self.enter_depth()?;
            let e = self.parse_unary();
            self.depth -= 1;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Neg, Box::new(e?)), span: sp });
        }
        if self.eat(&Tok::Bang) {
            self.enter_depth()?;
            let e = self.parse_unary();
            self.depth -= 1;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Not, Box::new(e?)), span: sp });
        }
        self.parse_cast()
    }
    fn parse_cast(&mut self) -> Result<Expr, ParseError> {
        let e = self.parse_postfix()?;
        self.parse_cast_suffix(e)
    }

    /// Postfix and cast operators applied to an already-parsed primary.
    fn parse_cast_suffix(&mut self, mut e: Expr) -> Result<Expr, ParseError> {
        e = self.parse_postfix_suffix(e)?;
        let mut chain_depth = 0usize;
        while *self.peek() == Tok::As {
            let op_span = self.span();
            chain_depth += 1;
            self.check_chain_depth(chain_depth, op_span)?;
            self.advance();
            let ty = self.parse_ty()?;
            let span = e.span;
            e = Expr { kind: ExprKind::Cast(Box::new(e), ty, op_span), span };
        }
        Ok(e)
    }
    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let e = self.parse_primary()?;
        self.parse_postfix_suffix(e)
    }

    fn parse_postfix_suffix(&mut self, mut e: Expr) -> Result<Expr, ParseError> {
        let mut chain_depth = 0usize;
        loop {
            if self.eat(&Tok::Dot) {
                let (name, nsp) = self.expect_ident()?;
                chain_depth += 1;
                self.check_chain_depth(chain_depth, nsp)?;
                if self.eat(&Tok::LParen) {
                    let args = self.parse_args_after_lparen()?;
                    let span = Span { start: e.span.start, end: nsp.end, line: e.span.line, col: e.span.col };
                    e = Expr { kind: ExprKind::MethodCall { recv: Box::new(e), name, args, name_span: nsp }, span };
                } else {
                    let span = Span { start: e.span.start, end: nsp.end, line: e.span.line, col: e.span.col };
                    e = Expr { kind: ExprKind::Field { base: Box::new(e), name }, span };
                }
            } else if *self.peek() == Tok::LBracket {
                let bsp = self.span();
                self.advance();
                chain_depth += 1;
                self.check_chain_depth(chain_depth, bsp)?;
                let idx = self.parse_expr()?;
                self.expect(Tok::RBracket, "']'")?;
                let span = e.span;
                e = Expr { kind: ExprKind::Index { base: Box::new(e), index: Box::new(idx) }, span };
            } else if *self.peek() == Tok::Question {
                let q_span = self.span();
                chain_depth += 1;
                self.check_chain_depth(chain_depth, q_span)?;
                self.advance();
                let span = Span { start: e.span.start, end: q_span.end, line: e.span.line, col: e.span.col };
                e = Expr { kind: ExprKind::Try { expr: Box::new(e), q_span }, span };
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn parse_args_after_lparen(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut args = Vec::new();
        while *self.peek() != Tok::RParen {
            args.push(self.parse_expr()?);
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RParen, "')'")?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let sp = self.span();
        match self.peek().clone() {
            Tok::Int(v) => { self.advance(); Ok(Expr { kind: ExprKind::Int(v), span: sp }) }
            Tok::Float(v) => { self.advance(); Ok(Expr { kind: ExprKind::Float(v), span: sp }) }
            Tok::Str(s) => { self.advance(); Ok(Expr { kind: ExprKind::Str(s), span: sp }) }
            Tok::BigInt(_) => self.err("E011", "integer literal out of range for i64"),
            Tok::True => { self.advance(); Ok(Expr { kind: ExprKind::Bool(true), span: sp }) }
            Tok::False => { self.advance(); Ok(Expr { kind: ExprKind::Bool(false), span: sp }) }
            Tok::LParen => self.parse_paren_or_unit(sp),
            Tok::LBracket => self.parse_array_lit(sp),
            Tok::LBrace => {
                let body = self.parse_block()?;
                Ok(Expr { kind: ExprKind::Block(body), span: sp })
            }
            Tok::If => self.parse_if_expr(sp),
            Tok::Match => self.parse_match(),
            Tok::Ident(name) => self.parse_ident_expr(name, sp),
            Tok::Pipe => self.parse_lambda(sp, false),
            Tok::OrOr => self.parse_lambda(sp, true),
            other => self.err("E008", format!("expected expression, found {}", describe(&other))),
        }
    }

    /// `()` or a parenthesized expression. Out of line to keep the recursive
    /// `parse_primary` frame small (the debug-build stack margin at
    /// MAX_NESTING_DEPTH is thin; see `parser_deep_nesting_never_overflows`).
    #[inline(never)]
    fn parse_paren_or_unit(&mut self, sp: Span) -> Result<Expr, ParseError> {
        self.advance();
        if *self.peek() == Tok::RParen {
            let end = self.advance().span.end;
            return Ok(Expr { kind: ExprKind::Unit, span: Span { end, ..sp } });
        }
        let saved = self.no_struct;
        self.no_struct = false;
        let e = self.parse_expr();
        self.no_struct = saved;
        let e = e?;
        self.expect(Tok::RParen, "')'")?;
        Ok(e)
    }

    fn parse_array_lit(&mut self, sp: Span) -> Result<Expr, ParseError> {
        self.advance();
        let saved_ns = self.no_struct;
        self.no_struct = false;
        let res = (|| {
            if self.eat(&Tok::RBracket) {
                return Ok(Expr { kind: ExprKind::ArrayLit(Vec::new()), span: sp });
            }
            let first = self.parse_expr()?;
            if self.eat(&Tok::Semi) {
                let count = self.parse_expr()?;
                self.expect(Tok::RBracket, "']'")?;
                Ok(Expr { kind: ExprKind::ArrayRepeat { value: Box::new(first), count: Box::new(count) }, span: sp })
            } else {
                let mut items = vec![first];
                while self.eat(&Tok::Comma) {
                    if *self.peek() == Tok::RBracket { break; }
                    items.push(self.parse_expr()?);
                }
                self.expect(Tok::RBracket, "']'")?;
                Ok(Expr { kind: ExprKind::ArrayLit(items), span: sp })
            }
        })();
        self.no_struct = saved_ns;
        res
    }

    fn parse_if_expr(&mut self, sp: Span) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let r = (|| {
            self.advance();
            let cond = self.parse_cond_expr()?;
            let then = self.parse_block()?;
            let else_ = if self.eat(&Tok::Else) {
                if *self.peek() == Tok::If {
                    Some(Box::new(self.parse_primary()?))
                } else if *self.peek() == Tok::LBrace {
                    let b = self.parse_block()?;
                    Some(Box::new(Expr { kind: ExprKind::Block(b), span: self.span() }))
                } else {
                    Some(Box::new(self.parse_expr()?))
                }
            } else {
                None
            };
            Ok(Expr { kind: ExprKind::If { cond: Box::new(cond), then, else_ }, span: sp })
        })();
        self.depth -= 1;
        r
    }

    #[inline(never)]
    fn reject_generic_expr_ty(&self, name: &str, sp: Span) -> Result<Expr, ParseError> {
        Err(ParseError {
            code: "E008",
            msg: format!(
                "type arguments on '{}' are not allowed in expression position; use a type annotation (e.g. `let x: Option[T] = None`) or `as`",
                name
            ),
            span: sp,
        })
    }

    /// `|params| body` or `|| body`, with an optional `-> T` return type
    /// and either a block or a single expression as body.
    fn parse_lambda(&mut self, sp: Span, empty_pipe: bool) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let r = (|| {
            let mut params: Vec<(String, Option<Ty>)> = Vec::new();
            if empty_pipe {
                self.advance();
            } else {
                self.advance();
                while *self.peek() != Tok::Pipe {
                    let (pname, _) = self.expect_ident()?;
                    let pty = if self.eat(&Tok::Colon) { Some(self.parse_ty()?) } else { None };
                    params.push((pname, pty));
                    if !self.eat(&Tok::Comma) { break; }
                }
                self.expect(Tok::Pipe, "'|'")?;
            }
            let ret = if self.eat(&Tok::Arrow) { Some(self.parse_ty()?) } else { None };
            let body = if *self.peek() == Tok::LBrace {
                self.parse_block()?
            } else {
                let e = self.parse_expr()?;
                vec![Stmt::Expr { expr: e, semi: false }]
            };
            Ok(Expr { kind: ExprKind::Lambda { params, ret, body }, span: sp })
        })();
        self.depth -= 1;
        r
    }

    fn parse_ident_expr(&mut self, name: String, sp: Span) -> Result<Expr, ParseError> {
        self.advance();
        // Macro invocation: `name!(args)`.
        if *self.peek() == Tok::Bang && *self.peek_at(1) == Tok::LParen {
            self.advance();
            self.advance();
            let args = self.parse_args_after_lparen()?;
            return Ok(Expr { kind: ExprKind::MacroCall { name, args }, span: sp });
        }
        if (name == "Option" || name == "Result") && *self.peek() == Tok::LBracket {
            return self.reject_generic_expr_ty(&name, sp);
        }
        // Generic expression: `f[T](args)`, `Box[T] { .. }`, `Maybe[T].None`.
        // Speculatively parse the bracketed type list and restore on mismatch
        // so ordinary indexing (`arr[i]`) keeps working.
        if *self.peek() == Tok::LBracket {
            if let Some(g) = self.try_parse_generic_expr(&name, sp)? {
                return Ok(g);
            }
        }
        if *self.peek() == Tok::LParen {
            self.advance();
            let args = self.parse_args_after_lparen()?;
            return Ok(Expr { kind: ExprKind::Call { callee: name, module: None, args }, span: sp });
        }
        if *self.peek() == Tok::LBrace && !self.no_struct {
            // struct literal / enum variant with named fields
            self.advance();
            let fields = self.parse_struct_lit_fields()?;
            return Ok(Expr { kind: ExprKind::StructLit { name, fields }, span: sp });
        }
        // Enum.Variant or Enum.Variant(args) or Enum.Variant { .. }
        let looks_like_enum = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
        if looks_like_enum && *self.peek() == Tok::Dot && matches!(self.peek_at(1), Tok::Ident(_)) && *self.peek_at(2) == Tok::LBrace && !self.no_struct {
            self.advance();
            let (vname, _) = self.expect_ident()?;
            self.advance();
            let fields = self.parse_struct_lit_fields()?;
            return Ok(Expr { kind: ExprKind::StructLit { name: format!("{}.{}", name, vname), fields }, span: sp });
        }
        if looks_like_enum && *self.peek() == Tok::Dot && matches!(self.peek_at(1), Tok::Ident(_)) {
            if *self.peek_at(2) == Tok::LParen {
                self.advance();
                let (vname, _) = self.expect_ident()?;
                self.advance();
                let args = self.parse_args_after_lparen()?;
                return Ok(Expr { kind: ExprKind::Call { callee: format!("{}.{}", name, vname), module: None, args }, span: sp });
            }
        }
        Ok(Expr { kind: ExprKind::Ident(name), span: sp })
    }

    /// Try to parse a generic expression starting at `[`. Returns `None`
    /// (with parser state restored) when the bracketed tokens do not form a
    /// valid generic expression, leaving the `[` for indexing.
    fn try_parse_generic_expr(&mut self, name: &str, sp: Span) -> Result<Option<Expr>, ParseError> {
        let saved_pos = self.pos;
        let saved_depth = self.depth;
        let saved_ns = self.no_struct;
        self.advance(); // consume '['
        let mut type_args = Vec::new();
        let mut ok = true;
        while *self.peek() != Tok::RBracket {
            self.no_struct = false;
            match self.parse_ty() {
                Ok(t) => type_args.push(t),
                Err(_) => { ok = false; break; }
            }
            if !self.eat(&Tok::Comma) { break; }
        }
        if ok && self.eat(&Tok::RBracket) {
            let looks_type = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
            if *self.peek() == Tok::LParen {
                self.advance();
                let args = self.parse_args_after_lparen()?;
                let span = Span { start: sp.start, end: self.prev_end(), ..sp };
                return Ok(Some(Expr {
                    kind: ExprKind::GenericCall { callee: name.to_string(), type_args, args },
                    span,
                }));
            }
            if *self.peek() == Tok::LBrace && !self.no_struct && looks_type {
                self.advance();
                let fields = self.parse_struct_lit_fields()?;
                return Ok(Some(Expr {
                    kind: ExprKind::GenericStructLit { name: name.to_string(), type_args, fields },
                    span: sp,
                }));
            }
            if looks_type && *self.peek() == Tok::Dot && matches!(self.peek_at(1), Tok::Ident(_)) {
                self.advance();
                let (vname, vsp) = self.expect_ident()?;
                let span = Span { start: sp.start, end: vsp.end, ..sp };
                if *self.peek() == Tok::LParen {
                    self.advance();
                    let args = self.parse_args_after_lparen()?;
                    return Ok(Some(Expr {
                        kind: ExprKind::GenericCall {
                            callee: format!("{}.{}", name, vname),
                            type_args,
                            args,
                        },
                        span,
                    }));
                }
                return Ok(Some(Expr {
                    kind: ExprKind::GenericValue {
                        name: name.to_string(),
                        type_args,
                        member: Some(vname),
                    },
                    span,
                }));
            }
        }
        self.pos = saved_pos;
        self.depth = saved_depth;
        self.no_struct = saved_ns;
        Ok(None)
    }

    fn prev_end(&self) -> usize {
        if self.pos == 0 { 0 } else { self.toks[self.pos - 1].span.end }
    }

    fn parse_struct_lit_fields(&mut self) -> Result<Vec<(String, Expr)>, ParseError> {
        let mut fields = Vec::new();
        while *self.peek() != Tok::RBrace {
            // allow Enum.Variant { } style: name may be "Variant" only here
            let (fname, _) = self.expect_ident()?;
            let value = if self.eat(&Tok::Colon) {
                self.parse_expr()?
            } else {
                let sp = self.span();
                Expr { kind: ExprKind::Ident(fname.clone()), span: sp }
            };
            fields.push((fname, value));
            if !self.eat(&Tok::Comma) { break; }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(fields)
    }

    fn parse_match(&mut self) -> Result<Expr, ParseError> {
        let sp = self.advance().span;
        let scrutinee = self.parse_cond_expr()?;
        self.expect(Tok::LBrace, "'{'")?;
        let mut arms = Vec::new();
        while *self.peek() != Tok::RBrace {
            let asp = self.span();
            let pat = self.parse_pat()?;
            let guard = if self.eat(&Tok::If) { Some(self.parse_expr()?) } else { None };
            self.expect(Tok::FatArrow, "'=>'")?;
            let body = self.parse_expr()?;
            self.eat(&Tok::Comma);
            arms.push(Arm { pat, guard, body, span: asp });
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(Expr { kind: ExprKind::Match { scrutinee: Box::new(scrutinee), arms }, span: sp })
    }

    fn parse_pat(&mut self) -> Result<Pat, ParseError> {
        self.enter_depth()?;
        let r = self.parse_pat_inner();
        self.depth -= 1;
        r
    }

    fn parse_pat_inner(&mut self) -> Result<Pat, ParseError> {
        let sp = self.span();
        match self.peek().clone() {
            Tok::Int(v) => { self.advance(); Ok(Pat::Int(v)) }
            Tok::Minus => {
                self.advance();
                match self.peek().clone() {
                    Tok::Int(v) => { self.advance(); Ok(Pat::Int(-v)) }
                    Tok::BigInt(v) if v == 1u64 << 63 => { self.advance(); Ok(Pat::Int(i64::MIN)) }
                    other => self.err("E009", format!("expected number after '-', found {}", describe(&other))),
                }
            }
            Tok::Str(s) => { self.advance(); Ok(Pat::Str(s)) }
            Tok::True => { self.advance(); Ok(Pat::Bool(true)) }
            Tok::False => { self.advance(); Ok(Pat::Bool(false)) }
            Tok::LParen => {
                self.advance();
                self.expect(Tok::RParen, "')'")?;
                Ok(Pat::Unit)
            }
            Tok::Ident(mut name) => {
                self.advance();
                if name == "_" { return Ok(Pat::Wildcard); }
                // Enum.Variant pattern: the qualifier is kept in the AST.
                let mut qualifier = None;
                if *self.peek() == Tok::Dot && matches!(self.peek_at(1), Tok::Ident(_)) {
                    self.advance();
                    let (vname, _) = self.expect_ident()?;
                    qualifier = Some(std::mem::replace(&mut name, vname));
                }
                if *self.peek() == Tok::LParen {
                    self.advance();
                    let mut ps = Vec::new();
                    while *self.peek() != Tok::RParen {
                        ps.push(self.parse_pat()?);
                        if !self.eat(&Tok::Comma) { break; }
                    }
                    self.expect(Tok::RParen, "')'")?;
                    Ok(Pat::Variant { qualifier, name, fields: PatFields::Tuple(ps) })
                } else if *self.peek() == Tok::LBrace {
                    self.advance();
                    let mut fs = Vec::new();
                    while *self.peek() != Tok::RBrace {
                        if self.eat(&Tok::DotDot) { break; }
                        let (fname, _) = self.expect_ident()?;
                        let p = if self.eat(&Tok::Colon) {
                            self.parse_pat()?
                        } else {
                            Pat::Ident(fname.clone())
                        };
                        fs.push((fname, p));
                        if !self.eat(&Tok::Comma) { break; }
                    }
                    self.expect(Tok::RBrace, "'}'")?;
                    Ok(Pat::Variant { qualifier, name, fields: PatFields::Named(fs) })
                } else if qualifier.is_some() || name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
                    Ok(Pat::Variant { qualifier, name, fields: PatFields::None })
                } else {
                    let _ = sp;
                    Ok(Pat::Ident(name))
                }
            }
            other => self.err("E010", format!("expected pattern, found {}", describe(&other))),
        }
    }
}

pub fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => format!("identifier '{}'", s),
        Tok::Int(v) => format!("integer {}", v),
        Tok::BigInt(_) => "out-of-range integer".into(),
        Tok::Float(v) => format!("float {}", v),
        Tok::Str(_) => "string literal".into(),
        Tok::Eof => "end of file".into(),
        other => format!("'{}'", tok_str(other)),
    }
}

fn tok_str(t: &Tok) -> &'static str {
    match t {
        Tok::Fn => "fn", Tok::Let => "let", Tok::Var => "var", Tok::If => "if",
        Tok::Else => "else", Tok::While => "while", Tok::For => "for", Tok::In => "in",
        Tok::Loop => "loop", Tok::Break => "break", Tok::Continue => "continue",
        Tok::Return => "return", Tok::Struct => "struct", Tok::Enum => "enum",
        Tok::Match => "match", Tok::Import => "import", Tok::As => "as",
        Tok::Requires => "requires", Tok::Ensures => "ensures",
        Tok::True => "true", Tok::False => "false", Tok::Extern => "extern",
        Tok::Macro => "macro", Tok::Trait => "trait", Tok::Impl => "impl",
        Tok::LParen => "(", Tok::RParen => ")", Tok::LBrace => "{", Tok::RBrace => "}",
        Tok::LBracket => "[", Tok::RBracket => "]", Tok::Comma => ",", Tok::Colon => ":",
        Tok::Semi => ";", Tok::Dot => ".", Tok::DotDot => "..", Tok::DotDotEq => "..=",
        Tok::Arrow => "->", Tok::FatArrow => "=>", Tok::Plus => "+", Tok::Minus => "-",
        Tok::Star => "*", Tok::Slash => "/", Tok::Percent => "%", Tok::EqEq => "==",
        Tok::NotEq => "!=", Tok::Lt => "<", Tok::Le => "<=", Tok::Gt => ">", Tok::Ge => ">=",
        Tok::AndAnd => "&&", Tok::OrOr => "||", Tok::Bang => "!", Tok::Eq => "=",
        Tok::PlusEq => "+=", Tok::MinusEq => "-=", Tok::StarEq => "*=", Tok::SlashEq => "/=",
        Tok::Amp => "&", Tok::Pipe => "|", Tok::Question => "?", Tok::Eof => "eof",
        _ => "?",
    }
}
