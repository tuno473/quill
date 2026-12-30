//! AST-to-AST language transformations run between parsing and HIR lowering.
//!
//! Order:
//!   1. Macro expansion (by-value AST substitution, bounded depth).
//!   2. Monomorphization of generic functions/structs/enums, static trait
//!      dispatch, and lifting of \`thread.spawn(|| { .. })\` lambdas.
//!   3. Closure conversion (defunctionalization to an enum + match dispatch).
//!
//! Programs that use none of these features pass through unchanged apart
//! from the empty trait/impl/macro tables being cleared.

use crate::ast::*;
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::{HashMap, HashSet};

const MAX_MACRO_DEPTH: usize = 64;
// Total AST nodes produced by macro substitution in one program. Depth alone
// does not bound work: a macro body with two recursive calls (or duplicated
// arguments) grows exponentially and can exhaust memory before depth 64.
const MAX_MACRO_NODES: usize = 100_000;

struct MacroBudget {
    nodes: usize,
    reported: bool,
}

impl MacroBudget {
    fn charge(&mut self) -> bool {
        self.charge_n(1)
    }
    fn charge_n(&mut self, n: usize) -> bool {
        if self.nodes >= MAX_MACRO_NODES {
            return false;
        }
        self.nodes = self.nodes.saturating_add(n);
        self.nodes <= MAX_MACRO_NODES
    }
    fn exhausted(&self) -> bool {
        self.nodes >= MAX_MACRO_NODES
    }
}

fn diag(code: &'static str, msg: String, span: Span, hint: Option<&str>, file: &str) -> Diagnostic {
    Diagnostic {
        code,
        msg,
        span,
        hint: hint.map(|s| s.to_string()),
        file: file.to_string(),
    }
}

/// Expand all macro invocations in the program and drop the macro table.
pub fn expand_macros(prog: &mut Program, file: &str, diags: &mut Vec<Diagnostic>) {
    if !program_has_macro_call(prog) {
        prog.macros.clear();
        return;
    }
    let macros: HashMap<String, MacroDecl> = prog
        .macros
        .iter()
        .map(|m| (m.name.clone(), m.clone()))
        .collect();
    let mut used_names = HashSet::new();
    collect_program_names(prog, &mut used_names);
    let mut ex = MacroExpander {
        macros: &macros,
        file,
        diags,
        budget: MacroBudget { nodes: 0, reported: false },
        used_names,
        hygiene_counter: 0,
    };
    for f in &mut prog.fns {
        ex.expand_fn(f);
    }
    for imp in &mut prog.impls {
        for m in &mut imp.methods {
            ex.expand_fn(m);
        }
    }
    prog.macros.clear();
}

struct MacroExpander<'a> {
    macros: &'a HashMap<String, MacroDecl>,
    file: &'a str,
    diags: &'a mut Vec<Diagnostic>,
    budget: MacroBudget,
    /// Every identifier appearing in the user program and macro bodies, used
    /// to pick fresh hygienic binder names that cannot collide with any user
    /// identifier (or with previously generated hygienic names).
    used_names: HashSet<String>,
    hygiene_counter: usize,
}

impl<'a> MacroExpander<'a> {
    fn report_budget(&mut self, span: Span) {
        if self.budget.exhausted() && !self.budget.reported {
            self.budget.reported = true;
            self.diags.push(diag(
                "E260",
                format!(
                    "macro expansion exceeded the node budget of {} AST nodes",
                    MAX_MACRO_NODES
                ),
                span,
                Some("check for recursive or exponentially expanding macros"),
                self.file,
            ));
        }
    }

    fn expand_fn(&mut self, f: &mut FnDecl) {
        for e in &mut f.requires {
            *e = self.expand_expr(e.clone(), 0);
        }
        for e in &mut f.ensures {
            *e = self.expand_expr(e.clone(), 0);
        }
        if let Some(b) = &mut f.body {
            self.expand_block_in_place(b);
        }
    }

    fn expand_block_in_place(&mut self, b: &mut Block) {
        for s in b.iter_mut() {
            self.expand_stmt(s);
        }
    }

    fn expand_stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { init, .. } => *init = self.expand_expr(init.clone(), 0),
            Stmt::Assign { target, value, .. } => {
                *target = self.expand_expr(target.clone(), 0);
                *value = self.expand_expr(value.clone(), 0);
            }
            Stmt::Expr { expr, .. } => *expr = self.expand_expr(expr.clone(), 0),
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    *v = self.expand_expr(v.clone(), 0);
                }
            }
            Stmt::While { cond, body, .. } => {
                *cond = self.expand_expr(cond.clone(), 0);
                self.expand_block_in_place(body);
            }
            Stmt::For { from, to, iter, body, .. } => {
                *from = self.expand_expr(from.clone(), 0);
                if let Some(t) = to {
                    *t = self.expand_expr(t.clone(), 0);
                }
                if let Some(it) = iter {
                    *it = self.expand_expr(it.clone(), 0);
                }
                self.expand_block_in_place(body);
            }
            Stmt::Loop { body, .. } => self.expand_block_in_place(body),
            Stmt::If { cond, then, else_, .. } => {
                *cond = self.expand_expr(cond.clone(), 0);
                self.expand_block_in_place(then);
                if let Some(e) = else_ {
                    self.expand_block_in_place(e);
                }
            }
            Stmt::Block { body, .. } => self.expand_block_in_place(body),
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn expand_expr(&mut self, e: Expr, depth: usize) -> Expr {
        let span = e.span;
        let kind = match e.kind {
            ExprKind::MacroCall { name, args } => {
                if self.budget.exhausted() {
                    self.report_budget(span);
                    return Expr { kind: ExprKind::Unit, span };
                }
                // Charge a fixed cost per invocation in addition to substituted
                // nodes so chains of tiny macro calls also hit the budget.
                if !self.budget.charge_n(8) {
                    self.report_budget(span);
                    return Expr { kind: ExprKind::Unit, span };
                }
                if depth >= MAX_MACRO_DEPTH {
                    // Stop the whole expansion after reporting once: sibling
                    // branches would otherwise each emit their own depth error.
                    self.budget.nodes = MAX_MACRO_NODES;
                    self.budget.reported = true;
                    self.diags.push(diag(
                        "E260",
                        format!("macro expansion for '{}!' exceeded depth {}", name, MAX_MACRO_DEPTH),
                        span,
                        Some("check for a recursive macro"),
                        self.file,
                    ));
                    return Expr { kind: ExprKind::Unit, span };
                }
                let Some(m) = self.macros.get(&name).cloned() else {
                    self.diags.push(diag(
                        "E261",
                        format!("unknown macro '{}!'", name),
                        span,
                        Some("declare it at the top level as: macro name(params) { expr }"),
                        self.file,
                    ));
                    return Expr { kind: ExprKind::Unit, span };
                };
                if m.params.len() != args.len() {
                    self.diags.push(diag(
                        "E262",
                        format!(
                            "macro '{}!' expects {} argument(s), found {}",
                            name,
                            m.params.len(),
                            args.len()
                        ),
                        span,
                        None,
                        self.file,
                    ));
                    return Expr { kind: ExprKind::Unit, span };
                }
                let mut subst: HashMap<String, Expr> = HashMap::new();
                for (p, a) in m.params.iter().zip(args.into_iter()) {
                    let a = self.expand_expr(a, depth + 1);
                    subst.insert(p.clone(), a);
                }
                // Hygienic expansion: alpha-rename every binder introduced by
                // the macro body (and references bound by it) before
                // substituting caller arguments. Caller arguments are inserted
                // afterwards and are never renamed, so a body binder can no
                // longer capture an identifier from the call site.
                let body = self.hygienize_expr(m.body.clone(), &HashMap::new());
                let body = subst_expr(&body, &subst, &mut self.budget);
                if self.budget.exhausted() {
                    self.report_budget(span);
                    return Expr { kind: ExprKind::Unit, span };
                }
                return self.expand_expr(body, depth + 1);
            }
            ExprKind::Unary(op, a) => {
                ExprKind::Unary(op, Box::new(self.expand_expr(*a, depth)))
            }
            ExprKind::Binary(op, a, b, sp) => ExprKind::Binary(
                op,
                Box::new(self.expand_expr(*a, depth)),
                Box::new(self.expand_expr(*b, depth)),
                sp,
            ),
            ExprKind::Cast(a, t, sp) => {
                ExprKind::Cast(Box::new(self.expand_expr(*a, depth)), t, sp)
            }
            ExprKind::Call { callee, module, args } => ExprKind::Call {
                callee,
                module,
                args: args.into_iter().map(|a| self.expand_expr(a, depth)).collect(),
            },
            ExprKind::MethodCall { recv, name, args, name_span } => ExprKind::MethodCall {
                recv: Box::new(self.expand_expr(*recv, depth)),
                name,
                args: args.into_iter().map(|a| self.expand_expr(a, depth)).collect(),
                name_span,
            },
            ExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.expand_expr(*base, depth)),
                index: Box::new(self.expand_expr(*index, depth)),
            },
            ExprKind::Try { expr, q_span } => {
                ExprKind::Try { expr: Box::new(self.expand_expr(*expr, depth)), q_span }
            }
            ExprKind::Field { base, name } => {
                ExprKind::Field { base: Box::new(self.expand_expr(*base, depth)), name }
            }
            ExprKind::StructLit { name, fields } => ExprKind::StructLit {
                name,
                fields: fields
                    .into_iter()
                    .map(|(n, v)| (n, self.expand_expr(v, depth)))
                    .collect(),
            },
            ExprKind::ArrayLit(xs) => {
                ExprKind::ArrayLit(xs.into_iter().map(|x| self.expand_expr(x, depth)).collect())
            }
            ExprKind::ArrayRepeat { value, count } => ExprKind::ArrayRepeat {
                value: Box::new(self.expand_expr(*value, depth)),
                count: Box::new(self.expand_expr(*count, depth)),
            },
            ExprKind::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: Box::new(self.expand_expr(*scrutinee, depth)),
                arms: arms
                    .into_iter()
                    .map(|mut a| {
                        a.guard = a.guard.map(|g| self.expand_expr(g, depth));
                        a.body = self.expand_expr(a.body, depth);
                        a
                    })
                    .collect(),
            },
            ExprKind::If { cond, then, else_ } => {
                let cond = Box::new(self.expand_expr(*cond, depth));
                let mut then = then;
                self.expand_block_in_place(&mut then);
                let else_ = else_.map(|e| Box::new(self.expand_expr(*e, depth)));
                ExprKind::If { cond, then, else_ }
            }
            ExprKind::Block(mut b) => {
                self.expand_block_in_place(&mut b);
                ExprKind::Block(b)
            }
            ExprKind::Assign { target, op, value } => ExprKind::Assign {
                target: Box::new(self.expand_expr(*target, depth)),
                op,
                value: Box::new(self.expand_expr(*value, depth)),
            },
            ExprKind::Return(v) => {
                ExprKind::Return(v.map(|x| Box::new(self.expand_expr(*x, depth))))
            }
            ExprKind::GenericCall { callee, type_args, args } => ExprKind::GenericCall {
                callee,
                type_args,
                args: args.into_iter().map(|a| self.expand_expr(a, depth)).collect(),
            },
            ExprKind::GenericStructLit { name, type_args, fields } => {
                ExprKind::GenericStructLit {
                    name,
                    type_args,
                    fields: fields
                        .into_iter()
                        .map(|(n, v)| (n, self.expand_expr(v, depth)))
                        .collect(),
                }
            }
            ExprKind::Lambda { params, ret, mut body } => {
                self.expand_block_in_place(&mut body);
                ExprKind::Lambda { params, ret, body }
            }
            ExprKind::GenericValue { name, type_args, member } => {
                ExprKind::GenericValue { name, type_args, member }
            }
            ExprKind::ThreadSpawn(n) => ExprKind::ThreadSpawn(n),
            other => other,
        };
        Expr { kind, span }
    }

    /* ---------- CMP-02: hygienic alpha-renaming of macro-body binders ---------- */

    /// Allocate a fresh identifier that cannot collide with any identifier
    /// appearing in the user program or in any macro body.
    fn fresh_binder(&mut self, original: &str) -> String {
        let sanitized: String = original
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        loop {
            let candidate = format!("__qhyg_{}_{}", self.hygiene_counter, sanitized);
            self.hygiene_counter += 1;
            if self.used_names.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    fn resolved(env: &HashMap<String, String>, name: &str) -> String {
        env.get(name).cloned().unwrap_or_else(|| name.to_string())
    }

    fn resolve_callee(&self, env: &HashMap<String, String>, callee: &str) -> String {
        if let Some(r) = env.get(callee) {
            return r.clone();
        }
        if let Some((lhs, rhs)) = callee.split_once('.') {
            if let Some(r) = env.get(lhs) {
                return format!("{}.{}", r, rhs);
            }
        }
        callee.to_string()
    }

    fn hygienize_expr(&mut self, e: Expr, env: &HashMap<String, String>) -> Expr {
        let span = e.span;
        let kind = match e.kind {
            ExprKind::Ident(n) => ExprKind::Ident(Self::resolved(env, &n)),
            ExprKind::Unary(op, a) => {
                ExprKind::Unary(op, Box::new(self.hygienize_expr(*a, env)))
            }
            ExprKind::Binary(op, a, b, sp) => ExprKind::Binary(
                op,
                Box::new(self.hygienize_expr(*a, env)),
                Box::new(self.hygienize_expr(*b, env)),
                sp,
            ),
            ExprKind::Cast(a, t, sp) => {
                ExprKind::Cast(Box::new(self.hygienize_expr(*a, env)), t, sp)
            }
            ExprKind::Call { callee, module, args } => ExprKind::Call {
                callee: self.resolve_callee(env, &callee),
                module,
                args: args
                    .into_iter()
                    .map(|a| self.hygienize_expr(a, env))
                    .collect(),
            },
            ExprKind::MethodCall { recv, name, args, name_span } => ExprKind::MethodCall {
                recv: Box::new(self.hygienize_expr(*recv, env)),
                name,
                args: args
                    .into_iter()
                    .map(|a| self.hygienize_expr(a, env))
                    .collect(),
                name_span,
            },
            ExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.hygienize_expr(*base, env)),
                index: Box::new(self.hygienize_expr(*index, env)),
            },
            ExprKind::Try { expr, q_span } => ExprKind::Try {
                expr: Box::new(self.hygienize_expr(*expr, env)),
                q_span,
            },
            ExprKind::Field { base, name } => ExprKind::Field {
                base: Box::new(self.hygienize_expr(*base, env)),
                name,
            },
            ExprKind::StructLit { name, fields } => ExprKind::StructLit {
                name,
                fields: fields
                    .into_iter()
                    .map(|(n, v)| (n, self.hygienize_expr(v, env)))
                    .collect(),
            },
            ExprKind::ArrayLit(xs) => ExprKind::ArrayLit(
                xs.into_iter()
                    .map(|x| self.hygienize_expr(x, env))
                    .collect(),
            ),
            ExprKind::ArrayRepeat { value, count } => ExprKind::ArrayRepeat {
                value: Box::new(self.hygienize_expr(*value, env)),
                count: Box::new(self.hygienize_expr(*count, env)),
            },
            ExprKind::Match { scrutinee, arms } => {
                let scrutinee = Box::new(self.hygienize_expr(*scrutinee, env));
                let arms = arms
                    .into_iter()
                    .map(|a| {
                        let mut arm_env = env.clone();
                        let mut seen = HashSet::new();
                        let pat = self.hygienize_pat(a.pat, &mut arm_env, &mut seen);
                        let guard = a
                            .guard
                            .map(|g| self.hygienize_expr(g, &arm_env));
                        let body = self.hygienize_expr(a.body, &arm_env);
                        Arm { pat, guard, body, span: a.span }
                    })
                    .collect();
                ExprKind::Match { scrutinee, arms }
            }
            ExprKind::If { cond, then, else_ } => {
                let cond = Box::new(self.hygienize_expr(*cond, env));
                let then = self.hygienize_block(then, env);
                let else_ = else_.map(|e| Box::new(self.hygienize_expr(*e, env)));
                ExprKind::If { cond, then, else_ }
            }
            ExprKind::Block(b) => ExprKind::Block(self.hygienize_block(b, env)),
            ExprKind::Assign { target, op, value } => ExprKind::Assign {
                target: Box::new(self.hygienize_expr(*target, env)),
                op,
                value: Box::new(self.hygienize_expr(*value, env)),
            },
            ExprKind::Return(v) => ExprKind::Return(
                v.map(|x| Box::new(self.hygienize_expr(*x, env))),
            ),
            ExprKind::GenericCall { callee, type_args, args } => ExprKind::GenericCall {
                callee,
                type_args,
                args: args
                    .into_iter()
                    .map(|a| self.hygienize_expr(a, env))
                    .collect(),
            },
            ExprKind::GenericStructLit { name, type_args, fields } => {
                ExprKind::GenericStructLit {
                    name,
                    type_args,
                    fields: fields
                        .into_iter()
                        .map(|(n, v)| (n, self.hygienize_expr(v, env)))
                        .collect(),
                }
            }
            ExprKind::Lambda { params, ret, body } => {
                let mut body_env = env.clone();
                let params = params
                    .into_iter()
                    .map(|(p, t)| {
                        let fresh = self.bind_param(&p, &mut body_env);
                        (fresh, t)
                    })
                    .collect();
                let body = self.hygienize_block(body, &body_env);
                ExprKind::Lambda { params, ret, body }
            }
            ExprKind::MacroCall { name, args } => ExprKind::MacroCall {
                name,
                args: args
                    .into_iter()
                    .map(|a| self.hygienize_expr(a, env))
                    .collect(),
            },
            ExprKind::GenericValue { name, type_args, member } => {
                ExprKind::GenericValue { name, type_args, member }
            }
            ExprKind::ThreadSpawn(n) => ExprKind::ThreadSpawn(n),
            other => other,
        };
        Expr { kind, span }
    }

    /// Bind a lambda parameter into `env`, allocating a fresh name unless it
    /// is a reserved prelude name (kept verbatim so the existing diagnostic
    /// for such parameters still fires).
    fn bind_param(&mut self, name: &str, env: &mut HashMap<String, String>) -> String {
        if is_hygiene_reserved(name) {
            return name.to_string();
        }
        let fresh = self.fresh_binder(name);
        env.insert(name.to_string(), fresh.clone());
        fresh
    }

    fn hygienize_block(
        &mut self,
        b: Block,
        env: &HashMap<String, String>,
    ) -> Block {
        let mut cur = env.clone();
        let mut out = Vec::with_capacity(b.len());
        for s in b {
            match s {
                Stmt::Let { name, ty, mutable, init, span } => {
                    // The initializer is evaluated in the outer scope; the new
                    // binding only enters scope for subsequent statements.
                    let init = self.hygienize_expr(init, &cur);
                    let new_name = if is_hygiene_reserved(&name) {
                        name
                    } else {
                        let fresh = self.fresh_binder(&name);
                        cur.insert(name, fresh.clone());
                        fresh
                    };
                    out.push(Stmt::Let { name: new_name, ty, mutable, init, span });
                }
                Stmt::Assign { target, op, value, span, op_span } => out.push(
                    Stmt::Assign {
                        target: self.hygienize_expr(target, &cur),
                        op,
                        value: self.hygienize_expr(value, &cur),
                        span,
                        op_span,
                    },
                ),
                Stmt::Expr { expr, semi } => out.push(Stmt::Expr {
                    expr: self.hygienize_expr(expr, &cur),
                    semi,
                }),
                Stmt::Return { value, span } => out.push(Stmt::Return {
                    value: value.map(|v| self.hygienize_expr(v, &cur)),
                    span,
                }),
                Stmt::Break { span } => out.push(Stmt::Break { span }),
                Stmt::Continue { span } => out.push(Stmt::Continue { span }),
                Stmt::While { cond, body, span } => {
                    let cond = self.hygienize_expr(cond, &cur);
                    let body = self.hygienize_block(body, &cur);
                    out.push(Stmt::While { cond, body, span });
                }
                Stmt::For { name, from, to, inclusive, iter, body, span } => {
                    let from = self.hygienize_expr(from, &cur);
                    let to = to.map(|t| self.hygienize_expr(t, &cur));
                    let iter = iter.map(|i| self.hygienize_expr(i, &cur));
                    let mut body_env = cur.clone();
                    let new_name = self.bind_param(&name, &mut body_env);
                    let body = self.hygienize_block(body, &body_env);
                    out.push(Stmt::For {
                        name: new_name,
                        from,
                        to,
                        inclusive,
                        iter,
                        body,
                        span,
                    });
                }
                Stmt::Loop { body, span } => {
                    let body = self.hygienize_block(body, &cur);
                    out.push(Stmt::Loop { body, span });
                }
                Stmt::If { cond, then, else_, span } => {
                    let cond = self.hygienize_expr(cond, &cur);
                    let then = self.hygienize_block(then, &cur);
                    let else_ = else_.map(|e| self.hygienize_block(e, &cur));
                    out.push(Stmt::If { cond, then, else_, span });
                }
                Stmt::Block { body, span } => {
                    let body = self.hygienize_block(body, &cur);
                    out.push(Stmt::Block { body, span });
                }
            }
        }
        out
    }

    fn hygienize_pat(
        &mut self,
        p: Pat,
        env: &mut HashMap<String, String>,
        seen: &mut HashSet<String>,
    ) -> Pat {
        match p {
            Pat::Wildcard => Pat::Wildcard,
            Pat::Ident(name) => {
                if is_hygiene_reserved(&name) {
                    return Pat::Ident(name);
                }
                if !seen.insert(name.clone()) {
                    // Duplicate binder in one pattern: map to the same fresh
                    // name so the checker still reports the duplicate.
                    let existing = Self::resolved(env, &name);
                    return Pat::Ident(existing);
                }
                let fresh = self.fresh_binder(&name);
                env.insert(name, fresh.clone());
                Pat::Ident(fresh)
            }
            Pat::Int(v) => Pat::Int(v),
            Pat::Str(s) => Pat::Str(s),
            Pat::Bool(b) => Pat::Bool(b),
            Pat::Unit => Pat::Unit,
            Pat::Variant { qualifier, name, fields } => {
                let fields = match fields {
                    PatFields::None => PatFields::None,
                    PatFields::Tuple(ps) => PatFields::Tuple(
                        ps.into_iter()
                            .map(|p| self.hygienize_pat(p, env, seen))
                            .collect(),
                    ),
                    PatFields::Named(fs) => PatFields::Named(
                        fs.into_iter()
                            .map(|(fname, p)| {
                                (fname, self.hygienize_pat(p, env, seen))
                            })
                            .collect(),
                    ),
                };
                Pat::Variant { qualifier, name, fields }
            }
        }
    }
}

