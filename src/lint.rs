//! Opt-in static lints for `quill verify` and the LSP.
//!
//! Deliberately conservative: a lint must never fire on correct code that the
//! typechecker accepts. Warnings are advisory and do not change `quill check`.

use crate::ast::{Block, Expr, ExprKind, FnDecl, Program, Stmt};
use crate::lexer::Span;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Lint {
    pub code: &'static str,
    pub msg: String,
    pub span: Span,
    pub file: String,
}

fn esc(s: &str) -> String {
    let mut o = String::new();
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
    o
}

impl Lint {
    pub fn hint(&self) -> Option<&'static str> {
        if self.code == "W001" || self.code == "W003" {
            Some("prefix the name with _ when intentional")
        } else {
            None
        }
    }

    pub fn to_json(&self) -> String {
        let mut s = format!(
            "{{\"code\":\"{}\",\"severity\":\"warning\",\"file\":\"{}\",\"line\":{},\"col\":{},\"message\":\"{}\"",
            self.code,
            esc(&self.file),
            self.span.line,
            self.span.col,
            esc(&self.msg)
        );
        if let Some(h) = self.hint() {
            s.push_str(&format!(",\"hint\":\"{}\"", esc(h)));
        }
        s.push('}');
        s
    }

    pub fn to_human(&self) -> String {
        let mut s = format!(
            "warning {}: {}\n  --> {}:{}:{}\n",
            self.code, self.msg, self.file, self.span.line, self.span.col
        );
        if let Some(h) = self.hint() {
            s.push_str(&format!("  = hint: {}\n", h));
        }
        s
    }

    /// LSP diagnostic (severity 2 = warning), 0-based line/column.
    pub fn to_lsp_json(&self, text: &str) -> String {
        let l = self.span.line.saturating_sub(1);
        let line = text.split('\n').nth(l as usize).unwrap_or("");
        let col = |c1: u32| -> u32 {
            line.chars()
                .take(c1.saturating_sub(1) as usize)
                .map(|c| c.len_utf16() as u32)
                .sum()
        };
        let c = col(self.span.col);
        let e = col(self.span.col.saturating_add(1));
        format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":2,\"code\":\"{}\",\"source\":\"quill\",\"message\":\"{}\"}}",
            l, c, l, e, self.code, esc(&self.msg)
        )
    }
}

fn is_underscore(name: &str) -> bool {
    name.starts_with('_')
}

struct Uses {
    names: HashSet<String>,
}

impl Uses {
    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Ident(n) => {
                self.names.insert(n.clone());
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit => {}
            ExprKind::Unary(_, x) => self.expr(x),
            ExprKind::Binary(_, a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Cast(x, _, _) => self.expr(x),
            ExprKind::Call { args, .. } => {
                for a in args {
                    self.expr(a);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(recv);
                for a in args {
                    self.expr(a);
                }
            }
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Try { expr, .. } => self.expr(expr),
            ExprKind::Field { base, .. } => self.expr(base),
            ExprKind::StructLit { fields, .. } => {
                for (_, x) in fields {
                    self.expr(x);
                }
            }
            ExprKind::ArrayLit(xs) => {
                for x in xs {
                    self.expr(x);
                }
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.expr(value);
                self.expr(count);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::If { cond, then, else_ } => {
                self.expr(cond);
                self.block(then);
                if let Some(e) = else_ {
                    self.expr(e);
                }
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            ExprKind::Return(x) => {
                if let Some(x) = x {
                    self.expr(x);
                }
            }
            ExprKind::GenericCall { args, .. } | ExprKind::MacroCall { args, .. } => {
                for a in args {
                    self.expr(a);
                }
            }
            ExprKind::GenericStructLit { fields, .. } => {
                for (_, x) in fields {
                    self.expr(x);
                }
            }
            ExprKind::Lambda { body, .. } => self.block(body),
            ExprKind::GenericValue { .. } | ExprKind::ThreadSpawn(_) => {}
        }
    }

    fn block(&mut self, b: &Block) {
        for s in b {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { init, .. } => self.expr(init),
            Stmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Expr { expr, .. } => self.expr(expr),
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { from, to, iter, body, .. } => {
                self.expr(from);
                if let Some(t) = to {
                    self.expr(t);
                }
                if let Some(i) = iter {
                    self.expr(i);
                }
                self.block(body);
            }
            Stmt::Loop { body, .. } => self.block(body),
            Stmt::If { cond, then, else_, .. } => {
                self.expr(cond);
                self.block(then);
                if let Some(e) = else_ {
                    self.block(e);
                }
            }
            Stmt::Block { body, .. } => self.block(body),
        }
    }
}

fn stmt_terminates(s: &Stmt) -> bool {
    match s {
        Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => true,
        Stmt::Expr { expr, .. } => matches!(expr.kind, ExprKind::Return(_)),
        _ => false,
    }
}

fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::While { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Loop { span, .. }
        | Stmt::If { span, .. }
        | Stmt::Block { span, .. } => *span,
        Stmt::Expr { expr, .. } => expr.span,
    }
}

struct Linter<'a> {
    file: &'a str,
    out: Vec<Lint>,
}

impl Linter<'_> {
    fn warn(&mut self, code: &'static str, msg: String, span: Span) {
        self.out.push(Lint { code, msg, span, file: self.file.to_string() });
    }

