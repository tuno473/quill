use super::*;
use crate::ast::*;

/// Evaluate an integer expression built only from literals and checked
/// operators. Returns `None` for non-constant expressions or overflow.
fn const_int(e: &Expr) -> Option<i64> {
    match &e.kind {
        ExprKind::Int(v) => Some(*v),
        ExprKind::Unary(UnOp::Neg, x) => const_int(x)?.checked_neg(),
        ExprKind::Binary(op, l, r, _) => {
            let a = const_int(l)?;
            let b = const_int(r)?;
            match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div => a.checked_div(b),
                BinOp::Rem => a.checked_rem(b),
                _ => None,
            }
        }
        _ => None,
    }
}

impl Gen {
    fn check_arity(&mut self, name: &str, args: &[Expr], expected: usize, sp: Span) -> bool {
        if args.len() != expected {
            self.error("E113", format!("'{}' expects {} argument(s), got {}", name, expected, args.len()), sp, None);
            return false;
        }
        true
    }

    pub fn gen_bool(&mut self, e: &Expr) -> String {
        let sp = e.span;
        let temp_mark = self.temps.len();
        let v = self.gen_expr(e);
        if v.ty != QT::Bool {
            self.error("E120", format!("condition must be bool, found {}", v.ty.display()), sp, Some("compare explicitly, e.g. `x != 0`"));
        }
        let t = self.fresh("c");
        self.line(&format!("bool {} = {};", t, v.code));
        self.flush_temps_since(temp_mark);
        t
    }

    pub fn gen_condition(&mut self, e: &Expr, msg: &str) {
        let sp = e.span;
        let c = self.gen_bool(e);
        let safe = msg.replace('"', "'").replace('\\', "/");
        self.line(&format!("if (!{}) q_panic_c(\"{}\", {});", c, safe, sp.line));
    }

    pub fn emit_return_value(&mut self, v: Option<ExprVal>, span: Span) {
        let ret = self.current_ret.clone();
        if ret == QT::Unit {
            if let Some(v) = &v {
                if v.ty != QT::Unit {
                    self.error("E121", format!("returning {} from a function that returns ()", v.ty.display()), span, Some("drop the value or change the return type"));
                }
                // The call itself may have effects: "0" means it already emitted them.
                if v.code != "0" {
                    self.line(&format!("(void)({});", v.code));
                }
            }
            self.emit_temp_releases_since(0);
            self.emit_return_releases(0);
            self.line("return;");
            return;
        }
        let Some(mut v) = v else {
            self.emit_temp_releases_since(0);
            self.emit_return_releases(0);
            self.line("return;");
            return;
        };
        let ret_ty = self.current_ret.clone();
        if v.ty != ret_ty && !(ret_ty == QT::Float && v.ty == QT::Int) {
            self.error(
                "E121",
                format!("returning {} from a function that returns {}", v.ty.display(), ret_ty.display()),
                span,
                Some("convert the value explicitly with `as`"),
            );
        }
        if ret_ty == QT::Float && v.ty == QT::Int {
            v.code = format!("(double)({})", v.code);
            v.ty = QT::Float;
        }
        let taken = self.take(v);
        // evaluate ensures with `result` bound; ensures must never trigger
        // last-use moves of locals they observe.
        if !self.current_ensures.is_empty() {
            let saved_cands = std::mem::take(&mut self.move_candidates);
            let result_c = self.fresh("result");
            let result_ty = ret_ty.clone();
            if ret_ty == QT::Unit {
                // no result binding
            } else {
                self.line(&format!("{} {} = {};", ret_ty.ctype(), result_c, taken));
                self.push_scope();
                self.scopes.last_mut().unwrap().vars.push(Var {
                    src: "result".into(),
                    cname: result_c.clone(),
                    ty: result_ty.clone(),
                    owned: false,
                    released: false,
                    mutable: false,
                });
                let fname = self.current_fn.clone();
                let ensures = self.current_ensures.clone();
                let cname = self.fresh("chk");
                let _ = cname;
                // Temps created by `ensures` expressions are private to them; temps
                // below `ens_mark` still belong to enclosing expressions.
                let ens_mark = self.temps.len();
                let mut checks = Vec::new();
                for en in &ensures {
                    let cv = self.gen_expr(en);
                    // Materialize the check before flushing: its code may reference temps.
                    let c = self.fresh("chk");
                    self.line(&format!("bool {} = {};", c, cv.code));
                    checks.push((c, en.span.line, cv.ty.clone()));
                    self.flush_temps_since(ens_mark);
                }
                self.flush_temps_since(ens_mark);
                for (code, line, _ty) in checks {
                    self.line(&format!("if (!({})) q_panic_c(\"ensures failed in {}\", {});", code, fname.replace('"', "'"), line));
                }
                self.scopes.pop();
                self.emit_temp_releases_since(0);
                self.emit_return_releases(0);
                self.line(&format!("return {};", result_c));
                self.move_candidates = saved_cands;
                return;
            }
            self.move_candidates = saved_cands;
        }
        // A non-owned return expression may read locals or temporaries that the
        // cleanup below releases (e.g. `return s.len()`). Materialize it first.
        // Owned returns already hold a moved variable/temporary that cleanup skips.
        let releases_happen = self
            .temps
            .iter()
            .any(|t| t.ty.is_owned() && !t.moved && !t.released)
            || self
                .scopes
                .iter()
                .any(|sc| sc.vars.iter().any(|v| v.owned && v.ty.is_owned() && !v.released));
        if !ret_ty.is_owned() && releases_happen {
            let retv = self.fresh("retv");
            self.line(&format!("{} {} = {};", ret_ty.ctype(), retv, taken));
            self.emit_temp_releases_since(0);
            self.emit_return_releases(0);
            self.line(&format!("return {};", retv));
        } else {
            self.emit_temp_releases_since(0);
            self.emit_return_releases(0);
            self.line(&format!("return {};", taken));
        }
    }

    pub fn infer_expr(&mut self, e: &Expr) -> Option<QT> {
        match &e.kind {
            ExprKind::Int(_) => Some(QT::Int),
            ExprKind::Float(_) => Some(QT::Float),
            ExprKind::Str(_) => Some(QT::Str),
            ExprKind::Bool(_) => Some(QT::Bool),
            ExprKind::Unit => Some(QT::Unit),
            ExprKind::Ident(n) => self.lookup_var(n).map(|(_, t, _, _)| t),
            ExprKind::Unary(UnOp::Neg, x) => self.infer_expr(x),
            ExprKind::Unary(UnOp::Not, _) => Some(QT::Bool),
            ExprKind::Binary(BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or, _, _, _) => Some(QT::Bool),
            ExprKind::Binary(op, l, r, _) => {
                let lt = self.infer_expr(l);
                let rt = self.infer_expr(r);
                match (op, lt, rt) {
                    (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem, Some(QT::Float), Some(QT::Int))
                    | (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem, Some(QT::Int), Some(QT::Float)) => {
                        Some(QT::Float)
                    }
                    (_, l, _) => l,
                }
            }
            ExprKind::Cast(_, t, _) => Some(self.resolve_ty_quiet(t)),
            ExprKind::ArrayLit(items) => {
                let first = items.first()?;
                let it = self.infer_expr(&first.clone())?;
                Some(QT::Arr(Box::new(it)))
            }
            ExprKind::ArrayRepeat { value, .. } => {
                let it = self.infer_expr(&value.clone())?;
                Some(QT::Arr(Box::new(it)))
            }
            ExprKind::StructLit { name, .. } => {
                let base = name.split_once('.').map(|(en, _)| en).unwrap_or(name.as_str());
                Some(QT::Named(self.resolve_named_quiet(base).unwrap_or_else(|| base.to_string())))
            }
            ExprKind::Field { base, name } => {
                if let ExprKind::Ident(n) = &base.kind {
                    let qn = self.resolve_named_quiet(n).unwrap_or_else(|| n.clone());
                    if let Some(vs) = self.enums.get(&qn).cloned() {
                        if vs.iter().any(|v| &v.name == name) {
                            return Some(QT::Named(qn));
                        }
                    }
                }
                let bt = self.infer_expr(base)?;
                match bt {
                    QT::Named(n) => self.structs.get(&n)?.iter().find(|(f, _)| f == name).map(|(_, t)| t.clone()),
                    QT::Arr(_) | QT::Str | QT::Map(_, _) if name == "len" => Some(QT::Int),
                    _ => None,
                }
            }
            ExprKind::Index { base, .. } => match self.infer_expr(base)? {
                QT::Arr(el) => Some(*el),
                QT::Str => Some(QT::Str),
                QT::Map(_, v) => Some(*v),
                _ => None,
            },
            ExprKind::Call { callee, module, args } => {
                if let Some(m) = module {
                    let real = self.real_module(m);
                    if BUILTIN_MODULE_NAMES.contains(&real.as_str()) {
                        if let Some(t) = stdlib_ret(&real, callee, args, self) {
                            return Some(t);
                        }
                    }
                }
                if let Some(t) = builtin_ret_type(callee, args, self) {
                    return Some(t);
                }
                if let Some((en, vn)) = callee.split_once('.') {
                    let qn = self.resolve_named_quiet(en).unwrap_or_else(|| en.to_string());
                    if self.enums.contains_key(&qn) {
                        return Some(QT::Named(qn));
                    }
                    let _ = vn;
                }
                let key = self.find_fn_key(callee);
                let key = key?;
                self.fns.get(&key).map(|s| s.ret.clone())
            }
            ExprKind::Block(body) => match body.last() {
                Some(Stmt::Expr { expr, semi: false }) => self.infer_expr(expr),
                _ => Some(QT::Unit),
            },
            ExprKind::If { then, else_, .. } => {
                let t = match then.last() {
                    Some(Stmt::Expr { expr, semi: false }) => self.infer_expr(expr),
                    _ => Some(QT::Unit),
                };
                if let Some(eb) = else_ {
                    let e = match &eb.kind {
                        ExprKind::Block(b) => match b.last() {
                            Some(Stmt::Expr { expr, semi: false }) => self.infer_expr(expr),
                            _ => Some(QT::Unit),
                        },
                        _ => self.infer_expr(eb),
                    };
                    if t == Some(QT::Unit) { e } else { t }
                } else {
                    Some(QT::Unit)
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    let t = match &arm.body.kind {
                        ExprKind::Block(b) => match b.last() {
                            Some(Stmt::Expr { expr, semi: false }) => self.infer_expr(expr),
                            _ => Some(QT::Unit),
                        },
                        _ => self.infer_expr(&arm.body),
                    };
                    if t.is_some() && t != Some(QT::Unit) {
                        return Some(t.unwrap());
                    }
                }
                Some(QT::Unit)
            }
            ExprKind::MethodCall { recv, name, args, .. } => {
                if let ExprKind::Ident(m) = &recv.kind {
                    if self.lookup_var(m).is_none() {
                        let real = self
                            .aliases
                            .get(&self.current_module)
                            .and_then(|al| al.get(m))
                            .cloned()
                            .unwrap_or_else(|| m.clone());
                        if BUILTIN_MODULE_NAMES.contains(&real.as_str()) {
                            if let Some(t) = stdlib_ret(&real, name, args, self) {
                                return Some(t);
                            }
                        }
                        let k = format!("{}::{}", real, name);
                        if let Some(sig) = self.fns.get(&k) {
                            return Some(sig.ret.clone());
                        }
                    }
                }
                let rt = self.infer_expr(recv)?;
                method_ret(&rt, name)
            }
            _ => None,
        }
    }

