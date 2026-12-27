use super::*;
use crate::ast::*;

impl Gen {
    pub fn gen_stmt(&mut self, s: &Stmt) {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        match s {
            Stmt::Let { name, ty, mutable, init, span } => {
                let cname = self.fresh(&format!("v_{}", name));
                // Map.new() requires the annotated Map[K, V] type
                if is_map_new(init) {
                    if let Some(Ty::Named { name: mn, args: margs, .. }) = ty
                        && mn == "Map"
                        && margs.len() == 2
                    {
                        let kq = self.resolve_ty(&margs[0], *span);
                        let vq = self.resolve_ty(&margs[1], *span);
                        self.validate_map_types(&kq, &vq, *span);
                        if let QT::Named(kn) = &kq {
                            let kn = c_type_name(kn);
                            self.line(&format!("QMap *{} = q_map_new2({}, {}, {}, {});", cname, kq.esz(), vq.esz(), kq.kind(), vq.kind()));
                            self.line(&format!("q_map_set_key_hooks({}, q_hash_elem_{1}, q_eq_elem_{1}, q_drop_elem_{1}, q_ret_elem_{1});", cname, kn));
                        } else {
                            self.line(&format!("QMap *{} = q_map_new({}, {}, {});", cname, vq.esz(), kq.kind(), vq.kind()));
                        }
                        self.set_map_hooks(&cname, &vq);
                        self.flush_temps_since(tmark);
                        self.scopes.last_mut().unwrap().vars.push(Var {
                            src: name.clone(),
                            cname,
                            ty: QT::Map(Box::new(kq), Box::new(vq)),
                            owned: true,
                            released: false,
                            mutable: *mutable,
                        });
                        return;
                    }
                    self.error("E320", "Map.new() requires a Map[K, V] type annotation", *span, Some("write `let m: Map[str, int] = Map.new();`"));
                }
                let qt = match ty {
                    Some(t) => self.resolve_ty(t, *span),
                    None => match self.infer_expr(init) {
                        Some(t) => t,
                        None => {
                            self.error("E300", "cannot infer the type of this variable", *span, Some("add a type annotation: `let x: int = ...`"));
                            QT::Int
                        }
                    },
                };
                if qt == QT::Unit {
                    if name != "_" {
                        self.error("E319", "cannot bind a value of type ()", *span, Some("call it as a statement instead: `f();`"));
                    }
                    // Evaluate for its effects; nothing to bind.
                    let ign = self.fresh("ign");
                    self.line(&format!("int64_t {} = 0; (void){};", ign, ign));
                    self.gen_expr_into(init, &ign, &QT::Unit);
                    self.flush_temps_since(tmark);
                    return;
                }
                self.line(&format!("{} {} = {{0}};", qt.ctype(), cname));
                self.gen_expr_into(init, &cname, &qt);
                self.flush_temps_since(tmark);
                self.scopes.last_mut().unwrap().vars.push(Var {
                    src: name.clone(),
                    cname,
                    ty: qt,
                    owned: true,
                    released: false,
                    mutable: *mutable,
                });
            }
            Stmt::Assign { target, op, value, span, op_span } => {
                self.gen_assign(target, *op, value, *span, *op_span);
            }
            Stmt::Expr { expr, .. } => {
                match &expr.kind {
                    ExprKind::Match { .. } => {
                        self.gen_match(expr, None);
                    }
                    ExprKind::Block(_) | ExprKind::If { .. } => {
                        let t = self.fresh("ign");
                        self.line(&format!("int64_t {} = 0; (void){};", t, t));
                        self.gen_expr_into(expr, &t, &QT::Unit);
                    }
                    _ => {
                        let v = self.gen_expr(expr);
                        // "0" means the builtin already emitted its own statements.
                        // Unit-returning calls must still be emitted: they have effects.
                        if v.code != "0" {
                            self.line(&format!("(void)({});", v.code));
                        }
                        self.flush_temps_since(tmark);
                    }
                }
            }
            Stmt::Return { value, .. } => {
                let sp = self.span_of_stmt(s);
                match value {
                    Some(v) if matches!(v.kind, ExprKind::Match { .. } | ExprKind::If { .. } | ExprKind::Block(_)) => {
                        let ret_ty = self.current_ret.clone();
                        let mark = self.scopes.len();
                        self.push_scope();
                        if ret_ty == QT::Unit {
                            // No result value to carry: evaluate for its effects.
                            let ign = self.fresh("ign");
                            self.line(&format!("int64_t {} = 0; (void){};", ign, ign));
                            self.gen_expr_into(v, &ign, &QT::Unit);
                            self.emit_return_value(None, sp);
                        } else {
                            let vc = self.declare_var("_ret", ret_ty.clone(), true);
                            self.gen_expr_into(v, &vc, &ret_ty);
                            let ev = ExprVal { code: vc, ty: ret_ty, owned: None };
                            self.emit_return_value(Some(ev), sp);
                        }
                        self.scopes.truncate(mark);
                    }
                    Some(v) => {
                        let ev = self.gen_expr(v);
                        self.emit_return_value(Some(ev), sp);
                    }
                    None => self.emit_return_value(None, sp),
                }
                // `return` terminated this path after releasing every live temporary.
                self.discard_temps_since(tmark);
            }
            Stmt::Break { .. } => {
                if let Some(mark) = self.loop_mark.last().copied() {
                    let tm = self.loop_temp_mark.last().copied().unwrap_or(0);
                    self.emit_temp_releases_since(tm);
                    self.emit_releases_above(mark);
                    self.line("break;");
                } else {
                    self.error("E301", "`break` outside of a loop", self.span_of_stmt(s), None);
                }
            }
            Stmt::Continue { .. } => {
                if let Some(mark) = self.loop_mark.last().copied() {
                    let tm = self.loop_temp_mark.last().copied().unwrap_or(0);
                    self.emit_temp_releases_since(tm);
                    self.emit_releases_above(mark);
                    self.line("continue;");
                } else {
                    self.error("E302", "`continue` outside of a loop", self.span_of_stmt(s), None);
                }
            }
            Stmt::While { cond, body, span } => {
                let _ = span;
                self.line("while (true) {");
                self.indent += 1;
                let mark = self.scopes.len();
                self.loop_mark.push(mark);
                self.loop_temp_mark.push(tmark);
                self.push_scope();
                let c = self.gen_bool(cond);
                self.line(&format!("if (!{}) break;", c));
                self.gen_stmt_list(body, &[], None);
                self.flush_temps_since(tmark);
                self.release_scope(mark);
                self.loop_mark.pop();
                self.loop_temp_mark.pop();
                self.indent -= 1;
                self.line("}");
            }
            Stmt::Loop { body, .. } => {
                self.line("while (true) {");
                self.indent += 1;
                let mark = self.scopes.len();
                self.loop_mark.push(mark);
                self.loop_temp_mark.push(tmark);
                self.push_scope();
                self.gen_stmt_list(body, &[], None);
                self.flush_temps_since(tmark);
                self.release_scope(mark);
                self.loop_mark.pop();
                self.loop_temp_mark.pop();
                self.indent -= 1;
                self.line("}");
            }
            Stmt::For { name, from, to, inclusive, iter, body, span } => {
                if let (Some(to), None) = (to, iter) {
                    // range loop
                    let fv = self.gen_expr(from);
                    let tv = self.gen_expr(to);
                    if fv.ty != QT::Int || tv.ty != QT::Int {
                        self.error("E303", "range bounds must be int", *span, None);
                    }
                    // Materialize the bounds before releasing their temporaries:
                    // `fc`/`tc` may reference temps (e.g. `0..s.trim().len()`).
                    let lo = self.fresh("lo");
                    let hi = self.fresh("hi");
                    self.line(&format!("int64_t {} = {};", lo, fv.code));
                    self.line(&format!("int64_t {} = {};", hi, tv.code));
                    self.flush_temps_since(tmark);
                    let lv = self.fresh(&format!("v_{}", name));
                    if *inclusive {
                        // Guard the increment at INT64_MAX so `a..=b` is defined
                        // even when b == INT64_MAX (and `continue` still works).
                        let done = self.fresh("done");
                        self.line(&format!("bool {} = false;", done));
                        self.line(&format!(
                            "for (int64_t {} = {}; !{} && {} <= {}; {} = ({} == {} ? ({} = true, {}) : {} + 1)) {{",
                            lv, lo, done, lv, hi, lv, lv, hi, done, lv, lv
                        ));
                    } else {
                        self.line(&format!("for (int64_t {} = {}; {} < {}; {}++) {{", lv, lo, lv, hi, lv));
                    }
                    self.indent += 1;
                    let mark = self.scopes.len();
                    self.loop_mark.push(mark);
                self.loop_temp_mark.push(tmark);
                    self.push_scope();
                    self.scopes.last_mut().unwrap().vars.push(Var {
                        src: name.clone(),
                        cname: lv,
                        ty: QT::Int,
                        owned: false,
                        released: false,
                        mutable: false,
                    });
                    self.gen_stmt_list(body, &[], None);
                    self.flush_temps_since(tmark);
                    self.release_scope(mark);
                    self.loop_mark.pop();
                self.loop_temp_mark.pop();
                    self.indent -= 1;
                    self.line("}");
                } else if let Some(it) = iter {
                    let v = self.gen_expr(it);
                    match v.ty.clone() {
                        QT::Arr(el) => {
                            let et = (*el).clone();
                            let owned = self.take(v);
                            let arr = self.fresh("it");
                            self.line(&format!("QArr *{} = {};", arr, owned));
                            let outer_mark = self.scopes.len();
                            self.push_scope();
                            self.scopes.last_mut().unwrap().vars.push(Var {
                                src: "".into(),
                                cname: arr.clone(),
                                ty: QT::Arr(el.clone()),
                                owned: true,
                                released: false,
                                mutable: false,
                            });
                            self.flush_temps_since(tmark);
                            let ii = self.fresh("ii");
                            let vc = self.fresh(&format!("v_{}", name));
                            self.line(&format!("for (int64_t {} = 0; {} < {}->len; {}++) {{", ii, ii, arr, ii));
                            self.indent += 1;
                            // Borrow the element but retain it: the body may mutate the array.
                            let deref = format!("*({} *)q_arr_at_raw({}, {})", et.ctype(), arr, ii);
                            let init = et.retain_expr(&deref);
                            self.line(&format!("{} {} = {};", et.ctype(), vc, init));
                            let mark = self.scopes.len();
                            self.loop_mark.push(mark);
                self.loop_temp_mark.push(tmark);
                            self.push_scope();
                            self.scopes.last_mut().unwrap().vars.push(Var {
                                src: name.clone(),
                                cname: vc,
                                ty: et.clone(),
                                owned: et.is_owned(),
                                released: false,
                                mutable: false,
                            });
                            let extra = if et.is_owned() { vec![name.clone()] } else { Vec::new() };
                            self.gen_stmt_list(body, &extra, None);
                            self.flush_temps_since(tmark);
                            self.release_scope(mark);
                            self.loop_mark.pop();
                self.loop_temp_mark.pop();
                            self.indent -= 1;
                            self.line("}");
                            self.release_scope(outer_mark);
                        }
                        other => {
                            self.error(
                                "E304",
                                format!("cannot iterate over {}", other.display()),
                                *span,
                                Some("iterate over a range (`0..n`) or an array; use `.keys()`, `.chars()` or `.lines()` to iterate a map or string"),
                            );
                        }
                    }
                } else {
                    self.error("E305", "malformed for loop", *span, None);
                }
            }
            Stmt::If { cond, then, else_, .. } => {
                if self.try_fuse_has_get(cond, then, else_) {
                    return;
                }
                let c = self.gen_bool(cond);
                self.line(&format!("if ({}) {{", c));
                self.indent += 1;
                self.gen_block_stmts(then);
                self.indent -= 1;
                if let Some(eb) = else_ {
                    self.line("} else {");
                    self.indent += 1;
                    self.gen_block_stmts(eb);
                    self.indent -= 1;
                }
                self.line("}");
            }
            Stmt::Block { body, .. } => {
                self.push_scope();
                self.gen_stmt_list(body, &[], None);
                self.flush_temps_since(tmark);
                self.release_scope(self.scopes.len() - 1);
            }
        }
    }