fn is_hygiene_reserved(name: &str) -> bool {
    matches!(name, "Option" | "Result" | "Some" | "None" | "Ok" | "Err")
}

/* ---------- CMP-02: identifier collector for fresh-name selection ---------- */

fn program_has_macro_call(prog: &Program) -> bool {
    prog.fns.iter().any(fn_has_macro_call)
        || prog.impls.iter().any(|imp| imp.methods.iter().any(fn_has_macro_call))
}

fn fn_has_macro_call(f: &FnDecl) -> bool {
    f.requires.iter().any(expr_has_macro_call)
        || f.ensures.iter().any(expr_has_macro_call)
        || f.body.as_ref().is_some_and(block_has_macro_call)
}

fn block_has_macro_call(b: &Block) -> bool {
    b.iter().any(stmt_has_macro_call)
}

fn stmt_has_macro_call(s: &Stmt) -> bool {
    match s {
        Stmt::Let { init, .. } => expr_has_macro_call(init),
        Stmt::Assign { target, value, .. } => {
            expr_has_macro_call(target) || expr_has_macro_call(value)
        }
        Stmt::Expr { expr, .. } => expr_has_macro_call(expr),
        Stmt::Return { value, .. } => value.as_ref().is_some_and(expr_has_macro_call),
        Stmt::While { cond, body, .. } => {
            expr_has_macro_call(cond) || block_has_macro_call(body)
        }
        Stmt::For { from, to, iter, body, .. } => {
            expr_has_macro_call(from)
                || to.as_ref().is_some_and(expr_has_macro_call)
                || iter.as_ref().is_some_and(expr_has_macro_call)
                || block_has_macro_call(body)
        }
        Stmt::Loop { body, .. } | Stmt::Block { body, .. } => block_has_macro_call(body),
        Stmt::If { cond, then, else_, .. } => {
            expr_has_macro_call(cond)
                || block_has_macro_call(then)
                || else_.as_ref().is_some_and(block_has_macro_call)
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

fn expr_has_macro_call(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::MacroCall { .. } => true,
        ExprKind::Unary(_, a) | ExprKind::Cast(a, ..) | ExprKind::Try { expr: a, .. }
        | ExprKind::Field { base: a, .. } => expr_has_macro_call(a),
        ExprKind::Binary(_, a, b, _) | ExprKind::Index { base: a, index: b }
        | ExprKind::ArrayRepeat { value: a, count: b } => {
            expr_has_macro_call(a) || expr_has_macro_call(b)
        }
        ExprKind::Call { args, .. } | ExprKind::GenericCall { args, .. } => {
            args.iter().any(expr_has_macro_call)
        }
        ExprKind::MethodCall { recv, args, .. } => {
            expr_has_macro_call(recv) || args.iter().any(expr_has_macro_call)
        }
        ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
            fields.iter().any(|(_, v)| expr_has_macro_call(v))
        }
        ExprKind::ArrayLit(xs) => xs.iter().any(expr_has_macro_call),
        ExprKind::Match { scrutinee, arms } => {
            expr_has_macro_call(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_has_macro_call)
                        || expr_has_macro_call(&a.body)
                })
        }
        ExprKind::If { cond, then, else_ } => {
            expr_has_macro_call(cond)
                || block_has_macro_call(then)
                || else_.as_ref().is_some_and(|e| expr_has_macro_call(e))
        }
        ExprKind::Block(b) => block_has_macro_call(b),
        ExprKind::Assign { target, value, .. } => {
            expr_has_macro_call(target) || expr_has_macro_call(value)
        }
        ExprKind::Return(v) => v.as_ref().is_some_and(|e| expr_has_macro_call(e)),
        ExprKind::Lambda { body, .. } => block_has_macro_call(body),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_)
        | ExprKind::Unit | ExprKind::Ident(_) | ExprKind::GenericValue { .. }
        | ExprKind::ThreadSpawn(_) => false,
    }
}

fn collect_program_names(prog: &Program, out: &mut HashSet<String>) {
    for s in &prog.structs {
        out.insert(s.name.clone());
        for tp in &s.type_params {
            out.insert(tp.clone());
        }
        for (fname, ty) in &s.fields {
            out.insert(fname.clone());
            collect_ty_names(ty, out);
        }
    }
    for e in &prog.enums {
        out.insert(e.name.clone());
        for tp in &e.type_params {
            out.insert(tp.clone());
        }
        for v in &e.variants {
            out.insert(v.name.clone());
            match &v.fields {
                VariantFields::Unit => {}
                VariantFields::Tuple(ts) => {
                    for t in ts {
                        collect_ty_names(t, out);
                    }
                }
                VariantFields::Named(fs) => {
                    for (fname, t) in fs {
                        out.insert(fname.clone());
                        collect_ty_names(t, out);
                    }
                }
            }
        }
    }
    for t in &prog.traits {
        out.insert(t.name.clone());
        for m in &t.methods {
            out.insert(m.name.clone());
            for (pname, ty) in &m.params {
                out.insert(pname.clone());
                collect_ty_names(ty, out);
            }
            collect_ty_names(&m.ret, out);
        }
    }
    for imp in &prog.impls {
        out.insert(imp.trait_name.clone());
        collect_ty_names(&imp.for_ty, out);
        for m in &imp.methods {
            collect_fn_names(m, out);
        }
    }
    for f in &prog.fns {
        collect_fn_names(f, out);
    }
    for m in &prog.macros {
        out.insert(m.name.clone());
        for p in &m.params {
            out.insert(p.clone());
        }
        collect_expr_names(&m.body, out);
    }
    for (path, alias, _) in &prog.imports {
        out.insert(path.clone());
        out.insert(alias.clone());
    }
}

fn collect_fn_names(f: &FnDecl, out: &mut HashSet<String>) {
    out.insert(f.name.clone());
    for tp in &f.type_params {
        out.insert(tp.name.clone());
    }
    for (pname, ty) in &f.params {
        out.insert(pname.clone());
        collect_ty_names(ty, out);
    }
    collect_ty_names(&f.ret, out);
    for e in &f.requires {
        collect_expr_names(e, out);
    }
    for e in &f.ensures {
        collect_expr_names(e, out);
    }
    if let Some(b) = &f.body {
        collect_block_names(b, out);
    }
}

fn collect_ty_names(t: &Ty, out: &mut HashSet<String>) {
    match t {
        Ty::Named { name, args, .. } => {
            out.insert(name.clone());
            for a in args {
                collect_ty_names(a, out);
            }
        }
        Ty::Array(inner) => collect_ty_names(inner, out),
        Ty::Fixed(inner, _) => collect_ty_names(inner, out),
        Ty::Fn(ps, r) => {
            for p in ps {
                collect_ty_names(p, out);
            }
            collect_ty_names(r, out);
        }
        _ => {}
    }
}