    fn walk_block(&mut self, b: &Block, uses: &Uses) {
        let mut dead = false;
        for s in b {
            if dead {
                self.warn("W002", "unreachable statement".to_string(), stmt_span(s));
                dead = false; // report the first statement of each dead run only
                continue;
            }
            if let Stmt::Let { name, span, .. } = s {
                if !is_underscore(name) && !uses.names.contains(name) {
                    self.warn("W001", format!("unused local variable '{}'", name), *span);
                }
            }
            if let Stmt::For { name, span, body, .. } = s {
                if !is_underscore(name) && !uses.names.contains(name) {
                    self.warn("W001", format!("unused loop variable '{}'", name), *span);
                }
                self.walk_block(body, uses);
            }
            match s {
                Stmt::While { body, .. } | Stmt::Loop { body, .. } => self.walk_block(body, uses),
                Stmt::If { then, else_, .. } => {
                    self.walk_block(then, uses);
                    if let Some(e) = else_ {
                        self.walk_block(e, uses);
                    }
                }
                Stmt::Block { body, .. } => self.walk_block(body, uses),
                Stmt::Expr { expr, .. } => self.walk_expr_blocks(expr, uses),
                Stmt::Let { init, .. } => self.walk_expr_blocks(init, uses),
                Stmt::Assign { value, .. } => self.walk_expr_blocks(value, uses),
                Stmt::Return { value, .. } => {
                    if let Some(v) = value {
                        self.walk_expr_blocks(v, uses);
                    }
                }
                _ => {}
            }
            if stmt_terminates(s) {
                dead = true;
            }
        }
    }

    fn walk_expr_blocks(&mut self, e: &Expr, uses: &Uses) {
        match &e.kind {
            ExprKind::If { then, else_, .. } => {
                self.walk_block(then, uses);
                if let Some(e) = else_ {
                    self.walk_expr_blocks(e, uses);
                }
            }
            ExprKind::Block(b) => self.walk_block(b, uses),
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.walk_expr_blocks(&arm.body, uses);
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => {
                self.walk_expr_blocks(x, uses)
            }
            ExprKind::Binary(_, a, b, _) => {
                self.walk_expr_blocks(a, uses);
                self.walk_expr_blocks(b, uses);
            }
            ExprKind::Call { args, .. } | ExprKind::ArrayLit(args) => {
                for a in args {
                    self.walk_expr_blocks(a, uses);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.walk_expr_blocks(recv, uses);
                for a in args {
                    self.walk_expr_blocks(a, uses);
                }
            }
            ExprKind::Field { base, .. } => self.walk_expr_blocks(base, uses),
            ExprKind::Index { base, index } => {
                self.walk_expr_blocks(base, uses);
                self.walk_expr_blocks(index, uses);
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, x) in fields {
                    self.walk_expr_blocks(x, uses);
                }
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.walk_expr_blocks(value, uses);
                self.walk_expr_blocks(count, uses);
            }
            ExprKind::Return(Some(x)) => self.walk_expr_blocks(x, uses),
            _ => {}
        }
    }

    fn lint_fn(&mut self, f: &FnDecl) {
        let Some(body) = &f.body else { return };
        let mut uses = Uses { names: HashSet::new() };
        uses.block(body);
        for e in &f.requires {
            uses.expr(e);
        }
        for e in &f.ensures {
            uses.expr(e);
        }
        for (pname, _) in &f.params {
            if !is_underscore(pname) && !uses.names.contains(pname) {
                self.warn("W003", format!("unused parameter '{}'", pname), f.span);
            }
        }
        self.walk_block(body, &uses);
    }
}

/// Run the static lints over one parsed module.
pub fn lint_program(prog: &Program, file: &str) -> Vec<Lint> {
    let mut l = Linter { file, out: Vec::new() };
    for f in &prog.fns {
        l.lint_fn(f);
    }
    l.out
}
#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Program {
        crate::lex_and_parse(src, "t.quill").unwrap_or_else(|_| panic!("parse failed"))
    }

    fn codes(src: &str) -> Vec<&'static str> {
        lint_program(&parse(src), "t.quill").into_iter().map(|l| l.code).collect()
    }

    #[test]
    fn reports_unused_local_param_and_unreachable() {
        let c = codes("fn f(x: int) -> int { return 1; let dead = 2; } fn main() { let u = 1; }");
        assert!(c.contains(&"W003"), "{:?}", c);
        assert!(c.contains(&"W002"), "{:?}", c);
        assert!(c.contains(&"W001"), "{:?}", c);
    }

    #[test]
    fn clean_program_has_no_lints() {
        let c = codes("fn add(x: int, y: int) -> int { let z = x + y; return z; } fn main() { let r = add(1, 2); println(r); }");
        assert!(c.is_empty(), "{:?}", c);
    }

    #[test]
    fn underscore_prefix_and_contract_uses_are_respected() {
        let c = codes("fn f(_x: int, y: int) -> int requires { y > 0 } { let _unused = 1; return 2; } fn main() {}");
        // y is used by requires; _x and _unused are silenced.
        assert!(!c.contains(&"W001") && !c.contains(&"W003"), "{:?}", c);
    }

    #[test]
    fn lint_json_shape_has_warning_severity() {
        let l = &lint_program(&parse("fn main() { let x = 1; }"), "t.quill")[0];
        let j = l.to_json();
        assert!(j.contains("\"severity\":\"warning\"") && j.contains("\"code\":\"W001\""), "{}", j);
        assert!(l.to_lsp_json("fn main() { let x = 1; }").contains("\"severity\":2"));
    }
}