    pub fn span_of_stmt(&self, s: &Stmt) -> Span {
        match s {
            Stmt::Let { span, .. } => *span,
            Stmt::Assign { span, .. } => *span,
            Stmt::Expr { expr, .. } => expr.span,
            Stmt::Return { span, .. } => *span,
            Stmt::Break { span } => *span,
            Stmt::Continue { span } => *span,
            Stmt::While { span, .. } => *span,
            Stmt::For { span, .. } => *span,
            Stmt::Loop { span, .. } => *span,
            Stmt::If { span, .. } => *span,
            Stmt::Block { span, .. } => *span,
        }
    }

    /// `if m.has(k) { ... m[k] ... }` does two lookups. When the key is pure and
    /// the body cannot mutate `m`, emit one lookup and bind the value in a borrow
    /// scope so every `m[k]` in the body reuses it.
    fn try_fuse_has_get(&mut self, cond: &Expr, then: &Block, else_: &Option<Block>) -> bool {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        let ExprKind::MethodCall { recv, name, args, .. } = &cond.kind else { return false };
        if name != "has" || args.len() != 1 {
            return false;
        }
        let ExprKind::Ident(mname) = &recv.kind else { return false };
        let Some((mc, QT::Map(kt, vt), _, _)) = self.lookup_var(mname) else { return false };
        let k = &args[0];
        if !expr_is_pure_key(k) || block_may_mutate_var(then, mname) {
            return false;
        }
        // Fusing has into get only pays off if the body reuses the lookup.
        if !block_uses_map(then, mname) {
            return false;
        }
        let mut key_idents: Vec<&str> = Vec::new();
        collect_expr_idents(k, &mut key_idents);
        if block_unsafe_for_fusion(then, mname, &key_idents) {
            return false;
        }
        let kt = (*kt).clone();
        let vt = (*vt).clone();
        let kv = self.gen_expr(k);
        let kv = self.coerce(kv, &kt, k.span);
        let key = key_literal(&kt, &kv.code);
        let tv = self.fresh("mget");
        self.line(&format!("{} {} = {{0}};", vt.ctype(), tv));
        if kt == QT::Int && vt == QT::Int {
            self.line(&format!("if (q_map_get_ii({}, {}, &{})) {{", mc, kv.code, tv));
        } else {
            self.line(&format!("if (q_map_get_raw({}, {}, &{})) {{", mc, key, tv));
        }
        self.indent += 1;
        let mark = self.scopes.len();
        self.push_scope();
        // borrowed: valid while `m` is not mutated (guaranteed above)
        self.scopes.last_mut().unwrap().vars.push(Var {
            src: String::new(),
            cname: tv.clone(),
            ty: vt.clone(),
            owned: false,
            released: false,
            mutable: false,
        });
        self.index_cache.push((mc.clone(), k.clone(), tv.clone(), vt.clone()));
        for st in then {
            self.gen_stmt(st);
        }
        self.flush_temps_since(tmark);
        self.index_cache.pop();
        self.release_scope(mark);
        self.indent -= 1;
        if let Some(eb) = else_ {
            self.line("} else {");
            self.indent += 1;
            self.gen_block_stmts(eb);
            self.indent -= 1;
        }
        self.line("}");
        true
    }