fn collect_expr_names(e: &Expr, out: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Ident(n) => {
            out.insert(n.clone());
        }
        ExprKind::Unary(_, a) => collect_expr_names(a, out),
        ExprKind::Binary(_, a, b, _) => {
            collect_expr_names(a, out);
            collect_expr_names(b, out);
        }
        ExprKind::Cast(a, t, _) => {
            collect_expr_names(a, out);
            collect_ty_names(t, out);
        }
        ExprKind::Call { callee, module, args } => {
            out.insert(callee.clone());
            if let Some(m) = module {
                out.insert(m.clone());
            }
            for a in args {
                collect_expr_names(a, out);
            }
        }
        ExprKind::MethodCall { recv, name, args, .. } => {
            collect_expr_names(recv, out);
            out.insert(name.clone());
            for a in args {
                collect_expr_names(a, out);
            }
        }
        ExprKind::Index { base, index } => {
            collect_expr_names(base, out);
            collect_expr_names(index, out);
        }
        ExprKind::Try { expr, .. } => collect_expr_names(expr, out),
        ExprKind::Field { base, name } => {
            collect_expr_names(base, out);
            out.insert(name.clone());
        }
        ExprKind::StructLit { name, fields } => {
            out.insert(name.clone());
            for (fname, v) in fields {
                out.insert(fname.clone());
                collect_expr_names(v, out);
            }
        }
        ExprKind::ArrayLit(xs) => {
            for x in xs {
                collect_expr_names(x, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_expr_names(value, out);
            collect_expr_names(count, out);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_names(scrutinee, out);
            for a in arms {
                collect_pat_names(&a.pat, out);
                if let Some(g) = &a.guard {
                    collect_expr_names(g, out);
                }
                collect_expr_names(&a.body, out);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            collect_expr_names(cond, out);
            collect_block_names(then, out);
            if let Some(e) = else_ {
                collect_expr_names(e, out);
            }
        }
        ExprKind::Block(b) => collect_block_names(b, out),
        ExprKind::Assign { target, value, .. } => {
            collect_expr_names(target, out);
            collect_expr_names(value, out);
        }
        ExprKind::Return(v) => {
            if let Some(v) = v {
                collect_expr_names(v, out);
            }
        }
        ExprKind::GenericCall { callee, type_args, args } => {
            out.insert(callee.clone());
            for t in type_args {
                collect_ty_names(t, out);
            }
            for a in args {
                collect_expr_names(a, out);
            }
        }
        ExprKind::GenericStructLit { name, type_args, fields } => {
            out.insert(name.clone());
            for t in type_args {
                collect_ty_names(t, out);
            }
            for (fname, v) in fields {
                out.insert(fname.clone());
                collect_expr_names(v, out);
            }
        }
        ExprKind::GenericValue { name, type_args, member } => {
            out.insert(name.clone());
            for t in type_args {
                collect_ty_names(t, out);
            }
            if let Some(m) = member {
                out.insert(m.clone());
            }
        }
        ExprKind::Lambda { params, ret, body } => {
            for (p, t) in params {
                out.insert(p.clone());
                if let Some(t) = t {
                    collect_ty_names(t, out);
                }
            }
            if let Some(r) = ret {
                collect_ty_names(r, out);
            }
            collect_block_names(body, out);
        }
        ExprKind::MacroCall { name, args } => {
            out.insert(name.clone());
            for a in args {
                collect_expr_names(a, out);
            }
        }
        ExprKind::ThreadSpawn(n) => {
            out.insert(n.clone());
        }
        _ => {}
    }
}

fn collect_block_names(b: &Block, out: &mut HashSet<String>) {
    for s in b {
        match s {
            Stmt::Let { name, ty, init, .. } => {
                out.insert(name.clone());
                if let Some(t) = ty {
                    collect_ty_names(t, out);
                }
                collect_expr_names(init, out);
            }
            Stmt::Assign { target, value, .. } => {
                collect_expr_names(target, out);
                collect_expr_names(value, out);
            }
            Stmt::Expr { expr, .. } => collect_expr_names(expr, out),
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    collect_expr_names(v, out);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::While { cond, body, .. } => {
                collect_expr_names(cond, out);
                collect_block_names(body, out);
            }
            Stmt::For { name, from, to, iter, body, .. } => {
                out.insert(name.clone());
                collect_expr_names(from, out);
                if let Some(t) = to {
                    collect_expr_names(t, out);
                }
                if let Some(i) = iter {
                    collect_expr_names(i, out);
                }
                collect_block_names(body, out);
            }
            Stmt::Loop { body, .. } => collect_block_names(body, out),
            Stmt::If { cond, then, else_, .. } => {
                collect_expr_names(cond, out);
                collect_block_names(then, out);
                if let Some(e) = else_ {
                    collect_block_names(e, out);
                }
            }
            Stmt::Block { body, .. } => collect_block_names(body, out),
        }
    }
}

fn collect_pat_names(p: &Pat, out: &mut HashSet<String>) {
    match p {
        Pat::Ident(name) => {
            out.insert(name.clone());
        }
        Pat::Variant { qualifier, name, fields } => {
            if let Some(q) = qualifier {
                out.insert(q.clone());
            }
            out.insert(name.clone());
            match fields {
                PatFields::None => {}
                PatFields::Tuple(ps) => {
                    for p in ps {
                        collect_pat_names(p, out);
                    }
                }
                PatFields::Named(fs) => {
                    for (fname, p) in fs {
                        out.insert(fname.clone());
                        collect_pat_names(p, out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn subst_expr(e: &Expr, subst: &HashMap<String, Expr>, budget: &mut MacroBudget) -> Expr {
    if !budget.charge() {
        return Expr { kind: ExprKind::Unit, span: e.span };
    }
    let kind = match &e.kind {
        ExprKind::Ident(n) => {
            if let Some(r) = subst.get(n) {
                // Charge the cloned argument per node so duplicated arguments
                // count against the same expansion budget.
                return subst_expr(r, &HashMap::new(), budget);
            }
            ExprKind::Ident(n.clone())
        }
        ExprKind::Unary(op, a) => ExprKind::Unary(*op, Box::new(subst_expr(a, subst, budget))),
        ExprKind::Binary(op, a, b, sp) => ExprKind::Binary(
            *op,
            Box::new(subst_expr(a, subst, budget)),
            Box::new(subst_expr(b, subst, budget)),
            *sp,
        ),
        ExprKind::Cast(a, t, sp) => ExprKind::Cast(Box::new(subst_expr(a, subst, budget)), t.clone(), *sp),
        ExprKind::Call { callee, module, args } => ExprKind::Call {
            callee: callee.clone(),
            module: module.clone(),
            args: args.iter().map(|a| subst_expr(a, subst, budget)).collect(),
        },
        ExprKind::MethodCall { recv, name, args, name_span } => ExprKind::MethodCall {
            recv: Box::new(subst_expr(recv, subst, budget)),
            name: name.clone(),
            args: args.iter().map(|a| subst_expr(a, subst, budget)).collect(),
            name_span: *name_span,
        },
        ExprKind::Index { base, index } => ExprKind::Index {
            base: Box::new(subst_expr(base, subst, budget)),
            index: Box::new(subst_expr(index, subst, budget)),
        },
        ExprKind::Try { expr, q_span } => ExprKind::Try {
            expr: Box::new(subst_expr(expr, subst, budget)),
            q_span: *q_span,
        },
        ExprKind::Field { base, name } => ExprKind::Field {
            base: Box::new(subst_expr(base, subst, budget)),
            name: name.clone(),
        },
        ExprKind::StructLit { name, fields } => ExprKind::StructLit {
            name: name.clone(),
            fields: fields.iter().map(|(n, v)| (n.clone(), subst_expr(v, subst, budget))).collect(),
        },
        ExprKind::ArrayLit(xs) => ExprKind::ArrayLit(xs.iter().map(|x| subst_expr(x, subst, budget)).collect()),
        ExprKind::ArrayRepeat { value, count } => ExprKind::ArrayRepeat {
            value: Box::new(subst_expr(value, subst, budget)),
            count: Box::new(subst_expr(count, subst, budget)),
        },
        ExprKind::Match { scrutinee, arms } => ExprKind::Match {
            scrutinee: Box::new(subst_expr(scrutinee, subst, budget)),
            arms: arms
                .iter()
                .map(|a| Arm {
                    pat: a.pat.clone(),
                    guard: a.guard.as_ref().map(|g| subst_expr(g, subst, budget)),
                    body: subst_expr(&a.body, subst, budget),
                    span: a.span,
                })
                .collect(),
        },
        ExprKind::If { cond, then, else_ } => ExprKind::If {
            cond: Box::new(subst_expr(cond, subst, budget)),
            then: subst_block(then, subst, budget),
            else_: else_.as_ref().map(|e| Box::new(subst_expr(e, subst, budget))),
        },
        ExprKind::Block(b) => ExprKind::Block(subst_block(b, subst, budget)),
        ExprKind::Assign { target, op, value } => ExprKind::Assign {
            target: Box::new(subst_expr(target, subst, budget)),
            op: *op,
            value: Box::new(subst_expr(value, subst, budget)),
        },
        ExprKind::Return(v) => ExprKind::Return(v.as_ref().map(|x| Box::new(subst_expr(x, subst, budget)))),
        ExprKind::GenericCall { callee, type_args, args } => ExprKind::GenericCall {
            callee: callee.clone(),
            type_args: type_args.clone(),
            args: args.iter().map(|a| subst_expr(a, subst, budget)).collect(),
        },
        ExprKind::GenericStructLit { name, type_args, fields } => ExprKind::GenericStructLit {
            name: name.clone(),
            type_args: type_args.clone(),
            fields: fields.iter().map(|(n, v)| (n.clone(), subst_expr(v, subst, budget))).collect(),
        },
        ExprKind::GenericValue { name, type_args, member } => {
            // A macro argument can be referenced where a type is expected in a
            // generic argument; handled in generic rewriting later.
            ExprKind::GenericValue {
                name: name.clone(),
                type_args: type_args.clone(),
                member: member.clone(),
            }
        }
        ExprKind::Lambda { params, ret, body } => ExprKind::Lambda {
            params: params.clone(),
            ret: ret.clone(),
            body: subst_block(body, subst, budget),
        },
        ExprKind::MacroCall { name, args } => ExprKind::MacroCall {
            name: name.clone(),
            args: args.iter().map(|a| subst_expr(a, subst, budget)).collect(),
        },
        ExprKind::ThreadSpawn(n) => ExprKind::ThreadSpawn(n.clone()),
        other => other.clone(),
    };
    Expr { kind, span: e.span }
}

fn subst_block(b: &Block, subst: &HashMap<String, Expr>, budget: &mut MacroBudget) -> Block {
    if !budget.charge() {
        return Vec::new();
    }
    b.iter()
        .map(|s| match s {
            Stmt::Let { name, ty, mutable, init, span } => Stmt::Let {
                name: name.clone(),
                ty: ty.clone(),
                mutable: *mutable,
                init: subst_expr(init, subst, budget),
                span: *span,
            },
            Stmt::Assign { target, op, value, span, op_span } => Stmt::Assign {
                target: subst_expr(target, subst, budget),
                op: *op,
                value: subst_expr(value, subst, budget),
                span: *span,
                op_span: *op_span,
            },
            Stmt::Expr { expr, semi } => Stmt::Expr {
                expr: subst_expr(expr, subst, budget),
                semi: *semi,
            },
            Stmt::Return { value, span } => Stmt::Return {
                value: value.as_ref().map(|v| subst_expr(v, subst, budget)),
                span: *span,
            },
            Stmt::Break { span } => Stmt::Break { span: *span },
            Stmt::Continue { span } => Stmt::Continue { span: *span },
            Stmt::While { cond, body, span } => Stmt::While {
                cond: subst_expr(cond, subst, budget),
                body: subst_block(body, subst, budget),
                span: *span,
            },
            Stmt::For { name, from, to, inclusive, iter, body, span } => Stmt::For {
                name: name.clone(),
                from: subst_expr(from, subst, budget),
                to: to.as_ref().map(|t| subst_expr(t, subst, budget)),
                inclusive: *inclusive,
                iter: iter.as_ref().map(|i| subst_expr(i, subst, budget)),
                body: subst_block(body, subst, budget),
                span: *span,
            },
            Stmt::Loop { body, span } => Stmt::Loop {
                body: subst_block(body, subst, budget),
                span: *span,
            },
            Stmt::If { cond, then, else_, span } => Stmt::If {
                cond: subst_expr(cond, subst, budget),
                then: subst_block(then, subst, budget),
                else_: else_.as_ref().map(|e| subst_block(e, subst, budget)),
                span: *span,
            },
            Stmt::Block { body, span } => Stmt::Block {
                body: subst_block(body, subst, budget),
                span: *span,
            },
        })
        .collect()
}

/* ---------- shared type helpers ---------- */

/// Mangle a type into an identifier-safe key. Used for monomorphized item
/// names and closure enum names.
pub fn mangle_ty(t: &Ty) -> String {
    // Injective encoding: every composite carries a distinct tag and every
    // user name is length-prefixed, so a user type named `arr_int` (encoded
    // `N7_arr_int`) cannot collide with `[int]` (`A_int`), and generic names
    // like `Box__str` cannot be confused with `Box[str]`.
    match t {
        Ty::Int => "int".into(),
        Ty::Float => "float".into(),
        Ty::Bool => "bool".into(),
        Ty::Str => "str".into(),
        Ty::Unit => "unit".into(),
        Ty::I32 => "i32".into(),
        Ty::U64 => "u64".into(),
        Ty::U32 => "u32".into(),
        Ty::U8 => "u8".into(),
        Ty::I64 => "i64".into(),
        Ty::F32 => "f32".into(),
        Ty::Named { name, args, .. } => {
            let mut s = format!("N{}_{}", name.len(), name);
            for a in args {
                s.push('_');
                s.push_str(&mangle_ty(a));
            }
            s
        }
        Ty::Array(t) => format!("A_{}", mangle_ty(t)),
        Ty::Fixed(t, n) => format!("F{}_{}", n, mangle_ty(t)),
        Ty::Fn(ps, r) => {
            let mut s = format!("Fn{}", ps.len());
            for p in ps {
                s.push('_');
                s.push_str(&mangle_ty(p));
            }
            s.push_str("_R_");
            s.push_str(&mangle_ty(r));
            s
        }
    }
}

fn type_key(t: &Ty) -> String {
    mangle_ty(t)
}

fn infer_binary_ty(op: &BinOp, at: Option<Ty>, bt: Option<Ty>) -> Option<Ty> {
    use BinOp::*;
    match op {
        Eq | NotEq | Lt | Le | Gt | Ge | And | Or => Some(Ty::Bool),
        _ => {
            let is_float = |t: &Option<Ty>| matches!(t, Some(Ty::Float) | Some(Ty::F32));
            let is_int = |t: &Option<Ty>| {
                matches!(
                    t,
                    Some(Ty::Int)
                        | Some(Ty::I32)
                        | Some(Ty::U64)
                        | Some(Ty::U32)
                        | Some(Ty::U8)
                        | Some(Ty::I64)
                )
            };
            if is_float(&at) || is_float(&bt) {
                Some(Ty::Float)
            } else if matches!(op, Add) && (matches!(at, Some(Ty::Str)) || matches!(bt, Some(Ty::Str))) {
                Some(Ty::Str)
            } else if is_int(&at) || is_int(&bt) {
                Some(Ty::Int)
            } else {
                // Do not guess: an unknown operand stays unknown instead of
                // silently becoming int (which mis-typed closures and fed the
                // wrong arguments to generic inference).
                None
            }
        }
    }
}

// Return type of a built-in module function (\`json.parse(..)\`, \`math.sqrt(..)\`).
// Conservative: only names whose return type does not depend on argument types.
fn module_call_ret(module: &str, callee: &str) -> Option<Ty> {
    match module {
        "json" => match callee {
            "parse" | "try_parse" | "null" | "bool" | "boolean" | "int" | "float"
            | "number" | "str" | "array" | "object" => Some(Ty::Named {
                name: "Json".into(),
                args: vec![],
                span: Span { start: 0, end: 0, line: 1, col: 1 },
            }),
            "stringify" => Some(Ty::Str),
            "is_valid" => Some(Ty::Bool),
            _ => None,
        },
        "math" => match callee {
            "sqrt" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan" | "log" | "exp"
            | "pow" => Some(Ty::Float),
            _ => None,
        },
        "time" => match callee {
            "clock_ms" | "now_ms" | "random" => Some(Ty::Int),
            "sleep_ms" => Some(Ty::Unit),
            _ => None,
        },
        "fs" => match callee {
            "read" | "read_file" | "read_line" => Some(Ty::Str),
            "exists" | "is_dir" | "is_symlink" | "is_file" | "write" | "write_file" | "append"
            | "remove" | "mkdir" => Some(Ty::Bool),
            _ => None,
        },
        "os" => match callee {
            "args" => Some(Ty::Array(Box::new(Ty::Str))),
            "read_line" | "read_file" => Some(Ty::Str),
            "clock_ms" | "random" => Some(Ty::Int),
            "write_file" | "panic" | "assert" | "exit" => Some(Ty::Unit),
            _ => None,
        },
        _ => None,
    }
}

// Return type of a built-in method on a known receiver type. Mirrors the
// tables in codegen/expr.rs and hir/check.rs; used by the AST-level inference
// that types closure captures and generic arguments before HIR runs.
fn method_ret_ty(rt: &Ty, name: &str) -> Option<Ty> {
    let named = |n: &str, args: Vec<Ty>| Some(Ty::Named {
        name: n.to_string(),
        args,
        span: Span { start: 0, end: 0, line: 1, col: 1 },
    });
    match rt {
        Ty::Str => match name {
            "len" | "find" | "index_of" | "to_int" | "parse_int" | "char_len" | "chars_count" => {
                Some(Ty::Int)
            }
            "is_empty" | "contains" | "starts_with" | "ends_with" => Some(Ty::Bool),
            "to_float" | "parse_float" => Some(Ty::Float),
            "trim" | "upper" | "to_upper" | "lower" | "to_lower" | "replace" | "repeat"
            | "slice" | "substr" | "char_at" | "to_str" | "trim_start" | "trim_end" => {
                Some(Ty::Str)
            }
            "split" | "chars" | "lines" => Some(Ty::Array(Box::new(Ty::Str))),
            _ => None,
        },
        Ty::Array(el) | Ty::Fixed(el, _) => match name {
            "len" | "index_of" => Some(Ty::Int),
            "is_empty" | "contains" => Some(Ty::Bool),
            // remove/pop/get/first/last yield the element type, not ().
            "pop" | "get" | "first" | "last" | "remove" => Some((**el).clone()),
            "copy" | "slice" => Some(Ty::Array(el.clone())),
            "join" => Some(Ty::Str),
            "push" | "clear" | "sort" | "reverse" | "insert" | "reserve" => Some(Ty::Unit),
            _ => None,
        },
        Ty::Int | Ty::I32 | Ty::U64 | Ty::U32 | Ty::U8 | Ty::I64 => match name {
            "abs" | "min" | "max" | "wrapping_add" | "wrapping_sub" | "wrapping_mul"
            | "saturating_add" | "saturating_sub" | "saturating_mul" => Some(Ty::Int),
            "to_float" => Some(Ty::Float),
            "to_str" => Some(Ty::Str),
            _ => None,
        },
        Ty::Float | Ty::F32 => match name {
            "abs" | "round" | "floor" | "ceil" => Some(Ty::Float),
            "to_int" => Some(Ty::Int),
            "to_str" | "fmt" => Some(Ty::Str),
            _ => None,
        },
        Ty::Bool => match name {
            "to_str" => Some(Ty::Str),
            _ => None,
        },
        Ty::Named { name: tn, args, .. } => match tn.as_str() {
            "Map" if args.len() == 2 => {
                let (k, v) = (args[0].clone(), args[1].clone());
                match name {
                    "len" => Some(Ty::Int),
                    "is_empty" | "has" | "remove" => Some(Ty::Bool),
                    "get" | "get_or" => Some(v),
                    "set" | "clear" | "reserve" => Some(Ty::Unit),
                    "keys" => Some(Ty::Array(Box::new(k))),
                    "values" => Some(Ty::Array(Box::new(v))),
                    _ => None,
                }
            }
            "Json" => match name {
                "kind" | "as_str" | "str" | "stringify" | "to_str" | "pretty" => Some(Ty::Str),
                "is_null" | "has" | "as_bool" | "bool" => Some(Ty::Bool),
                "len" | "as_int" | "int" => Some(Ty::Int),
                "as_float" | "float" => Some(Ty::Float),
                "get" | "get_or" | "at" => named("Json", vec![]),
                "set" | "push" => Some(Ty::Unit),
                _ => None,
            },
            "Option" if args.len() == 1 => match name {
                "is_some" | "is_none" => Some(Ty::Bool),
                // ok_or(E) -> Result[T, E] depends on the argument type;
                // callers handle it before consulting this table.
                "unwrap" | "expect" | "unwrap_or" | "clone" => Some(args[0].clone()),
                _ => None,
            },
            "Result" if args.len() == 2 => match name {
                "is_ok" | "is_err" => Some(Ty::Bool),
                "unwrap" | "expect" | "unwrap_or" | "clone" => Some(args[0].clone()),
                "unwrap_err" => Some(args[1].clone()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

pub struct Mono<'a> {
    file: &'a str,
    pub diags: Vec<Diagnostic>,
    generic_fns: HashMap<String, FnDecl>,
    generic_structs: HashMap<String, StructDecl>,
    generic_enums: HashMap<String, EnumDecl>,
    traits: HashMap<String, TraitDecl>,
    trait_methods: Vec<(String, String)>,
    impl_keys: HashSet<(String, String)>,
    impl_methods: HashMap<(String, String, String), String>,
    out_fns: Vec<FnDecl>,
    out_structs: Vec<StructDecl>,
    out_enums: Vec<EnumDecl>,
    inst_fns: HashSet<String>,
    inst_structs: HashSet<String>,
    inst_enums: HashSet<String>,
    // Concrete generic name -> original `Base[args]` type, used to recover
    // the generic shape during inference after `resolve_ty` has mangled it.
    inst_origin: HashMap<String, Ty>,
    struct_fields: HashMap<String, HashMap<String, Ty>>,
    enum_variants: HashMap<String, Vec<(String, VariantFields)>>,
    enum_original: HashMap<String, String>,
    fn_ret: HashMap<String, Ty>,
    fn_params: HashMap<String, Vec<Ty>>,
    fn_bounds: HashMap<String, HashMap<String, Vec<String>>>,
    fn_subst: HashMap<String, HashMap<String, Ty>>,
    work: Vec<FnDecl>,
    next_anon: usize,
    locals: HashMap<String, Ty>,
    current_bounds: HashMap<String, Vec<String>>,
    current_subst: HashMap<String, Ty>,
}

impl<'a> Mono<'a> {
    pub fn new(prog: &mut Program, file: &'a str) -> Self {
        let mut generic_fns = HashMap::new();
        let mut generic_structs = HashMap::new();
        let mut generic_enums = HashMap::new();
        let mut traits = HashMap::new();
        let mut trait_methods = Vec::new();
        for t in &prog.traits {
            traits.insert(t.name.clone(), t.clone());
            for m in &t.methods {
                trait_methods.push((t.name.clone(), m.name.clone()));
            }
        }
        let mut work = Vec::new();
        let mut out_fns = Vec::new();
        let mut out_structs = Vec::new();
        let mut out_enums = Vec::new();
        let mut fn_ret = HashMap::new();
        let mut fn_params = HashMap::new();
        let mut struct_fields = HashMap::new();

        for s in &prog.structs {
            if s.type_params.is_empty() {
                let mut fs = HashMap::new();
                for (n, t) in &s.fields {
                    fs.insert(n.clone(), t.clone());
                }
                struct_fields.insert(s.name.clone(), fs);
                out_structs.push(s.clone());
            } else {
                generic_structs.insert(s.name.clone(), s.clone());
            }
        }
        for e in &prog.enums {
            if e.type_params.is_empty() {
                out_enums.push(e.clone());
            } else {
                generic_enums.insert(e.name.clone(), e.clone());
            }
        }
        // Move non-generic functions into the worklist instead of deep-cloning
        // every AST body; `run` replaces `prog.fns` with the transformed set.
        for f in std::mem::take(&mut prog.fns) {
            if f.type_params.is_empty() {
                fn_ret.insert(f.name.clone(), f.ret.clone());
                fn_params.insert(
                    f.name.clone(),
                    f.params.iter().map(|(_, t)| t.clone()).collect(),
                );
                work.push(f);
            } else {
                generic_fns.insert(f.name.clone(), f);
            }
        }
        Mono {
            file,
            diags: Vec::new(),
            generic_fns,
            generic_structs,
            generic_enums,
            traits,
            trait_methods,
            impl_keys: HashSet::new(),
            impl_methods: HashMap::new(),
            out_fns,
            out_structs,
            out_enums,
            inst_fns: HashSet::new(),
            inst_structs: HashSet::new(),
            inst_enums: HashSet::new(),
            inst_origin: HashMap::new(),
            struct_fields,
            enum_variants: HashMap::new(),
            enum_original: HashMap::new(),
            fn_ret,
            fn_params,
            fn_bounds: HashMap::new(),
            fn_subst: HashMap::new(),
            work,
            next_anon: 0,
            locals: HashMap::new(),
            current_bounds: HashMap::new(),
            current_subst: HashMap::new(),
        }
    }

    pub fn run(mut self, prog: &mut Program) -> Vec<Diagnostic> {
        for e in &self.out_enums {
            let vars = e
                .variants
                .iter()
                .map(|v| (v.name.clone(), v.fields.clone()))
                .collect();
            self.enum_variants.insert(e.name.clone(), vars);
        }

        let impls = std::mem::take(&mut prog.impls);
        for imp in &impls {
            let for_ty = self.resolve_ty(&imp.for_ty, &HashMap::new());
            let key = type_key(&for_ty);
            self.impl_keys.insert((imp.trait_name.clone(), key.clone()));
            let declared: Vec<String> = self
                .traits
                .get(&imp.trait_name)
                .map(|t| t.methods.iter().map(|m| m.name.clone()).collect())
                .unwrap_or_default();
            if self.traits.get(&imp.trait_name).is_none() {
                self.diags.push(diag(
                    "E272",
                    format!("impl for unknown trait '{}'", imp.trait_name),
                    imp.span,
                    None,
                    self.file,
                ));
            }
            for m in &imp.methods {
                if !declared.is_empty() && !declared.contains(&m.name) {
                    self.diags.push(diag(
                        "E272",
                        format!(
                            "method '{}' is not declared by trait '{}'",
                            m.name, imp.trait_name
                        ),
                        m.span,
                        Some("add the method to the trait declaration or rename it"),
                        self.file,
                    ));
                }
                let mut subst = HashMap::new();
                subst.insert("Self".to_string(), for_ty.clone());
                let mut mf = m.clone();
                mf.name = format!(
                    "__impl_{}_for_{}__{}",
                    imp.trait_name, key, m.name
                );
                mf.type_params = Vec::new();
                for (_, t) in &mut mf.params {
                    *t = self.resolve_ty(t, &subst);
                }
                mf.ret = self.resolve_ty(&mf.ret, &subst);
                self.impl_methods.insert(
                    (imp.trait_name.clone(), key.clone(), m.name.clone()),
                    mf.name.clone(),
                );
                self.fn_ret.insert(mf.name.clone(), mf.ret.clone());
                self.fn_params.insert(
                    mf.name.clone(),
                    mf.params.iter().map(|(_, t)| t.clone()).collect(),
                );
                self.work.push(mf);
            }
        }

        let mut guard = 0usize;
        while let Some(mut f) = self.work.pop() {
            guard += 1;
            if guard > 200_000 {
                self.diags.push(diag(
                    "E275",
                    "monomorphization did not terminate (possible unbounded generic recursion)"
                        .into(),
                    f.span,
                    None,
                    self.file,
                ));
                break;
            }
            self.transform_fn_decl(&mut f);
            self.out_fns.push(f);
        }

        let mut fns = std::mem::take(&mut self.out_fns);
        fns.sort_by(|a, b| a.name.cmp(&b.name));
        let mut structs = std::mem::take(&mut self.out_structs);
        structs.sort_by(|a, b| a.name.cmp(&b.name));
        let mut enums = std::mem::take(&mut self.out_enums);
        enums.sort_by(|a, b| a.name.cmp(&b.name));
        prog.fns = fns;
        prog.structs = structs;
        prog.enums = enums;
        prog.traits.clear();
        prog.impls.clear();
        self.diags
    }

    fn resolve_ty(&mut self, t: &Ty, subst: &HashMap<String, Ty>) -> Ty {
        match t {
            Ty::Int
            | Ty::Float
            | Ty::Bool
            | Ty::Str
            | Ty::Unit
            | Ty::I32
            | Ty::U64
            | Ty::U32
            | Ty::U8
            | Ty::I64
            | Ty::F32 => t.clone(),
            Ty::Named { name, args, span } => {
                if args.is_empty() {
                    if let Some(r) = subst.get(name) {
                        return r.clone();
                    }
                }
                let rargs: Vec<Ty> = args.iter().map(|a| self.resolve_ty(a, subst)).collect();
                if name == "Option" || name == "Result" || name == "Map" {
                    return Ty::Named { name: name.clone(), args: rargs, span: *span };
                }
                if self.generic_structs.contains_key(name) || self.generic_enums.contains_key(name) {
                    if rargs.is_empty() {
                        self.diags.push(diag(
                            "E273",
                            format!("generic type '{}' requires type arguments", name),
                            *span,
                            Some("write the type arguments, e.g. Box[int]"),
                            self.file,
                        ));
                        return Ty::Named { name: name.clone(), args: vec![], span: *span };
                    }
                    if self.generic_structs.contains_key(name) {
                        return Ty::Named {
                            name: self.instantiate_struct(name, &rargs, *span),
                            args: vec![],
                            span: *span,
                        };
                    }
                    return Ty::Named {
                        name: self.instantiate_enum(name, &rargs, *span),
                        args: vec![],
                        span: *span,
                    };
                }
                if !rargs.is_empty()
                    && (self.struct_fields.contains_key(name)
                        || self.enum_variants.contains_key(name))
                {
                    self.diags.push(diag(
                        "E273",
                        format!("type '{}' does not take type arguments", name),
                        *span,
                        None,
                        self.file,
                    ));
                    return Ty::Named { name: name.clone(), args: vec![], span: *span };
                }
                Ty::Named { name: name.clone(), args: rargs, span: *span }
            }
            Ty::Array(inner) => Ty::Array(Box::new(self.resolve_ty(inner, subst))),
            Ty::Fixed(inner, n) => Ty::Fixed(Box::new(self.resolve_ty(inner, subst)), *n),
            Ty::Fn(ps, r) => Ty::Fn(
                ps.iter().map(|p| self.resolve_ty(p, subst)).collect(),
                Box::new(self.resolve_ty(r, subst)),
            ),
        }
    }

    // Map a type as written in source (e.g. `Box[int]` from a function
    // signature) to the concrete instantiated name Mono uses as a key. Types
    // inferred from `fn_ret` are still in source form while `impl_methods`,
    // `struct_fields` and `enum_variants` are keyed by concrete names.
    fn canonical_ty(&self, t: &Ty) -> Ty {
        match t {
            Ty::Named { name, args, span } => {
                let cargs: Vec<Ty> = args.iter().map(|a| self.canonical_ty(a)).collect();
                if !cargs.is_empty()
                    && (self.generic_structs.contains_key(name)
                        || self.generic_enums.contains_key(name))
                {
                    Ty::Named {
                        name: Self::concrete_name(name, &cargs),
                        args: vec![],
                        span: *span,
                    }
                } else {
                    Ty::Named { name: name.clone(), args: cargs, span: *span }
                }
            }
            Ty::Array(inner) => Ty::Array(Box::new(self.canonical_ty(inner))),
            Ty::Fixed(inner, n) => Ty::Fixed(Box::new(self.canonical_ty(inner)), *n),
            Ty::Fn(ps, r) => Ty::Fn(
                ps.iter().map(|p| self.canonical_ty(p)).collect(),
                Box::new(self.canonical_ty(r)),
            ),
            other => other.clone(),
        }
    }

    // Undo concrete_name mangling for types already instantiated by Mono, so
    // generic-call inference can match `Box__N3_str` against the pattern `Box[T]`.
    fn normalize_inst_ty(&self, t: &Ty) -> Ty {
        match t {
            Ty::Named { name, args, span } => {
                if args.is_empty() {
                    if let Some(orig) = self.inst_origin.get(name).cloned() {
                        return self.normalize_inst_ty(&orig);
                    }
                }
                Ty::Named {
                    name: name.clone(),
                    args: args.iter().map(|a| self.normalize_inst_ty(a)).collect(),
                    span: *span,
                }
            }
            Ty::Array(inner) => Ty::Array(Box::new(self.normalize_inst_ty(inner))),
            Ty::Fixed(inner, n) => Ty::Fixed(Box::new(self.normalize_inst_ty(inner)), *n),
            Ty::Fn(ps, r) => Ty::Fn(
                ps.iter().map(|p| self.normalize_inst_ty(p)).collect(),
                Box::new(self.normalize_inst_ty(r)),
            ),
            other => other.clone(),
        }
    }

    fn concrete_name(base: &str, args: &[Ty]) -> String {
        // Length-prefix the base too, so a user type named like a mangled
        // instantiation (e.g. `Box__str`) cannot collide with `Box[str]`.
        let mut s = format!("G{}_{}", base.len(), base);
        for a in args {
            s.push('_');
            s.push_str(&mangle_ty(a));
        }
        s
    }

    fn instantiate_struct(&mut self, name: &str, args: &[Ty], span: Span) -> String {
        let concrete = Self::concrete_name(name, args);
        if self.inst_structs.contains(&concrete) {
            return concrete;
        }
        let origin = Ty::Named { name: name.to_string(), args: args.to_vec(), span };
        self.inst_origin.insert(concrete.clone(), origin);
        let Some(decl) = self.generic_structs.get(name).cloned() else {
            return concrete;
        };
        if decl.type_params.len() != args.len() {
            self.diags.push(diag(
                "E273",
                format!(
                    "generic struct '{}' expects {} type argument(s), found {}",
                    name,
                    decl.type_params.len(),
                    args.len()
                ),
                span,
                None,
                self.file,
            ));
            return concrete;
        }
        self.inst_structs.insert(concrete.clone());
        self.out_structs.push(StructDecl {
            name: concrete.clone(),
            type_params: Vec::new(),
            fields: Vec::new(),
            span: decl.span,
        });
        let idx = self.out_structs.len() - 1;
        let mut subst = HashMap::new();
        for (p, a) in decl.type_params.iter().zip(args.iter()) {
            subst.insert(p.clone(), a.clone());
        }
        let mut fields = Vec::new();
        let mut fmap = HashMap::new();
        for (fname, fty) in &decl.fields {
            let r = self.resolve_ty(fty, &subst);
            fmap.insert(fname.clone(), r.clone());
            fields.push((fname.clone(), r));
        }
        self.out_structs[idx].fields = fields;
        self.struct_fields.insert(concrete.clone(), fmap);
        concrete
    }

    fn instantiate_enum(&mut self, name: &str, args: &[Ty], span: Span) -> String {
        let concrete = Self::concrete_name(name, args);
        if self.inst_enums.contains(&concrete) {
            return concrete;
        }
        let origin = Ty::Named { name: name.to_string(), args: args.to_vec(), span };
        self.inst_origin.insert(concrete.clone(), origin);
        let Some(decl) = self.generic_enums.get(name).cloned() else {
            return concrete;
        };
        if decl.type_params.len() != args.len() {
            self.diags.push(diag(
                "E273",
                format!(
                    "generic enum '{}' expects {} type argument(s), found {}",
                    name,
                    decl.type_params.len(),
                    args.len()
                ),
                span,
                None,
                self.file,
            ));
            return concrete;
        }
        self.inst_enums.insert(concrete.clone());
        self.enum_original.insert(concrete.clone(), name.to_string());
        let empty_variants: Vec<VariantDecl> = decl
            .variants
            .iter()
            .map(|v| VariantDecl { name: v.name.clone(), fields: VariantFields::Unit })
            .collect();
        self.out_enums.push(EnumDecl {
            name: concrete.clone(),
            type_params: Vec::new(),
            variants: empty_variants,
            span: decl.span,
        });
        let idx = self.out_enums.len() - 1;
        let mut subst = HashMap::new();
        for (p, a) in decl.type_params.iter().zip(args.iter()) {
            subst.insert(p.clone(), a.clone());
        }
        let mut variants = Vec::new();
        for v in &decl.variants {
            let fields = match &v.fields {
                VariantFields::Unit => VariantFields::Unit,
                VariantFields::Tuple(ts) => {
                    VariantFields::Tuple(ts.iter().map(|t| self.resolve_ty(t, &subst)).collect())
                }
                VariantFields::Named(fs) => VariantFields::Named(
                    fs.iter()
                        .map(|(n, t)| (n.clone(), self.resolve_ty(t, &subst)))
                        .collect(),
                ),
            };
            variants.push(VariantDecl { name: v.name.clone(), fields });
        }
        let map = variants
            .iter()
            .map(|v| (v.name.clone(), v.fields.clone()))
            .collect();
        self.enum_variants.insert(concrete.clone(), map);
        self.out_enums[idx].variants = variants;
        concrete
    }

    fn instantiate_fn(
        &mut self,
        name: &str,
        type_args: &[Ty],
        span: Span,
    ) -> Option<(String, Vec<Ty>, Ty)> {
        let decl = self.generic_fns.get(name).cloned()?;
        if decl.type_params.len() != type_args.len() {
            self.diags.push(diag(
                "E273",
                format!(
                    "generic function '{}' expects {} type argument(s), found {}",
                    name,
                    decl.type_params.len(),
                    type_args.len()
                ),
                span,
                None,
                self.file,
            ));
            return None;
        }
        let resolved_args: Vec<Ty> = type_args
            .iter()
            .map(|t| self.resolve_ty(t, &HashMap::new()))
            .collect();
        let mut subst = HashMap::new();
        for (p, a) in decl.type_params.iter().zip(resolved_args.iter()) {
            subst.insert(p.name.clone(), a.clone());
        }
        for p in &decl.type_params {
            let concrete = subst.get(&p.name).cloned().unwrap_or(Ty::Unit);
            let key = type_key(&concrete);
            for b in &p.bounds {
                if !self.impl_keys.contains(&(b.clone(), key.clone())) {
                    self.diags.push(diag(
                        "E270",
                        format!(
                            "type '{}' does not implement trait '{}' required by '{}'",
                            concrete, b, name
                        ),
                        span,
                        Some("implement the trait with impl Trait for Type { ... }"),
                        self.file,
                    ));
                }
            }
        }
        let concrete = Self::concrete_name(name, &resolved_args);
        let params: Vec<Ty> = decl
            .params
            .iter()
            .map(|(_, t)| self.resolve_ty(t, &subst))
            .collect();
        let ret = self.resolve_ty(&decl.ret, &subst);
        if self.inst_fns.contains(&concrete) {
            return Some((concrete, params, ret));
        }
        self.inst_fns.insert(concrete.clone());
        let mut mf = decl.clone();
        mf.name = concrete.clone();
        mf.type_params = Vec::new();
        mf.params = mf
            .params
            .iter()
            .map(|(n, t)| (n.clone(), self.resolve_ty(t, &subst)))
            .collect();
        mf.ret = ret.clone();
        self.fn_ret.insert(concrete.clone(), ret.clone());
        self.fn_params.insert(concrete.clone(), params.clone());
        let mut bounds = HashMap::new();
        for p in &decl.type_params {
            if !p.bounds.is_empty() {
                if let Some(t) = subst.get(&p.name) {
                    bounds.insert(type_key(t), p.bounds.clone());
                }
            }
        }
        self.fn_bounds.insert(concrete.clone(), bounds);
        self.fn_subst.insert(concrete.clone(), subst);
        self.work.push(mf);
        Some((concrete, params, ret))
    }
}

impl<'a> Mono<'a> {
    fn transform_fn_decl(&mut self, f: &mut FnDecl) {
        let saved_locals = std::mem::take(&mut self.locals);
        let saved_bounds = std::mem::take(&mut self.current_bounds);
        let saved_subst = std::mem::take(&mut self.current_subst);
        self.current_bounds = self.fn_bounds.remove(&f.name).unwrap_or_default();
        self.current_subst = self.fn_subst.remove(&f.name).unwrap_or_default();

        let subst = self.current_subst.clone();
        f.params = f
            .params
            .iter()
            .map(|(n, t)| (n.clone(), self.resolve_ty(t, &subst)))
            .collect();
        f.ret = self.resolve_ty(&f.ret, &subst);
        for (n, t) in &f.params {
            self.locals.insert(n.clone(), t.clone());
        }
        for e in &mut f.requires {
            *e = self.transform_expr(e.clone());
        }
        for e in &mut f.ensures {
            *e = self.transform_expr(e.clone());
        }
        if let Some(mut b) = f.body.take() {
            b = self.scope_block(b);
            f.body = Some(b);
        }

        self.locals = saved_locals;
        self.current_bounds = saved_bounds;
        self.current_subst = saved_subst;
    }

    fn scope_block(&mut self, b: Block) -> Block {
        let saved = self.locals.clone();
        let mut out = Vec::with_capacity(b.len());
        for s in b {
            out.push(self.transform_stmt(s));
        }
        self.locals = saved;
        out
    }

    fn transform_stmt(&mut self, s: Stmt) -> Stmt {
        match s {
            Stmt::Let { name, ty, mutable, init, span } => {
                let rty = ty.map(|t| self.resolve_ty(&t, &self.current_subst.clone()));
                let init = self.transform_expr(init);
                let local_ty = rty.clone().or_else(|| self.infer_expr_ty(&init));
                if let Some(t) = &local_ty {
                    self.locals.insert(name.clone(), t.clone());
                }
                Stmt::Let { name, ty: rty, mutable, init, span }
            }
            Stmt::Assign { target, op, value, span, op_span } => Stmt::Assign {
                target: self.transform_expr(target),
                op,
                value: self.transform_expr(value),
                span,
                op_span,
            },
            Stmt::Expr { expr, semi } => Stmt::Expr {
                expr: self.transform_expr(expr),
                semi,
            },
            Stmt::Return { value, span } => Stmt::Return {
                value: value.map(|v| self.transform_expr(v)),
                span,
            },
            Stmt::Break { span } => Stmt::Break { span },
            Stmt::Continue { span } => Stmt::Continue { span },
            Stmt::While { cond, body, span } => Stmt::While {
                cond: self.transform_expr(cond),
                body: self.scope_block(body),
                span,
            },
            Stmt::For { name, from, to, inclusive, iter, body, span } => {
                let from = self.transform_expr(from);
                let to = to.map(|t| self.transform_expr(t));
                let iter = iter.map(|i| self.transform_expr(i));
                let var_ty = if let Some(it) = &iter {
                    match self.infer_expr_ty(it) {
                        Some(Ty::Array(inner)) | Some(Ty::Fixed(inner, _)) => Some(*inner),
                        _ => None,
                    }
                } else {
                    Some(Ty::Int)
                };
                let saved = self.locals.get(&name).cloned();
                if let Some(t) = var_ty {
                    self.locals.insert(name.clone(), t);
                }
                let body = self.scope_block(body);
                if let Some(prev) = saved {
                    self.locals.insert(name.clone(), prev);
                } else {
                    self.locals.remove(&name);
                }
                Stmt::For { name, from, to, inclusive, iter, body, span }
            }
            Stmt::Loop { body, span } => Stmt::Loop {
                body: self.scope_block(body),
                span,
            },
            Stmt::If { cond, then, else_, span } => Stmt::If {
                cond: self.transform_expr(cond),
                then: self.scope_block(then),
                else_: else_.map(|e| self.scope_block(e)),
                span,
            },
            Stmt::Block { body, span } => Stmt::Block {
                body: self.scope_block(body),
                span,
            },
        }
    }

    fn transform_expr(&mut self, e: Expr) -> Expr {
        let span = e.span;
        let kind = match e.kind {
            ExprKind::Int(n) => ExprKind::Int(n),
            ExprKind::Float(x) => ExprKind::Float(x),
            ExprKind::Str(s) => ExprKind::Str(s),
            ExprKind::Bool(b) => ExprKind::Bool(b),
            ExprKind::Unit => ExprKind::Unit,
            ExprKind::Ident(n) => ExprKind::Ident(n),
            ExprKind::Unary(op, a) => ExprKind::Unary(op, Box::new(self.transform_expr(*a))),
            ExprKind::Binary(op, a, b, sp) => ExprKind::Binary(
                op,
                Box::new(self.transform_expr(*a)),
                Box::new(self.transform_expr(*b)),
                sp,
            ),
            ExprKind::Cast(a, t, sp) => {
                let a = self.transform_expr(*a);
                let t = self.resolve_ty(&t, &self.current_subst.clone());
                ExprKind::Cast(Box::new(a), t, sp)
            }
            ExprKind::Call { callee, module, args } => {
                let mut args: Vec<Expr> =
                    args.into_iter().map(|a| self.transform_expr(a)).collect();
                let mut callee = callee;
                if module.is_none() && self.generic_fns.contains_key(&callee) {
                    let type_args = self.infer_generic_call_args(&callee, &args);
                    match type_args {
                        Some(ta) => {
                            if let Some((concrete, _, _)) = self.instantiate_fn(&callee, &ta, span) {
                                callee = concrete;
                            }
                        }
                        None => {
                            self.diags.push(diag(
                                "E274",
                                format!(
                                    "cannot infer type arguments for generic function '{}'",
                                    callee
                                ),
                                span,
                                Some("supply them explicitly, e.g. f[int](x)"),
                                self.file,
                            ));
                        }
                    }
                }
                ExprKind::Call { callee, module, args }
            }
            ExprKind::MethodCall { recv, name, args, name_span } => {
                let recv = self.transform_expr(*recv);
                let args: Vec<Expr> = args.into_iter().map(|a| self.transform_expr(a)).collect();
                if let ExprKind::Ident(rn) = &recv.kind {
                    if rn == "thread" && name == "spawn" {
                        return self.lift_thread(args, span);
                    }
                }
                let recv_ty = self.infer_expr_ty(&recv);
                let is_trait_method = self.trait_methods.iter().any(|(_, m)| m == &name);
                if is_trait_method {
                    if let Some(ty) = recv_ty {
                        let ty = self.canonical_ty(&ty);
                        let key = type_key(&ty);
                        let mut cands: Vec<(String, String)> = self
                            .trait_methods
                            .iter()
                            .filter(|(tr, m)| {
                                m == &name
                                    && self
                                        .impl_methods
                                        .contains_key(&(tr.clone(), key.clone(), name.clone()))
                            })
                            .cloned()
                            .collect();
                        if cands.len() > 1 {
                            if let Some(bounds) = self.current_bounds.get(&key) {
                                cands.retain(|(tr, _)| bounds.contains(tr));
                            }
                        }
                        if let Some((tr, m)) = cands.first().cloned() {
                            if let Some(fname) =
                                self.impl_methods.get(&(tr, key, m)).cloned()
                            {
                                let mut call_args = Vec::with_capacity(args.len() + 1);
                                call_args.push(recv);
                                call_args.extend(args);
                                return Expr {
                                    kind: ExprKind::Call { callee: fname, module: None, args: call_args },
                                    span,
                                };
                            }
                        } else if self.struct_fields.contains_key(&key)
                            || self.enum_variants.contains_key(&key)
                            || matches!(ty, Ty::Array(_) | Ty::Fixed(_, _) | Ty::Str)
                        {
                            self.diags.push(diag(
                                "E271",
                                format!("type '{}' has no method '{}'", ty, name),
                                name_span,
                                Some("implement the trait for this type"),
                                self.file,
                            ));
                            return Expr { kind: ExprKind::Unit, span };
                        }
                    }
                }
                ExprKind::MethodCall { recv: Box::new(recv), name, args, name_span }
            }
            ExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.transform_expr(*base)),
                index: Box::new(self.transform_expr(*index)),
            },
            ExprKind::Try { expr, q_span } => ExprKind::Try {
                expr: Box::new(self.transform_expr(*expr)),
                q_span,
            },
            ExprKind::Field { base, name } => ExprKind::Field {
                base: Box::new(self.transform_expr(*base)),
                name,
            },
            ExprKind::StructLit { name, fields } => {
                let fields: Vec<(String, Expr)> = fields
                    .into_iter()
                    .map(|(n, v)| (n, self.transform_expr(v)))
                    .collect();
                let mut name = name;
                if !name.contains('.')
                    && self.generic_structs.contains_key(&name)
                    && !self.struct_fields.contains_key(&name)
                {
                    let ta = self.infer_generic_struct_args(&name, &fields);
                    match ta {
                        Some(ta) => {
                            name = self.instantiate_struct(&name, &ta, span);
                        }
                        None => {
                            self.diags.push(diag(
                                "E274",
                                format!("cannot infer type arguments for generic struct '{}'", name),
                                span,
                                Some("write them explicitly, e.g. Box[int] { ... }"),
                                self.file,
                            ));
                        }
                    }
                }
                ExprKind::StructLit { name, fields }
            }
            ExprKind::ArrayLit(xs) => {
                ExprKind::ArrayLit(xs.into_iter().map(|x| self.transform_expr(x)).collect())
            }
            ExprKind::ArrayRepeat { value, count } => ExprKind::ArrayRepeat {
                value: Box::new(self.transform_expr(*value)),
                count: Box::new(self.transform_expr(*count)),
            },
            ExprKind::Match { scrutinee, arms } => {
                let scrutinee = self.transform_expr(*scrutinee);
                let scrut_ty = self.infer_expr_ty(&scrutinee);
                let mut out_arms = Vec::with_capacity(arms.len());
                for arm in arms {
                    let saved = self.locals.clone();
                    let pat = self.rewrite_pat_for_scrutinee(arm.pat, &scrut_ty);
                    let mut vars = Vec::new();
                    self.collect_pat_vars(&pat, &scrut_ty, &mut vars);
                    for (n, t) in vars {
                        self.locals.insert(n, t);
                    }
                    let guard = arm.guard.map(|g| self.transform_expr(g));
                    let body = self.transform_expr(arm.body);
                    self.locals = saved;
                    out_arms.push(Arm { pat, guard, body, span: arm.span });
                }
                ExprKind::Match { scrutinee: Box::new(scrutinee), arms: out_arms }
            }
            ExprKind::If { cond, then, else_ } => {
                let cond = self.transform_expr(*cond);
                let then = self.scope_block(then);
                let else_ = else_.map(|b| Box::new(self.transform_expr(*b)));
                ExprKind::If { cond: Box::new(cond), then, else_ }
            }
            ExprKind::Block(b) => ExprKind::Block(self.scope_block(b)),
            ExprKind::Assign { target, op, value } => ExprKind::Assign {
                target: Box::new(self.transform_expr(*target)),
                op,
                value: Box::new(self.transform_expr(*value)),
            },
            ExprKind::Return(v) => {
                ExprKind::Return(v.map(|x| Box::new(self.transform_expr(*x))))
            }
            ExprKind::GenericCall { callee, type_args, args } => {
                let type_args: Vec<Ty> = type_args
                    .iter()
                    .map(|t| self.resolve_ty(t, &self.current_subst.clone()))
                    .collect();
                let args: Vec<Expr> = args.into_iter().map(|a| self.transform_expr(a)).collect();
                if let Some((en, variant)) = callee.split_once('.') {
                    if self.generic_enums.contains_key(en) {
                        let concrete = self.instantiate_enum(en, &type_args, span);
                        let ccallee = format!("{}.{}", concrete, variant);
                        return Expr {
                            kind: ExprKind::Call { callee: ccallee, module: None, args },
                            span,
                        };
                    }
                    ExprKind::Call { callee, module: None, args }
                } else if self.generic_fns.contains_key(&callee) {
                    if let Some((concrete, _, _)) = self.instantiate_fn(&callee, &type_args, span) {
                        ExprKind::Call { callee: concrete, module: None, args }
                    } else {
                        ExprKind::Call { callee, module: None, args }
                    }
                } else {
                    self.diags.push(diag(
                        "E273",
                        format!("'{}' is not a generic function", callee),
                        span,
                        None,
                        self.file,
                    ));
                    ExprKind::Call { callee, module: None, args }
                }
            }
            ExprKind::GenericStructLit { name, type_args, fields } => {
                let type_args: Vec<Ty> = type_args
                    .iter()
                    .map(|t| self.resolve_ty(t, &self.current_subst.clone()))
                    .collect();
                let fields: Vec<(String, Expr)> = fields
                    .into_iter()
                    .map(|(n, v)| (n, self.transform_expr(v)))
                    .collect();
                if self.generic_structs.contains_key(&name) {
                    let concrete = self.instantiate_struct(&name, &type_args, span);
                    ExprKind::StructLit { name: concrete, fields }
                } else if let Some((en, _)) = name.split_once('.') {
                    if self.generic_enums.contains_key(en) {
                        let concrete = self.instantiate_enum(en, &type_args, span);
                        ExprKind::StructLit { name: name.replacen(en, &concrete, 1), fields }
                    } else {
                        ExprKind::StructLit { name, fields }
                    }
                } else {
                    self.diags.push(diag(
                        "E273",
                        format!("'{}' is not a generic struct", name),
                        span,
                        None,
                        self.file,
                    ));
                    ExprKind::StructLit { name, fields }
                }
            }
            ExprKind::GenericValue { name, type_args, member } => {
                let type_args: Vec<Ty> = type_args
                    .iter()
                    .map(|t| self.resolve_ty(t, &self.current_subst.clone()))
                    .collect();
                if self.generic_enums.contains_key(&name) {
                    let concrete = self.instantiate_enum(&name, &type_args, span);
                    if let Some(m) = member {
                        ExprKind::Field {
                            base: Box::new(Expr {
                                kind: ExprKind::Ident(concrete),
                                span,
                            }),
                            name: m,
                        }
                    } else {
                        ExprKind::Ident(concrete)
                    }
                } else if let Some(m) = member {
                    ExprKind::Field {
                        base: Box::new(Expr { kind: ExprKind::Ident(name), span }),
                        name: m,
                    }
                } else {
                    ExprKind::Ident(name)
                }
            }
            ExprKind::Lambda { params, ret, body } => {
                let subst = self.current_subst.clone();
                let params: Vec<(String, Option<Ty>)> = params
                    .into_iter()
                    .map(|(n, t)| (n, t.map(|t| self.resolve_ty(&t, &subst))))
                    .collect();
                let ret = ret.map(|t| self.resolve_ty(&t, &self.current_subst.clone()));
                let saved = self.locals.clone();
                for (n, t) in &params {
                    if let Some(t) = t {
                        self.locals.insert(n.clone(), t.clone());
                    }
                }
                let body = self.scope_block(body);
                self.locals = saved;
                ExprKind::Lambda { params, ret, body }
            }
            ExprKind::ThreadSpawn(n) => ExprKind::ThreadSpawn(n),
            ExprKind::MacroCall { name, args } => {
                let args = args.into_iter().map(|a| self.transform_expr(a)).collect();
                ExprKind::MacroCall { name, args }
            }
        };
        Expr { kind, span }
    }
}

impl<'a> Mono<'a> {
    fn rewrite_pat_for_scrutinee(&self, pat: Pat, scrut: &Option<Ty>) -> Pat {
        if let Some(Ty::Named { name, args, .. }) = scrut {
            if args.is_empty() {
                if let Some(orig) = self.enum_original.get(name) {
                    return rewrite_pat_qual(pat, name, orig);
                }
            }
        }
        pat
    }

    fn collect_pat_vars(&self, pat: &Pat, scrut: &Option<Ty>, out: &mut Vec<(String, Ty)>) {
        match pat {
            Pat::Ident(n) => {
                if n != "_" {
                    out.push((n.clone(), scrut.clone().unwrap_or(Ty::Unit)));
                }
            }
            Pat::Variant { qualifier, name, fields } => {
                let ename = match scrut {
                    Some(Ty::Named { name, .. }) => Some(name.clone()),
                    _ => qualifier.clone(),
                };
                let vfields = ename
                    .as_ref()
                    .and_then(|e| self.enum_variants.get(e))
                    .and_then(|vs| vs.iter().find(|(vn, _)| vn == name))
                    .map(|(_, f)| f.clone());
                match (fields, vfields) {
                    (PatFields::Tuple(ps), Some(VariantFields::Tuple(ts))) => {
                        for (p, t) in ps.iter().zip(ts.iter()) {
                            self.collect_pat_vars(p, &Some(t.clone()), out);
                        }
                    }
                    (PatFields::Named(fs), Some(VariantFields::Named(defs))) => {
                        for (n, p) in fs {
                            let t = defs
                                .iter()
                                .find(|(dn, _)| dn == n)
                                .map(|(_, t)| t.clone());
                            self.collect_pat_vars(p, &t, out);
                        }
                    }
                    (PatFields::Tuple(ps), _) => {
                        for p in ps {
                            self.collect_pat_vars(p, &None, out);
                        }
                    }
                    (PatFields::Named(fs), _) => {
                        for (_, p) in fs {
                            self.collect_pat_vars(p, &None, out);
                        }
                    }
                    (PatFields::None, _) => {}
                }
            }
            _ => {}
        }
    }

    fn infer_generic_call_args(&self, callee: &str, args: &[Expr]) -> Option<Vec<Ty>> {
        let decl = self.generic_fns.get(callee)?;
        let params: HashSet<String> = decl.type_params.iter().map(|p| p.name.clone()).collect();
        let mut map = HashMap::new();
        for ((_, pty), arg) in decl.params.iter().zip(args.iter()) {
            if let Some(aty) = self.infer_expr_ty(arg) {
                let aty = self.normalize_inst_ty(&aty);
                unify_type_params(pty, &aty, &params, &mut map);
            }
        }
        let mut out = Vec::new();
        for p in &decl.type_params {
            out.push(map.get(&p.name).cloned()?);
        }
        Some(out)
    }

    fn infer_generic_struct_args(&self, name: &str, fields: &[(String, Expr)]) -> Option<Vec<Ty>> {
        let decl = self.generic_structs.get(name)?;
        let params: HashSet<String> = decl.type_params.iter().cloned().collect();
        let mut map = HashMap::new();
        for (fname, fty) in &decl.fields {
            if let Some((_, expr)) = fields.iter().find(|(n, _)| n == fname) {
                if let Some(aty) = self.infer_expr_ty(expr) {
                    let aty = self.normalize_inst_ty(&aty);
                    unify_type_params(fty, &aty, &params, &mut map);
                }
            }
        }
        let mut out = Vec::new();
        for p in &decl.type_params {
            out.push(map.get(p).cloned()?);
        }
        Some(out)
    }

    fn infer_expr_ty(&self, e: &Expr) -> Option<Ty> {
        self.infer_expr_ty_env(e, &self.locals)
    }

    fn infer_expr_ty_env(&self, e: &Expr, env: &HashMap<String, Ty>) -> Option<Ty> {
        match &e.kind {
            ExprKind::Int(_) => Some(Ty::Int),
            ExprKind::Float(_) => Some(Ty::Float),
            ExprKind::Str(_) => Some(Ty::Str),
            ExprKind::Bool(_) => Some(Ty::Bool),
            ExprKind::Unit => Some(Ty::Unit),
            ExprKind::Ident(n) => env.get(n).cloned(),
            ExprKind::Unary(UnOp::Neg, a) => self.infer_expr_ty_env(a, env),
            ExprKind::Unary(UnOp::Not, _) => Some(Ty::Bool),
            ExprKind::Binary(op, a, b, _) => infer_binary_ty(
                op,
                self.infer_expr_ty_env(a, env),
                self.infer_expr_ty_env(b, env),
            ),
            ExprKind::Cast(_, t, _) => Some(t.clone()),
            ExprKind::Call { callee, module, args } => {
                if let Some(m) = module {
                    if let Some(t) = module_call_ret(m, callee) {
                        return Some(t);
                    }
                }
                if module.is_none() {
                    if let Some((en, variant)) = callee.split_once('.') {
                        if let Some(t) = module_call_ret(en, variant) {
                            return Some(t);
                        }
                        if en == "Option" {
                            if variant == "Some" {
                                let inner = args
                                    .first()
                                    .and_then(|a| self.infer_expr_ty_env(a, env))
                                    .unwrap_or(Ty::Unit);
                                return Some(Ty::Named {
                                    name: "Option".into(),
                                    args: vec![inner],
                                    span: e.span,
                                });
                            }
                            return Some(Ty::Named {
                                name: "Option".into(),
                                args: vec![Ty::Unit],
                                span: e.span,
                            });
                        }
                        if en == "Result" {
                            let ok = if variant == "Ok" {
                                args.first()
                                    .and_then(|a| self.infer_expr_ty_env(a, env))
                                    .unwrap_or(Ty::Unit)
                            } else {
                                Ty::Unit
                            };
                            let err = if variant == "Err" {
                                args.first()
                                    .and_then(|a| self.infer_expr_ty_env(a, env))
                                    .unwrap_or(Ty::Unit)
                            } else {
                                Ty::Unit
                            };
                            return Some(Ty::Named {
                                name: "Result".into(),
                                args: vec![ok, err],
                                span: e.span,
                            });
                        }
                        if self.enum_variants.contains_key(en) {
                            return Some(Ty::Named {
                                name: en.to_string(),
                                args: vec![],
                                span: e.span,
                            });
                        }
                    }
                    if let Some(r) = self.fn_ret.get(callee) {
                        return Some(r.clone());
                    }
                }
                None
            }
            ExprKind::MethodCall { recv, name, args, .. } => {
                if let ExprKind::Ident(rn) = &recv.kind {
                    if let Some(t) = module_call_ret(rn, name) {
                        return Some(t);
                    }
                    if rn == "thread" {
                        return match name.as_str() {
                            "spawn" => Some(Ty::Int),
                            "join" => Some(Ty::Unit),
                            _ => None,
                        };
                    }
                    if rn == "net" {
                        return match name.as_str() {
                            "tcp_connect" | "tcp_listen" | "accept" | "send" | "recv" => {
                                Some(Ty::Int)
                            }
                            "close" => Some(Ty::Unit),
                            _ => None,
                        };
                    }
                    if rn == "time" {
                        return match name.as_str() {
                            "clock_ms" | "now_ms" | "random" => Some(Ty::Int),
                            "sleep_ms" => Some(Ty::Unit),
                            _ => None,
                        };
                    }
                }
                let rt = self.infer_expr_ty_env(recv, env);
                if let Some(t) = &rt {
                    let t = &self.canonical_ty(t);
                    let key = type_key(t);
                    for (tr, m) in &self.trait_methods {
                        if m == name {
                            if let Some(fname) =
                                self.impl_methods.get(&(tr.clone(), key.clone(), name.clone()))
                            {
                                if let Some(r) = self.fn_ret.get(fname) {
                                    return Some(r.clone());
                                }
                            }
                        }
                    }
                    if name == "ok_or" {
                        if let Ty::Named { name: tn, args: targs, .. } = t {
                            if tn == "Option" && targs.len() == 1 {
                                let err = args
                                    .first()
                                    .and_then(|a| self.infer_expr_ty_env(a, env))
                                    .unwrap_or(Ty::Unit);
                                return Some(Ty::Named {
                                    name: "Result".into(),
                                    args: vec![targs[0].clone(), err],
                                    span: e.span,
                                });
                            }
                        }
                    }
                    if name == "unwrap_err" {
                        if let Ty::Named { name: tn, args: targs, .. } = t {
                            if tn == "Result" && targs.len() == 2 {
                                return Some(targs[1].clone());
                            }
                        }
                    }
                    if let Some(r) = method_ret_ty(t, name) {
                        return Some(r);
                    }
                    if name == "to_str" {
                        return Some(Ty::Str);
                    }
                    if matches!(name.as_str(), "is_empty" | "contains" | "has") {
                        return Some(Ty::Bool);
                    }
                    if matches!(name.as_str(), "push" | "clear" | "set" | "insert") {
                        return Some(Ty::Unit);
                    }
                    if name == "clone" {
                        return Some(t.clone());
                    }
                }
                match name.as_str() {
                    "len" => Some(Ty::Int),
                    "to_str" => Some(Ty::Str),
                    "is_empty" => Some(Ty::Bool),
                    "clone" => self.infer_expr_ty_env(recv, env),
                    _ => None,
                }
            }
            ExprKind::Index { base, .. } => match self.infer_expr_ty_env(base, env) {
                Some(Ty::Array(inner)) | Some(Ty::Fixed(inner, _)) => Some(*inner),
                Some(Ty::Str) => Some(Ty::U8),
                _ => None,
            },
            ExprKind::Try { expr, .. } => match self.infer_expr_ty_env(expr, env) {
                Some(Ty::Named { name, args, .. }) if name == "Option" => args.first().cloned(),
                Some(Ty::Named { name, args, .. }) if name == "Result" => args.first().cloned(),
                other => other,
            },
            ExprKind::Field { base, name } => {
                if let ExprKind::Ident(en) = &base.kind {
                    if self.enum_variants.contains_key(en) {
                        return Some(Ty::Named {
                            name: en.clone(),
                            args: vec![],
                            span: e.span,
                        });
                    }
                }
                let bt = self.canonical_ty(&self.infer_expr_ty_env(base, env)?);
                if let Ty::Named { name: sname, .. } = bt {
                    if let Some(fields) = self.struct_fields.get(&sname) {
                        return fields.get(name).cloned();
                    }
                }
                None
            }
            ExprKind::StructLit { name, .. } => {
                if let Some((en, _)) = name.split_once('.') {
                    return Some(Ty::Named {
                        name: en.to_string(),
                        args: vec![],
                        span: e.span,
                    });
                }
                if self.struct_fields.contains_key(name) {
                    return Some(Ty::Named {
                        name: name.clone(),
                        args: vec![],
                        span: e.span,
                    });
                }
                None
            }
            ExprKind::ArrayLit(xs) => {
                let inner = xs
                    .first()
                    .and_then(|x| self.infer_expr_ty_env(x, env))
                    .unwrap_or(Ty::Unit);
                Some(Ty::Array(Box::new(inner)))
            }
            ExprKind::ArrayRepeat { value, .. } => {
                let inner = self
                    .infer_expr_ty_env(value, env)
                    .unwrap_or(Ty::Unit);
                Some(Ty::Array(Box::new(inner)))
            }
            ExprKind::Match { arms, .. } => {
                arms.first().and_then(|a| self.infer_expr_ty_env(&a.body, env))
            }
            ExprKind::If { then, else_, .. } => {
                self.infer_block_tail(then, env)
                    .or_else(|| else_.as_ref().and_then(|e| self.infer_expr_ty_env(e, env)))
            }
            ExprKind::Block(b) => self.infer_block_tail(b, env),
            ExprKind::Lambda { params, ret, body } => {
                let mut ps = Vec::new();
                for (_, t) in params {
                    ps.push(t.clone()?);
                }
                let mut env2 = env.clone();
                for (n, t) in params {
                    if let Some(t) = t {
                        env2.insert(n.clone(), t.clone());
                    }
                }
                let r = match ret {
                    Some(t) => t.clone(),
                    None => self.infer_block_tail(body, &env2).unwrap_or(Ty::Unit),
                };
                Some(Ty::Fn(ps, Box::new(r)))
            }
            ExprKind::ThreadSpawn(_) => Some(Ty::Int),
            ExprKind::Assign { .. } | ExprKind::Return(_) => Some(Ty::Unit),
            ExprKind::GenericCall { .. }
            | ExprKind::GenericStructLit { .. }
            | ExprKind::GenericValue { .. }
            | ExprKind::MacroCall { .. } => None,
        }
    }

    fn infer_block_tail(&self, b: &Block, env: &HashMap<String, Ty>) -> Option<Ty> {
        let mut env2 = env.clone();
        for (i, s) in b.iter().enumerate() {
            match s {
                Stmt::Let { name, ty, init, .. } => {
                    let t = ty
                        .clone()
                        .or_else(|| self.infer_expr_ty_env(init, &env2));
                    if let Some(t) = t {
                        env2.insert(name.clone(), t);
                    }
                }
                Stmt::Expr { expr, semi } => {
                    if i + 1 == b.len() && !semi {
                        return self.infer_expr_ty_env(expr, &env2);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn lift_thread(&mut self, args: Vec<Expr>, span: Span) -> Expr {
        if args.len() != 1 {
            self.diags.push(diag(
                "E267",
                "thread.spawn expects exactly one closure argument".into(),
                span,
                None,
                self.file,
            ));
            return Expr { kind: ExprKind::ThreadSpawn(String::new()), span };
        }
        let mut it = args.into_iter();
        let arg = it.next().unwrap();
        let Expr { kind, span: lspan } = arg;
        let (params, ret, body) = match kind {
            ExprKind::Lambda { params, ret, body } => (params, ret, body),
            _ => {
                self.diags.push(diag(
                    "E267",
                    "thread.spawn expects a closure: thread.spawn(|| { ... })".into(),
                    lspan,
                    None,
                    self.file,
                ));
                return Expr { kind: ExprKind::ThreadSpawn(String::new()), span };
            }
        };
        if !params.is_empty() {
            self.diags.push(diag(
                "E267",
                "thread.spawn closure must take no parameters".into(),
                lspan,
                None,
                self.file,
            ));
        }
        if let Some(t) = &ret {
            if !matches!(t, Ty::Unit) {
                self.diags.push(diag(
                    "E267",
                    "thread.spawn closure must return unit".into(),
                    lspan,
                    None,
                    self.file,
                ));
            }
        }
        let mut bound = HashSet::new();
        let mut captures = self.free_vars_block(&body, &mut bound);
        captures.retain(|n| !self.is_global_name(n));
        if !captures.is_empty() {
            let mut names: Vec<String> = captures.into_iter().collect();
            names.sort();
            self.diags.push(diag(
                "E267",
                format!(
                    "thread.spawn closure cannot capture outer variables: {}",
                    names.join(", ")
                ),
                lspan,
                Some("captured values cannot cross into a spawned thread; use literals inside the closure or communicate through files, sockets, or another explicit channel"),
                self.file,
            ));
        }
        // Pick a name that cannot collide with a user-defined function (a
        // user is free to declare `fn __thread_fn_0()`).
        let name = loop {
            let candidate = format!("__thread_fn_{}", self.next_anon);
            self.next_anon += 1;
            if !self.fn_ret.contains_key(&candidate)
                && !self.fn_params.contains_key(&candidate)
                && !self.generic_fns.contains_key(&candidate)
            {
                break candidate;
            }
        };
        let f = FnDecl {
            name: name.clone(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Ty::Unit,
            requires: Vec::new(),
            ensures: Vec::new(),
            body: Some(body),
            span,
            export: false,
        };
        self.work.push(f);
        Expr { kind: ExprKind::ThreadSpawn(name), span }
    }

    fn is_global_name(&self, n: &str) -> bool {
        self.fn_ret.contains_key(n)
            || self.fn_params.contains_key(n)
            || self.generic_fns.contains_key(n)
            || self.struct_fields.contains_key(n)
            || self.enum_variants.contains_key(n)
            || self.generic_structs.contains_key(n)
            || self.generic_enums.contains_key(n)
            || matches!(
                n,
                "Option"
                    | "Result"
                    | "Some"
                    | "None"
                    | "Ok"
                    | "Err"
                    | "Map"
                    | "math"
                    | "json"
                    | "fs"
                    | "os"
                    | "time"
                    | "cli"
                    | "thread"
                    | "net"
            )
    }

    fn free_vars_stmt(
        &self,
        s: &Stmt,
        bound: &mut HashSet<String>,
        out: &mut HashSet<String>,
    ) {
        match s {
            Stmt::Let { name, init, .. } => {
                self.free_vars_expr(init, bound, out);
                bound.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                self.free_vars_expr(target, bound, out);
                self.free_vars_expr(value, bound, out);
            }
            Stmt::Expr { expr, .. } => self.free_vars_expr(expr, bound, out),
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.free_vars_expr(v, bound, out);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::While { cond, body, .. } => {
                self.free_vars_expr(cond, bound, out);
                let mut inner = bound.clone();
                self.free_vars_block_into(body, &mut inner, out);
            }
            Stmt::For { name, from, to, iter, body, .. } => {
                self.free_vars_expr(from, bound, out);
                if let Some(t) = to {
                    self.free_vars_expr(t, bound, out);
                }
                if let Some(it) = iter {
                    self.free_vars_expr(it, bound, out);
                }
                let mut inner = bound.clone();
                inner.insert(name.clone());
                self.free_vars_block_into(body, &mut inner, out);
            }
            Stmt::Loop { body, .. } => {
                let mut inner = bound.clone();
                self.free_vars_block_into(body, &mut inner, out);
            }
            Stmt::If { cond, then, else_, .. } => {
                self.free_vars_expr(cond, bound, out);
                let mut t = bound.clone();
                self.free_vars_block_into(then, &mut t, out);
                if let Some(e) = else_ {
                    let mut e2 = bound.clone();
                    self.free_vars_block_into(e, &mut e2, out);
                }
            }
            Stmt::Block { body, .. } => {
                let mut inner = bound.clone();
                self.free_vars_block_into(body, &mut inner, out);
            }
        }
    }

    fn free_vars_block_into(
        &self,
        b: &Block,
        bound: &mut HashSet<String>,
        out: &mut HashSet<String>,
    ) {
        for s in b {
            self.free_vars_stmt(s, bound, out);
        }
    }

    fn free_vars_block(&self, b: &Block, bound: &mut HashSet<String>) -> HashSet<String> {
        let mut out = HashSet::new();
        self.free_vars_block_into(b, bound, &mut out);
        out.retain(|n| !bound.contains(n));
        out
    }

    fn free_vars_expr(
        &self,
        e: &Expr,
        bound: &mut HashSet<String>,
        out: &mut HashSet<String>,
    ) {
        match &e.kind {
            ExprKind::Ident(n) => {
                if !bound.contains(n) {
                    out.insert(n.clone());
                }
            }
            ExprKind::Unary(_, a) => self.free_vars_expr(a, bound, out),
            ExprKind::Binary(_, a, b, _) => {
                self.free_vars_expr(a, bound, out);
                self.free_vars_expr(b, bound, out);
            }
            ExprKind::Cast(a, _, _) => self.free_vars_expr(a, bound, out),
            ExprKind::Call { args, .. } => {
                for a in args {
                    self.free_vars_expr(a, bound, out);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.free_vars_expr(recv, bound, out);
                for a in args {
                    self.free_vars_expr(a, bound, out);
                }
            }
            ExprKind::Index { base, index } => {
                self.free_vars_expr(base, bound, out);
                self.free_vars_expr(index, bound, out);
            }
            ExprKind::Try { expr, .. } => self.free_vars_expr(expr, bound, out),
            ExprKind::Field { base, .. } => self.free_vars_expr(base, bound, out),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.free_vars_expr(v, bound, out);
                }
            }
            ExprKind::ArrayLit(xs) => {
                for x in xs {
                    self.free_vars_expr(x, bound, out);
                }
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.free_vars_expr(value, bound, out);
                self.free_vars_expr(count, bound, out);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.free_vars_expr(scrutinee, bound, out);
                for arm in arms {
                    let mut inner = bound.clone();
                    let mut names = Vec::new();
                    pat_bound_names(&arm.pat, &mut names);
                    for n in names {
                        inner.insert(n);
                    }
                    if let Some(g) = &arm.guard {
                        self.free_vars_expr(g, &mut inner, out);
                    }
                    self.free_vars_expr(&arm.body, &mut inner, out);
                }
            }
            ExprKind::If { cond, then, else_ } => {
                self.free_vars_expr(cond, bound, out);
                let mut t = bound.clone();
                self.free_vars_block_into(then, &mut t, out);
                if let Some(e2) = else_ {
                    self.free_vars_expr(e2, bound, out);
                }
            }
            ExprKind::Block(b) => {
                let mut inner = bound.clone();
                self.free_vars_block_into(b, &mut inner, out);
            }
            ExprKind::Assign { target, value, .. } => {
                self.free_vars_expr(target, bound, out);
                self.free_vars_expr(value, bound, out);
            }
            ExprKind::Return(v) => {
                if let Some(v) = v {
                    self.free_vars_expr(v, bound, out);
                }
            }
            ExprKind::Lambda { params, body, .. } => {
                let mut inner = bound.clone();
                for (n, _) in params {
                    inner.insert(n.clone());
                }
                let mut lo = HashSet::new();
                self.free_vars_block_into(body, &mut inner, &mut lo);
                for n in lo {
                    if !bound.contains(&n) {
                        out.insert(n);
                    }
                }
            }
            ExprKind::GenericCall { args, .. } => {
                for a in args {
                    self.free_vars_expr(a, bound, out);
                }
            }
            ExprKind::GenericStructLit { fields, .. } => {
                for (_, v) in fields {
                    self.free_vars_expr(v, bound, out);
                }
            }
            ExprKind::ThreadSpawn(_) => {}
            _ => {}
        }
    }
}

fn rewrite_pat_qual(pat: Pat, concrete: &str, orig: &str) -> Pat {
    match pat {
        Pat::Variant { qualifier, name, fields } => {
            let q = match qualifier {
                Some(q) if q == orig => Some(concrete.to_string()),
                other => other,
            };
            let fields = match fields {
                PatFields::None => PatFields::None,
                PatFields::Tuple(ps) => {
                    PatFields::Tuple(ps.into_iter().map(|p| rewrite_pat_qual(p, concrete, orig)).collect())
                }
                PatFields::Named(fs) => PatFields::Named(
                    fs.into_iter()
                        .map(|(n, p)| (n, rewrite_pat_qual(p, concrete, orig)))
                        .collect(),
                ),
            };
            Pat::Variant { qualifier: q, name, fields }
        }
        other => other,
    }
}

fn pat_bound_names(pat: &Pat, out: &mut Vec<String>) {
    match pat {
        Pat::Ident(n) => {
            if n != "_" {
                out.push(n.clone());
            }
        }
        Pat::Variant { fields, .. } => match fields {
            PatFields::None => {}
            PatFields::Tuple(ps) => {
                for p in ps {
                    pat_bound_names(p, out);
                }
            }
            PatFields::Named(fs) => {
                for (_, p) in fs {
                    pat_bound_names(p, out);
                }
            }
        },
        _ => {}
    }
}

fn unify_type_params(
    pat: &Ty,
    actual: &Ty,
    params: &HashSet<String>,
    out: &mut HashMap<String, Ty>,
) {
    match (pat, actual) {
        (Ty::Named { name, args, .. }, _) if args.is_empty() && params.contains(name) => {
            out.entry(name.clone()).or_insert_with(|| actual.clone());
        }
        (Ty::Array(a), Ty::Array(b)) => unify_type_params(a, b, params, out),
        (Ty::Fixed(a, _), Ty::Fixed(b, _)) => unify_type_params(a, b, params, out),
        (Ty::Named { name: an, args: aa, .. }, Ty::Named { name: bn, args: ba, .. }) => {
            if an == bn && aa.len() == ba.len() {
                for (x, y) in aa.iter().zip(ba.iter()) {
                    unify_type_params(x, y, params, out);
                }
            }
        }
        (Ty::Fn(ap, ar), Ty::Fn(bp, br)) => {
            for (x, y) in ap.iter().zip(bp.iter()) {
                unify_type_params(x, y, params, out);
            }
            unify_type_params(ar, br, params, out);
        }
        _ => {}
    }
}

/* ---------- closure conversion (defunctionalization) ---------- */

fn closure_enum_name(params: &[Ty], ret: &Ty) -> String {
    let mut s = String::from("__Closure");
    for p in params {
        s.push('_');
        s.push_str(&mangle_ty(p));
    }
    s.push_str("_to_");
    s.push_str(&mangle_ty(ret));
    s
}

#[derive(Clone)]
struct ClosureVariant {
    name: String,
    params: Vec<(String, Ty)>,
    ret: Ty,
    captures: Vec<(String, Ty)>,
    body: Block,
}

#[derive(Clone)]
struct ClosureEnum {
    name: String,
    params: Vec<Ty>,
    ret: Ty,
    variants: Vec<ClosureVariant>,
    span: Span,
}

struct ClosureConv<'a> {
    file: &'a str,
    diags: Vec<Diagnostic>,
    enums: HashMap<String, ClosureEnum>,
    lambda_map: HashMap<(String, usize), (String, usize)>,
    lambda_counts: HashMap<String, usize>,
    fn_ret: HashMap<String, Ty>,
    struct_fields: HashMap<String, HashMap<String, Ty>>,
    enum_variants: HashMap<String, Vec<(String, VariantFields)>>,
    builtin_globals: HashSet<String>,
    call_helpers: HashSet<String>,
}

impl<'a> ClosureConv<'a> {
    fn new(prog: &Program, file: &'a str) -> Self {
        let mut fn_ret = HashMap::new();
        for f in &prog.fns {
            fn_ret.insert(f.name.clone(), f.ret.clone());
        }
        let mut struct_fields = HashMap::new();
        for s in &prog.structs {
            let mut fs = HashMap::new();
            for (n, t) in &s.fields {
                fs.insert(n.clone(), t.clone());
            }
            struct_fields.insert(s.name.clone(), fs);
        }
        let mut enum_variants = HashMap::new();
        for e in &prog.enums {
            enum_variants.insert(
                e.name.clone(),
                e.variants.iter().map(|v| (v.name.clone(), v.fields.clone())).collect(),
            );
        }
        let mut builtin_globals = HashSet::new();
        for n in [
            "Option", "Result", "Some", "None", "Ok", "Err", "Map", "math", "json", "fs",
            "os", "time", "cli", "thread", "net",
        ] {
            builtin_globals.insert(n.to_string());
        }
        for f in &prog.fns {
            builtin_globals.insert(f.name.clone());
        }
        for s in &prog.structs {
            builtin_globals.insert(s.name.clone());
        }
        for e in &prog.enums {
            builtin_globals.insert(e.name.clone());
        }
        ClosureConv {
            file,
            diags: Vec::new(),
            enums: HashMap::new(),
            lambda_map: HashMap::new(),
            lambda_counts: HashMap::new(),
            fn_ret,
            struct_fields,
            enum_variants,
            builtin_globals,
            call_helpers: HashSet::new(),
        }
    }

    fn ensure_enum(&mut self, params: &[Ty], ret: &Ty, span: Span) -> String {
        let cparams: Vec<Ty> = params.iter().map(|p| self.convert_ty(p, span)).collect();
        let cret = self.convert_ty(ret, span);
        let base = closure_enum_name(&cparams, &cret);
        // `ensure_enum` may be called repeatedly for the same signature, so
        // reuse an enum we generated earlier. Never reuse a user-defined
        // global: a user may declare `enum __Closure_int_to_int`, and the
        // generated enum must not silently rename or merge with it.
        let mut name = base.clone();
        let mut suffix = 0usize;
        while self.builtin_globals.contains(&name) || self.enums.contains_key(&name) {
            if let Some(info) = self.enums.get(&name) {
                if info.params == cparams && info.ret == cret {
                    return name;
                }
            }
            suffix += 1;
            name = format!("{}_{}", base, suffix);
        }
        self.enums.insert(name.clone(), ClosureEnum {
            name: name.clone(),
            params: cparams,
            ret: cret,
            variants: Vec::new(),
            span,
        });
        name
    }

    fn is_global(&self, n: &str) -> bool {
        self.builtin_globals.contains(n)
            || self.fn_ret.contains_key(n)
            || self.struct_fields.contains_key(n)
            || self.enum_variants.contains_key(n)
            || self.enums.contains_key(n)
    }

    fn run(mut self, prog: &mut Program) -> Vec<Diagnostic> {
        let mut fns = std::mem::take(&mut prog.fns);
        // Pass 1: discover lambdas and build closure variants.
        for f in &mut fns {
            let mut env = HashMap::new();
            for (n, t) in &f.params {
                env.insert(n.clone(), t.clone());
            }
            self.discover_fn(f, &mut env);
        }
        // Pass 2: rewrite functions and types.
        for f in &mut fns {
            let mut env = HashMap::new();
            for (n, t) in &f.params {
                env.insert(n.clone(), t.clone());
            }
            self.rewrite_fn(f, &mut env);
        }
        // Rewrite closure variant bodies with params + captures in scope.
        let mut names: Vec<String> = self.enums.keys().cloned().collect();
        names.sort();
        for name in names {
            let Some(info) = self.enums.get(&name).cloned() else { continue };
            let mut new_variants = Vec::with_capacity(info.variants.len());
            for v in info.variants {
                let mut env = HashMap::new();
                for (n, t) in &v.params {
                    env.insert(n.clone(), t.clone());
                }
                for (n, t) in &v.captures {
                    env.insert(n.clone(), t.clone());
                }
                let mut counter = 0usize;
                let fname = format!("__lambda_{}_{}", name, v.name);
                let body = self.rewrite_block(v.body.clone(), &mut env, &fname, &mut counter);
                new_variants.push(ClosureVariant {
                    name: v.name,
                    params: v.params,
                    ret: v.ret,
                    captures: v.captures,
                    body,
                });
            }
            if let Some(info) = self.enums.get_mut(&name) {
                info.variants = new_variants;
            }
        }
        // Emit closure enum declarations. Converting capture types may add
        // further closure enums (e.g. a closure field of function type).
        let mut emitted: HashSet<String> = HashSet::new();
        loop {
            let pending: Vec<String> = self
                .enums
                .keys()
                .filter(|n| !emitted.contains(*n))
                .cloned()
                .collect();
            if pending.is_empty() {
                break;
            }
            for name in pending {
                let info = self.enums.get(&name).cloned().unwrap();
                for v in &info.variants {
                    for (_, t) in &v.captures {
                        let _ = self.convert_ty(t, Span { start: 0, end: 0, line: 1, col: 1 });
                    }
                }
                emitted.insert(name);
            }
        }
        let mut enums: Vec<String> = self.enums.keys().cloned().collect();
        enums.sort();
        for name in enums {
            let info = self.enums.get(&name).cloned().unwrap();
            let variants: Vec<VariantDecl> = info
                .variants
                .iter()
                .map(|v| {
                    let fields = v
                        .captures
                        .iter()
                        .map(|(n, t)| {
                            (
                                n.clone(),
                                self.convert_ty(t, Span { start: 0, end: 0, line: 1, col: 1 }),
                            )
                        })
                        .collect();
                    VariantDecl {
                        name: v.name.clone(),
                        fields: VariantFields::Named(fields),
                    }
                })
                .collect();
            prog.enums.push(EnumDecl {
                name: info.name.clone(),
                type_params: Vec::new(),
                variants,
                span: info.span,
            });
        }
        prog.fns = fns;
        self.build_call_helpers(prog);
        self.diags
    }

    /* ---------- inference for closure return/capture typing ---------- */

    fn infer(&self, e: &Expr, env: &HashMap<String, Ty>) -> Option<Ty> {
        match &e.kind {
            ExprKind::Int(_) => Some(Ty::Int),
            ExprKind::Float(_) => Some(Ty::Float),
            ExprKind::Str(_) => Some(Ty::Str),
            ExprKind::Bool(_) => Some(Ty::Bool),
            ExprKind::Unit => Some(Ty::Unit),
            ExprKind::Ident(n) => env.get(n).cloned(),
            ExprKind::Unary(UnOp::Neg, a) => self.infer(a, env),
            ExprKind::Unary(UnOp::Not, _) => Some(Ty::Bool),
            ExprKind::Binary(op, a, b, _) => infer_binary_ty(
                op,
                self.infer(a, env),
                self.infer(b, env),
            ),
            ExprKind::Cast(_, t, _) => Some(t.clone()),
            ExprKind::Call { callee, module, args } => {
                if let Some(m) = module {
                    if let Some(t) = module_call_ret(m, callee) {
                        return Some(t);
                    }
                }
                if module.is_none() {
                    if let Some((en, v)) = callee.split_once('.') {
                        if let Some(t) = module_call_ret(en, v) {
                            return Some(t);
                        }
                        if en == "Option" {
                            let inner = if v == "Some" {
                                args.first().and_then(|a| self.infer(a, env)).unwrap_or(Ty::Unit)
                            } else {
                                Ty::Unit
                            };
                            return Some(Ty::Named {
                                name: "Option".into(),
                                args: vec![inner],
                                span: e.span,
                            });
                        }
                        if en == "Result" {
                            let ok = if v == "Ok" {
                                args.first().and_then(|a| self.infer(a, env)).unwrap_or(Ty::Unit)
                            } else {
                                Ty::Unit
                            };
                            let er = if v == "Err" {
                                args.first().and_then(|a| self.infer(a, env)).unwrap_or(Ty::Unit)
                            } else {
                                Ty::Unit
                            };
                            return Some(Ty::Named {
                                name: "Result".into(),
                                args: vec![ok, er],
                                span: e.span,
                            });
                        }
                        if self.enum_variants.contains_key(en) {
                            return Some(Ty::Named {
                                name: en.to_string(),
                                args: vec![],
                                span: e.span,
                            });
                        }
                    }
                    if let Some(r) = self.fn_ret.get(callee) {
                        return Some(r.clone());
                    }
                }
                None
            }
            ExprKind::MethodCall { recv, name, args, .. } => {
                if let ExprKind::Ident(rn) = &recv.kind {
                    if let Some(t) = module_call_ret(rn, name) {
                        return Some(t);
                    }
                    if rn == "thread" {
                        return match name.as_str() {
                            "spawn" => Some(Ty::Int),
                            "join" => Some(Ty::Unit),
                            _ => None,
                        };
                    }
                    if rn == "net" {
                        return match name.as_str() {
                            "tcp_connect" | "tcp_listen" | "accept" | "send" | "recv" => {
                                Some(Ty::Int)
                            }
                            "close" => Some(Ty::Unit),
                            _ => None,
                        };
                    }
                    if rn == "time" {
                        return match name.as_str() {
                            "clock_ms" | "now_ms" | "random" => Some(Ty::Int),
                            "sleep_ms" => Some(Ty::Unit),
                            _ => None,
                        };
                    }
                }
                match self.infer(recv, env) {
                    Some(t) => {
                        if name == "ok_or" {
                            if let Ty::Named { name: tn, args: targs, .. } = &t {
                                if tn == "Option" && targs.len() == 1 {
                                    let err = args
                                        .first()
                                        .and_then(|a| self.infer(a, env))
                                        .unwrap_or(Ty::Unit);
                                    return Some(Ty::Named {
                                        name: "Result".into(),
                                        args: vec![targs[0].clone(), err],
                                        span: e.span,
                                    });
                                }
                            }
                        }
                        if name == "unwrap_err" {
                            if let Ty::Named { name: tn, args: targs, .. } = &t {
                                if tn == "Result" && targs.len() == 2 {
                                    return Some(targs[1].clone());
                                }
                            }
                        }
                        if let Some(r) = method_ret_ty(&t, name) {
                            return Some(r);
                        }
                        match name.as_str() {
                            "clone" => Some(t),
                            "to_str" => Some(Ty::Str),
                            "is_empty" | "contains" | "has" => Some(Ty::Bool),
                            "push" | "clear" | "set" | "insert" => Some(Ty::Unit),
                            "len" => Some(Ty::Int),
                            _ => None,
                        }
                    }
                    None => match name.as_str() {
                        "len" => Some(Ty::Int),
                        "to_str" => Some(Ty::Str),
                        "is_empty" => Some(Ty::Bool),
                        _ => None,
                    },
                }
            }
            ExprKind::Index { base, .. } => match self.infer(base, env) {
                Some(Ty::Array(inner)) | Some(Ty::Fixed(inner, _)) => Some(*inner),
                _ => None,
            },
            ExprKind::Try { expr, .. } => match self.infer(expr, env) {
                Some(Ty::Named { name, args, .. }) if name == "Option" || name == "Result" => {
                    args.first().cloned()
                }
                other => other,
            },
            ExprKind::Field { base, name } => {
                if let ExprKind::Ident(en) = &base.kind {
                    if self.enum_variants.contains_key(en) {
                        return Some(Ty::Named { name: en.clone(), args: vec![], span: e.span });
                    }
                }
                let bt = self.infer(base, env)?;
                if let Ty::Named { name: sname, .. } = bt {
                    if let Some(fields) = self.struct_fields.get(&sname) {
                        return fields.get(name).cloned();
                    }
                }
                None
            }
            ExprKind::StructLit { name, .. } => {
                if let Some((en, _)) = name.split_once('.') {
                    return Some(Ty::Named { name: en.to_string(), args: vec![], span: e.span });
                }
                if self.struct_fields.contains_key(name) {
                    return Some(Ty::Named { name: name.clone(), args: vec![], span: e.span });
                }
                None
            }
            ExprKind::ArrayLit(xs) => {
                let inner = xs.first().and_then(|x| self.infer(x, env)).unwrap_or(Ty::Unit);
                Some(Ty::Array(Box::new(inner)))
            }
            ExprKind::ArrayRepeat { value, .. } => {
                let inner = self.infer(value, env).unwrap_or(Ty::Unit);
                Some(Ty::Array(Box::new(inner)))
            }
            ExprKind::Match { arms, .. } => arms.first().and_then(|a| self.infer(&a.body, env)),
            ExprKind::If { then, else_, .. } => {
                self.infer_block(then, env)
                    .or_else(|| else_.as_ref().and_then(|e| self.infer(e, env)))
            }
            ExprKind::Block(b) => self.infer_block(b, env),
            ExprKind::ThreadSpawn(_) => Some(Ty::Int),
            ExprKind::Assign { .. } | ExprKind::Return(_) => Some(Ty::Unit),
            ExprKind::Lambda { params, ret, body } => {
                let mut ps = Vec::new();
                let mut env2 = env.clone();
                for (n, t) in params {
                    ps.push(t.clone()?);
                    if let Some(t) = t {
                        env2.insert(n.clone(), t.clone());
                    }
                }
                let r = match ret {
                    Some(t) => t.clone(),
                    None => self.infer_block(body, &env2).unwrap_or(Ty::Unit),
                };
                Some(Ty::Fn(ps, Box::new(r)))
            }
            _ => None,
        }
    }

    fn infer_block(&self, b: &Block, env: &HashMap<String, Ty>) -> Option<Ty> {
        let mut env2 = env.clone();
        for (i, s) in b.iter().enumerate() {
            match s {
                Stmt::Let { name, ty, init, .. } => {
                    let t = ty.clone().or_else(|| self.infer(init, &env2));
                    if let Some(t) = t {
                        env2.insert(name.clone(), t);
                    }
                }
                Stmt::Expr { expr, semi } => {
                    if i + 1 == b.len() && !semi {
                        return self.infer(expr, &env2);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /* ---------- pass 1: discovery ---------- */

    fn discover_fn(&mut self, f: &FnDecl, env: &mut HashMap<String, Ty>) {
        let mut idx = 0usize;
        for e in &f.requires {
            self.discover_expr(e, env, &f.name, &mut idx);
        }
        for e in &f.ensures {
            self.discover_expr(e, env, &f.name, &mut idx);
        }
        if let Some(b) = &f.body {
            self.discover_block(b, env, &f.name, &mut idx);
        }
    }

    fn discover_block(
        &mut self,
        b: &Block,
        env: &HashMap<String, Ty>,
        fname: &str,
        idx: &mut usize,
    ) {
        let mut env2 = env.clone();
        for s in b {
            match s {
                Stmt::Let { name, ty, init, .. } => {
                    self.discover_expr(init, &env2, fname, idx);
                    let t = ty.clone().or_else(|| self.infer(init, &env2));
                    if let Some(t) = t {
                        env2.insert(name.clone(), t);
                    }
                }
                Stmt::Assign { target, value, .. } => {
                    self.discover_expr(target, &env2, fname, idx);
                    self.discover_expr(value, &env2, fname, idx);
                }
                Stmt::Expr { expr, .. } => self.discover_expr(expr, &env2, fname, idx),
                Stmt::Return { value, .. } => {
                    if let Some(v) = value {
                        self.discover_expr(v, &env2, fname, idx);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.discover_expr(cond, &env2, fname, idx);
                    self.discover_block(body, &env2, fname, idx);
                }
                Stmt::For { name, from, to, iter, body, .. } => {
                    self.discover_expr(from, &env2, fname, idx);
                    if let Some(t) = to {
                        self.discover_expr(t, &env2, fname, idx);
                    }
                    let mut e2 = env2.clone();
                    if let Some(it) = iter {
                        self.discover_expr(it, &env2, fname, idx);
                        if let Some(Ty::Array(inner)) = self.infer(it, &env2) {
                            e2.insert(name.clone(), *inner);
                        }
                    } else {
                        e2.insert(name.clone(), Ty::Int);
                    }
                    self.discover_block(body, &e2, fname, idx);
                }
                Stmt::Loop { body, .. } => self.discover_block(body, &env2, fname, idx),
                Stmt::If { cond, then, else_, .. } => {
                    self.discover_expr(cond, &env2, fname, idx);
                    self.discover_block(then, &env2, fname, idx);
                    if let Some(e) = else_ {
                        self.discover_block(e, &env2, fname, idx);
                    }
                }
                Stmt::Block { body, .. } => self.discover_block(body, &env2, fname, idx),
                Stmt::Break { .. } | Stmt::Continue { .. } => {}
            }
        }
    }

    fn discover_expr(
        &mut self,
        e: &Expr,
        env: &HashMap<String, Ty>,
        fname: &str,
        idx: &mut usize,
    ) {
        match &e.kind {
            ExprKind::Lambda { params, ret, body } => {
                let my_idx = *idx;
                *idx += 1;
                let mut ptypes = Vec::new();
                let mut ok = true;
                for (n, t) in params {
                    match t {
                        Some(t) => ptypes.push(t.clone()),
                        None => {
                            ok = false;
                            self.diags.push(diag(
                                "E266",
                                format!("closure parameter '{}' needs a type annotation", n),
                                e.span,
                                Some("write |x: int| ... or pass the closure where a fn type is expected"),
                                self.file,
                            ));
                        }
                    }
                }
                if !ok {
                    return;
                }
                let ret_ty = match ret {
                    Some(t) => t.clone(),
                    None => {
                        let mut env2 = env.clone();
                        for (n, t) in params {
                            if let Some(t) = t {
                                env2.insert(n.clone(), t.clone());
                            }
                        }
                        self.infer_block(body, &env2).unwrap_or(Ty::Unit)
                    }
                };
                // Nested lambdas are not supported in this milestone.
                let mut nested = Vec::new();
                find_nested_lambdas_block(body, &mut nested, false);
                if !nested.is_empty() {
                    self.diags.push(diag(
                        "E269",
                        "nested closures are not supported".into(),
                        e.span,
                        Some("lift the inner closure into a top-level function"),
                        self.file,
                    ));
                }
                let mut bound: HashSet<String> = params.iter().map(|(n, _)| n.clone()).collect();
                let free = free_vars_block_raw(body, &mut bound);
                // Remove globals: only names that are actual locals in env are captures.
                let mut captures: Vec<(String, Ty)> = Vec::new();
                let mut names: Vec<String> = free
                    .into_iter()
                    .filter(|n| env.contains_key(n))
                    .collect();
                names.sort();
                names.dedup();
                for n in names {
                    if let Some(t) = env.get(&n) {
                        captures.push((n, t.clone()));
                    }
                }
                let enum_name = self.ensure_enum(&ptypes, &ret_ty, e.span);
                let variant_name = {
                    let info = self.enums.get(&enum_name).unwrap();
                    format!("V{}", info.variants.len())
                };
                let variant = ClosureVariant {
                    name: variant_name,
                    params: params
                        .iter()
                        .map(|(n, t)| (n.clone(), t.clone().unwrap_or(Ty::Unit)))
                        .collect(),
                    ret: ret_ty,
                    captures,
                    body: body.clone(),
                };
                let en = self.enums.get_mut(&enum_name).unwrap();
                let vidx = en.variants.len();
                en.variants.push(variant);
                self.lambda_map.insert((fname.to_string(), my_idx), (enum_name, vidx));
            }
            ExprKind::Unary(_, a) => self.discover_expr(a, env, fname, idx),
            ExprKind::Binary(_, a, b, _) => {
                self.discover_expr(a, env, fname, idx);
                self.discover_expr(b, env, fname, idx);
            }
            ExprKind::Cast(a, _, _) => self.discover_expr(a, env, fname, idx),
            ExprKind::Call { args, .. } => {
                for a in args {
                    self.discover_expr(a, env, fname, idx);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.discover_expr(recv, env, fname, idx);
                for a in args {
                    self.discover_expr(a, env, fname, idx);
                }
            }
            ExprKind::Index { base, index } => {
                self.discover_expr(base, env, fname, idx);
                self.discover_expr(index, env, fname, idx);
            }
            ExprKind::Try { expr, .. } => self.discover_expr(expr, env, fname, idx),
            ExprKind::Field { base, .. } => self.discover_expr(base, env, fname, idx),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.discover_expr(v, env, fname, idx);
                }
            }
            ExprKind::ArrayLit(xs) => {
                for x in xs {
                    self.discover_expr(x, env, fname, idx);
                }
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.discover_expr(value, env, fname, idx);
                self.discover_expr(count, env, fname, idx);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.discover_expr(scrutinee, env, fname, idx);
                let st = self.infer(scrutinee, env);
                for arm in arms {
                    let mut e2 = env.clone();
                    self.bind_pat_env(&arm.pat, &st, &mut e2);
                    if let Some(g) = &arm.guard {
                        self.discover_expr(g, &e2, fname, idx);
                    }
                    self.discover_expr(&arm.body, &e2, fname, idx);
                }
            }
            ExprKind::If { cond, then, else_ } => {
                self.discover_expr(cond, env, fname, idx);
                self.discover_block(then, env, fname, idx);
                if let Some(e2) = else_ {
                    self.discover_expr(e2, env, fname, idx);
                }
            }
            ExprKind::Block(b) => self.discover_block(b, env, fname, idx),
            ExprKind::Assign { target, value, .. } => {
                self.discover_expr(target, env, fname, idx);
                self.discover_expr(value, env, fname, idx);
            }
            ExprKind::Return(v) => {
                if let Some(v) = v {
                    self.discover_expr(v, env, fname, idx);
                }
            }
            _ => {}
        }
    }

    fn bind_pat_env(&self, pat: &Pat, scrut: &Option<Ty>, env: &mut HashMap<String, Ty>) {
        match pat {
            Pat::Ident(n) => {
                env.insert(n.clone(), scrut.clone().unwrap_or(Ty::Unit));
            }
            Pat::Variant { qualifier, name, fields } => {
                let ename = match scrut {
                    Some(Ty::Named { name, .. }) => Some(name.clone()),
                    _ => qualifier.clone(),
                };
                let vf = ename
                    .as_ref()
                    .and_then(|e| self.enum_variants.get(e))
                    .and_then(|vs| vs.iter().find(|(vn, _)| vn == name))
                    .map(|(_, f)| f.clone());
                match (fields, vf) {
                    (PatFields::Tuple(ps), Some(VariantFields::Tuple(ts))) => {
                        for (p, t) in ps.iter().zip(ts.iter()) {
                            self.bind_pat_env(p, &Some(t.clone()), env);
                        }
                    }
                    (PatFields::Named(fs), Some(VariantFields::Named(defs))) => {
                        for (n, p) in fs {
                            let t = defs
                                .iter()
                                .find(|(dn, _)| dn == n)
                                .map(|(_, t)| t.clone());
                            self.bind_pat_env(p, &t, env);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl<'a> ClosureConv<'a> {
    fn convert_ty(&mut self, t: &Ty, span: Span) -> Ty {
        match t {
            Ty::Int
            | Ty::Float
            | Ty::Bool
            | Ty::Str
            | Ty::Unit
            | Ty::I32
            | Ty::U64
            | Ty::U32
            | Ty::U8
            | Ty::I64
            | Ty::F32 => t.clone(),
            Ty::Named { name, args, span: tsp } => Ty::Named {
                name: name.clone(),
                args: args.iter().map(|a| self.convert_ty(a, span)).collect(),
                span: *tsp,
            },
            Ty::Array(inner) => Ty::Array(Box::new(self.convert_ty(inner, span))),
            Ty::Fixed(inner, n) => Ty::Fixed(Box::new(self.convert_ty(inner, span)), *n),
            Ty::Fn(ps, r) => {
                let cps: Vec<Ty> = ps.iter().map(|p| self.convert_ty(p, span)).collect();
                let cr = self.convert_ty(r, span);
                let nm = self.ensure_enum(&cps, &cr, span);
                Ty::Named { name: nm, args: Vec::new(), span }
            }
        }
    }

    fn rewrite_fn(&mut self, f: &mut FnDecl, env: &mut HashMap<String, Ty>) {
        let mut idx = 0usize;
        for e in &mut f.requires {
            *e = self.rewrite_expr(e.clone(), env, &f.name, &mut idx);
        }
        for e in &mut f.ensures {
            *e = self.rewrite_expr(e.clone(), env, &f.name, &mut idx);
        }
        if let Some(b) = f.body.take() {
            f.body = Some(self.rewrite_block(b, env, &f.name, &mut idx));
        }
        for (_, t) in &mut f.params {
            *t = self.convert_ty(t, f.span);
        }
        f.ret = self.convert_ty(&f.ret, f.span);
    }

    fn rewrite_block(
        &mut self,
        b: Block,
        env: &HashMap<String, Ty>,
        fname: &str,
        idx: &mut usize,
    ) -> Block {
        let mut env2 = env.clone();
        let mut out = Vec::with_capacity(b.len());
        for s in b {
            out.push(self.rewrite_stmt(s, &mut env2, fname, idx));
        }
        out
    }

    fn rewrite_stmt(
        &mut self,
        s: Stmt,
        env: &mut HashMap<String, Ty>,
        fname: &str,
        idx: &mut usize,
    ) -> Stmt {
        match s {
            Stmt::Let { name, ty, mutable, init, span } => {
                let orig_ty = ty.clone().or_else(|| self.infer(&init, env));
                let init = self.rewrite_expr(init, env, fname, idx);
                if let Some(t) = &orig_ty {
                    env.insert(name.clone(), t.clone());
                }
                let ty = ty.map(|t| self.convert_ty(&t, span));
                Stmt::Let { name, ty, mutable, init, span }
            }
            Stmt::Assign { target, op, value, span, op_span } => Stmt::Assign {
                target: self.rewrite_expr(target, env, fname, idx),
                op,
                value: self.rewrite_expr(value, env, fname, idx),
                span,
                op_span,
            },
            Stmt::Expr { expr, semi } => Stmt::Expr {
                expr: self.rewrite_expr(expr, env, fname, idx),
                semi,
            },
            Stmt::Return { value, span } => Stmt::Return {
                value: value.map(|v| self.rewrite_expr(v, env, fname, idx)),
                span,
            },
            Stmt::Break { span } => Stmt::Break { span },
            Stmt::Continue { span } => Stmt::Continue { span },
            Stmt::While { cond, body, span } => Stmt::While {
                cond: self.rewrite_expr(cond, env, fname, idx),
                body: self.rewrite_block(body, env, fname, idx),
                span,
            },
            Stmt::For { name, from, to, inclusive, iter, body, span } => {
                let loop_ty = iter
                    .as_ref()
                    .and_then(|it| match self.infer(it, env) {
                        Some(Ty::Array(inner)) | Some(Ty::Fixed(inner, _)) => Some(*inner),
                        _ => None,
                    })
                    .or(Some(Ty::Int));
                let from = self.rewrite_expr(from, env, fname, idx);
                let to = to.map(|t| self.rewrite_expr(t, env, fname, idx));
                let iter = iter.map(|i| self.rewrite_expr(i, env, fname, idx));
                let mut e2 = env.clone();
                if let Some(t) = loop_ty {
                    e2.insert(name.clone(), t);
                }
                let body = self.rewrite_block(body, &e2, fname, idx);
                Stmt::For { name, from, to, inclusive, iter, body, span }
            }
            Stmt::Loop { body, span } => Stmt::Loop {
                body: self.rewrite_block(body, env, fname, idx),
                span,
            },
            Stmt::If { cond, then, else_, span } => Stmt::If {
                cond: self.rewrite_expr(cond, env, fname, idx),
                then: self.rewrite_block(then, env, fname, idx),
                else_: else_.map(|e| self.rewrite_block(e, env, fname, idx)),
                span,
            },
            Stmt::Block { body, span } => Stmt::Block {
                body: self.rewrite_block(body, env, fname, idx),
                span,
            },
        }
    }

    fn rewrite_expr(
        &mut self,
        e: Expr,
        env: &HashMap<String, Ty>,
        fname: &str,
        idx: &mut usize,
    ) -> Expr {
        let span = e.span;
        let kind = match e.kind {
            ExprKind::Int(n) => ExprKind::Int(n),
            ExprKind::Float(x) => ExprKind::Float(x),
            ExprKind::Str(s) => ExprKind::Str(s),
            ExprKind::Bool(b) => ExprKind::Bool(b),
            ExprKind::Unit => ExprKind::Unit,
            ExprKind::Ident(n) => ExprKind::Ident(n),
            ExprKind::Unary(op, a) => {
                ExprKind::Unary(op, Box::new(self.rewrite_expr(*a, env, fname, idx)))
            }
            ExprKind::Binary(op, a, b, sp) => ExprKind::Binary(
                op,
                Box::new(self.rewrite_expr(*a, env, fname, idx)),
                Box::new(self.rewrite_expr(*b, env, fname, idx)),
                sp,
            ),
            ExprKind::Cast(a, t, sp) => {
                let a = self.rewrite_expr(*a, env, fname, idx);
                let t = self.convert_ty(&t, sp);
                ExprKind::Cast(Box::new(a), t, sp)
            }
            ExprKind::Call { callee, module, args } => {
                let args: Vec<Expr> = args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, env, fname, idx))
                    .collect();
                if module.is_none() {
                    if let Some(Ty::Fn(ps, ret)) = env.get(&callee).cloned() {
                        let enum_name = self.ensure_enum(&ps, &ret, span);
                        let has_variants = self
                            .enums
                            .get(&enum_name)
                            .map(|en| !en.variants.is_empty())
                            .unwrap_or(false);
                        if !has_variants {
                            self.diags.push(diag(
                                "E268",
                                format!(
                                    "no closure implementation exists for function type 'fn({}) -> {}'",
                                    ps.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", "),
                                    ret
                                ),
                                span,
                                Some("assign a lambda of this signature to the variable first"),
                                self.file,
                            ));
                        }
                        self.call_helpers.insert(enum_name.clone());
                        let mut call_args = Vec::with_capacity(args.len() + 1);
                        call_args.push(Expr { kind: ExprKind::Ident(callee), span });
                        call_args.extend(args);
                        ExprKind::Call {
                            callee: format!("__closure_call_{}", enum_name),
                            module: None,
                            args: call_args,
                        }
                    } else if let Some(Ty::Fn(_, _)) = env.get(&callee) {
                        ExprKind::Call { callee, module, args }
                    } else {
                        ExprKind::Call { callee, module, args }
                    }
                } else {
                    ExprKind::Call { callee, module, args }
                }
            }
            ExprKind::MethodCall { recv, name, args, name_span } => ExprKind::MethodCall {
                recv: Box::new(self.rewrite_expr(*recv, env, fname, idx)),
                name,
                args: args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, env, fname, idx))
                    .collect(),
                name_span,
            },
            ExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.rewrite_expr(*base, env, fname, idx)),
                index: Box::new(self.rewrite_expr(*index, env, fname, idx)),
            },
            ExprKind::Try { expr, q_span } => ExprKind::Try {
                expr: Box::new(self.rewrite_expr(*expr, env, fname, idx)),
                q_span,
            },
            ExprKind::Field { base, name } => ExprKind::Field {
                base: Box::new(self.rewrite_expr(*base, env, fname, idx)),
                name,
            },
            ExprKind::StructLit { name, fields } => ExprKind::StructLit {
                name,
                fields: fields
                    .into_iter()
                    .map(|(n, v)| (n, self.rewrite_expr(v, env, fname, idx)))
                    .collect(),
            },
            ExprKind::ArrayLit(xs) => ExprKind::ArrayLit(
                xs.into_iter()
                    .map(|x| self.rewrite_expr(x, env, fname, idx))
                    .collect(),
            ),
            ExprKind::ArrayRepeat { value, count } => ExprKind::ArrayRepeat {
                value: Box::new(self.rewrite_expr(*value, env, fname, idx)),
                count: Box::new(self.rewrite_expr(*count, env, fname, idx)),
            },
            ExprKind::Match { scrutinee, arms } => {
                let scrut_ty = self.infer(&scrutinee, env);
                let scrutinee = self.rewrite_expr(*scrutinee, env, fname, idx);
                let mut out_arms = Vec::with_capacity(arms.len());
                for arm in arms {
                    let mut e2 = env.clone();
                    self.bind_pat_env(&arm.pat, &scrut_ty, &mut e2);
                    let guard = arm
                        .guard
                        .map(|g| self.rewrite_expr(g, &e2, fname, idx));
                    let body = self.rewrite_expr(arm.body, &e2, fname, idx);
                    out_arms.push(Arm { pat: arm.pat, guard, body, span: arm.span });
                }
                ExprKind::Match { scrutinee: Box::new(scrutinee), arms: out_arms }
            }
            ExprKind::If { cond, then, else_ } => {
                let cond = self.rewrite_expr(*cond, env, fname, idx);
                let then = self.rewrite_block(then, env, fname, idx);
                let else_ = else_.map(|b| Box::new(self.rewrite_expr(*b, env, fname, idx)));
                ExprKind::If { cond: Box::new(cond), then, else_ }
            }
            ExprKind::Block(b) => ExprKind::Block(self.rewrite_block(b, env, fname, idx)),
            ExprKind::Assign { target, op, value } => ExprKind::Assign {
                target: Box::new(self.rewrite_expr(*target, env, fname, idx)),
                op,
                value: Box::new(self.rewrite_expr(*value, env, fname, idx)),
            },
            ExprKind::Return(v) => ExprKind::Return(
                v.map(|x| Box::new(self.rewrite_expr(*x, env, fname, idx))),
            ),
            ExprKind::Lambda { params, .. } => {
                let my_idx = *idx;
                *idx += 1;
                let key = (fname.to_string(), my_idx);
                if let Some((enum_name, vidx)) = self.lambda_map.get(&key).cloned() {
                    let info = self.enums.get(&enum_name).cloned().unwrap();
                    let v = &info.variants[vidx];
                    let fields = v
                        .captures
                        .iter()
                        .map(|(n, _)| {
                            (
                                n.clone(),
                                Expr { kind: ExprKind::Ident(n.clone()), span },
                            )
                        })
                        .collect();
                    ExprKind::StructLit {
                        name: format!("{}.{}", enum_name, v.name),
                        fields,
                    }
                } else if params.iter().any(|(_, t)| t.is_none()) {
                    // An earlier E266 already reported the missing parameter type.
                    ExprKind::Unit
                } else {
                    self.diags.push(diag(
                        "E269",
                        "nested closures are not supported".into(),
                        span,
                        Some("lift the inner closure into a top-level function"),
                        self.file,
                    ));
                    ExprKind::Unit
                }
            }
            ExprKind::ThreadSpawn(n) => ExprKind::ThreadSpawn(n),
            other => other,
        };
        Expr { kind, span }
    }

    fn build_call_helpers(&mut self, prog: &mut Program) {
        let mut names: Vec<String> = self.call_helpers.iter().cloned().collect();
        names.sort();
        for enum_name in names {
            let Some(info) = self.enums.get(&enum_name).cloned() else { continue };
            let span = info.span;
            let mut params = Vec::new();
            params.push((
                "__closure_self".to_string(),
                Ty::Named { name: enum_name.clone(), args: vec![], span },
            ));
            for (i, t) in info.params.iter().enumerate() {
                params.push((format!("__closure_a{}", i), t.clone()));
            }
            let mut arms = Vec::new();
            for v in &info.variants {
                let pat = Pat::Variant {
                    qualifier: Some(enum_name.clone()),
                    name: v.name.clone(),
                    fields: PatFields::Named(
                        v.captures
                            .iter()
                            .map(|(n, _)| (n.clone(), Pat::Ident(n.clone())))
                            .collect(),
                    ),
                };
                let mut stmts = Vec::new();
                for (i, (pname, _)) in v.params.iter().enumerate() {
                    stmts.push(Stmt::Let {
                        name: pname.clone(),
                        ty: None,
                        mutable: false,
                        init: Expr {
                            kind: ExprKind::Ident(format!("__closure_a{}", i)),
                            span,
                        },
                        span,
                    });
                }
                stmts.push(Stmt::Expr {
                    expr: Expr { kind: ExprKind::Block(v.body.clone()), span },
                    semi: false,
                });
                arms.push(Arm {
                    pat,
                    guard: None,
                    body: Expr { kind: ExprKind::Block(stmts), span },
                    span,
                });
            }
            let body = Expr {
                kind: ExprKind::Match {
                    scrutinee: Box::new(Expr {
                        kind: ExprKind::Ident("__closure_self".to_string()),
                        span,
                    }),
                    arms,
                },
                span,
            };
            let f = FnDecl {
                name: format!("__closure_call_{}", enum_name),
                type_params: Vec::new(),
                params,
                ret: info.ret.clone(),
                requires: Vec::new(),
                ensures: Vec::new(),
                body: Some(vec![Stmt::Expr { expr: body, semi: false }]),
                span,
                export: false,
            };
            prog.fns.push(f);
        }
    }
}

/* ---------- standalone AST helpers for closure discovery ---------- */

fn find_nested_lambdas_block(b: &Block, out: &mut Vec<Span>, in_lambda: bool) {
    for s in b {
        find_nested_lambdas_stmt(s, out, in_lambda);
    }
}

fn find_nested_lambdas_stmt(s: &Stmt, out: &mut Vec<Span>, in_lambda: bool) {
    match s {
        Stmt::Let { init, .. } => find_nested_lambdas_expr(init, out, in_lambda),
        Stmt::Assign { target, value, .. } => {
            find_nested_lambdas_expr(target, out, in_lambda);
            find_nested_lambdas_expr(value, out, in_lambda);
        }
        Stmt::Expr { expr, .. } => find_nested_lambdas_expr(expr, out, in_lambda),
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                find_nested_lambdas_expr(v, out, in_lambda);
            }
        }
        Stmt::While { cond, body, .. } => {
            find_nested_lambdas_expr(cond, out, in_lambda);
            find_nested_lambdas_block(body, out, in_lambda);
        }
        Stmt::For { from, to, iter, body, .. } => {
            find_nested_lambdas_expr(from, out, in_lambda);
            if let Some(t) = to {
                find_nested_lambdas_expr(t, out, in_lambda);
            }
            if let Some(it) = iter {
                find_nested_lambdas_expr(it, out, in_lambda);
            }
            find_nested_lambdas_block(body, out, in_lambda);
        }
        Stmt::Loop { body, .. } => find_nested_lambdas_block(body, out, in_lambda),
        Stmt::If { cond, then, else_, .. } => {
            find_nested_lambdas_expr(cond, out, in_lambda);
            find_nested_lambdas_block(then, out, in_lambda);
            if let Some(e) = else_ {
                find_nested_lambdas_block(e, out, in_lambda);
            }
        }
        Stmt::Block { body, .. } => find_nested_lambdas_block(body, out, in_lambda),
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

fn find_nested_lambdas_expr(e: &Expr, out: &mut Vec<Span>, in_lambda: bool) {
    match &e.kind {
        ExprKind::Lambda { body, .. } => {
            if in_lambda {
                out.push(e.span);
            }
            find_nested_lambdas_block(body, out, true);
        }
        ExprKind::Unary(_, a) => find_nested_lambdas_expr(a, out, in_lambda),
        ExprKind::Binary(_, a, b, _) => {
            find_nested_lambdas_expr(a, out, in_lambda);
            find_nested_lambdas_expr(b, out, in_lambda);
        }
        ExprKind::Cast(a, _, _) => find_nested_lambdas_expr(a, out, in_lambda),
        ExprKind::Call { args, .. } => {
            for a in args {
                find_nested_lambdas_expr(a, out, in_lambda);
            }
        }
        ExprKind::MethodCall { recv, args, .. } => {
            find_nested_lambdas_expr(recv, out, in_lambda);
            for a in args {
                find_nested_lambdas_expr(a, out, in_lambda);
            }
        }
        ExprKind::Index { base, index } => {
            find_nested_lambdas_expr(base, out, in_lambda);
            find_nested_lambdas_expr(index, out, in_lambda);
        }
        ExprKind::Try { expr, .. } => find_nested_lambdas_expr(expr, out, in_lambda),
        ExprKind::Field { base, .. } => find_nested_lambdas_expr(base, out, in_lambda),
        ExprKind::StructLit { fields, .. } => {
            for (_, v) in fields {
                find_nested_lambdas_expr(v, out, in_lambda);
            }
        }
        ExprKind::ArrayLit(xs) => {
            for x in xs {
                find_nested_lambdas_expr(x, out, in_lambda);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            find_nested_lambdas_expr(value, out, in_lambda);
            find_nested_lambdas_expr(count, out, in_lambda);
        }
        ExprKind::Match { scrutinee, arms } => {
            find_nested_lambdas_expr(scrutinee, out, in_lambda);
            for a in arms {
                if let Some(g) = &a.guard {
                    find_nested_lambdas_expr(g, out, in_lambda);
                }
                find_nested_lambdas_expr(&a.body, out, in_lambda);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            find_nested_lambdas_expr(cond, out, in_lambda);
            find_nested_lambdas_block(then, out, in_lambda);
            if let Some(e2) = else_ {
                find_nested_lambdas_expr(e2, out, in_lambda);
            }
        }
        ExprKind::Block(b) => find_nested_lambdas_block(b, out, in_lambda),
        ExprKind::Assign { target, value, .. } => {
            find_nested_lambdas_expr(target, out, in_lambda);
            find_nested_lambdas_expr(value, out, in_lambda);
        }
        ExprKind::Return(v) => {
            if let Some(v) = v {
                find_nested_lambdas_expr(v, out, in_lambda);
            }
        }
        _ => {}
    }
}

fn free_vars_block_raw(b: &Block, bound: &mut HashSet<String>) -> HashSet<String> {
    let mut out = HashSet::new();
    fv_block_into(b, bound, &mut out);
    out.retain(|n| !bound.contains(n));
    out
}

fn fv_block_into(b: &Block, bound: &mut HashSet<String>, out: &mut HashSet<String>) {
    for s in b {
        fv_stmt(s, bound, out);
    }
}

fn fv_stmt(s: &Stmt, bound: &mut HashSet<String>, out: &mut HashSet<String>) {
    match s {
        Stmt::Let { name, init, .. } => {
            fv_expr(init, bound, out);
            bound.insert(name.clone());
        }
        Stmt::Assign { target, value, .. } => {
            fv_expr(target, bound, out);
            fv_expr(value, bound, out);
        }
        Stmt::Expr { expr, .. } => fv_expr(expr, bound, out),
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                fv_expr(v, bound, out);
            }
        }
        Stmt::While { cond, body, .. } => {
            fv_expr(cond, bound, out);
            let mut inner = bound.clone();
            fv_block_into(body, &mut inner, out);
        }
        Stmt::For { name, from, to, iter, body, .. } => {
            fv_expr(from, bound, out);
            if let Some(t) = to {
                fv_expr(t, bound, out);
            }
            if let Some(it) = iter {
                fv_expr(it, bound, out);
            }
            let mut inner = bound.clone();
            inner.insert(name.clone());
            fv_block_into(body, &mut inner, out);
        }
        Stmt::Loop { body, .. } => {
            let mut inner = bound.clone();
            fv_block_into(body, &mut inner, out);
        }
        Stmt::If { cond, then, else_, .. } => {
            fv_expr(cond, bound, out);
            let mut t = bound.clone();
            fv_block_into(then, &mut t, out);
            if let Some(e) = else_ {
                let mut e2 = bound.clone();
                fv_block_into(e, &mut e2, out);
            }
        }
        Stmt::Block { body, .. } => {
            let mut inner = bound.clone();
            fv_block_into(body, &mut inner, out);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

fn fv_pat_names(pat: &Pat, out: &mut Vec<String>) {
    match pat {
        Pat::Ident(n) => out.push(n.clone()),
        Pat::Variant { fields, .. } => match fields {
            PatFields::None => {}
            PatFields::Tuple(ps) => {
                for p in ps {
                    fv_pat_names(p, out);
                }
            }
            PatFields::Named(fs) => {
                for (_, p) in fs {
                    fv_pat_names(p, out);
                }
            }
        },
        _ => {}
    }
}

fn fv_expr(e: &Expr, bound: &mut HashSet<String>, out: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Ident(n) => {
            if !bound.contains(n) {
                out.insert(n.clone());
            }
        }
        ExprKind::Unary(_, a) => fv_expr(a, bound, out),
        ExprKind::Binary(_, a, b, _) => {
            fv_expr(a, bound, out);
            fv_expr(b, bound, out);
        }
        ExprKind::Cast(a, _, _) => fv_expr(a, bound, out),
        ExprKind::Call { args, .. } => {
            for a in args {
                fv_expr(a, bound, out);
            }
        }
        ExprKind::MethodCall { recv, args, .. } => {
            fv_expr(recv, bound, out);
            for a in args {
                fv_expr(a, bound, out);
            }
        }
        ExprKind::Index { base, index } => {
            fv_expr(base, bound, out);
            fv_expr(index, bound, out);
        }
        ExprKind::Try { expr, .. } => fv_expr(expr, bound, out),
        ExprKind::Field { base, .. } => fv_expr(base, bound, out),
        ExprKind::StructLit { fields, .. } => {
            for (_, v) in fields {
                fv_expr(v, bound, out);
            }
        }
        ExprKind::ArrayLit(xs) => {
            for x in xs {
                fv_expr(x, bound, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            fv_expr(value, bound, out);
            fv_expr(count, bound, out);
        }
        ExprKind::Match { scrutinee, arms } => {
            fv_expr(scrutinee, bound, out);
            for a in arms {
                let mut inner = bound.clone();
                let mut names = Vec::new();
                fv_pat_names(&a.pat, &mut names);
                for n in names {
                    inner.insert(n);
                }
                if let Some(g) = &a.guard {
                    fv_expr(g, &mut inner, out);
                }
                fv_expr(&a.body, &mut inner, out);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            fv_expr(cond, bound, out);
            let mut t = bound.clone();
            fv_block_into(then, &mut t, out);
            if let Some(e2) = else_ {
                fv_expr(e2, bound, out);
            }
        }
        ExprKind::Block(b) => {
            let mut inner = bound.clone();
            fv_block_into(b, &mut inner, out);
        }
        ExprKind::Assign { target, value, .. } => {
            fv_expr(target, bound, out);
            fv_expr(value, bound, out);
        }
        ExprKind::Return(v) => {
            if let Some(v) = v {
                fv_expr(v, bound, out);
            }
        }
        ExprKind::Lambda { params, body, .. } => {
            let mut inner = bound.clone();
            for (n, _) in params {
                inner.insert(n.clone());
            }
            let mut lo = HashSet::new();
            fv_block_into(body, &mut inner, &mut lo);
            for n in lo {
                if !bound.contains(&n) {
                    out.insert(n);
                }
            }
        }
        _ => {}
    }
}

/// Public entry point used by the loader and the LSP.
pub fn transform_program(prog: &mut Program, file: &str) -> Vec<Diagnostic> {
    let t = std::time::Instant::now();
    let mut diags = Vec::new();
    expand_macros(prog, file, &mut diags);
    crate::prof::report_file("transform:macro", file, t);
    let t = std::time::Instant::now();
    let mono = Mono::new(prog, file);
    diags.extend(mono.run(prog));
    crate::prof::report_file("transform:mono", file, t);
    let t = std::time::Instant::now();
    let cc = ClosureConv::new(prog, file);
    diags.extend(cc.run(prog));
    crate::prof::report_file("transform:closure", file, t);
    prog.macros.clear();
    prog.traits.clear();
    prog.impls.clear();
    diags
}