    pub fn find_fn_key(&self, name: &str) -> Option<String> {
        let cur = format!("{}::{}", self.current_module, name);
        if self.fns.contains_key(&cur) {
            return Some(cur);
        }
        let root = format!("::{}", name);
        if self.fns.contains_key(&root) {
            return Some(root);
        }
        None
    }

    pub fn gen_expr(&mut self, e: &Expr) -> ExprVal {
        let sp = e.span;
        let dummy = |ty: QT| ExprVal { code: "0".into(), ty, owned: None };
        match &e.kind {
            ExprKind::Int(v) => ExprVal { code: if *v == i64::MIN { "(-9223372036854775807LL - 1)".into() } else { format!("INT64_C({})", v) }, ty: QT::Int, owned: None },
            ExprKind::Float(v) => ExprVal { code: fmt_float(*v), ty: QT::Float, owned: None },
            ExprKind::Str(s) => {
                let l = self.intern_lit(s);
                ExprVal { code: l, ty: QT::Str, owned: None }
            }
            ExprKind::Bool(b) => ExprVal { code: if *b { "true".into() } else { "false".into() }, ty: QT::Bool, owned: None },
            ExprKind::Ident(name) => {
                if let Some((cname, ty, _, _)) = self.lookup_var(name) {
                    return ExprVal { code: cname, ty, owned: None };
                }
                self.error("E100", format!("unknown identifier '{}'", name), sp, Some("check the spelling or declare it with let/var"));
                dummy(QT::Int)
            }
            ExprKind::Unary(op, x) => {
                let v = self.gen_expr(x);
                match op {
                    UnOp::Neg => {
                        if v.ty != QT::Int && v.ty != QT::Float {
                            self.error("E122", format!("cannot negate {}", v.ty.display()), sp, None);
                        }
                        // i64::MIN has no positive counterpart: checked.
                        if v.ty == QT::Int && const_int(x) == Some(i64::MIN) {
                            self.error("E143", "integer overflow in constant expression", sp, None);
                        }
                        let code = if v.ty == QT::Int { format!("q_neg_i({}, {})", v.code, sp.line) } else { format!("(-({}))", v.code) };
                        ExprVal { code, ty: v.ty, owned: None }
                    }
                    UnOp::Not => {
                        if v.ty != QT::Bool {
                            self.error("E123", format!("cannot apply `!` to {}", v.ty.display()), sp, Some("use `== false` for clarity"));
                        }
                        ExprVal { code: format!("(!({}))", v.code), ty: QT::Bool, owned: None }
                    }
                }
            }
            ExprKind::Binary(op, l, r, op_sp) => self.gen_binary(*op, l, r, sp, *op_sp),
            ExprKind::Cast(x, ty, op_sp) => {
                let v = self.gen_expr(x);
                if self.check_unsupported_cast_ty(ty) {
                    return dummy(QT::Int);
                }
                let target = self.resolve_ty_quiet(ty);
                let ok = (v.ty == target)
                    || matches!((&v.ty, &target), (QT::Int, QT::Float) | (QT::Float, QT::Int));
                if !ok {
                    self.error("E124", format!("cannot cast {} to {}", v.ty.display(), target.display()), *op_sp, Some("only numeric int <-> float casts are supported"));
                    return dummy(target);
                }
                let code = match (&v.ty, &target) {
                    (QT::Int, QT::Float) => format!("(double)({})", v.code),
                    (QT::Float, QT::Int) => format!("q_f2i({}, {})", v.code, op_sp.line),
                    _ => v.code,
                };
                ExprVal { code, ty: target, owned: None }
            }
            ExprKind::Call { callee, module, args } => self.gen_call(callee, module.as_deref(), args, sp),
            ExprKind::MethodCall { recv, name, args, name_span } => self.gen_method(recv, name, args, sp, *name_span),
            ExprKind::Index { base, index } => self.gen_index(base, index, sp),
            ExprKind::Field { base, name } => {
                if let ExprKind::Ident(en) = &base.kind {
                    if self.lookup_var(en).is_some() {
                        // A local variable shadows any type of the same name.
                    } else {
                    let qn = self.resolve_named_checked(en, sp).unwrap_or_else(|| en.clone());
                    if let Some(vs) = self.enums.get(&qn).cloned() {
                        if let Some(v) = vs.iter().find(|v| &v.name == name) {
                            let idx = self.new_temp(QT::Named(qn.clone()), "{0}");
                            let cname = self.temps[idx].cname.clone();
                            self.line(&format!("{}.tag = {};", cname, v.tag));
                            return ExprVal { code: cname, ty: QT::Named(qn), owned: Some(idx) };
                        }
                    }
                    }
                }
                let b = self.gen_expr(base);
                match &b.ty {
                    QT::Named(n) => {
                        let fields = self.structs.get(n).cloned().unwrap_or_default();
                        if fields.iter().any(|(f, _)| f == name) {
                            let ft = fields.iter().find(|(f, _)| f == name).unwrap().1.clone();
                            ExprVal { code: format!("(({}).f_{})", b.code, name), ty: ft, owned: None }
                        } else {
                            self.error("E125", format!("type '{}' has no field '{}'", n, name), sp, Some("check the struct definition"));
                            dummy(QT::Int)
                        }
                    }
                    QT::Arr(_) if name == "len" => ExprVal { code: format!("(({})->len)", b.code), ty: QT::Int, owned: None },
                    QT::Str if name == "len" => ExprVal { code: format!("(({})->len)", b.code), ty: QT::Int, owned: None },
                    QT::Map(_, _) if name == "len" => ExprVal { code: format!("q_map_len({})", b.code), ty: QT::Int, owned: None },
                    _ => {
                        self.error("E125", format!("type '{}' has no field '{}'", b.ty.display(), name), sp, None);
                        dummy(QT::Int)
                    }
                }
            }
            ExprKind::StructLit { name, fields } => {
                if let Some((en, vn)) = name.split_once('.') {
                    let qn = self.resolve_named_checked(en, sp).unwrap_or_else(|| en.to_string());
                    return self.gen_enum_variant_named(&qn, vn, fields, sp);
                }
                let qn = self.resolve_named_checked(name, sp).unwrap_or_else(|| name.clone());
                let Some(def) = self.structs.get(&qn).cloned() else {
                    self.error("E126", format!("unknown struct '{}'", name), sp, Some("declare a struct with that name"));
                    return dummy(QT::Named(qn));
                };
                let mut inits: Vec<(String, String, QT)> = Vec::new();
                let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
                for (fname, fexpr) in fields {
                    let Some((_, fty)) = def.iter().find(|(f, _)| f == fname) else {
                        self.error("E127", format!("struct '{}' has no field '{}'", name, fname), sp, None);
                        continue;
                    };
                    if !seen.insert(fname.as_str()) {
                        self.error("E127", format!("duplicate field '{}' in literal of '{}'", fname, name), fexpr.span, Some("specify each field only once"));
                        continue;
                    }
                    let v = self.gen_expr(fexpr);
                    let v = self.coerce(v, fty, fexpr.span);
                    let taken = self.take(v);
                    inits.push((fname.clone(), taken, fty.clone()));
                }
                for (fname, _) in &def {
                    if !fields.iter().any(|(f, _)| f == fname) {
                        self.error("E128", format!("missing field '{}' in literal of '{}'", fname, name), sp, Some("all fields must be provided"));
                    }
                }
                let idx = self.new_temp(QT::Named(qn.clone()), "{0}");
                let cname = self.temps[idx].cname.clone();
                for (fname, code, _) in inits {
                    self.line(&format!("{}.f_{} = {};", cname, fname, code));
                }
                ExprVal { code: cname, ty: QT::Named(qn), owned: Some(idx) }
            }
            ExprKind::ArrayLit(items) => {
                let elem_ty = items.first().and_then(|i| self.infer_expr(i));
                let Some(et) = elem_ty else {
                    self.error("E129", "cannot infer element type of empty array literal", sp, Some("annotate the variable: `let xs: [int] = []`"));
                    return dummy(QT::Arr(Box::new(QT::Int)));
                };
                let ty = QT::Arr(Box::new(et.clone()));
                let t = self.fresh("t");
                self.line(&format!("QArr *{} = q_arr_new({}, {});", t, et.esz(), et.kind()));
                self.set_arr_hooks(&t, &et);
                for it in items {
                    let v = self.gen_expr(it);
                    let v = self.coerce(v, &et, it.span);
                    let taken = self.take(v);
                    let ev = self.fresh("e");
                    self.line(&format!("{{ {} {} = {}; q_arr_push_raw({}, &{}); }}", et.ctype(), ev, taken, t, ev));
                }
                let idx = self.new_temp(ty.clone(), &t);
                ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) }
            }
            ExprKind::ArrayRepeat { value, count } => {
                let v = self.gen_expr(value);
                let cnt = self.gen_expr(count);
                let ty = QT::Arr(Box::new(v.ty.clone()));
                let t = self.fresh("t");
                let n = self.fresh("n");
                self.line(&format!("int64_t {} = {};", n, cnt.code));
                self.line(&format!("QArr *{} = q_arr_new({}, {});", t, v.ty.esz(), v.ty.kind()));
                self.set_arr_hooks(&t, &v.ty);
                let i = self.fresh("i");
                self.line(&format!("for (int64_t {} = 0; {} < {}; {}++) {{", i, i, n, i));
                self.indent += 1;
                let v2 = v.ty.retain_expr(&v.code);
                let ev = self.fresh("e");
                self.line(&format!("{} {} = {}; q_arr_push_raw({}, &{});", v.ty.ctype(), ev, v2, t, ev));
                self.indent -= 1;
                self.line("}");
                let idx = self.new_temp(ty.clone(), &t);
                ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) }
            }
            ExprKind::Block(body) => {
                // evaluate block as a value: only supported via gen_expr_into
                self.error("E130", "block used as expression is only supported as the initializer of let/var", sp, Some("write `let x: T = { ... }`"));
                let _ = body;
                dummy(QT::Int)
            }
            ExprKind::If { .. } => {
                self.error("E131", "if used as expression is only supported as the initializer of let/var/return", sp, Some("write `let x: T = if cond { a } else { b }`"));
                dummy(QT::Int)
            }
            ExprKind::Match { .. } => {
                self.error("E132", "match used as expression is only supported as the initializer of let/var or as a statement", sp, Some("write `let x: T = match v { ... }`"));
                dummy(QT::Int)
            }
            ExprKind::Unit => {
                self.error("E108", "the unit value `()` is not supported yet", sp, None);
                dummy(QT::Unit)
            }
            ExprKind::Try { q_span, .. } => {
                // Placeholder until Option/Result and `?` semantics land (plan M5/M6).
                self.error("E109", "the `?` operator is not supported yet", *q_span, Some("`?` requires Option/Result, which are not implemented"));
                dummy(QT::Int)
            }
            ExprKind::Assign { .. } => {
                self.error("E133", "assignment is a statement, not an expression", sp, Some("remove it from the expression"));
                dummy(QT::Unit)
            }
            ExprKind::Return(_) => {
                self.error("E134", "return is a statement, not an expression", sp, None);
                dummy(QT::Unit)
            }
            ExprKind::GenericCall { .. }
            | ExprKind::GenericStructLit { .. }
            | ExprKind::GenericValue { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::MacroCall { .. }
            | ExprKind::ThreadSpawn(_) => {
                self.error("E900", "unlowered language construct reached codegen (internal error)", sp, None);
                dummy(QT::Int)
            }
        }
    }

    fn check_unsupported_cast_ty(&mut self, t: &Ty) -> bool {
        match t {
            Ty::Named { name, args, span } if name == "Map" && args.len() != 2 => {
                self.error(
                    "E107",
                    format!("type 'Map' expects 2 type arguments, found {}", args.len()),
                    *span,
                    Some("write `Map[K, V]`"),
                );
                true
            }
            Ty::Named { name, args, span } if name != "Map" && !args.is_empty() => {
                self.error(
                    "E107",
                    format!("type '{}' does not take type arguments", name),
                    *span,
                    Some("generic types are not implemented yet"),
                );
                true
            }
            Ty::Named { args, .. } => args.iter().any(|a| self.check_unsupported_cast_ty(a)),
            Ty::Array(inner) | Ty::Fixed(inner, _) => self.check_unsupported_cast_ty(inner),
            _ => false,
        }
    }

    pub fn coerce(&mut self, v: ExprVal, target: &QT, span: Span) -> ExprVal {
        if &v.ty == target {
            return v;
        }
        if *target == QT::Float && v.ty == QT::Int {
            return ExprVal { code: format!("(double)({})", v.code), ty: QT::Float, owned: v.owned };
        }
        self.error("E135", format!("expected {}, found {}", target.display(), v.ty.display()), span, Some("use `as` for an explicit conversion"));
        v
    }

    fn gen_binary(&mut self, op: BinOp, l: &Expr, r: &Expr, _sp: Span, op_sp: Span) -> ExprVal {
        if op == BinOp::And || op == BinOp::Or {
            let lv = self.gen_expr(l);
            if lv.ty != QT::Bool {
                self.error("E136", format!("logical operator requires bool operands, found {}", lv.ty.display()), l.span, None);
            }
            let t = self.fresh("b");
            self.line(&format!("bool {} = {};", t, lv.code));
            let cond = if op == BinOp::And { t.clone() } else { format!("!{}", t) };
            self.line(&format!("if ({}) {{", cond));
            self.indent += 1;
            let temp_mark = self.temps.len();
            let rv = self.gen_expr(r);
            if rv.ty != QT::Bool {
                self.error("E136", format!("logical operator requires bool operands, found {}", rv.ty.display()), r.span, None);
            }
            self.line(&format!("{} = {};", t, rv.code));
            self.flush_temps_since(temp_mark);
            self.indent -= 1;
            self.line("}");
            return ExprVal { code: t, ty: QT::Bool, owned: None };
        }
        let lv = self.gen_expr(l);
        // If the right operand can mutate what the left borrows, retain the left
        // operand for the duration of the expression.
        let lv = if lv.owned.is_none() && lv.ty.is_owned() && super::may_mutate(r) && !Self::is_lit_code(&lv.code) {
            let idx = self.new_temp(lv.ty.clone(), &lv.ty.retain_expr(&lv.code));
            ExprVal { code: self.temps[idx].cname.clone(), ty: lv.ty.clone(), owned: None }
        } else {
            lv
        };
        let rv = self.gen_expr(r);
        // allow int literal on float operand side: handled by literal type mismatch => cast
        let (lt, rt) = (lv.ty.clone(), rv.ty.clone());
        let nc = |v: &ExprVal, to: &QT| -> ExprVal {
            if *to == QT::Float && v.ty == QT::Int {
                ExprVal { code: format!("(double)({})", v.code), ty: QT::Float, owned: v.owned }
            } else {
                v.clone()
            }
        };
        match op {
            BinOp::Add if lt == QT::Str && rt == QT::Str => {
                let idx = self.new_temp(QT::Str, &format!("q_str_concat({}, {})", lv.code, rv.code));
                ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                let (lv, rv, ty) = if lt == rt && (lt == QT::Int || lt == QT::Float) {
                    (lv, rv, lt)
                } else if (lt == QT::Float && rt == QT::Int) || (lt == QT::Int && rt == QT::Float) {
                    let target = QT::Float;
                    let a = nc(&lv, &target);
                    let b = nc(&rv, &target);
                    (a, b, target)
                } else {
                    self.error("E137", format!("operator {:?} cannot be applied to {} and {}", op, lt.display(), rt.display()), op_sp, Some("operands must have the same numeric type, or both be str for `+`"));
                    return ExprVal { code: "0".into(), ty: QT::Int, owned: None };
                };
                if ty == QT::Int {
                    if let (Some(a), Some(b)) = (const_int(l), const_int(r)) {
                        let (overflow, div_zero) = match op {
                            BinOp::Add => (a.checked_add(b).is_none(), false),
                            BinOp::Sub => (a.checked_sub(b).is_none(), false),
                            BinOp::Mul => (a.checked_mul(b).is_none(), false),
                            BinOp::Div | BinOp::Rem => {
                                if b == 0 { (false, true) } else { (a == i64::MIN && b == -1, false) }
                            }
                            _ => (false, false),
                        };
                        if div_zero {
                            self.error("E144", "division by zero in constant expression", op_sp, None);
                        }
                        if overflow {
                            self.error("E143", "integer overflow in constant expression", op_sp, None);
                        }
                    }
                }
                let c = match (op, &ty) {
                    (BinOp::Add, QT::Int) => format!("q_add_i({}, {}, {})", lv.code, rv.code, op_sp.line),
                    (BinOp::Sub, QT::Int) => format!("q_sub_i({}, {}, {})", lv.code, rv.code, op_sp.line),
                    (BinOp::Mul, QT::Int) => format!("q_mul_i({}, {}, {})", lv.code, rv.code, op_sp.line),
                    (BinOp::Add, _) => format!("({} + {})", lv.code, rv.code),
                    (BinOp::Sub, _) => format!("({} - {})", lv.code, rv.code),
                    (BinOp::Mul, _) => format!("({} * {})", lv.code, rv.code),
                    (BinOp::Div, QT::Int) => format!("q_div_i({}, {}, {})", lv.code, rv.code, op_sp.line),
                    (BinOp::Div, _) => format!("({} / {})", lv.code, rv.code),
                    (BinOp::Rem, QT::Int) => format!("q_rem_i({}, {}, {})", lv.code, rv.code, op_sp.line),
                    (BinOp::Rem, _) => format!("fmod({}, {})", lv.code, rv.code),
                    _ => unreachable!(),
                };
                ExprVal { code: c, ty, owned: None }
            }
            BinOp::Eq | BinOp::NotEq => {
                let neg = if op == BinOp::NotEq { "!" } else { "" };
                let c = if lt == QT::Str && rt == QT::Str {
                    format!("{}q_str_eq({}, {})", neg, lv.code, rv.code)
                } else if lt == rt && matches!(lt, QT::Int | QT::Float | QT::Bool) {
                    format!("{}({} == {})", neg, lv.code, rv.code)
                } else if let (QT::Named(ln), QT::Named(rn)) = (&lt, &rt) {
                    if ln == rn && self.is_hashable(&lt) {
                        format!("{}q_eq_elem_{}(&({}), &({}))", neg, c_type_name(ln), lv.code, rv.code)
                    } else {
                        self.error("E138", format!("cannot compare {} with {}", lt.display(), rt.display()), op_sp, Some("both sides must be the same equatable type"));
                        "false".into()
                    }
                } else if (lt == QT::Float && rt == QT::Int) || (lt == QT::Int && rt == QT::Float) {
                    let target = QT::Float;
                    let a = nc(&lv, &target);
                    let b = nc(&rv, &target);
                    format!("{}({} == {})", neg, a.code, b.code)
                } else {
                    self.error("E138", format!("cannot compare {} with {}", lt.display(), rt.display()), op_sp, Some("both sides must have the same type"));
                    "false".into()
                };
                ExprVal { code: c, ty: QT::Bool, owned: None }
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let cmpop = match op {
                    BinOp::Lt => "<", BinOp::Le => "<=", BinOp::Gt => ">", _ => ">=",
                };
                let c = if lt == QT::Str && rt == QT::Str {
                    format!("(q_str_cmp({}, {}) {} 0)", lv.code, rv.code, cmpop)
                } else if (lt == QT::Int || lt == QT::Float) && (rt == QT::Int || rt == QT::Float) {
                    let (a, b) = if lt == rt {
                        (lv.clone(), rv.clone())
                    } else {
                        (nc(&lv, &QT::Float), nc(&rv, &QT::Float))
                    };
                    format!("({} {} {})", a.code, cmpop, b.code)
                } else {
                    self.error("E139", format!("cannot order {} and {}", lt.display(), rt.display()), op_sp, Some("ordering works on int, float and str"));
                    "false".into()
                };
                ExprVal { code: c, ty: QT::Bool, owned: None }
            }
            _ => ExprVal { code: "0".into(), ty: QT::Int, owned: None },
        }
    }

    /// True when the borrowed lvalue `e` is rooted at a local variable whose value
    /// cannot be released by the evaluation of the `later` sibling expressions
    /// (arguments evaluated after `e` but before the borrow is consumed).
    /// An immutable `let` can never be released early. A `var` can, if a later
    /// sibling reassigns it (or one of its fields): then the borrow must be retained.
    fn borrow_root_is_local(&self, e: &Expr, later: &[Expr]) -> bool {
        let Some(root) = Self::borrow_root_name(e) else { return false };
        match self.lookup_var(root) {
            Some((_, _, _, mutable)) => !mutable || !later.iter().any(|l| super::expr_reassigns_var(l, root)),
            None => false,
        }
    }

    fn borrow_root_name(e: &Expr) -> Option<&str> {
        match &e.kind {
            ExprKind::Ident(n) => Some(n.as_str()),
            ExprKind::Field { base, .. } => Self::borrow_root_name(base),
            ExprKind::Cast(x, _, _) => Self::borrow_root_name(x),
            _ => None,
        }
    }

    fn gen_index(&mut self, base: &Expr, index: &Expr, sp: Span) -> ExprVal {
        let b = self.gen_expr(base);
        if matches!(b.ty, QT::Map(_, _)) {
            if let Some((_, _, cached, cty)) = self
                .index_cache
                .iter()
                .find(|(cm, ck, _, _)| cm == &b.code && expr_structurally_eq(ck, index))
                .cloned()
            {
                return ExprVal { code: cached, ty: cty, owned: None };
            }
        }
        let b = self.retain_if_later_mutates(b, Some(index));
        let i = self.gen_expr(index);
        match b.ty.clone() {
            QT::Arr(el) => {
                if i.ty != QT::Int {
                    self.error("E140", format!("array index must be int, found {}", i.ty.display()), sp, None);
                }
                let code = format!("(*({} *)q_arr_at_raw({}, {}))", el.ctype(), b.code, i.code);
                ExprVal { code, ty: *el, owned: None }
            }
            QT::Str => {
                if i.ty != QT::Int {
                    self.error("E140", format!("string index must be int, found {}", i.ty.display()), sp, None);
                }
                let idx = self.new_temp(QT::Str, &format!("q_str_char({}, {})", b.code, i.code));
                ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
            }
            QT::Map(kt, vt) => {
                let cv = self.coerce(i, &kt, index.span);
                let t = self.fresh("t");
                self.line(&format!("{} {} = {{0}};", vt.ctype(), t));
                if *kt == QT::Int && *vt == QT::Int {
                    self.line(&format!("if (!q_map_get_ii({}, {}, &{})) q_panic_c(\"key not found\", {});", b.code, cv.code, t, sp.line));
                } else {
                    let key = match kt.as_ref() {
                        QT::Str => format!("&(QStr){{ {} }}", cv.code),
                        QT::Int => format!("&(int64_t){{ {} }}", cv.code),
                        QT::Named(_) => format!("&({})", cv.code),
                        _ => {
                            self.error("E141", format!("unsupported map key type {}", kt.display()), sp, Some("map keys must be int, str or a hashable struct/enum"));
                            "&(int64_t){0}".into()
                        }
                    };
                    self.line(&format!("if (!q_map_get_raw({}, {}, &{})) q_panic_c(\"key not found\", {});", b.code, key, t, sp.line));
                }
                ExprVal { code: t, ty: *vt, owned: None }
            }
            other => {
                self.error("E142", format!("cannot index a value of type {}", other.display()), sp, None);
                ExprVal { code: "0".into(), ty: QT::Int, owned: None }
            }
        }
    }

    pub fn real_module(&self, m: &str) -> String {
        self.aliases
            .get(&self.current_module)
            .and_then(|al| al.get(m))
            .cloned()
            .unwrap_or_else(|| m.to_string())
    }

    fn gen_call(&mut self, callee: &str, module: Option<&str>, args: &[Expr], sp: Span) -> ExprVal {
        if let Some(m) = module {
            let real = self.real_module(m);
            if BUILTIN_MODULE_NAMES.contains(&real.as_str()) {
                if let Some(v) = self.gen_stdlib(&real, callee, args, sp) {
                    return v;
                }
            }
        }
        // builtins
        if let Some(v) = self.gen_builtin(callee, args, sp) {
            return v;
        }
        // enum variant: "Enum.Variant(args)"
        if let Some((en, vn)) = callee.split_once('.') {
            let en = self.resolve_named_checked(en, sp).unwrap_or_else(|| en.to_string());
            if let Some(variants) = self.enums.get(&en).cloned() {
                let Some(vinfo) = variants.iter().find(|v| v.name == vn).cloned() else {
                    self.error("E111", format!("enum '{}' has no variant '{}'", en, vn), sp, None);
                    return ExprVal { code: "0".into(), ty: QT::Named(en.to_string()), owned: None };
                };
                if args.len() != vinfo.fields.len() {
                    self.error("E112", format!("variant '{}.{}' expects {} fields, got {}", en, vn, vinfo.fields.len(), args.len()), sp, None);
                }
                let mut vals = Vec::new();
                for (k, a) in args.iter().enumerate() {
                    if let Some((_, fty)) = vinfo.fields.get(k) {
                        let v = self.gen_expr(a);
                        let v = self.coerce(v, fty, a.span);
                        vals.push((k, self.take(v), fty.clone()));
                    }
                }
                let idx = self.new_temp(QT::Named(en.to_string()), "{0}");
                let cname = self.temps[idx].cname.clone();
                self.line(&format!("{}.tag = {};", cname, vinfo.tag));
                for (k, code, _) in vals {
                    let fname = &vinfo.fields[k].0;
                    self.line(&format!("{}.u.u_{}.f_{} = {};", cname, vn, fname, code));
                }
                return ExprVal { code: cname, ty: QT::Named(en.to_string()), owned: Some(idx) };
            }
        }
        // user function
        let mut key = self.find_fn_key(callee);
        if let Some(m) = module {
            let real = self
                .aliases
                .get(&self.current_module)
                .and_then(|al| al.get(m))
                .cloned()
                .unwrap_or_else(|| m.to_string());
            let k = format!("{}::{}", real, callee);
            if self.fns.contains_key(&k) {
                key = Some(k);
            } else {
                key = None;
            }
        }
        let Some(key) = key else {
            self.error("E110", format!("unknown function '{}'", callee), sp, Some("check the name or import the module that defines it"));
            return ExprVal { code: "0".into(), ty: QT::Int, owned: None };
        };
        let sig = self.fns[&key].clone();
        let cname = self.mangle[&key].clone();
        if args.len() != sig.params.len() {
            self.error("E113", format!("'{}' expects {} arguments, got {}", callee, sig.params.len(), args.len()), sp, None);
        }
        let mut codes = Vec::new();
        for (k, a) in args.iter().enumerate() {
            let v = self.gen_expr(a);
            let code = if let Some(pt) = sig.params.get(k) {
                let cv = self.coerce(v, pt, a.span);
                if sig.borrow.get(k).copied().unwrap_or(false) {
                    // Borrowed parameter: caller keeps ownership. A value borrowed
                    // from inside a container is retained for the duration of the
                    // call so the callee cannot leave it dangling.
                    if cv.owned.is_none()
                        && cv.ty.is_owned()
                        && !Self::is_lit_code(&cv.code)
                        && !self.borrow_root_is_local(a, &args[k + 1..])
                    {
                        let idx = self.new_temp(cv.ty.clone(), &cv.ty.retain_expr(&cv.code));
                        self.temps[idx].cname.clone()
                    } else {
                        cv.code
                    }
                } else if pt.is_owned() && !sig.export {
                    let t = self.take(cv);
                    t
                } else {
                    cv.code
                }
            } else {
                v.code
            };
            codes.push(code);
        }
        let call = format!("{}({})", cname, codes.join(", "));
        if sig.ret.is_owned() {
            // The callee hands us an owned value: track it so it is moved or released.
            let idx = self.new_temp(sig.ret.clone(), &call);
            ExprVal { code: self.temps[idx].cname.clone(), ty: sig.ret, owned: Some(idx) }
        } else {
            ExprVal { code: call, ty: sig.ret, owned: None }
        }
    }

    fn gen_builtin(&mut self, name: &str, args: &[Expr], sp: Span) -> Option<ExprVal> {
        let arg1 = |g: &mut Gen| -> ExprVal { if let Some(a) = args.first() { g.gen_expr(a) } else { ExprVal { code: "0".into(), ty: QT::Int, owned: None } } };
        match name {
            "print" | "println" => {
                for a in args {
                    let v = self.gen_expr(a);
                    let call = match &v.ty {
                        QT::Str => format!("q_print_str({})", v.code),
                        QT::Int => format!("q_print_int({})", v.code),
                        QT::Float => format!("q_print_float({})", v.code),
                        QT::Bool => format!("q_print_bool({})", v.code),
                        other => {
                            self.error("E150", format!("cannot print a value of type {}", other.display()), a.span, Some("convert it to str first"));
                            continue;
                        }
                    };
                    self.line(&format!("{};", call));
                }
                if name == "println" {
                    self.line("q_println();");
                }
                Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
            }
            "eprint" => {
                for a in args {
                    let v = self.gen_expr(a);
                    match &v.ty {
                        QT::Str => self.line(&format!("q_eprint_str({});", v.code)),
                        QT::Int => self.line(&format!("q_eprint_int({});", v.code)),
                        QT::Float => self.line(&format!("q_eprint_float({});", v.code)),
                        QT::Bool => self.line(&format!("q_eprint_bool({});", v.code)),
                        _ => {
                            let idx = self.to_str_temp(&v);
                            let s = self.temps[idx].cname.clone();
                            self.line(&format!("q_eprint_str({});", s));
                        }
                    }
                }
                self.line("q_eprintln();");
                Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
            }
            "str" | "to_str" => {
                let v = arg1(self);
                let idx = self.to_str_temp(&v);
                Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) })
            }
            "int" => {
                let v = arg1(self);
                let code = match v.ty {
                    QT::Int => v.code,
                    QT::Float => format!("q_f2i({}, {})", v.code, sp.line),
                    QT::Bool => format!("(({}) ? 1 : 0)", v.code),
                    QT::Str => format!("q_parse_int({})", v.code),
                    _ => { self.error("E151", format!("cannot convert {} to int", v.ty.display()), sp, None); "0".into() }
                };
                Some(ExprVal { code, ty: QT::Int, owned: None })
            }
            "float" => {
                let v = arg1(self);
                let code = match v.ty {
                    QT::Float => v.code,
                    QT::Int => format!("(double)({})", v.code),
                    QT::Str => format!("q_parse_float({})", v.code),
                    _ => { self.error("E151", format!("cannot convert {} to float", v.ty.display()), sp, None); "0.0".into() }
                };
                Some(ExprVal { code, ty: QT::Float, owned: None })
            }
            "len" => {
                let v = arg1(self);
                let code = match v.ty {
                    QT::Str => format!("(({})->len)", v.code),
                    QT::Arr(_) => format!("(({})->len)", v.code),
                    QT::Map(_, _) => format!("q_map_len({})", v.code),
                    other => { self.error("E152", format!("len is not defined for {}", other.display()), sp, None); "0".into() }
                };
                Some(ExprVal { code, ty: QT::Int, owned: None })
            }
            "abs" => {
                let v = arg1(self);
                let code = match v.ty {
                    QT::Int => format!("q_abs_i({}, {})", v.code, sp.line),
                    QT::Float => format!("q_abs_f({})", v.code),
                    _ => { self.error("E153", format!("abs is not defined for {}", v.ty.display()), sp, None); "0".into() }
                };
                Some(ExprVal { code, ty: v.ty, owned: None })
            }
            "min" | "max" => {
                let a = arg1(self);
                let b = if let Some(x) = args.get(1) { self.gen_expr(x) } else { ExprVal { code: "0".into(), ty: QT::Int, owned: None } };
                let is_int = a.ty == QT::Int && b.ty == QT::Int;
                let is_float = matches!(a.ty, QT::Float | QT::Int) && matches!(b.ty, QT::Float | QT::Int);
                if !is_int && !is_float {
                    self.error("E153", "min/max require numeric arguments", sp, None);
                    return Some(ExprVal { code: "0".into(), ty: QT::Int, owned: None });
                }
                let fnc = if is_int { if name == "min" { "q_min_i" } else { "q_max_i" } } else { if name == "min" { "q_min_f" } else { "q_max_f" } };
                let (ac, bc) = if is_int { (a.code, b.code) } else {
                    let ac = if a.ty == QT::Int { format!("(double)({})", a.code) } else { a.code };
                    let bc = if b.ty == QT::Int { format!("(double)({})", b.code) } else { b.code };
                    (ac, bc)
                };
                Some(ExprVal { code: format!("{}({}, {})", fnc, ac, bc), ty: if is_int { QT::Int } else { QT::Float }, owned: None })
            }
            "sqrt" | "pow" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan" | "log" | "exp" => {
                let mut cs = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let want_float = name != "pow" || i < 2;
                    let v = self.gen_expr(a);
                    let c = if want_float {
                        if v.ty == QT::Int { format!("(double)({})", v.code) } else { v.code }
                    } else {
                        if v.ty == QT::Float { format!("q_f2i({}, {})", v.code, sp.line) } else { v.code }
                    };
                    cs.push(c);
                }
                let ret = if name == "pow" && args.len() > 2 { QT::Int } else { QT::Float };
                let code = if name == "pow" && args.len() > 2 {
                    format!("q_f2i(pow({}, {}), {})", cs.get(0).cloned().unwrap_or("1".into()), cs.get(1).cloned().unwrap_or("1".into()), sp.line)
                } else {
                    format!("{}({})", name, cs.join(", "))
                };
                Some(ExprVal { code, ty: ret, owned: None })
            }
            "panic" => {
                let v = arg1(self);
                if v.ty != QT::Str {
                    self.error("E154", "panic expects a str message", sp, None);
                }
                self.line(&format!("q_panic({}, {});", v.code, sp.line));
                Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
            }
            "assert" => {
                if let Some(a) = args.first() {
                    self.gen_condition(a, "assertion failed");
                } else {
                    self.error("E155", "assert expects one bool argument", sp, None);
                }
                Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
            }
            "read_line" => {
                let idx = self.new_temp(QT::Str, "q_read_line()");
                Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) })
            }
            "read_file" => {
                let v = arg1(self);
                let v = self.coerce(v, &QT::Str, sp);
                let idx = self.new_temp(QT::Str, &format!("q_read_file_p({})", v.code));
                Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) })
            }
            "write_file" => {
                let p = arg1(self);
                let p = self.retain_if_later_mutates(p, args.get(1));
                let d = if let Some(x) = args.get(1) { self.gen_expr(x) } else { ExprVal { code: "q_empty_str".into(), ty: QT::Str, owned: None } };
                Some(ExprVal { code: format!("q_write_file({}, {})", p.code, d.code), ty: QT::Bool, owned: None })
            }
            "args" => {
                let idx = self.new_temp(QT::Arr(Box::new(QT::Str)), "q_args_arr()");
                Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Arr(Box::new(QT::Str)), owned: Some(idx) })
            }
            "exit" => {
                let v = arg1(self);
                self.line(&format!("q_exit({});", v.code));
                Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
            }
            "clock_ms" => Some(ExprVal { code: "q_clock_ms()".into(), ty: QT::Int, owned: None }),
            "random" => {
                let a = arg1(self);
                let b = if let Some(x) = args.get(1) { self.gen_expr(x) } else { ExprVal { code: "0".into(), ty: QT::Int, owned: None } };
                Some(ExprVal { code: format!("q_random_i64({}, {})", a.code, b.code), ty: QT::Int, owned: None })
            }
            _ => None,
        }
    }

    fn to_str_temp(&mut self, v: &ExprVal) -> usize {
        match &v.ty {
            QT::Int => self.new_temp(QT::Str, &format!("q_int_to_str({})", v.code)),
            QT::Float => self.new_temp(QT::Str, &format!("q_float_to_str({})", v.code)),
            QT::Bool => self.new_temp(QT::Str, &format!("q_bool_to_str({})", v.code)),
            QT::Str => {
                if let Some(i) = v.owned {
                    self.temps[i].moved = true;
                    let c = self.temps[i].cname.clone();
                    self.new_temp(QT::Str, &c)
                } else {
                    self.new_temp(QT::Str, &format!("q_str_retain({})", v.code))
                }
            }
            _ => self.new_temp(QT::Str, "q_empty_str"),
        }
    }

    fn gen_method(&mut self, recv: &Expr, name: &str, args: &[Expr], call_sp: Span, sp: Span) -> ExprVal {
        if let ExprKind::Ident(m) = &recv.kind {
            if self.lookup_var(m).is_none() {
                let aliased = self.aliases.get(&self.current_module).map(|al| al.contains_key(m)).unwrap_or(false);
                if aliased || BUILTIN_MODULE_NAMES.contains(&m.as_str()) {
                    return self.gen_call(name, Some(m), args, call_sp);
                }
            }
        }
        let r = self.gen_expr(recv);
        let rt = r.ty.clone();
        // A borrowed receiver must stay alive for the whole call: the arguments may
        // mutate or release the container it came from (e.g. `m["k"].push(m.remove("k"))`).
        // A local variable's value cannot be released by an expression, so it needs no guard.
        let rc = if r.owned.is_none() && rt.is_owned() && !self.borrow_root_is_local(recv, args) && !Self::is_lit_code(&r.code) {
            let idx = self.new_temp(rt.clone(), &rt.retain_expr(&r.code));
            self.temps[idx].cname.clone()
        } else {
            r.code.clone()
        };
        let one = |g: &mut Gen, i: usize| -> ExprVal {
            match args.get(i) {
                Some(a) => {
                    let v = g.gen_expr(a);
                    let later_mutates = args.iter().skip(i + 1).any(super::may_mutate);
                    if later_mutates && v.owned.is_none() && v.ty.is_owned() && !Gen::is_lit_code(&v.code) {
                        let idx = g.new_temp(v.ty.clone(), &v.ty.retain_expr(&v.code));
                        ExprVal { code: g.temps[idx].cname.clone(), ty: v.ty, owned: None }
                    } else {
                        v
                    }
                }
                None => ExprVal { code: "0".into(), ty: QT::Int, owned: None },
            }
        };
        match rt.clone() {
            QT::Str => {
                let s = rc;
                match name {
                    "len" => ExprVal { code: format!("({})->len", s), ty: QT::Int, owned: None },
                    "is_empty" => ExprVal { code: format!("(({})->len == 0)", s), ty: QT::Bool, owned: None },
                    "trim" => {
                        let idx = self.new_temp(QT::Str, &format!("q_str_trim({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "trim_start" => {
                        let idx = self.new_temp(QT::Str, &format!("q_str_trim_start({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "trim_end" => {
                        let idx = self.new_temp(QT::Str, &format!("q_str_trim_end({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "upper" | "to_upper" => {
                        let idx = self.new_temp(QT::Str, &format!("q_str_upper({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "lower" | "to_lower" => {
                        let idx = self.new_temp(QT::Str, &format!("q_str_lower({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "find" | "index_of" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "-1".into(), ty: QT::Int, owned: None }; }
                        let v = one(self, 0);
                        let v = self.coerce(v, &QT::Str, sp);
                        ExprVal { code: format!("q_str_find({}, {})", s, v.code), ty: QT::Int, owned: None }
                    }
                    "contains" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "false".into(), ty: QT::Bool, owned: None }; }
                        let v = one(self, 0);
                        let v = self.coerce(v, &QT::Str, sp);
                        ExprVal { code: format!("(q_str_find({}, {}) >= 0)", s, v.code), ty: QT::Bool, owned: None }
                    }
                    "starts_with" | "ends_with" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "false".into(), ty: QT::Bool, owned: None }; }
                        let v = one(self, 0);
                        let v = self.coerce(v, &QT::Str, sp);
                        let f = if name == "starts_with" { "q_str_starts" } else { "q_str_ends" };
                        ExprVal { code: format!("{}({}, {})", f, s, v.code), ty: QT::Bool, owned: None }
                    }
                    "replace" => {
                        if !self.check_arity(name, args, 2, sp) { return ExprVal { code: "q_empty_str".into(), ty: QT::Str, owned: None }; }
                        let a = one(self, 0);
                        let a = self.coerce(a, &QT::Str, sp);
                        let b = one(self, 1);
                        let b = self.coerce(b, &QT::Str, sp);
                        let idx = self.new_temp(QT::Str, &format!("q_str_replace({}, {}, {})", s, a.code, b.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "repeat" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "q_empty_str".into(), ty: QT::Str, owned: None }; }
                        let n = one(self, 0);
                        let n = self.coerce(n, &QT::Int, sp);
                        let idx = self.new_temp(QT::Str, &format!("q_str_repeat({}, {})", s, n.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "slice" | "substr" => {
                        if !self.check_arity(name, args, 2, sp) { return ExprVal { code: "q_empty_str".into(), ty: QT::Str, owned: None }; }
                        let a = one(self, 0);
                        let a = self.coerce(a, &QT::Int, sp);
                        let b = one(self, 1);
                        let b = self.coerce(b, &QT::Int, sp);
                        let idx = self.new_temp(QT::Str, &format!("q_str_slice({}, {}, {})", s, a.code, b.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "char_at" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "q_empty_str".into(), ty: QT::Str, owned: None }; }
                        let a = one(self, 0);
                        let a = self.coerce(a, &QT::Int, sp);
                        let idx = self.new_temp(QT::Str, &format!("q_str_char({}, {})", s, a.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "split" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "NULL".into(), ty: QT::Arr(Box::new(QT::Str)), owned: None }; }
                        let sep = one(self, 0);
                        let sep = self.coerce(sep, &QT::Str, sp);
                        let ty = QT::Arr(Box::new(QT::Str));
                        let idx = self.new_temp(ty.clone(), &format!("q_str_split({}, {})", s, sep.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) }
                    }
                    "chars" => {
                        let ty = QT::Arr(Box::new(QT::Str));
                        let idx = self.new_temp(ty.clone(), &format!("q_str_chars({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) }
                    }
                    "char_len" | "chars_count" => ExprVal { code: format!("q_str_char_len({})", s), ty: QT::Int, owned: None },
                    "lines" => {
                        let nl = self.intern_lit("\n");
                        let ty = QT::Arr(Box::new(QT::Str));
                        let idx = self.new_temp(ty.clone(), &format!("q_str_split({}, {})", s, nl));
                        ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) }
                    }
                    "to_int" | "parse_int" => ExprVal { code: format!("q_parse_int({})", s), ty: QT::Int, owned: None },
                    "to_float" | "parse_float" => ExprVal { code: format!("q_parse_float({})", s), ty: QT::Float, owned: None },
                    "to_str" => {
                        let idx = self.new_temp(QT::Str, &format!("q_str_retain({})", s));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    _ => {
                        self.error("E160", format!("str has no method '{}'", name), sp, Some("available: len, is_empty, trim, upper, lower, find, contains, starts_with, ends_with, replace, repeat, slice, char_at, char_len, split, lines, chars, to_int, to_float, to_str"));
                        ExprVal { code: "0".into(), ty: QT::Int, owned: None }
                    }
                }
            }
            QT::Arr(ref el) => {
                let et = (**el).clone();
                let a = rc;
                let arr_ty = QT::Arr(el.clone());
                match name {
                    "len" => ExprVal { code: format!("({})->len", a), ty: QT::Int, owned: None },
                    "is_empty" => ExprVal { code: format!("(({})->len == 0)", a), ty: QT::Bool, owned: None },
                    "push" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "0".into(), ty: QT::Unit, owned: None }; }
                        let v = one(self, 0);
                        let v = self.coerce(v, &et, sp);
                        let taken = self.take(v);
                        let ev = self.fresh("e");
                        self.line(&format!("{{ {} {} = {}; q_arr_push_raw({}, &{}); }}", et.ctype(), ev, taken, a, ev));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "pop" => {
                        let t = self.fresh("t");
                        self.line(&format!("{} {};", et.ctype(), t));
                        self.line(&format!("q_arr_pop_raw({}, &{});", a, t));
                        if et.is_owned() {
                            let idx = self.new_temp(et.clone(), &t);
                            ExprVal { code: self.temps[idx].cname.clone(), ty: et, owned: Some(idx) }
                        } else {
                            ExprVal { code: t, ty: et, owned: None }
                        }
                    }
                    "get" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "0".into(), ty: et, owned: None }; }
                        let i = one(self, 0);
                        let i = self.coerce(i, &QT::Int, sp);
                        ExprVal { code: format!("(*({} *)q_arr_at_raw({}, {}))", et.ctype(), a, i.code), ty: et, owned: None }
                    }
                    "first" => ExprVal { code: format!("(*({} *)q_arr_at_raw({}, 0))", et.ctype(), a), ty: et, owned: None },
                    "last" => ExprVal { code: format!("(*({} *)q_arr_at_raw({}, ({})->len - 1))", et.ctype(), a, a), ty: et, owned: None },
                    "clear" => {
                        self.line(&format!("q_arr_clear({});", a));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "reserve" => {
                        let n = one(self, 0);
                        let n = self.coerce(n, &QT::Int, sp);
                        self.line(&format!("q_arr_reserve({}, {});", a, n.code));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "copy" => {
                        let idx = self.new_temp(arr_ty.clone(), &format!("q_arr_copy({})", a));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: arr_ty, owned: Some(idx) }
                    }
                    "slice" => {
                        let x = one(self, 0);
                        let y = one(self, 1);
                        let idx = self.new_temp(arr_ty.clone(), &format!("q_arr_slice({}, {}, {})", a, x.code, y.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: arr_ty, owned: Some(idx) }
                    }
                    "join" => {
                        if et != QT::Str {
                            self.error("E161", "join is only available on [str]", sp, None);
                            return ExprVal { code: "q_empty_str".into(), ty: QT::Str, owned: None };
                        }
                        let sep = one(self, 0);
                        let sep = self.coerce(sep, &QT::Str, sp);
                        let idx = self.new_temp(QT::Str, &format!("q_str_join_arr({}, {})", sep.code, a));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "sort" => {
                        let cmp = match et {
                            QT::Int => "qcmp_i64",
                            QT::Float => "qcmp_f64",
                            QT::Str => "qcmp_str",
                            _ => { self.error("E162", format!("sort is not supported for [{}]", et.display()), sp, None); "" }
                        };
                        if !cmp.is_empty() {
                            self.line(&format!("q_arr_sort_raw({}, {});", a, cmp));
                        }
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "reverse" => {
                        let i = self.fresh("i");
                        let j = self.fresh("j");
                        let t = self.fresh("t");
                        self.line(&format!("{{ int64_t {} = 0, {} = ({})->len - 1; while ({} < {}) {{ {} {} = *({} *)q_arr_at_raw({}, {}); *({} *)q_arr_at_raw({}, {}) = *({} *)q_arr_at_raw({}, {}); *({} *)q_arr_at_raw({}, {}) = {}; {}++; {}--; }} }}",
                            i, j, a, i, j, et.ctype(), t, et.ctype(), a, i, et.ctype(), a, i, et.ctype(), a, j, et.ctype(), a, j, t, i, j));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "index_of" | "contains" => {
                        let v = one(self, 0);
                        let v = self.coerce(v, &et, sp);
                        let res = self.fresh("idx");
                        let i = self.fresh("i");
                        let ev = self.fresh("e");
                        let eq = if et == QT::Str {
                            format!("q_str_eq({}, {})", ev, v.code)
                        } else if et == QT::Int || et == QT::Float {
                            format!("({} == {})", ev, v.code)
                        } else {
                            self.error("E163", format!("contains/index_of is not supported for [{}]", et.display()), sp, None);
                            "false".to_string()
                        };
                        self.line(&format!("int64_t {} = -1;", res));
                        self.line(&format!("{{ int64_t {}; for ({} = 0; {} < ({})->len; {}++) {{ {} {} = *({} *)q_arr_at_raw({}, {}); if ({}) {{ {} = {}; break; }} }} }}",
                            i, i, i, a, i, et.ctype(), ev, et.ctype(), a, i, eq, res, i));
                        if name == "contains" {
                            ExprVal { code: format!("({} >= 0)", res), ty: QT::Bool, owned: None }
                        } else {
                            ExprVal { code: res, ty: QT::Int, owned: None }
                        }
                    }
                    "remove" => {
                        let i = one(self, 0);
                        let t = self.fresh("t");
                        self.line(&format!("{} {};", et.ctype(), t));
                        self.line(&format!("q_arr_remove_raw({}, {}, &{});", a, i.code, t));
                        if et.is_owned() {
                            let idx = self.new_temp(et.clone(), &t);
                            ExprVal { code: self.temps[idx].cname.clone(), ty: et, owned: Some(idx) }
                        } else {
                            ExprVal { code: t, ty: et, owned: None }
                        }
                    }
                    "insert" => {
                        let i = one(self, 0);
                        let v = one(self, 1);
                        let v = self.coerce(v, &et, sp);
                        let taken = self.take(v);
                        let ev = self.fresh("e");
                        self.line(&format!("{{ {} {} = {}; q_arr_insert_raw({}, {}, &{}); }}", et.ctype(), ev, taken, a, i.code, ev));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    _ => {
                        self.error("E164", format!("[{}] has no method '{}'", et.display(), name), sp, Some("available: len, is_empty, push, pop, get, first, last, clear, copy, slice, join, sort, reverse, contains, index_of, remove, insert, reserve"));
                        ExprVal { code: "0".into(), ty: QT::Int, owned: None }
                    }
                }
            }
            QT::Map(kt, vt) => {
                let m = rc;
                let kt = *kt;
                let vt = *vt;
                match name {
                    "len" => ExprVal { code: format!("q_map_len({})", m), ty: QT::Int, owned: None },
                    "is_empty" => ExprVal { code: format!("(q_map_len({}) == 0)", m), ty: QT::Bool, owned: None },
                    "has" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "false".into(), ty: QT::Bool, owned: None }; }
                        let k = one(self, 0);
                        let k = self.coerce(k, &kt, sp);
                        if kt == QT::Int && vt == QT::Int {
                            ExprVal { code: format!("q_map_has_ii({}, {})", m, k.code), ty: QT::Bool, owned: None }
                        } else {
                            let key = key_literal(&kt, &k.code);
                            ExprVal { code: format!("q_map_has_raw({}, {})", m, key), ty: QT::Bool, owned: None }
                        }
                    }
                    "get" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "0".into(), ty: vt, owned: None }; }
                        let k = one(self, 0);
                        let k = self.coerce(k, &kt, sp);
                        let t = self.fresh("t");
                        self.line(&format!("{} {} = {{0}};", vt.ctype(), t));
                        if kt == QT::Int && vt == QT::Int {
                            self.line(&format!("if (!q_map_get_ii({}, {}, &{})) q_panic_c(\"key not found\", {});", m, k.code, t, sp.line));
                        } else {
                            let key = key_literal(&kt, &k.code);
                            self.line(&format!("if (!q_map_get_raw({}, {}, &{})) q_panic_c(\"key not found\", {});", m, key, t, sp.line));
                        }
                        ExprVal { code: t, ty: vt, owned: None }
                    }
                    "get_or" => {
                        if !self.check_arity(name, args, 2, sp) { return ExprVal { code: "0".into(), ty: vt, owned: None }; }
                        let k = one(self, 0);
                        let k = self.coerce(k, &kt, sp);
                        let key = key_literal(&kt, &k.code);
                        let d = one(self, 1);
                        let d = self.coerce(d, &vt, sp);
                        let dt = self.take(d);
                        let t = self.fresh("t");
                        self.line(&format!("{} {};", vt.ctype(), t));
                        if vt.is_owned() {
                            let rel = vt.release_call(&dt).unwrap_or_default();
                            self.line(&format!("if (q_map_get_raw({}, {}, &{})) {{ {} = {}; {} }} else {{ {} = {}; }}", m, key, t, t, vt.retain_expr(&t), rel, t, dt));
                        } else if kt == QT::Int && vt == QT::Int {
                            self.line(&format!("if (!q_map_get_ii({}, {}, &{})) {{ {} = {}; }}", m, k.code, t, t, dt));
                        } else {
                            self.line(&format!("if (!q_map_get_raw({}, {}, &{})) {{ {} = {}; }}", m, key, t, t, dt));
                        }
                        if vt.is_owned() {
                            let idx = self.new_temp(vt.clone(), &t);
                            ExprVal { code: self.temps[idx].cname.clone(), ty: vt, owned: Some(idx) }
                        } else {
                            ExprVal { code: t, ty: vt, owned: None }
                        }
                    }
                    "set" => {
                        if !self.check_arity(name, args, 2, sp) { return ExprVal { code: "0".into(), ty: QT::Unit, owned: None }; }
                        let k = one(self, 0);
                        let k = self.coerce(k, &kt, sp);
                        let v = one(self, 1);
                        let v = self.coerce(v, &vt, sp);
                        if kt == QT::Int && vt == QT::Int {
                            self.line(&format!("q_map_set_ii({}, {}, {});", m, k.code, v.code));
                        } else {
                            let key = key_literal(&kt, &k.code);
                            let val = self.value_ptr(&vt, &v.code);
                            self.line(&format!("q_map_set_raw({}, {}, {});", m, key, val));
                        }
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "remove" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "false".into(), ty: QT::Bool, owned: None }; }
                        let k = one(self, 0);
                        let k = self.coerce(k, &kt, sp);
                        if kt == QT::Int && vt == QT::Int {
                            ExprVal { code: format!("q_map_del_ii({}, {})", m, k.code), ty: QT::Bool, owned: None }
                        } else {
                            let key = key_literal(&kt, &k.code);
                            ExprVal { code: format!("q_map_del_raw({}, {})", m, key), ty: QT::Bool, owned: None }
                        }
                    }
                    "clear" => {
                        self.line(&format!("q_map_clear({});", m));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "reserve" => {
                        let n = one(self, 0);
                        let n = self.coerce(n, &QT::Int, sp);
                        self.line(&format!("q_map_reserve({}, {});", m, n.code));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "keys" | "values" => {
                        let is_keys = name == "keys";
                        let et = if is_keys { kt.clone() } else { vt.clone() };
                        let ty = QT::Arr(Box::new(et.clone()));
                        let t = self.fresh("t");
                        self.line(&format!("QArr *{} = q_arr_new({}, {});", t, et.esz(), et.kind()));
                        self.set_arr_hooks(&t, &et);
                        self.line(&format!("q_map_{}_into({}, {});", if is_keys { "keys" } else { "vals" }, m, t));
                        let idx = self.new_temp(ty.clone(), &t);
                        ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) }
                    }
                    _ => {
                        self.error("E165", format!("Map has no method '{}'", name), sp, Some("available: len, is_empty, has, get, get_or, set, remove, keys, values, clear"));
                        ExprVal { code: "0".into(), ty: QT::Int, owned: None }
                    }
                }
            }
            QT::Json => {
                let j = rc;
                match name {
                    "kind" => {
                        let idx = self.new_temp(QT::Str, &format!("q_json_kind_name({})", j));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "is_null" => ExprVal { code: format!("q_json_is_null({})", j), ty: QT::Bool, owned: None },
                    "len" => ExprVal { code: format!("q_json_len({})", j), ty: QT::Int, owned: None },
                    "as_int" | "int" => ExprVal { code: format!("q_json_as_int({})", j), ty: QT::Int, owned: None },
                    "as_float" | "float" => ExprVal { code: format!("q_json_as_float({})", j), ty: QT::Float, owned: None },
                    "as_bool" | "bool" => ExprVal { code: format!("q_json_as_bool({})", j), ty: QT::Bool, owned: None },
                    "as_str" | "str" => {
                        let idx = self.new_temp(QT::Str, &format!("q_json_as_str({})", j));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "get" => {
                        let k = one(self, 0);
                        let k = self.coerce(k, &QT::Str, sp);
                        let idx = self.new_temp(QT::Json, &format!("q_json_get({}, {})", j, k.code));
                        self.line(&format!("if (!{}) q_panic_c(\"json key not found\", {});", self.temps[idx].cname, sp.line));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) }
                    }
                    "get_or" => {
                        let k = one(self, 0);
                        let k = self.coerce(k, &QT::Str, sp);
                        let d = one(self, 1);
                        let d = self.coerce(d, &QT::Json, sp);
                        let dt = self.take(d);
                        let idx = self.new_temp(QT::Json, "NULL");
                        self.line(&format!("if (!({} = q_json_get({}, {}))) {} = {}; else q_json_release({});", self.temps[idx].cname, j, k.code, self.temps[idx].cname, dt, dt));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) }
                    }
                    "has" => {
                        let k = one(self, 0);
                        let k = self.coerce(k, &QT::Str, sp);
                        ExprVal { code: format!("q_json_has({}, {})", j, k.code), ty: QT::Bool, owned: None }
                    }
                    "at" => {
                        let i = one(self, 0);
                        let i = self.coerce(i, &QT::Int, sp);
                        let idx = self.new_temp(QT::Json, &format!("q_json_at({}, {})", j, i.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) }
                    }
                    "set" => {
                        if !self.check_arity(name, args, 2, sp) { return ExprVal { code: "0".into(), ty: QT::Unit, owned: None }; }
                        let k = one(self, 0);
                        let k = self.coerce(k, &QT::Str, sp);
                        let v = one(self, 1);
                        let v = self.coerce(v, &QT::Json, sp);
                        let taken = self.take(v);
                        self.line(&format!("q_json_obj_set({}, {}, {});", j, k.code, taken));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "push" => {
                        if !self.check_arity(name, args, 1, sp) { return ExprVal { code: "0".into(), ty: QT::Unit, owned: None }; }
                        let v = one(self, 0);
                        let v = self.coerce(v, &QT::Json, sp);
                        let taken = self.take(v);
                        self.line(&format!("q_json_arr_push({}, {});", j, taken));
                        ExprVal { code: "0".into(), ty: QT::Unit, owned: None }
                    }
                    "stringify" | "to_str" => {
                        let idx = self.new_temp(QT::Str, &format!("q_json_stringify({}, false)", j));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "pretty" => {
                        let idx = self.new_temp(QT::Str, &format!("q_json_stringify({}, true)", j));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    _ => {
                        self.error("E170", format!("Json has no method '{}'", name), sp, Some("available: kind, is_null, len, as_int, as_float, as_bool, as_str, get, get_or, has, at, set, push, stringify, pretty"));
                        ExprVal { code: "0".into(), ty: QT::Int, owned: None }
                    }
                }
            }
            QT::Int => {
                let v = rc;
                match name {
                    "abs" => ExprVal { code: format!("q_abs_i({}, {})", v, sp.line), ty: QT::Int, owned: None },
                    "to_str" => {
                        let idx = self.new_temp(QT::Str, &format!("q_int_to_str({})", v));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "to_float" => ExprVal { code: format!("(double)({})", v), ty: QT::Float, owned: None },
                    "min" | "max" => {
                        let o = one(self, 0);
                        let fnc = if name == "min" { "q_min_i" } else { "q_max_i" };
                        ExprVal { code: format!("{}({}, {})", fnc, v, o.code), ty: QT::Int, owned: None }
                    }
                    "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add" | "saturating_sub" | "saturating_mul" => {
                        let o = one(self, 0);
                        let fnc = format!("q_{}_i", name);
                        ExprVal { code: format!("{}({}, {})", fnc, v, o.code), ty: QT::Int, owned: None }
                    }
                    _ => { self.error("E166", format!("int has no method '{}'", name), sp, Some("available: abs, to_str, to_float, min, max, wrapping_add, wrapping_sub, wrapping_mul, saturating_add, saturating_sub, saturating_mul")); ExprVal { code: "0".into(), ty: QT::Int, owned: None } }
                }
            }
            QT::Float => {
                let v = rc;
                match name {
                    "abs" => ExprVal { code: format!("q_abs_f({})", v), ty: QT::Float, owned: None },
                    "to_int" => ExprVal { code: format!("q_f2i({}, {})", v, sp.line), ty: QT::Int, owned: None },
                    "to_str" => {
                        let idx = self.new_temp(QT::Str, &format!("q_float_to_str({})", v));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    "round" => ExprVal { code: format!("round({})", v), ty: QT::Float, owned: None },
                    "floor" => ExprVal { code: format!("floor({})", v), ty: QT::Float, owned: None },
                    "ceil" => ExprVal { code: format!("ceil({})", v), ty: QT::Float, owned: None },
                    "fmt" => {
                        let d = one(self, 0);
                        let idx = self.new_temp(QT::Str, &format!("q_float_fmt({}, {})", v, d.code));
                        ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                    }
                    _ => { self.error("E167", format!("float has no method '{}'", name), sp, Some("available: abs, to_int, to_str, round, floor, ceil, fmt")); ExprVal { code: "0".into(), ty: QT::Float, owned: None } }
                }
            }
            QT::Bool => match name {
                "to_str" => {
                    let idx = self.new_temp(QT::Str, &format!("q_bool_to_str({})", rc));
                    ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
                }
                _ => { self.error("E168", format!("bool has no method '{}'", name), sp, None); ExprVal { code: "0".into(), ty: QT::Int, owned: None } }
            },
            other => {
                self.error("E169", format!("type '{}' has no methods", other.display()), sp, None);
                ExprVal { code: "0".into(), ty: QT::Int, owned: None }
            }
        }
    }
}

impl Gen {
    fn gen_stdlib(&mut self, module: &str, name: &str, args: &[Expr], sp: Span) -> Option<ExprVal> {
        let one = |g: &mut Gen, i: usize| -> ExprVal {
            match args.get(i) {
                Some(a) => {
                    let v = g.gen_expr(a);
                    let later_mutates = args.iter().skip(i + 1).any(super::may_mutate);
                    if later_mutates && v.owned.is_none() && v.ty.is_owned() && !Gen::is_lit_code(&v.code) {
                        let idx = g.new_temp(v.ty.clone(), &v.ty.retain_expr(&v.code));
                        ExprVal { code: g.temps[idx].cname.clone(), ty: v.ty, owned: None }
                    } else {
                        v
                    }
                }
                None => ExprVal { code: "0".into(), ty: QT::Int, owned: None },
            }
        };
        match module {
            "json" => match name {
                "parse" => {
                    if !self.check_arity("json.parse", args, 1, sp) { return Some(ExprVal { code: "NULL".into(), ty: QT::Json, owned: None }); }
                    let v = one(self, 0);
                    let v = self.coerce(v, &QT::Str, sp);
                    let idx = self.new_temp(QT::Json, &format!("q_json_parse({})", v.code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) })
                }
                "stringify" => {
                    let v = one(self, 0);
                    let v = self.coerce(v, &QT::Json, sp);
                    let pretty = if let Some(a) = args.get(1) {
                        let p = self.gen_expr(a);
                        p.code
                    } else { "false".to_string() };
                    let idx = self.new_temp(QT::Str, &format!("q_json_stringify({}, {})", v.code, pretty));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) })
                }
                "null" => { let idx = self.new_temp(QT::Json, "q_json_nullv()"); Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) }) }
                "bool" | "boolean" => {
                    let v = one(self, 0);
                    let idx = self.new_temp(QT::Json, &format!("q_json_boolv({})", v.code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) })
                }
                "int" => {
                    let v = one(self, 0);
                    let idx = self.new_temp(QT::Json, &format!("q_json_intv({})", v.code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) })
                }
                "float" | "number" => {
                    let v = one(self, 0);
                    let code = if v.ty == QT::Int { format!("(double)({})", v.code) } else { v.code };
                    let idx = self.new_temp(QT::Json, &format!("q_json_floatv({})", code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) })
                }
                "str" => {
                    let v = one(self, 0);
                    let v = self.coerce(v, &QT::Str, sp);
                    let taken = self.take(v);
                    let idx = self.new_temp(QT::Json, &format!("q_json_strv({})", taken));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) })
                }
                "array" => { let idx = self.new_temp(QT::Json, "q_json_arrv()"); Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) }) }
                "object" => { let idx = self.new_temp(QT::Json, "q_json_objv()"); Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Json, owned: Some(idx) }) }
                _ => None,
            },
            "math" => match name {
                "pi" => Some(ExprVal { code: "3.14159265358979323846".into(), ty: QT::Float, owned: None }),
                "e" => Some(ExprVal { code: "2.71828182845904523536".into(), ty: QT::Float, owned: None }),
                "log2" | "log10" => {
                    let v = one(self, 0);
                    let c = if v.ty == QT::Int { format!("(double)({})", v.code) } else { v.code };
                    Some(ExprVal { code: format!("{}({})", name, c), ty: QT::Float, owned: None })
                }
                "atan2" => {
                    let a = one(self, 0);
                    let b = one(self, 1);
                    Some(ExprVal { code: format!("atan2((double)({}), (double)({}))", a.code, b.code), ty: QT::Float, owned: None })
                }
                _ => self.gen_builtin(name, args, sp),
            },
            "fs" => match name {
                "read" | "read_file" => {
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, sp);
                    let idx = self.new_temp(QT::Str, &format!("q_read_file({}, NULL)", p.code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) })
                }
                "write" | "write_file" => {
                    if args.len() != 2 {
                        self.error("E113", format!("fs.{} expects 2 arguments, got {}", name, args.len()), sp, None);
                        return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None });
                    }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    let p = self.retain_if_later_mutates(p, args.get(1));
                    let d = one(self, 1);
                    let d = self.coerce(d, &QT::Str, args[1].span);
                    Some(ExprVal { code: format!("q_write_file({}, {})", p.code, d.code), ty: QT::Bool, owned: None })
                }
                "append" => {
                    if args.len() != 2 {
                        self.error("E113", format!("fs.append expects 2 arguments, got {}", args.len()), sp, None);
                        return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None });
                    }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    let p = self.retain_if_later_mutates(p, args.get(1));
                    let d = one(self, 1);
                    let d = self.coerce(d, &QT::Str, args[1].span);
                    Some(ExprVal { code: format!("q_fs_append({}, {})", p.code, d.code), ty: QT::Bool, owned: None })
                }
                "exists" => {
                    if !self.check_arity("fs.exists", args, 1, sp) { return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None }); }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    Some(ExprVal { code: format!("q_fs_exists({})", p.code), ty: QT::Bool, owned: None })
                }
                "is_dir" => {
                    if !self.check_arity("fs.is_dir", args, 1, sp) { return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None }); }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    Some(ExprVal { code: format!("q_fs_is_dir({})", p.code), ty: QT::Bool, owned: None })
                }
                "is_symlink" => {
                    if !self.check_arity("fs.is_symlink", args, 1, sp) { return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None }); }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    Some(ExprVal { code: format!("q_fs_is_symlink({})", p.code), ty: QT::Bool, owned: None })
                }
                "remove" => {
                    if !self.check_arity("fs.remove", args, 1, sp) { return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None }); }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    Some(ExprVal { code: format!("q_fs_remove({})", p.code), ty: QT::Bool, owned: None })
                }
                "mkdir" => {
                    if !self.check_arity("fs.mkdir", args, 1, sp) { return Some(ExprVal { code: "false".into(), ty: QT::Bool, owned: None }); }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    Some(ExprVal { code: format!("q_fs_mkdir({})", p.code), ty: QT::Bool, owned: None })
                }
                "list_dir" | "list" => {
                    if !self.check_arity("fs.list_dir", args, 1, sp) { return Some(ExprVal { code: "NULL".into(), ty: QT::Arr(Box::new(QT::Str)), owned: None }); }
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, args[0].span);
                    let ty = QT::Arr(Box::new(QT::Str));
                    let idx = self.new_temp(ty.clone(), &format!("q_fs_list_dir({})", p.code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) })
                }
                _ => None,
            },
            "os" | "cli" => match name {
                "args" => {
                    let ty = QT::Arr(Box::new(QT::Str));
                    let idx = self.new_temp(ty.clone(), "q_args_arr()");
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty, owned: Some(idx) })
                }
                "env" | "getenv" => {
                    let p = one(self, 0);
                    let p = self.coerce(p, &QT::Str, sp);
                    let idx = self.new_temp(QT::Str, &format!("q_getenv({})", p.code));
                    Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) })
                }
                "cwd" => { let idx = self.new_temp(QT::Str, "q_os_cwd()"); Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }) }
                "platform" => { let idx = self.new_temp(QT::Str, "q_os_platform()"); Some(ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }) }
                "exit" => {
                    let c = one(self, 0);
                    self.line(&format!("q_exit({});", c.code));
                    Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
                }
                "sleep_ms" => {
                    let c = one(self, 0);
                    self.line(&format!("q_sleep_ms({});", c.code));
                    Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
                }
                _ => None,
            },
            "time" => match name {
                "clock_ms" => Some(ExprVal { code: "q_clock_ms()".into(), ty: QT::Int, owned: None }),
                "unix" | "now" => Some(ExprVal { code: "q_now_unix()".into(), ty: QT::Int, owned: None }),
                "sleep_ms" => {
                    let c = one(self, 0);
                    self.line(&format!("q_sleep_ms({});", c.code));
                    Some(ExprVal { code: "0".into(), ty: QT::Unit, owned: None })
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl Gen {
    fn gen_enum_variant_named(&mut self, en: &str, vn: &str, fields: &[(String, Expr)], sp: Span) -> ExprVal {
        let Some(variants) = self.enums.get(en).cloned() else {
            self.error("E126", format!("unknown enum '{}'", en), sp, Some("declare an enum with that name"));
            return ExprVal { code: "0".into(), ty: QT::Named(en.to_string()), owned: None };
        };
        let Some(vinfo) = variants.iter().find(|v| v.name == vn).cloned() else {
            self.error("E111", format!("enum '{}' has no variant '{}'", en, vn), sp, None);
            return ExprVal { code: "0".into(), ty: QT::Named(en.to_string()), owned: None };
        };
        let idx = self.new_temp(QT::Named(en.to_string()), "{0}");
        let cname = self.temps[idx].cname.clone();
        self.line(&format!("{}.tag = {};", cname, vinfo.tag));
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for (fname, fexpr) in fields {
            let Some((_, fty)) = vinfo.fields.iter().find(|(f, _)| f == fname) else {
                self.error("E127", format!("variant '{}.{}' has no field '{}'", en, vn, fname), sp, None);
                continue;
            };
            if !seen.insert(fname.as_str()) {
                self.error("E127", format!("duplicate field '{}' in '{}.{}'", fname, en, vn), fexpr.span, Some("specify each field only once"));
                continue;
            }
            let v = self.gen_expr(fexpr);
            let v = self.coerce(v, fty, fexpr.span);
            let taken = self.take(v);
            self.line(&format!("{}.u.u_{}.f_{} = {};", cname, vn, fname, taken));
        }
        for (fname, _) in &vinfo.fields {
            if !fields.iter().any(|(f, _)| f == fname) {
                self.error("E128", format!("missing field '{}' in '{}.{}'", fname, en, vn), sp, Some("all fields must be provided"));
            }
        }
        let _ = vinfo.named;
        ExprVal { code: cname, ty: QT::Named(en.to_string()), owned: Some(idx) }
    }
}

fn fmt_float(v: f64) -> String {
    let s = format!("{:?}", v);
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
        s
    } else {
        format!("{}.0", s)
    }
}

fn method_ret(rt: &QT, name: &str) -> Option<QT> {
    let s = |t: QT| Some(t);
    let arr = |t: QT| Some(QT::Arr(Box::new(t)));
    match rt {
        QT::Str => match name {
            "len" | "find" | "index_of" | "to_int" | "parse_int" | "char_len" | "chars_count" => s(QT::Int),
            "is_empty" | "contains" | "starts_with" | "ends_with" => s(QT::Bool),
            "to_float" | "parse_float" => s(QT::Float),
            "trim" | "upper" | "to_upper" | "lower" | "to_lower" | "replace" | "repeat" | "slice" | "substr" | "char_at" | "to_str" | "trim_start" | "trim_end" => s(QT::Str),
            "split" | "chars" | "lines" => arr(QT::Str),
            _ => None,
        },
        QT::Arr(el) => match name {
            "len" | "index_of" => s(QT::Int),
            "is_empty" | "contains" => s(QT::Bool),
            "pop" | "get" | "first" | "last" | "remove" => s((**el).clone()),
            "copy" | "slice" => arr((**el).clone()),
            "join" => s(QT::Str),
            "push" | "clear" | "sort" | "reverse" | "insert" | "reserve" => s(QT::Unit),
            _ => None,
        },
        QT::Map(k, v) => match name {
            "len" => s(QT::Int),
            "is_empty" | "has" | "remove" => s(QT::Bool),
            "get" | "get_or" => s((**v).clone()),
            "set" | "clear" | "reserve" => s(QT::Unit),
            "keys" => arr((**k).clone()),
            "values" => arr((**v).clone()),
            _ => None,
        },
        QT::Json => match name {
            "kind" | "as_str" | "str" | "stringify" | "to_str" | "pretty" => s(QT::Str),
            "is_null" | "has" | "as_bool" | "bool" => s(QT::Bool),
            "len" | "as_int" | "int" => s(QT::Int),
            "as_float" | "float" => s(QT::Float),
            "get" | "get_or" | "at" => s(QT::Json),
            "set" | "push" => s(QT::Unit),
            _ => None,
        },
        QT::Int => match name {
            "abs" | "min" | "max" | "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add" | "saturating_sub" | "saturating_mul" => s(QT::Int),
            "to_float" => s(QT::Float),
            "to_str" => s(QT::Str),
            _ => None,
        },
        QT::Float => match name {
            "abs" | "round" | "floor" | "ceil" => s(QT::Float),
            "to_int" => s(QT::Int),
            "to_str" | "fmt" => s(QT::Str),
            _ => None,
        },
        QT::Bool => match name {
            "to_str" => s(QT::Str),
            _ => None,
        },
        _ => None,
    }
}

fn builtin_ret_type(name: &str, args: &[Expr], g: &mut Gen) -> Option<QT> {
    let t = match name {
        "print" | "println" | "eprint" | "panic" | "assert" | "exit" => QT::Unit,
        "str" | "to_str" => QT::Str,
        "int" | "len" | "clock_ms" | "random" => QT::Int,
        "float" | "sqrt" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan" | "log" | "exp" => QT::Float,
        "pow" => {
            if args.len() > 2 { QT::Int } else { QT::Float }
        }
        "abs" | "min" | "max" => {
            let mut is_f = false;
            for a in args {
                if let Some(QT::Float) = g.infer_expr(a) {
                    is_f = true;
                }
            }
            if is_f { QT::Float } else { QT::Int }
        }
        "read_line" | "read_file" => QT::Str,
        "write_file" => QT::Bool,
        "args" => QT::Arr(Box::new(QT::Str)),
        _ => return None,
    };
    Some(t)
}

fn stdlib_ret(module: &str, name: &str, args: &[Expr], g: &mut Gen) -> Option<QT> {
    match module {
        "json" => match name {
            "parse" => Some(QT::Json),
            "stringify" => Some(QT::Str),
            "null" | "boolean" | "number" | "array" | "object" => Some(QT::Json),
            "bool" | "int" | "float" | "str" => Some(QT::Json),
            _ => None,
        },
        "math" => match name {
            "pi" | "e" | "sqrt" | "pow" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan" | "log" | "log2" | "log10" | "exp" | "atan2" => Some(QT::Float),
            "abs" | "min" | "max" => {
                let mut is_f = false;
                for a in args {
                    if let Some(QT::Float) = g.infer_expr(a) {
                        is_f = true;
                    }
                }
                Some(if is_f { QT::Float } else { QT::Int })
            }
            _ => None,
        },
        "fs" => match name {
            "read" | "read_file" => Some(QT::Str),
            "write" | "write_file" | "append" | "exists" | "is_dir" | "is_symlink" | "remove" | "mkdir" => Some(QT::Bool),
            "list_dir" | "list" => Some(QT::Arr(Box::new(QT::Str))),
            _ => None,
        },
        "os" => match name {
            "args" => Some(QT::Arr(Box::new(QT::Str))),
            "env" | "cwd" | "platform" | "getenv" => Some(QT::Str),
            "exit" => Some(QT::Unit),
            "sleep_ms" => Some(QT::Unit),
            _ => None,
        },
        "time" => match name {
            "clock_ms" | "unix" | "now" => Some(QT::Int),
            "sleep_ms" => Some(QT::Unit),
            _ => None,
        },
        "cli" => match name {
            "args" => Some(QT::Arr(Box::new(QT::Str))),
            _ => None,
        },
        _ => None,
    }
}