    /// Generate a statement list, enabling conservative last-use ownership moves.
    ///
    /// A variable may be moved (instead of retained) at a direct, straight-line
    /// statement of the same list where it is declared (or supplied in `extra`),
    /// when the identifier occurs exactly once in that statement and never
    /// afterwards in the list (nor in the `trailing` tail expression). Marking
    /// the variable released is path-safe because the statement is unconditional
    /// and the declaration executes before it on every path that reaches it.
    pub fn gen_stmt_list(&mut self, body: &[Stmt], extra: &[String], trailing: Option<&Expr>) {
        let mut declared: Vec<String> = extra.to_vec();
        for (i, st) in body.iter().enumerate() {
            let mut cands: Vec<String> = Vec::new();
            if super::stmt_is_straight_line(st) {
                for name in &declared {
                    if super::mentions_count_stmt(st, name) != 1
                        || cands.contains(name)
                        || self.mentioned_in_ensures(name)
                    {
                        continue;
                    }
                    let used_later = body[i + 1..].iter().any(|r| super::mentions_count_stmt(r, name) > 0)
                        || trailing.map(|t| super::mentions_count_expr(t, name) > 0).unwrap_or(false);
                    if !used_later {
                        cands.push(name.clone());
                    }
                }
            }
            let saved = std::mem::take(&mut self.move_candidates);
            self.move_candidates = cands;
            self.gen_stmt(st);
            self.move_candidates = saved;
            if let Stmt::Let { name, .. } = st {
                declared.push(name.clone());
            }
        }
    }

    pub fn gen_block_stmts(&mut self, body: &[Stmt]) {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        let mark = self.scopes.len();
        self.push_scope();
        self.gen_stmt_list(body, &[], None);
        self.flush_temps_since(tmark);
        self.release_scope(mark);
    }

    /// Generate statements into a predeclared destination variable (may be None for statements).
    pub fn gen_block_into(&mut self, body: &[Stmt], dest: Option<(&str, &QT)>) {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        let mark = self.scopes.len();
        self.push_scope();
        if let (Some(d), Some(last)) = (dest, body.last()) {
            let prefix = &body[..body.len() - 1];
            match last {
                Stmt::Expr { expr, semi: false } => {
                    self.gen_stmt_list(prefix, &[], Some(expr));
                    let mut cands: Vec<String> = Vec::new();
                    if super::expr_is_straight_line(expr) {
                        for st in prefix {
                            if let Stmt::Let { name, .. } = st {
                                if super::mentions_count_expr(expr, name) == 1
                                    && !cands.contains(name)
                                    && !self.mentioned_in_ensures(name)
                                {
                                    cands.push(name.clone());
                                }
                            }
                        }
                    }
                    let saved = std::mem::take(&mut self.move_candidates);
                    self.move_candidates = cands;
                    self.gen_expr_into(expr, d.0, d.1);
                    self.move_candidates = saved;
                }
                _ => {
                    self.gen_stmt_list(prefix, &[], None);
                    self.gen_stmt(last);
                }
            }
        } else {
            self.gen_stmt_list(body, &[], None);
        }
        self.flush_temps_since(tmark);
        self.release_scope(mark);
    }

    pub fn gen_expr_into(&mut self, e: &Expr, dest: &str, dest_ty: &QT) {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        match &e.kind {
            ExprKind::If { cond, then, else_ } => {
                let c = self.gen_bool(cond);
                self.line(&format!("if ({}) {{", c));
                self.indent += 1;
                self.gen_block_into(then, Some((dest, dest_ty)));
                self.indent -= 1;
                match else_ {
                    Some(eb) => {
                        self.line("} else {");
                        self.indent += 1;
                        match &eb.kind {
                            ExprKind::If { .. } => self.gen_expr_into(eb, dest, dest_ty),
                            ExprKind::Block(blk) => self.gen_block_into(blk, Some((dest, dest_ty))),
                            _ => {
                                let v = self.gen_expr(eb);
                                let v = self.coerce(v, dest_ty, eb.span);
                                let taken = self.take(v);
                                self.line(&format!("{} = {};", dest, taken));
                                self.flush_temps_since(tmark);
                            }
                        }
                        self.indent -= 1;
                        self.line("}");
                    }
                    None => {
                        self.error("E306", "if used as a value requires an `else` branch", e.span, Some("add `else { ... }`"));
                        self.indent -= 1;
                        self.line("}");
                    }
                }
            }
            ExprKind::Match { .. } => {
                self.gen_match(e, Some((dest, dest_ty)));
            }
            ExprKind::Block(body) => {
                self.gen_block_into(body, Some((dest, dest_ty)));
            }
            ExprKind::ArrayLit(items) if matches!(dest_ty, QT::Arr(_)) => {
                let QT::Arr(el) = dest_ty else { unreachable!() };
                let et = (**el).clone();
                self.line(&format!("{} = q_arr_new({}, {});", dest, et.esz(), et.kind()));
                self.set_arr_hooks(dest, &et);
                self.gen_array_pushes(dest, &et, items);
                self.flush_temps_since(tmark);
            }
            ExprKind::ArrayRepeat { value, count } if matches!(dest_ty, QT::Arr(_)) => {
                let QT::Arr(el) = dest_ty else { unreachable!() };
                let et = (**el).clone();
                let cv = self.gen_expr(count);
                let cnt = self.fresh("cnt");
                self.line(&format!("int64_t {} = {};", cnt, cv.code));
                self.flush_temps_since(tmark);
                // Evaluate the value once, then copy it n times (each copy owns).
                let v = self.gen_expr(value);
                let v = self.coerce(v, &et, value.span);
                self.line(&format!("{} = q_arr_new({}, {});", dest, et.esz(), et.kind()));
                self.set_arr_hooks(dest, &et);
                let i = self.fresh("i");
                self.line(&format!("for (int64_t {} = 0; {} < {}; {}++) {{", i, i, cnt, i));
                self.indent += 1;
                let copy = et.retain_expr(&v.code);
                let ev = self.fresh("e");
                self.line(&format!("{{ {} {} = {}; q_arr_push_raw({}, &{}); }}", et.ctype(), ev, copy, dest, ev));
                self.indent -= 1;
                self.line("}");
            }
            _ => {
                let v = self.gen_expr(e);
                if dest_ty == &QT::Unit {
                    // Statement position: evaluate for effects and discard any value safely.
                    if v.code != "0" {
                        self.line(&format!("(void)({});", v.code));
                    }
                    self.flush_temps_since(tmark);
                } else {
                    let v = self.coerce(v, dest_ty, e.span);
                    let taken = self.take(v);
                    self.line(&format!("{} = {};", dest, taken));
                    self.flush_temps_since(tmark);
                }
            }
        }
    }

    pub fn gen_array_pushes(&mut self, dest: &str, et: &QT, items: &[Expr]) {
        for it in items {
            let v = self.gen_expr(it);
            let v = self.coerce(v, et, it.span);
            let taken = self.take(v);
            let ev = self.fresh("e");
            self.line(&format!("{{ {} {} = {}; q_arr_push_raw({}, &{}); }}", et.ctype(), ev, taken, dest, ev));
        }
    }

    fn gen_assign(&mut self, target: &Expr, op: Option<BinOp>, value: &Expr, span: Span, op_span: Span) {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        // Special-case index targets (array / map)
        if let ExprKind::Index { base, index } = &target.kind {
            // check mutability of the base variable when it's a simple identifier
            let mut ok = true;
            if let ExprKind::Ident(n) = &base.kind {
                if let Some((_, _, _, mutable)) = self.lookup_var(n) {
                    if !mutable {
                        self.error("E307", format!("cannot mutate '{}' because it was declared with `let`", n), span, Some("declare it with `var` instead"));
                        ok = false;
                    }
                }
            }
            let b = self.gen_expr(base);
            let mut i = self.gen_expr(index);
            if let QT::Map(kt, _) = &b.ty {
                if may_mutate(value) && i.owned.is_none() && kt.is_owned() {
                    let idx = self.new_temp(i.ty.clone(), &i.ty.retain_expr(&i.code));
                    i = ExprVal { code: self.temps[idx].cname.clone(), ty: i.ty.clone(), owned: None };
                }
            }
            match b.ty.clone() {
                QT::Arr(el) => {
                    let et = (*el).clone();
                    let val = match op {
                        Some(o) => {
                            let mut cur = ExprVal { code: format!("(*({} *)q_arr_at_raw({}, {}))", et.ctype(), b.code, i.code), ty: et.clone(), owned: None };
                            if cur.ty.is_owned() && may_mutate(value) {
                                let idx = self.new_temp(cur.ty.clone(), &cur.ty.retain_expr(&cur.code));
                                cur = ExprVal { code: self.temps[idx].cname.clone(), ty: cur.ty.clone(), owned: None };
                            }
                            let rv = self.gen_expr(value);
                            self.combine_assign(o, cur, rv, span, op_span)
                        }
                        None => self.gen_expr(value),
                    };
                    let val = self.coerce(val, &et, span);
                    if ok {
                        let taken = self.take(val);
                        let ev = self.fresh("e");
                        self.line(&format!("{{ {} {} = {}; q_arr_set_raw({}, {}, &{}, false); }}", et.ctype(), ev, taken, b.code, i.code, ev));
                    }
                    self.flush_temps_since(tmark);
                }
                QT::Map(kt, vt) => {
                    let val = match op {
                        Some(o) => {
                            let mut cur = self.gen_index_of_val(&b, &i, &kt, &vt, span);
                            if cur.ty.is_owned() && may_mutate(value) {
                                let idx = self.new_temp(cur.ty.clone(), &cur.ty.retain_expr(&cur.code));
                                cur = ExprVal { code: self.temps[idx].cname.clone(), ty: cur.ty.clone(), owned: None };
                            }
                            let rv = self.gen_expr(value);
                            self.combine_assign(o, cur, rv, span, op_span)
                        }
                        None => self.gen_expr(value),
                    };
                    let keyv = self.coerce(i, &kt, index.span);
                    let key = key_literal(&kt, &keyv.code);
                    let val = self.coerce(val, &vt, span);
                    if ok {
                        if *kt == QT::Int && *vt == QT::Int {
                            self.line(&format!("q_map_set_ii({}, {}, {});", b.code, keyv.code, val.code));
                        } else {
                            self.line(&format!("q_map_set_raw({}, {}, &({}){{ {} }});", b.code, key, vt.ctype(), val.code));
                        }
                    }
                    self.flush_temps_since(tmark);
                }
                other => {
                    self.error("E308", format!("cannot assign into a value of type {}", other.display()), span, None);
                }
            }
            return;
        }
        // Identifier target
        if let ExprKind::Ident(n) = &target.kind {
            let Some((cname, ty, _owned, mutable)) = self.lookup_var(n) else {
                self.error("E100", format!("unknown identifier '{}'", n), span, Some("declare it before assigning to it"));
                let _ = self.gen_expr(value);
                self.flush_temps_since(tmark);
                return;
            };
            if !mutable {
                self.error("E307", format!("cannot assign to '{}' because it was declared with `let`", n), span, Some("declare it with `var` instead"));
            }
            // `s = s + x` and `s += x` for strings: amortized in-place append.
            if ty == QT::Str {
                let rhs = match (op, &value.kind) {
                    (Some(BinOp::Add), _) => Some(value.clone()),
                    (None, ExprKind::Binary(BinOp::Add, l, r, _)) => match &l.kind {
                        ExprKind::Ident(m) if m == n => Some((**r).clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(r) = rhs {
                    // Check RHS type before emitting the fast path so `s += 42` is a clean Quill error.
                    let old = self.fresh("old");
                    self.line(&format!("QStr {} = {};", old, cname));
                    let rv = self.gen_expr(&r);
                    if rv.ty != QT::Str {
                        self.error(
                            "E310",
                            format!("operator cannot be applied to str and {}", rv.ty.display()),
                            op_span,
                            Some("convert the right-hand side with `.to_str()` or `str(...)`"),
                        );
                        self.flush_temps_since(tmark);
                        return;
                    }
                    self.line(&format!("{} = q_str_append({}, {});", cname, old, rv.code));
                    self.line(&format!("if ({} != {}) q_str_release({});", cname, old, old));
                    self.flush_temps_since(tmark);
                    return;
                }
            }
            let val = match op {
                Some(o) => {
                    let cur = ExprVal { code: cname.clone(), ty: ty.clone(), owned: None };
                    let rv = self.gen_expr(value);
                    self.combine_assign(o, cur, rv, span, op_span)
                }
                None => self.gen_expr(value),
            };
            let val = self.coerce(val, &ty, span);
            let taken = self.take(val);
            if let Some(code) = ty.release_call(&cname) {
                self.line(&code);
            }
            self.line(&format!("{} = {};", cname, taken));
            self.flush_temps_since(tmark);
            return;
        }
        // Field target
        if let ExprKind::Field { base, name } = &target.kind {
            let Some((bcode, bty, _ok)) = self.gen_lvalue(base) else {
                self.error("E307", "cannot assign to this field because its base is not a mutable variable", span, Some("declare the base variable with `var`"));
                let _ = self.gen_expr(value);
                self.flush_temps_since(tmark);
                return;
            };
            let QT::Named(sname) = bty else {
                self.error("E308", "field assignment requires a struct", span, None);
                return;
            };
            let Some(fty) = self.structs.get(&sname).and_then(|fs| fs.iter().find(|(f, _)| f == name).map(|(_, t)| t.clone())) else {
                self.error("E125", format!("struct '{}' has no field '{}'", sname, name), span, None);
                return;
            };
            let code = format!("{}.f_{}", bcode, name);
            let val = match op {
                Some(o) => {
                    let cur = ExprVal { code: code.clone(), ty: fty.clone(), owned: None };
                    let rv = self.gen_expr(value);
                    self.combine_assign(o, cur, rv, span, op_span)
                }
                None => self.gen_expr(value),
            };
            let val = self.coerce(val, &fty, span);
            let taken = self.take(val);
            if let Some(rel) = fty.release_call(&code) {
                self.line(&rel);
            }
            self.line(&format!("{} = {};", code, taken));
            self.flush_temps_since(tmark);
            return;
        }
        self.error("E309", "invalid assignment target", span, Some("assign to a variable, a field, or an array/map element"));
        let _ = self.gen_expr(value);
        self.flush_temps_since(tmark);
    }

    fn gen_index_of_val(&mut self, b: &ExprVal, i: &ExprVal, kt: &QT, vt: &QT, span: Span) -> ExprVal {
        let key = key_literal(kt, &i.code);
        let t = self.fresh("t");
        self.line(&format!("{} {} = {{0}};", vt.ctype(), t));
        self.line(&format!("if (!q_map_get_raw({}, {}, &{})) q_panic_c(\"key not found\", {});", b.code, key, t, span.line));
        ExprVal { code: t, ty: vt.clone(), owned: None }
    }

    fn combine_assign(&mut self, op: BinOp, cur: ExprVal, rv: ExprVal, _span: Span, op_span: Span) -> ExprVal {
        // supports += on int, float and str
        let sp = op_span;
        match (cur.ty.clone(), rv.ty.clone(), op) {
            (QT::Str, QT::Str, BinOp::Add) => {
                let idx = self.new_temp(QT::Str, &format!("q_str_concat({}, {})", cur.code, rv.code));
                ExprVal { code: self.temps[idx].cname.clone(), ty: QT::Str, owned: Some(idx) }
            }
            (QT::Int, QT::Int, o) => {
                let c = match o {
                    BinOp::Add => format!("q_add_i({}, {}, {})", cur.code, rv.code, op_span.line),
                    BinOp::Sub => format!("q_sub_i({}, {}, {})", cur.code, rv.code, op_span.line),
                    BinOp::Mul => format!("q_mul_i({}, {}, {})", cur.code, rv.code, op_span.line),
                    BinOp::Div => format!("q_div_i({}, {}, {})", cur.code, rv.code, op_span.line),
                    BinOp::Rem => format!("q_rem_i({}, {}, {})", cur.code, rv.code, op_span.line),
                    _ => "0".into(),
                };
                ExprVal { code: c, ty: QT::Int, owned: None }
            }
            (QT::Float, QT::Float, o) | (QT::Float, QT::Int, o) => {
                let rc = if rv.ty == QT::Int { format!("(double)({})", rv.code) } else { rv.code };
                let c = match o {
                    BinOp::Add => format!("({} + {})", cur.code, rc),
                    BinOp::Sub => format!("({} - {})", cur.code, rc),
                    BinOp::Mul => format!("({} * {})", cur.code, rc),
                    BinOp::Div => format!("({} / {})", cur.code, rc),
                    BinOp::Rem => format!("fmod({}, {})", cur.code, rc),
                    _ => "0.0".into(),
                };
                ExprVal { code: c, ty: QT::Float, owned: None }
            }
            _ => {
                self.error("E310", format!("operator cannot be applied to {} and {}", cur.ty.display(), rv.ty.display()), sp, None);
                cur
            }
        }
    }

    pub fn gen_lvalue(&mut self, e: &Expr) -> Option<(String, QT, bool)> {
        match &e.kind {
            ExprKind::Ident(n) => {
                let (cname, ty, _, mutable) = self.lookup_var(n)?;
                if !mutable {
                    return None;
                }
                Some((cname, ty, true))
            }
            ExprKind::Field { base, name } => {
                let (bc, bt, _) = self.gen_lvalue(base)?;
                if let QT::Named(sname) = bt {
                    let fty = self.structs.get(&sname)?.iter().find(|(f, _)| f == name)?.1.clone();
                    Some((format!("{}.f_{}", bc, name), fty, true))
                } else {
                    None
                }
            }
            ExprKind::Index { base, index } => {
                let b = self.gen_expr(base);
                let QT::Arr(el) = b.ty.clone() else { return None; };
                let arr_ty = b.ty.clone();
                let bt = self.new_temp(arr_ty.clone(), &arr_ty.retain_expr(&b.code));
                let bc = self.temps[bt].cname.clone();
                let i = self.gen_expr(index);
                let ic = self.fresh("idx");
                self.line(&format!("int64_t {} = {};", ic, i.code));
                let lval = format!("(*({} *)q_arr_at_raw({}, {}))", el.ctype(), bc, ic);
                Some((lval, *el, true))
            }
            _ => None,
        }
    }

    pub fn gen_match(&mut self, e: &Expr, dest: Option<(&str, &QT)>) {
        // Temporaries below `tmark` belong to an enclosing expression: never flush them here.
        let tmark = self.temps.len();
        let ExprKind::Match { scrutinee, arms } = &e.kind else { return };
        let Some(st) = self.infer_expr(scrutinee) else {
            self.error("E302", "cannot infer the type of the matched value", scrutinee.span, Some("store it in a typed variable first: `let v: T = ...; match v { ... }`"));
            return;
        };
        let sv = self.gen_expr(scrutinee);
        let sowned = self.take(sv);
        let sc = self.fresh("m");
        self.line(&format!("{} {} = {};", st.ctype(), sc, sowned));
        self.flush_temps_since(tmark);
        let matched = self.fresh("mm");
        self.line(&format!("bool {} = false;", matched));
        let owns_scrut = st.is_owned();
        let mut scrut_scope = false;
        if owns_scrut {
            // register scrutinee in a scope so it is released after the match
            self.push_scope();
            scrut_scope = true;
            self.scopes.last_mut().unwrap().vars.push(Var { src: "".into(), cname: sc.clone(), ty: st.clone(), owned: true, released: false, mutable: false });
        }
        let label = self.fresh("mend");
        for arm in arms {
            let mut cond = format!("!{}", matched);
            let mut bindings: Vec<(String, QT, String)> = Vec::new();
            match &arm.pat {
                Pat::Wildcard => {}
                Pat::Unit => {
                    self.error("E108", "the unit pattern `()` is not supported yet", arm.span, None);
                    continue;
                }
                Pat::Ident(n) => {
                    bindings.push((n.clone(), st.clone(), sc.clone()));
                }
                Pat::Int(v) => {
                    if st != QT::Int {
                        self.error("E311", format!("integer pattern used on a {} value", st.display()), arm.span, None);
                    }
                    let lit = if *v == i64::MIN { "(-9223372036854775807LL - 1)".to_string() } else { format!("INT64_C({})", v) };
                    cond.push_str(&format!(" && ({} == {})", sc, lit));
                }
                Pat::Str(s) => {
                    if st != QT::Str {
                        self.error("E311", "string pattern used on a non-str value", arm.span, None);
                    }
                    let l = self.intern_lit(s);
                    cond.push_str(&format!(" && q_str_eq({}, {})", sc, l));
                }
                Pat::Bool(b) => {
                    if st != QT::Bool {
                        self.error("E311", format!("bool pattern used on a {} value", st.display()), arm.span, None);
                    }
                    cond.push_str(&format!(" && ({} == {})", sc, if *b { "true" } else { "false" }));
                }
                Pat::Variant { name, fields, .. } => {
                    let QT::Named(en) = st.clone() else {
                        self.error("E312", "variant pattern used on a non-enum value", arm.span, None);
                        continue;
                    };
                    let Some(vs) = self.enums.get(&en).cloned() else { continue };
                    let Some(vi) = vs.iter().find(|v| &v.name == name) else {
                        self.error("E313", format!("enum '{}' has no variant '{}'", en, name), arm.span, None);
                        continue;
                    };
                    cond.push_str(&format!(" && ({} .tag == {})", sc, vi.tag));
                    match fields {
                        PatFields::None => {}
                        PatFields::Tuple(ps) => {
                            for (i, p) in ps.iter().enumerate() {
                                if let Some((fname, fty)) = vi.fields.get(i) {
                                    let code = format!("{}.u.u_{}.f_{}", sc, name, fname);
                                    self.bind_pat(p, fty.clone(), code, &mut bindings, arm.span);
                                } else {
                                    self.error("E314", format!("variant '{}.{}' has fewer fields", en, name), arm.span, None);
                                }
                            }
                        }
                        PatFields::Named(fs) => {
                            for (fname, p) in fs {
                                if let Some((_, fty)) = vi.fields.iter().find(|(f, _)| f == fname) {
                                    let code = format!("{}.u.u_{}.f_{}", sc, name, fname);
                                    let _ = fty.clone();
                                    self.bind_pat(p, fty.clone(), code, &mut bindings, arm.span);
                                } else {
                                    self.error("E315", format!("variant '{}.{}' has no field '{}'", en, name, fname), arm.span, None);
                                }
                            }
                        }
                    }
                }
            }
            self.line(&format!("if ({}) {{", cond));
            self.indent += 1;
            let mark = self.scopes.len();
            self.push_scope();
            for (bname, bty, bcode) in bindings {
                let vc = self.fresh(&format!("v_{}", bname));
                self.line(&format!("{} {} = {};", bty.ctype(), vc, bcode));
                self.scopes.last_mut().unwrap().vars.push(Var { src: bname, cname: vc, ty: bty, owned: false, released: false, mutable: false });
            }
            let guard_c = arm.guard.as_ref().map(|g| self.gen_bool(g));
            let has_guard = guard_c.is_some();
            if let Some(g) = &guard_c {
                self.line(&format!("if ({}) {{", g));
                self.indent += 1;
            }
            match dest {
                Some((d, dt)) => self.gen_expr_into(&arm.body, d, dt),
                None => {
                    let t = self.fresh("ign");
                    self.line(&format!("int64_t {} = 0; (void){};", t, t));
                    self.gen_expr_into(&arm.body, &t, &QT::Unit);
                }
            }
            self.flush_temps_since(tmark);
            self.release_scope(mark);
            self.line(&format!("{} = true; goto {};", matched, label));
            if has_guard {
                self.indent -= 1;
                self.line("}");
            }
            self.indent -= 1;
            self.line("}");
        }
        self.line(&format!("{}:", label));
        self.line(&format!("if (!{}) q_panic_c(\"non-exhaustive match\", {});", matched, e.span.line));
        if scrut_scope {
            self.flush_temps_since(tmark);
            self.release_scope(self.scopes.len() - 1);
        }
        self.flush_temps_since(tmark);
    }

    fn bind_pat(&mut self, p: &Pat, ty: QT, code: String, out: &mut Vec<(String, QT, String)>, span: Span) {
        match p {
            Pat::Wildcard => {}
            Pat::Ident(n) => out.push((n.clone(), ty, code)),
            _ => {
                self.error("E316", "nested patterns inside variant fields are not supported yet", span, Some("bind the field to a name and match on it separately"));
            }
        }
    }
}

/// Detect `Map.new()` with an explicit annotation: returns the raw Ty pair when
/// the initializer is a Map.new() call.
fn is_map_new(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::MethodCall { recv, name, args, .. } => {
            name == "new" && args.is_empty() && matches!(&recv.kind, ExprKind::Ident(n) if n == "Map")
        }
        ExprKind::Call { callee, args, .. } => callee == "Map.new" && args.is_empty(),
        _ => false,
    }
}
