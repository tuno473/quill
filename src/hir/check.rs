//! Pass 3 — Bidirectional Type Checking, Local Unification & HIR Lowering.
//!
//! Responsibilities:
//! - Lower every function body, `requires`, and `ensures` clause from AST into
//!   flat-arena `HirBody` with canonical interned `TyId`s.
//! - Perform bidirectional checking (`check_expr` with expected type +
//!   `synth_expr` bottom-up) with function-body-scoped `InferVarId` unification.
//! - Keep `Unifier::unify` strictly equality-based (never widens `int -> float`).
//!   Insert `HirExprKind::IntToFloat` only at known-target coercion sites and
//!   two-pass LUB join sites (`if`, `match`, `ArrayLit`, binary ops).
//! - Enforce exact arity and argument types on all builtins, stdlib functions,
//!   and methods, plus module-before-builtin lookup (`my_mod.len()`).
//! - Zonk/finalize all `InferVarId`s before leaving Pass 3 and emit deduplicated
//!   diagnostics for unresolved variables (`E129`, `E320`, `E300`).
//! - Enforce definite-return checking (`E145`) with `Never` propagation.

use super::collect::{is_reserved_prelude_name, CollectIndex, ModuleInput};
use super::resolve::{
    find_unhashable_map_keys, is_equatable, resolve_named_in_module, resolve_ty, NamedTarget,
};
use super::{
    ArenaId, BuiltinModule, BuiltinOp, EnumId, ExprId, FnId, HirAdt, HirArm, HirBody, HirExpr,
    HirExprKind, HirPat, HirPatKind, HirProgram, HirStmt, HirStmtKind, HirVariantFields,
    ImportTarget, InferVarId, LocalId, LocalInfo, MethodOp, ModuleId, PatId, StdlibOp, StmtId,
    StructId, TryKind, TyId, TyInterner, TyKind,
};
use crate::ast::{Arm, BinOp, Block, Expr, ExprKind, Pat, PatFields, Stmt, UnOp};
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::{HashMap, HashSet};

/// Aggregate telemetry returned by `check_bodies`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckStats {
    pub fns_checked: u64,
    pub infer_vars_created: u64,
    pub unify_calls: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum InferOriginKind {
    EmptyArray,
    MapKey,
    MapVal,
    None,
    Ok,
    Err,
    General,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct InferOrigin {
    pub span: Span,
    pub kind: InferOriginKind,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PreludeCtor {
    Some,
    None,
    Ok,
    Err,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnifyError {
    Mismatch { expected: TyId, actual: TyId },
    InfiniteType { var: InferVarId, ty: TyId },
}

/// Function-body-scoped union-find unification engine.
///
/// Strict equality only: `unify` never widens `Int -> Float`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Unifier {
    table: Vec<Option<TyId>>,
    origins: Vec<InferOrigin>,
    pub unify_calls: u64,
    pub vars_created: u64,
}

impl Unifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fresh(&mut self, interner: &mut TyInterner, span: Span, kind: InferOriginKind) -> TyId {
        let id = InferVarId::from_index(self.table.len());
        self.table.push(None);
        self.origins.push(InferOrigin { span, kind });
        self.vars_created += 1;
        interner.intern_infer(id)
    }

    pub fn origin(&self, var: InferVarId) -> InferOrigin {
        self.origins[var.index()]
    }

    #[inline]
    fn set_slot(
        &mut self,
        v: InferVarId,
        val: TyId,
        undo: Option<&mut Vec<(InferVarId, Option<TyId>)>>,
    ) {
        let prev = self.table[v.index()];
        if prev != Some(val) {
            if let Some(log) = undo {
                log.push((v, prev));
            }
            self.table[v.index()] = Some(val);
        }
    }

    /// Iterative shallow resolution with path compression.
    pub fn shallow_resolve(&mut self, interner: &TyInterner, ty: TyId) -> TyId {
        self.shallow_resolve_with_log(interner, ty, None)
    }

    fn shallow_resolve_with_log(
        &mut self,
        interner: &TyInterner,
        mut ty: TyId,
        mut undo: Option<&mut Vec<(InferVarId, Option<TyId>)>>,
    ) -> TyId {
        let mut chain: Vec<InferVarId> = Vec::new();
        loop {
            match interner.get(ty) {
                TyKind::Infer(v) => {
                    if let Some(next) = self.table[v.index()] {
                        chain.push(*v);
                        ty = next;
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        for v in chain {
            self.set_slot(v, ty, undo.as_deref_mut());
        }
        ty
    }

    /// Iterative, cycle-safe occurs check with O(1) `has_infer` fast-path skip.
    pub fn occurs_in(&mut self, interner: &TyInterner, var: InferVarId, ty: TyId) -> bool {
        self.occurs_in_with_log(interner, var, ty, None)
    }

    fn occurs_in_with_log(
        &mut self,
        interner: &TyInterner,
        var: InferVarId,
        ty: TyId,
        mut undo: Option<&mut Vec<(InferVarId, Option<TyId>)>>,
    ) -> bool {
        let root = self.shallow_resolve_with_log(interner, ty, undo.as_deref_mut());
        if !interner.has_infer(root) {
            return false;
        }
        let mut stack = vec![root];
        let mut visited: HashSet<TyId> = HashSet::new();
        while let Some(cur) = stack.pop() {
            let cur = self.shallow_resolve_with_log(interner, cur, undo.as_deref_mut());
            if !interner.has_infer(cur) {
                continue;
            }
            if !visited.insert(cur) {
                continue;
            }
            match interner.get(cur) {
                TyKind::Infer(v) if *v == var => return true,
                TyKind::Infer(_) => {}
                kind => kind.visit_children(|child| stack.push(child)),
            }
        }
        false
    }

    /// Bind every transitive unbound `InferVarId` inside `ty` to `interner.error`
    /// so error recovery does not produce cascading `E129`/`E320`/`E300` diagnostics.
    pub fn poison_infers(&mut self, interner: &TyInterner, ty: TyId) {
        self.poison_infers_with_log(interner, ty, None);
    }

    fn poison_infers_with_log(
        &mut self,
        interner: &TyInterner,
        ty: TyId,
        mut undo: Option<&mut Vec<(InferVarId, Option<TyId>)>>,
    ) {
        if !interner.has_infer(ty) {
            return;
        }
        let mut stack = vec![ty];
        let mut visited: HashSet<TyId> = HashSet::new();
        while let Some(cur) = stack.pop() {
            let cur = self.shallow_resolve_with_log(interner, cur, undo.as_deref_mut());
            if !interner.has_infer(cur) || !visited.insert(cur) {
                continue;
            }
            match interner.get(cur) {
                TyKind::Infer(v) => {
                    self.set_slot(*v, interner.error, undo.as_deref_mut());
                }
                kind => kind.visit_children(|child| stack.push(child)),
            }
        }
    }

    /// Strict-equality iterative unification with rollback on error.
    ///
    /// - Never widens `Int -> Float`.
    /// - On `Err`, restores `self.table` to its state before the call so no
    ///   partial bindings (including path-compression writes and `poison_infers`
    ///   writes) leak from failed composite unifications.
    /// - Propagates `Error` cleanly and poisons any `Infer` vars paired with
    ///   `Error` so unresolved-var errors do not cascade.
    /// - Does not bind `Infer` to `Never` (top-level returns the other operand;
    ///   composite `Never` inside `Infer` is rejected as a mismatch).
    pub fn unify(
        &mut self,
        interner: &TyInterner,
        a: TyId,
        b: TyId,
    ) -> Result<TyId, UnifyError> {
        self.unify_calls += 1;
        let mut undo: Vec<(InferVarId, Option<TyId>)> = Vec::new();
        let ra = self.shallow_resolve_with_log(interner, a, Some(&mut undo));
        let rb = self.shallow_resolve_with_log(interner, b, Some(&mut undo));
        if ra == rb {
            return Ok(ra);
        }
        if ra == interner.error {
            self.poison_infers(interner, rb);
            return Ok(interner.error);
        }
        if rb == interner.error {
            self.poison_infers(interner, ra);
            return Ok(interner.error);
        }
        if ra == interner.never {
            return Ok(rb);
        }
        if rb == interner.never {
            return Ok(ra);
        }

        let rollback = |table: &mut [Option<TyId>], undo: Vec<(InferVarId, Option<TyId>)>| {
            for (v, prev) in undo.into_iter().rev() {
                table[v.index()] = prev;
            }
        };

        let mut stack = vec![(ra, rb)];
        let mut saw_error = false;
        while let Some((x, y)) = stack.pop() {
            let x = self.shallow_resolve_with_log(interner, x, Some(&mut undo));
            let y = self.shallow_resolve_with_log(interner, y, Some(&mut undo));
            if x == y {
                continue;
            }
            if x == interner.error {
                self.poison_infers_with_log(interner, y, Some(&mut undo));
                saw_error = true;
                continue;
            }
            if y == interner.error {
                self.poison_infers_with_log(interner, x, Some(&mut undo));
                saw_error = true;
                continue;
            }
            match (interner.get(x), interner.get(y)) {
                (TyKind::Infer(v1), TyKind::Infer(v2)) => {
                    if *v1 != *v2 {
                        self.set_slot(*v1, y, Some(&mut undo));
                    }
                }
                (TyKind::Infer(v), _) => {
                    let v = *v;
                    if interner.has_never(y) {
                        rollback(&mut self.table, undo);
                        return Err(UnifyError::Mismatch { expected: x, actual: y });
                    }
                    if self.occurs_in_with_log(interner, v, y, Some(&mut undo)) {
                        rollback(&mut self.table, undo);
                        return Err(UnifyError::InfiniteType { var: v, ty: y });
                    }
                    self.set_slot(v, y, Some(&mut undo));
                }
                (_, TyKind::Infer(v)) => {
                    let v = *v;
                    if interner.has_never(x) {
                        rollback(&mut self.table, undo);
                        return Err(UnifyError::Mismatch { expected: x, actual: y });
                    }
                    if self.occurs_in_with_log(interner, v, x, Some(&mut undo)) {
                        rollback(&mut self.table, undo);
                        return Err(UnifyError::InfiniteType { var: v, ty: x });
                    }
                    self.set_slot(v, x, Some(&mut undo));
                }
                (TyKind::Array(xa), TyKind::Array(ya)) => stack.push((*xa, *ya)),
                (TyKind::Option(xa), TyKind::Option(ya)) => stack.push((*xa, *ya)),
                (TyKind::Map(xk, xv), TyKind::Map(yk, yv)) => {
                    stack.push((*xv, *yv));
                    stack.push((*xk, *yk));
                }
                (TyKind::Result(xt, xe), TyKind::Result(yt, ye)) => {
                    stack.push((*xe, *ye));
                    stack.push((*xt, *yt));
                }
                (
                    TyKind::Fn { params: xp, ret: xr },
                    TyKind::Fn { params: yp, ret: yr },
                ) if xp.len() == yp.len() => {
                    stack.push((*xr, *yr));
                    for (&pa, &pb) in xp.iter().zip(yp.iter()).rev() {
                        stack.push((pa, pb));
                    }
                }
                (
                    TyKind::GenericStruct { id: xi, args: xa },
                    TyKind::GenericStruct { id: yi, args: ya },
                ) if xi == yi && xa.len() == ya.len() => {
                    for (&a1, &a2) in xa.iter().zip(ya.iter()).rev() {
                        stack.push((a1, a2));
                    }
                }
                (
                    TyKind::GenericEnum { id: xi, args: xa },
                    TyKind::GenericEnum { id: yi, args: ya },
                ) if xi == yi && xa.len() == ya.len() => {
                    for (&a1, &a2) in xa.iter().zip(ya.iter()).rev() {
                        stack.push((a1, a2));
                    }
                }
                _ => {
                    rollback(&mut self.table, undo);
                    return Err(UnifyError::Mismatch { expected: x, actual: y });
                }
            }
        }
        if saw_error {
            Ok(interner.error)
        } else {
            Ok(self.shallow_resolve(interner, ra))
        }
    }

    /// Memoized iterative post-order deep resolution of `ty`.
    pub fn deep_resolve(
        &mut self,
        interner: &mut TyInterner,
        ty: TyId,
        memo: &mut HashMap<TyId, TyId>,
    ) -> TyId {
        if !interner.has_infer(ty) {
            return ty;
        }
        if let Some(&cached) = memo.get(&ty) {
            return cached;
        }
        enum Frame {
            Enter(TyId),
            Exit(TyId),
        }
        let mut stack = vec![Frame::Enter(ty)];
        let mut active: HashSet<TyId> = HashSet::new();
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(id) => {
                    let root = self.shallow_resolve(interner, id);
                    if !interner.has_infer(root) {
                        memo.insert(id, root);
                        continue;
                    }
                    if memo.contains_key(&root) {
                        let r = memo[&root];
                        memo.insert(id, r);
                        continue;
                    }
                    if !active.insert(root) {
                        // Cycle safety guard (should never happen due to occurs check).
                        memo.insert(root, interner.error);
                        memo.insert(id, interner.error);
                        continue;
                    }
                    stack.push(Frame::Exit(id));
                    if id != root {
                        stack.push(Frame::Exit(root));
                    }
                    let kind = interner.get(root).clone();
                    match kind {
                        TyKind::Infer(_) => {
                            memo.insert(root, root);
                            active.remove(&root);
                        }
                        _ => {
                            kind.visit_children(|child| stack.push(Frame::Enter(child)));
                        }
                    }
                }
                Frame::Exit(id) => {
                    let root = self.shallow_resolve(interner, id);
                    if let Some(&res) = memo.get(&root) {
                        memo.insert(id, res);
                        active.remove(&root);
                        continue;
                    }
                    let kind = interner.get(root).clone();
                    let rebuilt = match kind {
                        TyKind::Array(t) => {
                            let nt = memo.get(&t).copied().unwrap_or(t);
                            if nt == t { root } else { interner.intern_array(nt) }
                        }
                        TyKind::Option(t) => {
                            let nt = memo.get(&t).copied().unwrap_or(t);
                            if nt == t { root } else { interner.intern_option(nt) }
                        }
                        TyKind::Map(k, v) => {
                            let nk = memo.get(&k).copied().unwrap_or(k);
                            let nv = memo.get(&v).copied().unwrap_or(v);
                            if nk == k && nv == v { root } else { interner.intern_map(nk, nv) }
                        }
                        TyKind::Result(t, e) => {
                            let nt = memo.get(&t).copied().unwrap_or(t);
                            let ne = memo.get(&e).copied().unwrap_or(e);
                            if nt == t && ne == e { root } else { interner.intern_result(nt, ne) }
                        }
                        TyKind::Fn { params, ret } => {
                            let mut changed = false;
                            let np: Vec<TyId> = params
                                .iter()
                                .map(|&p| {
                                    let x = memo.get(&p).copied().unwrap_or(p);
                                    if x != p { changed = true; }
                                    x
                                })
                                .collect();
                            let nr = memo.get(&ret).copied().unwrap_or(ret);
                            if nr != ret { changed = true; }
                            if !changed { root } else { interner.intern_fn(np, nr) }
                        }
                        TyKind::GenericStruct { id: sid, args } => {
                            let mut changed = false;
                            let na: Vec<TyId> = args
                                .iter()
                                .map(|&a| {
                                    let x = memo.get(&a).copied().unwrap_or(a);
                                    if x != a { changed = true; }
                                    x
                                })
                                .collect();
                            if !changed { root } else { interner.intern_generic_struct(sid, na) }
                        }
                        TyKind::GenericEnum { id: eid, args } => {
                            let mut changed = false;
                            let na: Vec<TyId> = args
                                .iter()
                                .map(|&a| {
                                    let x = memo.get(&a).copied().unwrap_or(a);
                                    if x != a { changed = true; }
                                    x
                                })
                                .collect();
                            if !changed { root } else { interner.intern_generic_enum(eid, na) }
                        }
                        _ => root,
                    };
                    memo.insert(root, rebuilt);
                    memo.insert(id, rebuilt);
                    active.remove(&root);
                }
            }
        }
        memo.get(&ty).copied().unwrap_or(ty)
    }
}

/// Enclosing callable context for return checking (stack-ready for Phase 11 closures).
#[derive(Copy, Clone, Debug)]
struct CallableCtx {
    ret_ty: TyId,
    in_contract: bool,
}

/// Run Pass 3 over every function with a body across all modules.
pub fn check_bodies(
    prog: &mut HirProgram,
    inputs: &[ModuleInput<'_>],
    index: &CollectIndex,
) -> (Vec<Diagnostic>, CheckStats) {
    let mut diags = Vec::new();
    let mut stats = CheckStats::default();

    for f_idx in 0..prog.fns.len() {
        let fid = FnId::from_index(f_idx);
        let (mid, ast_idx) = index.fn_ast[f_idx];
        let input = inputs[index.module_input[mid.0 as usize]];
        let decl = &input.program.fns[ast_idx];
        let Some(ast_body) = &decl.body else { continue };

        let ret_ty = prog.fns[fid].ret;
        let param_sigs = prog.fns[fid].param_sigs.clone();
        let fn_name = prog.fns[fid].name.clone();
        let fn_span = prog.fns[fid].span;

        let mut checker = FnChecker {
            prog,
            cur_mod: mid,
            file: input.file,
            diags: &mut diags,
            callables: vec![CallableCtx { ret_ty, in_contract: false }],
            loop_depth: 0,
            scopes: Vec::new(),
            body: HirBody::new(),
            unifier: Unifier::new(),
            pending_map_news: Vec::new(),
            pending_map_ty_checks: Vec::new(),
            pending_eq_checks: Vec::new(),
            pending_sort_checks: Vec::new(),
            discard_next_try: false,
        };

        // 1. Parameter scope.
        checker.push_scope();
        let mut params = Vec::with_capacity(param_sigs.len());
        for psig in &param_sigs {
            let lid = checker.alloc_local(&psig.name, psig.ty, false, true, psig.span);
            if psig.name != "_" {
                checker.bind_local(psig.name.clone(), lid);
            }
            params.push(lid);
        }

        // 2. Requires clauses (`in_contract = true`).
        let mut requires = Vec::with_capacity(decl.requires.len());
        checker.callables.last_mut().unwrap().in_contract = true;
        for req in &decl.requires {
            let bool_ty = checker.prog.types.bool_;
            let eid = checker.check_expr_with_code(req, bool_ty, "E120");
            requires.push(eid);
        }
        checker.callables.last_mut().unwrap().in_contract = false;

        // 3. Function body (root scope stays alive for `ensures`!).
        checker.push_scope();
        let unit_ty = checker.prog.types.unit;
        let (root_stmts, tail) = if ret_ty != unit_ty {
            checker.check_block_with_tail(ast_body, Some(ret_ty), "E121")
        } else {
            (checker.check_stmts(ast_body), None)
        };
        checker.body.root_stmts = root_stmts;
        checker.body.tail = tail;

        // 4. Ensures clauses (`in_contract = true`, `result` + root locals in scope).
        let mut ensures = Vec::with_capacity(decl.ensures.len());
        if !decl.ensures.is_empty() {
            let res_lid = checker.alloc_local("result", ret_ty, false, false, fn_span);
            checker.body.ensures_result = Some(res_lid);
            checker.push_scope();
            checker.bind_local("result".to_string(), res_lid);
            checker.callables.last_mut().unwrap().in_contract = true;
            for ens in &decl.ensures {
                let bool_ty = checker.prog.types.bool_;
                let eid = checker.check_expr_with_code(ens, bool_ty, "E120");
                ensures.push(eid);
            }
            checker.callables.last_mut().unwrap().in_contract = false;
            checker.pop_scope();
        }

        checker.pop_scope(); // root body scope
        checker.pop_scope(); // param scope

        // 5. Zonk & finalize inference variables.
        checker.zonk_and_finalize();

        // 6. Definite-return check (E145).
        let err_ty = checker.prog.types.error;
        if ret_ty != unit_ty
            && ret_ty != err_ty
            && checker.body.tail.is_none()
            && !stmts_always_return(&checker.body, &checker.body.root_stmts)
        {
            checker.err(
                "E145",
                format!(
                    "not all code paths in function '{}' return a value of type {}",
                    fn_name,
                    checker.prog.format_ty(ret_ty)
                ),
                fn_span,
                Some("add a return statement on every path"),
            );
        }

        stats.fns_checked += 1;
        stats.infer_vars_created += checker.unifier.vars_created;
        stats.unify_calls += checker.unifier.unify_calls;

        let body = checker.body;
        let hf = &mut prog.fns[fid];
        hf.params = params;
        hf.requires = requires;
        hf.ensures = ensures;
        hf.body = Some(body);
    }

    (diags, stats)
}

struct FnChecker<'a> {
    prog: &'a mut HirProgram,
    cur_mod: ModuleId,
    file: &'a str,
    diags: &'a mut Vec<Diagnostic>,
    callables: Vec<CallableCtx>,
    loop_depth: usize,
    scopes: Vec<Vec<(String, LocalId)>>,
    body: HirBody,
    unifier: Unifier,
    pending_map_news: Vec<(ExprId, Span)>,
    pending_map_ty_checks: Vec<(TyId, Span)>,
    pending_eq_checks: Vec<(TyId, Span, &'static str)>,
    pending_sort_checks: Vec<(TyId, Span)>,
    /// One-shot flag: the expression currently being lowered is the direct root
    /// of a discarded expression statement, so a root `?` may default its
    /// unreachable payload `T` to `()`.
    discard_next_try: bool,
}

impl<'a> FnChecker<'a> {
    fn err(&mut self, code: &'static str, msg: impl Into<String>, span: Span, hint: Option<&str>) {
        self.diags.push(Diagnostic {
            code,
            msg: msg.into(),
            span,
            hint: hint.map(|s| s.to_string()),
            file: self.file.to_string(),
        });
    }

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn bind_local(&mut self, name: String, lid: LocalId) {
        if let Some(sc) = self.scopes.last_mut() {
            sc.push((name, lid));
        }
    }

    fn lookup_local(&self, name: &str) -> Option<LocalId> {
        for sc in self.scopes.iter().rev() {
            for (n, lid) in sc.iter().rev() {
                if n == name {
                    return Some(*lid);
                }
            }
        }
        None
    }

    fn alloc_local(
        &mut self,
        name: &str,
        ty: TyId,
        mutable: bool,
        is_param: bool,
        span: Span,
    ) -> LocalId {
        let id = self.body.locals.alloc(LocalInfo {
            id: LocalId(0),
            name: name.to_string(),
            ty,
            mutable,
            is_param,
            borrowed: false,
            span,
        });
        self.body.locals[id].id = id;
        id
    }

    fn alloc_expr(&mut self, kind: HirExprKind, ty: TyId, span: Span) -> ExprId {
        self.body.exprs.alloc(HirExpr { kind, ty, span })
    }

    fn alloc_stmt(&mut self, kind: HirStmtKind, span: Span) -> StmtId {
        self.body.stmts.alloc(HirStmt { kind, span })
    }

    fn alloc_pat(&mut self, kind: HirPatKind, ty: TyId, span: Span) -> PatId {
        self.body.pats.alloc(HirPat { kind, ty, span })
    }

    fn fmt_ty(&mut self, tid: TyId) -> String {
        let mut memo = HashMap::new();
        let resolved = self.unifier.deep_resolve(&mut self.prog.types, tid, &mut memo);
        self.prog.format_ty(resolved)
    }

    fn current_ret(&self) -> TyId {
        self.callables.last().map(|c| c.ret_ty).unwrap_or(self.prog.types.unit)
    }

    fn dummy_expr(&mut self, ty: TyId, span: Span) -> ExprId {
        self.alloc_expr(HirExprKind::Unit, ty, span)
    }

    /* ---------- Coercion & LUB ---------- */

    fn coerce_expr(
        &mut self,
        eid: ExprId,
        expected: TyId,
        span: Span,
        err_code: &'static str,
    ) -> ExprId {
        let actual_raw = self.body.exprs[eid].ty;
        let actual = self.unifier.shallow_resolve(&self.prog.types, actual_raw);
        let exp = self.unifier.shallow_resolve(&self.prog.types, expected);
        let t_err = self.prog.types.error;
        let t_never = self.prog.types.never;
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;

        if actual == t_err || exp == t_err {
            self.unifier.poison_infers(&self.prog.types, actual);
            self.unifier.poison_infers(&self.prog.types, exp);
            return eid;
        }
        if actual == t_never {
            return eid;
        }
        if exp == t_float && actual == t_int {
            let esp = self.body.exprs[eid].span;
            return self.alloc_expr(HirExprKind::IntToFloat(eid), t_float, esp);
        }
        match self.unifier.unify(&self.prog.types, exp, actual) {
            Ok(_) => eid,
            Err(UnifyError::Mismatch { .. }) => {
                let exp_s = self.fmt_ty(exp);
                let act_s = self.fmt_ty(actual);
                self.unifier.poison_infers(&self.prog.types, actual);
                self.unifier.poison_infers(&self.prog.types, exp);
                let hint = match err_code {
                    "E120" => Some("compare explicitly, e.g. `x != 0`"),
                    "E121" => Some("convert the value explicitly with `as`"),
                    _ => Some("use `as` for an explicit conversion"),
                };
                let msg = match err_code {
                    "E120" => format!("condition must be bool, found {}", act_s),
                    "E121" => {
                        format!("returning {} from a function that returns {}", act_s, exp_s)
                    }
                    _ => format!("expected {}, found {}", exp_s, act_s),
                };
                self.err(err_code, msg, span, hint);
                eid
            }
            Err(UnifyError::InfiniteType { var, ty }) => {
                let ty_s = self.fmt_ty(ty);
                self.unifier.poison_infers(&self.prog.types, actual);
                self.unifier.poison_infers(&self.prog.types, exp);
                self.err(
                    "E135",
                    format!("recursive type: ?{} cannot contain {}", var.0, ty_s),
                    span,
                    None,
                );
                eid
            }
        }
    }

    fn compute_lub(&mut self, items: &[(TyId, Span)]) -> TyId {
        let t_never = self.prog.types.never;
        let t_err = self.prog.types.error;
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;

        let poison_all = |c: &mut Self| {
            for &(raw_ty, _) in items {
                let r = c.unifier.shallow_resolve(&c.prog.types, raw_ty);
                c.unifier.poison_infers(&c.prog.types, r);
            }
        };

        // Partition non-Never items so concrete types are merged before unbound
        // Infer vars (prevents `[?0, 1, 2.5]` from locking `?0 = int` before seeing `2.5`).
        let mut concrete = Vec::with_capacity(items.len());
        let mut infers = Vec::new();
        for &(raw_ty, sp) in items {
            let ty = self.unifier.shallow_resolve(&self.prog.types, raw_ty);
            if ty == t_never {
                continue;
            }
            if ty == t_err {
                poison_all(self);
                return t_err;
            }
            if matches!(self.prog.types.get(ty), TyKind::Infer(_)) {
                infers.push((ty, sp));
            } else {
                concrete.push((ty, sp));
            }
        }

        let mut acc: Option<TyId> = None;
        for (raw_ty, sp) in concrete.into_iter().chain(infers) {
            let ty = self.unifier.shallow_resolve(&self.prog.types, raw_ty);
            if ty == t_err {
                poison_all(self);
                return t_err;
            }
            match acc {
                None => acc = Some(ty),
                Some(prev) => {
                    let prev_r = self.unifier.shallow_resolve(&self.prog.types, prev);
                    if prev_r == t_err {
                        poison_all(self);
                        return t_err;
                    }
                    if (prev_r == t_int && ty == t_float) || (prev_r == t_float && ty == t_int) {
                        acc = Some(t_float);
                    } else {
                        match self.unifier.unify(&self.prog.types, prev_r, ty) {
                            Ok(u) => acc = Some(u),
                            Err(UnifyError::Mismatch { .. }) => {
                                let ps = self.fmt_ty(prev_r);
                                let ts = self.fmt_ty(ty);
                                poison_all(self);
                                self.err(
                                    "E135",
                                    format!("expected {}, found {}", ps, ts),
                                    sp,
                                    Some("use `as` for an explicit conversion"),
                                );
                                return t_err;
                            }
                            Err(UnifyError::InfiniteType { var, ty: inf_ty }) => {
                                let ts = self.fmt_ty(inf_ty);
                                poison_all(self);
                                self.err(
                                    "E135",
                                    format!("recursive type: ?{} cannot contain {}", var.0, ts),
                                    sp,
                                    None,
                                );
                                return t_err;
                            }
                        }
                    }
                }
            }
        }
        acc.unwrap_or(t_never)
    }

    /* ---------- Statements ---------- */

    fn check_stmts(&mut self, stmts: &[Stmt]) -> Vec<StmtId> {
        let mut out = Vec::with_capacity(stmts.len());
        for s in stmts {
            out.push(self.check_stmt(s));
        }
        out
    }

    #[inline(never)]
    fn check_stmt(&mut self, s: &Stmt) -> StmtId {
        match s {
            Stmt::Let { name, ty, mutable, init, span } => {
                if is_reserved_prelude_name(name) {
                    self.err(
                        "E029",
                        format!("variable '{}' shadows a reserved prelude name", name),
                        *span,
                        Some("choose a different variable name"),
                    );
                }
                let (init_id, var_ty) = if let Some(ast_ty) = ty {
                    let ann = resolve_ty(self.prog, self.cur_mod, self.file, ast_ty, *span, self.diags);
                    self.pending_map_ty_checks.push((ann, *span));
                    let prev_map_news = self.pending_map_news.len();
                    let id = self.check_expr_with_code(init, ann, "E135");
                    if self.pending_map_news.len() == prev_map_news + 1
                        && self.pending_map_news.last().is_some_and(|&(eid, _)| eid == id)
                    {
                        self.pending_map_news.pop();
                    }
                    (id, ann)
                } else {
                    let id = self.synth_expr(init);
                    let t = self.body.exprs[id].ty;
                    if t == self.prog.types.never {
                        (id, self.prog.types.unit)
                    } else {
                        (id, t)
                    }
                };
                let lid = self.alloc_local(name, var_ty, *mutable, false, *span);
                if name != "_" {
                    self.bind_local(name.clone(), lid);
                }
                self.alloc_stmt(HirStmtKind::Let { local: lid, init: init_id }, *span)
            }
            Stmt::Assign { target, op, value, span, op_span } => {
                self.check_assign(target, *op, value, *span, *op_span)
            }
            Stmt::Expr { expr, .. } => {
                self.discard_next_try = matches!(expr.kind, ExprKind::Try { .. });
                let eid = self.synth_expr(expr);
                self.discard_next_try = false;
                self.alloc_stmt(HirStmtKind::Expr(eid), expr.span)
            }
            Stmt::Return { value, span } => {
                if self.callables.last().is_some_and(|c| c.in_contract) {
                    self.err(
                        "E134",
                        "`return` is not allowed inside requires/ensures contracts",
                        *span,
                        None,
                    );
                }
                let ret = self.current_ret();
                let unit = self.prog.types.unit;
                let expr_id = match value {
                    None => {
                        if ret != unit && ret != self.prog.types.error {
                            let rs = self.fmt_ty(ret);
                            self.err(
                                "E121",
                                format!("returning () from a function that returns {}", rs),
                                *span,
                                Some("return a value of the declared type"),
                            );
                        }
                        None
                    }
                    Some(v) => Some(self.check_expr_with_code(v, ret, "E121")),
                };
                self.alloc_stmt(HirStmtKind::Return(expr_id), *span)
            }
            Stmt::Break { span } => {
                if self.loop_depth == 0 {
                    self.err("E301", "`break` outside of a loop", *span, None);
                }
                self.alloc_stmt(HirStmtKind::Break, *span)
            }
            Stmt::Continue { span } => {
                if self.loop_depth == 0 {
                    self.err("E302", "`continue` outside of a loop", *span, None);
                }
                self.alloc_stmt(HirStmtKind::Continue, *span)
            }
            Stmt::While { cond, body, span } => {
                let bty = self.prog.types.bool_;
                let cid = self.check_expr_with_code(cond, bty, "E120");
                self.loop_depth += 1;
                self.push_scope();
                let bstmts = self.check_stmts(body);
                self.pop_scope();
                self.loop_depth -= 1;
                self.alloc_stmt(HirStmtKind::While { cond: cid, body: bstmts }, *span)
            }
            Stmt::Loop { body, span } => {
                self.loop_depth += 1;
                self.push_scope();
                let bstmts = self.check_stmts(body);
                self.pop_scope();
                self.loop_depth -= 1;
                self.alloc_stmt(HirStmtKind::Loop { body: bstmts }, *span)
            }
            Stmt::For { name, from, to, inclusive, iter, body, span } => {
                if is_reserved_prelude_name(name) {
                    self.err(
                        "E029",
                        format!("loop variable '{}' shadows a reserved prelude name", name),
                        *span,
                        Some("choose a different variable name"),
                    );
                }
                if let (Some(to_expr), None) = (to, iter) {
                    let int_ty = self.prog.types.int;
                    let fid = self.check_expr_with_code(from, int_ty, "E303");
                    let tid = self.check_expr_with_code(to_expr, int_ty, "E303");
                    self.loop_depth += 1;
                    self.push_scope();
                    let lid = self.alloc_local(name, int_ty, false, false, *span);
                    if name != "_" {
                        self.bind_local(name.clone(), lid);
                    }
                    let bstmts = self.check_stmts(body);
                    self.pop_scope();
                    self.loop_depth -= 1;
                    self.alloc_stmt(
                        HirStmtKind::ForRange {
                            local: lid,
                            from: fid,
                            to: tid,
                            inclusive: *inclusive,
                            body: bstmts,
                        },
                        *span,
                    )
                } else if let Some(iter_expr) = iter {
                    let iid = self.synth_expr(iter_expr);
                    let it_ty = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[iid].ty);
                    let elem_ty = match self.prog.types.get(it_ty).clone() {
                        TyKind::Array(el) => el,
                        TyKind::Error => self.prog.types.error,
                        TyKind::Never => self.prog.types.unit,
                    _ => {
                        let s = self.fmt_ty(it_ty);
                        self.unifier.poison_infers(&self.prog.types, it_ty);
                        self.err(
                            "E304",
                            format!("cannot iterate over {}", s),
                            *span,
                            Some("iterate over a range (`0..n`) or an array; use `.keys()`, `.chars()` or `.lines()` to iterate a map or string"),
                        );
                        self.prog.types.error
                    }
                    };
                    self.loop_depth += 1;
                    self.push_scope();
                    let lid = self.alloc_local(name, elem_ty, false, false, *span);
                    if name != "_" {
                        self.bind_local(name.clone(), lid);
                    }
                    let bstmts = self.check_stmts(body);
                    self.pop_scope();
                    self.loop_depth -= 1;
                    self.alloc_stmt(
                        HirStmtKind::ForIter { local: lid, iter: iid, body: bstmts },
                        *span,
                    )
                } else {
                    self.err("E305", "malformed for loop", *span, None);
                    let dummy = self.dummy_expr(self.prog.types.error, *span);
                    self.alloc_stmt(HirStmtKind::Expr(dummy), *span)
                }
            }
            Stmt::If { cond, then, else_, span } => {
                let bty = self.prog.types.bool_;
                let cid = self.check_expr_with_code(cond, bty, "E120");
                self.push_scope();
                let then_body = self.check_stmts(then);
                self.pop_scope();
                let else_body = else_.as_ref().map(|eb| {
                    self.push_scope();
                    let s = self.check_stmts(eb);
                    self.pop_scope();
                    s
                });
                self.alloc_stmt(
                    HirStmtKind::If { cond: cid, then_body, else_body },
                    *span,
                )
            }
            Stmt::Block { body, span } => {
                self.push_scope();
                let bstmts = self.check_stmts(body);
                self.pop_scope();
                self.alloc_stmt(HirStmtKind::Block(bstmts), *span)
            }
        }
    }

    #[inline(never)]
    /// Whether assignment through `eid` (a field base after synthesis) has a
    /// mutable root. Field chains recurse to their root; an array element is
    /// writable when its base is a mutable local, or a non-identifier
    /// expression (matching the existing Index assignment rule). Map elements
    /// are rejected because they are not addressable lvalues.
    fn assign_root_mutable(&mut self, eid: ExprId) -> bool {
        let kind = self.body.exprs[eid].kind.clone();
        match kind {
            HirExprKind::Local(lid) => self.body.locals[lid].mutable,
            HirExprKind::FieldAccess { base, .. } => self.assign_root_mutable(base),
            HirExprKind::Index { base, .. } => {
                let bty = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[base].ty);
                match self.prog.types.get(bty).clone() {
                    TyKind::Map(_, _) => false,
                    TyKind::Array(_) => match self.body.exprs[base].kind.clone() {
                        HirExprKind::Local(lid) => self.body.locals[lid].mutable,
                        _ => true,
                    },
                    TyKind::Error => true,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn check_assign(
        &mut self,
        target: &Expr,
        op: Option<BinOp>,
        value: &Expr,
        span: Span,
        op_span: Span,
    ) -> StmtId {
        let t_err = self.prog.types.error;
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;
        let t_str = self.prog.types.str_;

        let (tid, target_ty) = match &target.kind {
            ExprKind::Ident(n) => {
                if let Some(lid) = self.lookup_local(n) {
                    let is_mut = self.body.locals[lid].mutable;
                    let lty = self.body.locals[lid].ty;
                    if !is_mut {
                        self.err(
                            "E307",
                            format!("cannot assign to '{}' because it was declared with `let`", n),
                            span,
                            Some("declare it with `var` instead"),
                        );
                    }
                    (self.alloc_expr(HirExprKind::Local(lid), lty, target.span), lty)
                } else {
                    self.err(
                        "E100",
                        format!("unknown identifier '{}'", n),
                        span,
                        Some("declare it before assigning to it"),
                    );
                    (self.dummy_expr(t_err, target.span), t_err)
                }
            }
            ExprKind::Index { base, index } => {
                if let ExprKind::Ident(n) = &base.kind {
                    if let Some(lid) = self.lookup_local(n) {
                        if !self.body.locals[lid].mutable {
                            self.err(
                                "E307",
                                format!(
                                    "cannot mutate '{}' because it was declared with `let`",
                                    n
                                ),
                                span,
                                Some("declare it with `var` instead"),
                            );
                        }
                    }
                }
                let bid = self.synth_expr(base);
                let bt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[bid].ty);
                let (iid, elem_ty) = match self.prog.types.get(bt).clone() {
                    TyKind::Array(el) => {
                        let ii = self.check_expr_with_code(index, t_int, "E140");
                        (ii, el)
                    }
                    TyKind::Map(kt, vt) => {
                        let ii = self.check_expr_with_code(index, kt, "E135");
                        (ii, vt)
                    }
                    TyKind::Error => {
                        let idx_id = self.synth_expr(index);
                        let idx_ty = self.body.exprs[idx_id].ty;
                        self.unifier.poison_infers(&self.prog.types, idx_ty);
                        (idx_id, t_err)
                    }
                    _ => {
                        let bs = self.fmt_ty(bt);
                        self.unifier.poison_infers(&self.prog.types, bt);
                        self.err(
                            "E308",
                            format!("cannot assign into a value of type {}", bs),
                            span,
                            None,
                        );
                        let idx_id = self.synth_expr(index);
                        let idx_ty = self.body.exprs[idx_id].ty;
                        self.unifier.poison_infers(&self.prog.types, idx_ty);
                        (idx_id, t_err)
                    }
                };
                (
                    self.alloc_expr(
                        HirExprKind::Index { base: bid, index: iid },
                        elem_ty,
                        target.span,
                    ),
                    elem_ty,
                )
            }
            ExprKind::Field { base, name } => {
                let bid = self.synth_expr(base);
                if !self.assign_root_mutable(bid) {
                    self.err(
                        "E307",
                        "cannot assign to this field because its base is not a mutable variable",
                        span,
                        Some("declare the base variable with `var`"),
                    );
                }
                let bt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[bid].ty);
                match self.prog.types.get(bt).clone() {
                    TyKind::Struct(sid) => {
                        if let Some((fidx, f)) = self.prog.structs[sid]
                            .fields
                            .iter()
                            .enumerate()
                            .find(|(_, f)| &f.name == name)
                        {
                            let fty = f.ty;
                            (
                                self.alloc_expr(
                                    HirExprKind::FieldAccess { base: bid, field_idx: fidx as u32 },
                                    fty,
                                    target.span,
                                ),
                                fty,
                            )
                        } else {
                            let sname = self.prog.structs[sid].name.clone();
                            self.err(
                                "E125",
                                format!("struct '{}' has no field '{}'", sname, name),
                                span,
                                None,
                            );
                            (self.dummy_expr(t_err, target.span), t_err)
                        }
                    }
                    TyKind::Error => (self.dummy_expr(t_err, target.span), t_err),
                    _ => {
                        self.unifier.poison_infers(&self.prog.types, bt);
                        self.err("E308", "field assignment requires a struct", span, None);
                        (self.dummy_expr(t_err, target.span), t_err)
                    }
                }
            }
            _ => {
                self.err(
                    "E309",
                    "invalid assignment target",
                    span,
                    Some("assign to a variable, a field, or an array/map element"),
                );
                let vid = self.synth_expr(value);
                let vty = self.body.exprs[vid].ty;
                self.unifier.poison_infers(&self.prog.types, vty);
                let dummy = self.dummy_expr(t_err, target.span);
                return self.alloc_stmt(
                    HirStmtKind::Assign { target: dummy, op, value: dummy, op_span },
                    span,
                );
            }
        };

        let vid = if let Some(bop) = op {
            let rv = self.synth_expr(value);
            let lt = self.unifier.shallow_resolve(&self.prog.types, target_ty);
            let rt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[rv].ty);
            if lt == t_err || rt == t_err {
                self.unifier.poison_infers(&self.prog.types, lt);
                self.unifier.poison_infers(&self.prog.types, rt);
                rv
            } else if lt == t_str
                && bop == BinOp::Add
                && (rt == self.prog.types.never
                    || self.unifier.unify(&self.prog.types, t_str, rt).is_ok())
            {
                rv
            } else if lt == t_int
                && matches!(
                    bop,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                )
                && (rt == self.prog.types.never
                    || self.unifier.unify(&self.prog.types, t_int, rt).is_ok())
            {
                rv
            } else if lt == t_float
                && matches!(
                    bop,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                )
            {
                if rt == t_int {
                    let vsp = self.body.exprs[rv].span;
                    self.alloc_expr(HirExprKind::IntToFloat(rv), t_float, vsp)
                } else if rt == self.prog.types.never
                    || self.unifier.unify(&self.prog.types, t_float, rt).is_ok()
                {
                    rv
                } else {
                    let ls = self.fmt_ty(lt);
                    let rs = self.fmt_ty(rt);
                    self.unifier.poison_infers(&self.prog.types, lt);
                    self.unifier.poison_infers(&self.prog.types, rt);
                    self.err(
                        "E310",
                        format!("operator cannot be applied to {} and {}", ls, rs),
                        op_span,
                        None,
                    );
                    rv
                }
            } else {
                let ls = self.fmt_ty(lt);
                let rs = self.fmt_ty(rt);
                self.unifier.poison_infers(&self.prog.types, lt);
                self.unifier.poison_infers(&self.prog.types, rt);
                self.err(
                    "E310",
                    format!("operator cannot be applied to {} and {}", ls, rs),
                    op_span,
                    None,
                );
                rv
            }
        } else {
            self.check_expr_with_code(value, target_ty, "E135")
        };

        self.alloc_stmt(HirStmtKind::Assign { target: tid, op, value: vid, op_span }, span)
    }

    /* ---------- Expressions (Bidirectional) ---------- */

    fn synth_expr(&mut self, e: &Expr) -> ExprId {
        self.check_or_synth(e, None, "E135")
    }

    fn check_expr_with_code(
        &mut self,
        e: &Expr,
        expected: TyId,
        err_code: &'static str,
    ) -> ExprId {
        self.check_or_synth(e, Some(expected), err_code)
    }

    fn check_or_synth(
        &mut self,
        e: &Expr,
        expected: Option<TyId>,
        err_code: &'static str,
    ) -> ExprId {
        let eid = self.lower_expr_inner(e, expected, err_code);
        if let Some(exp) = expected {
            // `If`, `Match`, and `Block` already enforce `expected` with `err_code`.
            if !matches!(
                e.kind,
                ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_)
            ) {
                return self.coerce_expr(eid, exp, e.span, err_code);
            }
        }
        eid
    }

    #[inline(never)]
    fn lower_expr_inner(&mut self, e: &Expr, expected: Option<TyId>, err_code: &'static str) -> ExprId {
        let discard_try = std::mem::take(&mut self.discard_next_try);
        let sp = e.span;
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;
        let t_bool = self.prog.types.bool_;
        let t_str = self.prog.types.str_;
        let t_unit = self.prog.types.unit;
        let t_err = self.prog.types.error;

        match &e.kind {
            ExprKind::Int(v) => self.alloc_expr(HirExprKind::Int(*v), t_int, sp),
            ExprKind::Float(v) => self.alloc_expr(HirExprKind::Float(*v), t_float, sp),
            ExprKind::Str(s) => self.alloc_expr(HirExprKind::Str(s.clone()), t_str, sp),
            ExprKind::Bool(b) => self.alloc_expr(HirExprKind::Bool(*b), t_bool, sp),
            ExprKind::Unit => self.alloc_expr(HirExprKind::Unit, t_unit, sp),
            ExprKind::Ident(name) => {
                if let Some(lid) = self.lookup_local(name) {
                    let ty = self.body.locals[lid].ty;
                    self.alloc_expr(HirExprKind::Local(lid), ty, sp)
                } else if is_reserved_prelude_name(name) {
                    match name.as_str() {
                        "None" => self.check_prelude_ctor(PreludeCtor::None, &[], sp, expected),
                        "Some" | "Ok" | "Err" => {
                            self.err(
                                "E112",
                                format!(
                                    "'{}' requires an argument (use `{}(value)`)",
                                    name, name
                                ),
                                sp,
                                None,
                            );
                            self.dummy_expr(t_err, sp)
                        }
                        _ => {
                            self.err(
                                "E112",
                                format!("type '{}' cannot be used as a value", name),
                                sp,
                                Some("use `Option.Some(value)`, `Option.None`, or a type annotation"),
                            );
                            self.dummy_expr(t_err, sp)
                        }
                    }
                } else {
                    self.err(
                        "E100",
                        format!("unknown identifier '{}'", name),
                        sp,
                        Some("check the spelling or declare it with let/var"),
                    );
                    self.dummy_expr(t_err, sp)
                }
            }
            ExprKind::Unary(op, inner) => {
                let iid = self.synth_expr(inner);
                let it = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[iid].ty);
                match op {
                    UnOp::Neg => {
                        if it == t_int {
                            if const_int(inner) == Some(i64::MIN) {
                                self.err(
                                    "E143",
                                    "integer overflow in constant expression",
                                    sp,
                                    None,
                                );
                            }
                            self.alloc_expr(HirExprKind::Unary { op: *op, expr: iid }, t_int, sp)
                        } else if it == t_float {
                            self.alloc_expr(HirExprKind::Unary { op: *op, expr: iid }, t_float, sp)
                        } else if it == t_err || it == self.prog.types.never {
                            self.alloc_expr(HirExprKind::Unary { op: *op, expr: iid }, it, sp)
                        } else {
                            let s = self.fmt_ty(it);
                            self.unifier.poison_infers(&self.prog.types, it);
                            self.err("E122", format!("cannot negate {}", s), sp, None);
                            self.dummy_expr(t_err, sp)
                        }
                    }
                    UnOp::Not => {
                        if it != t_err
                            && it != self.prog.types.never
                            && self.unifier.unify(&self.prog.types, it, t_bool).is_err()
                        {
                            let s = self.fmt_ty(it);
                            self.unifier.poison_infers(&self.prog.types, it);
                            self.err(
                                "E123",
                                format!("cannot apply `!` to {}", s),
                                sp,
                                Some("use `== false` for clarity"),
                            );
                        }
                        self.alloc_expr(HirExprKind::Unary { op: *op, expr: iid }, t_bool, sp)
                    }
                }
            }
            ExprKind::Binary(op, l, r, op_sp) => self.check_binary(*op, l, r, sp, *op_sp),
            ExprKind::Cast(inner, ty, op_sp) => {
                let iid = self.synth_expr(inner);
                let it = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[iid].ty);
                let target = resolve_ty(self.prog, self.cur_mod, self.file, ty, *op_sp, self.diags);
                self.pending_map_ty_checks.push((target, *op_sp));
                if it == t_err || target == t_err {
                    self.unifier.poison_infers(&self.prog.types, it);
                    self.unifier.poison_infers(&self.prog.types, target);
                } else if it != self.prog.types.never {
                    let is_num_cast =
                        (it == t_int && target == t_float) || (it == t_float && target == t_int);
                    if !is_num_cast && self.unifier.unify(&self.prog.types, target, it).is_err() {
                        let ts = self.fmt_ty(target);
                        let is_ = self.fmt_ty(it);
                        self.unifier.poison_infers(&self.prog.types, it);
                        self.err(
                            "E124",
                            format!("cannot cast {} to {}", is_, ts),
                            *op_sp,
                            Some("only numeric int <-> float casts are supported"),
                        );
                    }
                }
                self.alloc_expr(HirExprKind::Cast { expr: iid, target, op_span: *op_sp }, target, sp)
            }
            ExprKind::Call { callee, module, args } => {
                self.check_call(callee, module.as_deref(), args, sp, expected)
            }
            ExprKind::MethodCall { recv, name, args, name_span } => {
                self.check_method(recv, name, args, sp, *name_span, expected)
            }
            ExprKind::Index { base, index } => self.check_index(base, index, sp),
            ExprKind::Field { base, name } => self.check_field(base, name, sp, expected),
            ExprKind::StructLit { name, fields } => self.check_struct_lit(name, fields, sp, expected),

            ExprKind::ArrayLit(items) => self.check_array_lit(items, sp, expected),
            ExprKind::ArrayRepeat { value, count } => {
                let exp_elem = expected.and_then(|ex| {
                    let r = self.unifier.shallow_resolve(&self.prog.types, ex);
                    match self.prog.types.get(r).clone() {
                        TyKind::Array(el) => {
                            let el_r = self.unifier.shallow_resolve(&self.prog.types, el);
                            if matches!(self.prog.types.get(el_r), TyKind::Infer(_)) {
                                None
                            } else {
                                Some(el_r)
                            }
                        }
                        _ => None,
                    }
                });
                let (vid, et) = if let Some(el_ty) = exp_elem {
                    (self.check_expr_with_code(value, el_ty, "E135"), el_ty)
                } else {
                    let v = self.synth_expr(value);
                    let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[v].ty);
                    let et = if t == self.prog.types.never {
                        self.unifier.fresh(&mut self.prog.types, sp, InferOriginKind::EmptyArray)
                    } else {
                        t
                    };
                    (v, et)
                };
                let cid = self.check_expr_with_code(count, t_int, "E135");
                let arr_ty = if et == t_err {
                    t_err
                } else {
                    self.prog.types.intern_array(et)
                };
                self.alloc_expr(
                    HirExprKind::ArrayRepeat { value: vid, count: cid, elem_ty: et },
                    arr_ty,
                    sp,
                )
            }
            ExprKind::Block(body) => self.check_block_expr(body, sp, expected, err_code),
            ExprKind::If { cond, then, else_ } => {
                self.check_if_expr(cond, then, else_.as_deref(), sp, expected, err_code)
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, sp, expected, err_code)
            }
            ExprKind::Try { expr, q_span } => {
                if self.callables.last().is_some_and(|c| c.in_contract) {
                    self.err(
                        "E185",
                        "the `?` operator is not allowed inside a contract",
                        *q_span,
                        Some("move it into the function body or handle the value with `match`"),
                    );
                    return self.dummy_expr(t_err, sp);
                }
                let eid = self.synth_expr(expr);
                let raw = self.body.exprs[eid].ty;
                let mut oty = self.unifier.shallow_resolve(&self.prog.types, raw);
                if oty == t_err {
                    return self.dummy_expr(t_err, sp);
                }
                let ret = self.current_ret();
                let ret_r = self.unifier.shallow_resolve(&self.prog.types, ret);
                if ret_r == t_err {
                    self.unifier.poison_infers(&self.prog.types, raw);
                    return self.dummy_expr(t_err, sp);
                }
                // Chained `?` over an unresolved constructor payload (e.g.
                // `None??` or `Err("x")??`) leaves the operand as an inference
                // variable. Constrain it from the enclosing return shape so
                // the outer `?` can match instead of reporting a spurious
                // E186 against `?N` (and so discarded/chained forms resolve).
                if matches!(self.prog.types.get(oty), TyKind::Infer(_)) {
                    match self.prog.types.get(ret_r).clone() {
                        TyKind::Option(_) => {
                            let fresh = self.unifier.fresh(
                                &mut self.prog.types,
                                *q_span,
                                InferOriginKind::General,
                            );
                            let opt = self.prog.types.intern_option(fresh);
                            if self.unifier.unify(&mut self.prog.types, oty, opt).is_ok() {
                                oty = self.unifier.shallow_resolve(&self.prog.types, opt);
                            }
                        }
                        TyKind::Result(_, e) => {
                            let fresh = self.unifier.fresh(
                                &mut self.prog.types,
                                *q_span,
                                InferOriginKind::General,
                            );
                            let res = self.prog.types.intern_result(fresh, e);
                            if self.unifier.unify(&mut self.prog.types, oty, res).is_ok() {
                                oty = self.unifier.shallow_resolve(&self.prog.types, res);
                            }
                        }
                        _ => {}
                    }
                }
                enum OpShape {
                    Option(TyId),
                    Result(TyId, TyId),
                }
                let op_shape = match self.prog.types.get(oty).clone() {
                    TyKind::Option(t) => OpShape::Option(t),
                    TyKind::Result(t, e) => OpShape::Result(t, e),
                    _ => {
                        let ty_s = self.fmt_ty(oty);
                        self.unifier.poison_infers(&self.prog.types, raw);
                        self.err(
                            "E186",
                            format!("cannot apply `?` to a value of type {}", ty_s),
                            *q_span,
                            Some("`?` requires an `Option` or a `Result` operand"),
                        );
                        return self.dummy_expr(t_err, sp);
                    }
                };
                let rt_shape = self.prog.types.get(ret_r).clone();
                let (kind, payload) = match (op_shape, rt_shape) {
                    (OpShape::Option(t), TyKind::Option(_)) => (TryKind::Option, t),
                    (OpShape::Result(t, e1), TyKind::Result(_, e2)) => {
                        if self.unifier.unify(&mut self.prog.types, e1, e2).is_ok() {
                            (TryKind::Result, t)
                        } else {
                            let e1_s = self.fmt_ty(e1);
                            let e2_s = self.fmt_ty(e2);
                            self.unifier.poison_infers(&self.prog.types, raw);
                            self.unifier.poison_infers(&self.prog.types, e1);
                            self.unifier.poison_infers(&self.prog.types, e2);
                            self.err(
                                "E184",
                                format!("incompatible error types: {} and {}", e1_s, e2_s),
                                *q_span,
                                Some("convert the error explicitly or use the same error type"),
                            );
                            return self.dummy_expr(t_err, sp);
                        }
                    }
                    (OpShape::Option(_), TyKind::Result(_, _)) => {
                        self.unifier.poison_infers(&self.prog.types, raw);
                        let ret_s = self.fmt_ty(ret_r);
                        self.err(
                            "E183",
                            format!(
                                "cannot propagate an `Option` with `?` from a function returning {}",
                                ret_s
                            ),
                            *q_span,
                            Some("convert with `.ok_or(err)?`"),
                        );
                        return self.dummy_expr(t_err, sp);
                    }
                    (OpShape::Result(_, _), TyKind::Option(_)) => {
                        self.unifier.poison_infers(&self.prog.types, raw);
                        let ret_s = self.fmt_ty(ret_r);
                        self.err(
                            "E183",
                            format!(
                                "cannot propagate a `Result` with `?` from a function returning {}",
                                ret_s
                            ),
                            *q_span,
                            Some("convert with `.ok()?`"),
                        );
                        return self.dummy_expr(t_err, sp);
                    }
                    (_, _) => {
                        let ret_s = self.fmt_ty(ret_r);
                        self.unifier.poison_infers(&self.prog.types, raw);
                        self.err(
                            "E182",
                            format!("cannot use `?` in a function returning {}", ret_s),
                            *q_span,
                            Some(
                                "change the return type to `Option` or `Result`, or handle the value with `match`",
                            ),
                        );
                        return self.dummy_expr(t_err, sp);
                    }
                };
                if discard_try {
                    let p = self.unifier.shallow_resolve(&self.prog.types, payload);
                    if matches!(self.prog.types.get(p), TyKind::Infer(_)) {
                        let _ = self.unifier.unify(&mut self.prog.types, p, t_unit);
                    }
                }
                self.alloc_expr(
                    HirExprKind::Try { expr: eid, kind, q_span: *q_span },
                    payload,
                    sp,
                )
            }
            ExprKind::Assign { .. } => {
                self.err(
                    "E133",
                    "assignment is a statement, not an expression",
                    sp,
                    Some("remove it from the expression"),
                );
                self.dummy_expr(t_err, sp)
            }
            ExprKind::Return(_) => {
                self.err("E134", "return is a statement, not an expression", sp, None);
                self.dummy_expr(t_err, sp)
            }
            ExprKind::ThreadSpawn(name) => {
                let fid_opt = self.prog.modules[self.cur_mod]
                    .fn_by_name
                    .get(name)
                    .copied()
                    .or_else(|| {
                        self.prog
                            .root_module
                            .and_then(|rm| self.prog.modules[rm].fn_by_name.get(name).copied())
                    });
                if let Some(fid) = fid_opt {
                    let (nparams, ret) = {
                        let sig = &self.prog.fns[fid];
                        (sig.param_sigs.len(), sig.ret)
                    };
                    if nparams != 0 {
                        self.err("E267", "thread.spawn closure must take no parameters".to_string(), sp, None);
                        self.dummy_expr(t_err, sp)
                    } else if ret != t_unit {
                        self.err("E267", "thread.spawn closure must return unit".to_string(), sp, None);
                        self.dummy_expr(t_err, sp)
                    } else {
                        self.alloc_expr(HirExprKind::ThreadSpawn { callee: fid }, t_int, sp)
                    }
                } else {
                    self.err("E110", format!("unknown function '{}'", name), sp, None);
                    self.dummy_expr(t_err, sp)
                }
            }
            ExprKind::GenericCall { .. }
            | ExprKind::GenericStructLit { .. }
            | ExprKind::GenericValue { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::MacroCall { .. } => {
                self.err("E900", "unlowered language construct reached HIR (internal error)".to_string(), sp, None);
                self.dummy_expr(t_err, sp)
            }
        }
    }

    #[inline(never)]
    fn check_binary(
        &mut self,
        op: BinOp,
        l: &Expr,
        r: &Expr,
        sp: Span,
        op_sp: Span,
    ) -> ExprId {
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;
        let t_bool = self.prog.types.bool_;
        let t_str = self.prog.types.str_;
        let t_err = self.prog.types.error;

        if op == BinOp::And || op == BinOp::Or {
            let lid = self.check_expr_with_code(l, t_bool, "E136");
            let rid = self.check_expr_with_code(r, t_bool, "E136");
            return self.alloc_expr(
                HirExprKind::Binary { op, lhs: lid, rhs: rid, op_span: op_sp },
                t_bool,
                sp,
            );
        }

        let mut lid = self.synth_expr(l);
        let mut rid = self.synth_expr(r);
        let lt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[lid].ty);
        let rt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[rid].ty);

        if lt == t_err || rt == t_err {
            self.unifier.poison_infers(&self.prog.types, lt);
            self.unifier.poison_infers(&self.prog.types, rt);
            let out_ty = match op {
                BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => t_bool,
                _ => t_err,
            };
            return self.alloc_expr(
                HirExprKind::Binary { op, lhs: lid, rhs: rid, op_span: op_sp },
                out_ty,
                sp,
            );
        }

        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                if op == BinOp::Add && lt == t_str && rt == t_str {
                    return self.alloc_expr(
                        HirExprKind::Binary { op, lhs: lid, rhs: rid, op_span: op_sp },
                        t_str,
                        sp,
                    );
                }
                let t_never = self.prog.types.never;
                let res_ty = if lt == t_int && rt == t_int {
                    if let (Some(a), Some(b)) = (const_int(l), const_int(r)) {
                        let (overflow, div_zero) = match op {
                            BinOp::Add => (a.checked_add(b).is_none(), false),
                            BinOp::Sub => (a.checked_sub(b).is_none(), false),
                            BinOp::Mul => (a.checked_mul(b).is_none(), false),
                            BinOp::Div | BinOp::Rem => {
                                if b == 0 {
                                    (false, true)
                                } else {
                                    (a == i64::MIN && b == -1, false)
                                }
                            }
                            _ => (false, false),
                        };
                        if div_zero {
                            self.err(
                                "E144",
                                "division by zero in constant expression",
                                op_sp,
                                None,
                            );
                        }
                        if overflow {
                            self.err(
                                "E143",
                                "integer overflow in constant expression",
                                op_sp,
                                None,
                            );
                        }
                    }
                    t_int
                } else if lt == t_float && rt == t_float {
                    t_float
                } else if lt == t_int && rt == t_float {
                    let lsp = self.body.exprs[lid].span;
                    lid = self.alloc_expr(HirExprKind::IntToFloat(lid), t_float, lsp);
                    t_float
                } else if lt == t_float && rt == t_int {
                    let rsp = self.body.exprs[rid].span;
                    rid = self.alloc_expr(HirExprKind::IntToFloat(rid), t_float, rsp);
                    t_float
                } else if lt == t_never && (rt == t_int || rt == t_float || (op == BinOp::Add && rt == t_str)) {
                    rt
                } else if rt == t_never && (lt == t_int || lt == t_float || (op == BinOp::Add && lt == t_str)) {
                    lt
                } else if lt == t_never && rt == t_never {
                    t_never
                } else {
                    let ls = self.fmt_ty(lt);
                    let rs = self.fmt_ty(rt);
                    self.unifier.poison_infers(&self.prog.types, lt);
                    self.unifier.poison_infers(&self.prog.types, rt);
                    self.err(
                        "E137",
                        format!("operator {:?} cannot be applied to {} and {}", op, ls, rs),
                        op_sp,
                        Some("operands must have the same numeric type, or both be str for `+`"),
                    );
                    return self.dummy_expr(t_err, sp);
                };
                self.alloc_expr(
                    HirExprKind::Binary { op, lhs: lid, rhs: rid, op_span: op_sp },
                    res_ty,
                    sp,
                )
            }
            BinOp::Eq | BinOp::NotEq => {
                let t_never = self.prog.types.never;
                if lt == t_int && rt == t_float {
                    let lsp = self.body.exprs[lid].span;
                    lid = self.alloc_expr(HirExprKind::IntToFloat(lid), t_float, lsp);
                } else if lt == t_float && rt == t_int {
                    let rsp = self.body.exprs[rid].span;
                    rid = self.alloc_expr(HirExprKind::IntToFloat(rid), t_float, rsp);
                } else {
                    match self.unifier.unify(&self.prog.types, lt, rt) {
                        Ok(_) => {
                            let check_ty = if lt == t_never { rt } else { lt };
                            self.pending_eq_checks.push((check_ty, op_sp, "E138"));
                        }
                        Err(UnifyError::InfiniteType { var, ty }) => {
                            let ts = self.fmt_ty(ty);
                            self.unifier.poison_infers(&self.prog.types, lt);
                            self.unifier.poison_infers(&self.prog.types, rt);
                            self.err(
                                "E135",
                                format!("recursive type: ?{} cannot contain {}", var.0, ts),
                                op_sp,
                                None,
                            );
                        }
                        Err(UnifyError::Mismatch { .. }) => {
                            let ls = self.fmt_ty(lt);
                            let rs = self.fmt_ty(rt);
                            self.unifier.poison_infers(&self.prog.types, lt);
                            self.unifier.poison_infers(&self.prog.types, rt);
                            self.err(
                                "E138",
                                format!("cannot compare {} with {}", ls, rs),
                                op_span_or(op_sp),
                                Some("both sides must have the same type"),
                            );
                        }
                    }
                }
                self.alloc_expr(
                    HirExprKind::Binary { op, lhs: lid, rhs: rid, op_span: op_sp },
                    t_bool,
                    sp,
                )
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let t_never = self.prog.types.never;
                if lt == t_str && rt == t_str {
                    // ok
                } else if (lt == t_int || lt == t_float) && (rt == t_int || rt == t_float) {
                    if lt == t_int && rt == t_float {
                        let lsp = self.body.exprs[lid].span;
                        lid = self.alloc_expr(HirExprKind::IntToFloat(lid), t_float, lsp);
                    } else if lt == t_float && rt == t_int {
                        let rsp = self.body.exprs[rid].span;
                        rid = self.alloc_expr(HirExprKind::IntToFloat(rid), t_float, rsp);
                    }
                } else if (lt == t_never && (rt == t_int || rt == t_float || rt == t_str || rt == t_never))
                    || (rt == t_never && (lt == t_int || lt == t_float || lt == t_str))
                {
                    // ok
                } else {
                    let ls = self.fmt_ty(lt);
                    let rs = self.fmt_ty(rt);
                    self.unifier.poison_infers(&self.prog.types, lt);
                    self.unifier.poison_infers(&self.prog.types, rt);
                    self.err(
                        "E139",
                        format!("cannot order {} and {}", ls, rs),
                        op_sp,
                        Some("ordering works on int, float and str"),
                    );
                }
                self.alloc_expr(
                    HirExprKind::Binary { op, lhs: lid, rhs: rid, op_span: op_sp },
                    t_bool,
                    sp,
                )
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    /* ---------- Calls, Builtins, Stdlib, Methods ---------- */

    fn check_arity(&mut self, name: &str, args: &[Expr], expected: usize, sp: Span) -> bool {
        if args.len() != expected {
            self.err(
                "E113",
                format!("'{}' expects {} argument(s), got {}", name, expected, args.len()),
                sp,
                None,
            );
            return false;
        }
        true
    }

    fn resolve_enum_in_mod(&mut self, name: &str, sp: Span) -> Option<EnumId> {
        let cands = resolve_named_in_module(self.prog, self.cur_mod, name);
        if cands.len() > 1 {
            self.err(
                "E104",
                format!("type '{}' is ambiguous", name),
                sp,
                Some("it is defined in several imported modules"),
            );
        }
        match cands.first().copied() {
            Some(NamedTarget::Enum(eid)) => Some(eid),
            _ => None,
        }
    }

    fn resolve_struct_in_mod(&mut self, name: &str, sp: Span) -> Option<StructId> {
        let cands = resolve_named_in_module(self.prog, self.cur_mod, name);
        if cands.len() > 1 {
            self.err(
                "E104",
                format!("type '{}' is ambiguous", name),
                sp,
                Some("it is defined in several imported modules"),
            );
        }
        match cands.first().copied() {
            Some(NamedTarget::Struct(sid)) => Some(sid),
            _ => None,
        }
    }

    fn check_map_new(&mut self, args: &[Expr], sp: Span, expected: Option<TyId>) -> ExprId {
        if !self.check_arity("Map.new", args, 0, sp) {
            for a in args {
                let _ = self.synth_expr(a);
            }
        }
        let k_ty = self.unifier.fresh(&mut self.prog.types, sp, InferOriginKind::MapKey);
        let v_ty = self.unifier.fresh(&mut self.prog.types, sp, InferOriginKind::MapVal);
        let map_ty = self.prog.types.intern_map(k_ty, v_ty);
        if let Some(exp) = expected {
            let er = self.unifier.shallow_resolve(&self.prog.types, exp);
            if er != self.prog.types.error && er != self.prog.types.never {
                let _ = self.unifier.unify(&self.prog.types, er, map_ty);
            }
        }
        let eid = self.alloc_expr(HirExprKind::MapNew { key_ty: k_ty, val_ty: v_ty }, map_ty, sp);
        self.pending_map_news.push((eid, sp));
        eid
    }

    #[inline(never)]
    fn check_call(
        &mut self,
        callee: &str,
        module: Option<&str>,
        args: &[Expr],
        sp: Span,
        expected: Option<TyId>,
    ) -> ExprId {
        let t_err = self.prog.types.error;

        // 1. Qualified module call: strictly resolve inside target module (NEVER hijack by global builtins).
        if let Some(m) = module {
            if let Some(&target) = self.prog.modules[self.cur_mod].import_aliases.get(m) {
                return match target {
                    ImportTarget::Builtin(bm) => self.check_stdlib(bm, callee, args, sp),
                    ImportTarget::User(mid) => {
                        if let Some(&fid) = self.prog.modules[mid].fn_by_name.get(callee) {
                            self.check_fn_call(fid, callee, args, sp)
                        } else {
                            self.err(
                                "E110",
                                format!("unknown function '{}.{}'", m, callee),
                                sp,
                                Some("check the function name in the imported module"),
                            );
                            for a in args {
                                let aid = self.synth_expr(a);
                                let aty = self.body.exprs[aid].ty;
                                self.unifier.poison_infers(&self.prog.types, aty);
                            }
                            self.dummy_expr(t_err, sp)
                        }
                    }
                };
            }
            if let Some(bm) = BuiltinModule::from_name(m) {
                return self.check_stdlib(bm, callee, args, sp);
            }
            self.err(
                "E110",
                format!("unknown module or alias '{}'", m),
                sp,
                Some("import the module first"),
            );
            for a in args {
                let aid = self.synth_expr(a);
                let aty = self.body.exprs[aid].ty;
                self.unifier.poison_infers(&self.prog.types, aty);
            }
            return self.dummy_expr(t_err, sp);
        }

        // 2. Dotted callee parsed as Call because LHS starts with uppercase:
        //    check (1) local variable method call, (2) import alias / builtin module,
        //    (3) Map.new(), (4) prelude constructor, (5) enum tuple constructor.
        if let Some((lhs, rhs)) = callee.split_once('.') {
            if self.lookup_local(lhs).is_some() {
                let recv_expr = Expr { kind: ExprKind::Ident(lhs.to_string()), span: sp };
                return self.check_method(&recv_expr, rhs, args, sp, sp, expected);
            }
            let is_alias = self.prog.modules[self.cur_mod].import_aliases.contains_key(lhs);
            let is_builtin = BuiltinModule::from_name(lhs).is_some();
            if is_alias || is_builtin {
                return self.check_call(rhs, Some(lhs), args, sp, expected);
            }
            if lhs == "Map" && rhs == "new" {
                return self.check_map_new(args, sp, expected);
            }
            if is_reserved_prelude_name(lhs) {
                return self.check_reserved_dotted_call(lhs, rhs, args, sp, expected);
            }
            if let Some(eid) = self.resolve_enum_in_mod(lhs, sp) {
                return self.check_enum_tuple_ctor(eid, rhs, args, sp);
            }
        }

        // 3. Global builtins.
        if let Some(eid) = self.check_builtin(callee, args, sp) {
            return eid;
        }

        // 5. Reserved prelude constructors (`Some`, `None`, `Ok`, `Err`).
        if is_reserved_prelude_name(callee) {
            return self.check_reserved_bare_call(callee, args, sp, expected);
        }

        // 6. User function (current module, then root module).
        let fid_opt = self.prog.modules[self.cur_mod]
            .fn_by_name
            .get(callee)
            .copied()
            .or_else(|| {
                self.prog
                    .root_module
                    .and_then(|rm| self.prog.modules[rm].fn_by_name.get(callee).copied())
            });
        if let Some(fid) = fid_opt {
            return self.check_fn_call(fid, callee, args, sp);
        }

        self.err(
            "E110",
            format!("unknown function '{}'", callee),
            sp,
            Some("check the name or import the module that defines it"),
        );
        for a in args {
            let aid = self.synth_expr(a);
            let aty = self.body.exprs[aid].ty;
            self.unifier.poison_infers(&self.prog.types, aty);
        }
        self.dummy_expr(t_err, sp)
    }

    fn check_reserved_bare_call(
        &mut self,
        callee: &str,
        args: &[Expr],
        sp: Span,
        expected: Option<TyId>,
    ) -> ExprId {
        let t_err = self.prog.types.error;
        match callee {
            "Some" => self.check_prelude_ctor(PreludeCtor::Some, args, sp, expected),
            "None" => self.check_prelude_ctor(PreludeCtor::None, args, sp, expected),
            "Ok" => self.check_prelude_ctor(PreludeCtor::Ok, args, sp, expected),
            "Err" => self.check_prelude_ctor(PreludeCtor::Err, args, sp, expected),
            _ => {
                for a in args {
                    let aid = self.synth_expr(a);
                    let aty = self.body.exprs[aid].ty;
                    self.unifier.poison_infers(&self.prog.types, aty);
                }
                self.err(
                    "E112",
                    format!("type '{}' cannot be called as a function", callee),
                    sp,
                    Some("use `Option.Some(value)`, `Option.None`, `Result.Ok(value)`, or `Result.Err(value)`"),
                );
                self.dummy_expr(t_err, sp)
            }
        }
    }

    fn check_reserved_dotted_call(
        &mut self,
        lhs: &str,
        rhs: &str,
        args: &[Expr],
        sp: Span,
        expected: Option<TyId>,
    ) -> ExprId {
        let t_err = self.prog.types.error;
        let ctor = match (lhs, rhs) {
            ("Option", "Some") => Some(PreludeCtor::Some),
            ("Option", "None") => Some(PreludeCtor::None),
            ("Result", "Ok") => Some(PreludeCtor::Ok),
            ("Result", "Err") => Some(PreludeCtor::Err),
            _ => None,
        };
        if let Some(c) = ctor {
            return self.check_prelude_ctor(c, args, sp, expected);
        }
        // `<Expr>.method(...)` where the receiver starts uppercase (e.g. `None.is_some()`):
        // the parser routes it here as a dotted callee because the LHS is uppercase.
        if lhs == "None" {
            let recv = Expr { kind: ExprKind::Ident("None".to_string()), span: sp };
            return self.check_method(&recv, rhs, args, sp, sp, expected);
        }
        for a in args {
            let aid = self.synth_expr(a);
            let aty = self.body.exprs[aid].ty;
            self.unifier.poison_infers(&self.prog.types, aty);
        }
        if lhs == "Option" || lhs == "Result" {
            let avail = if lhs == "Option" {
                "available variants: Some, None"
            } else {
                "available variants: Ok, Err"
            };
            self.err(
                "E111",
                format!("enum '{}' has no variant '{}'", lhs, rhs),
                sp,
                Some(avail),
            );
        } else {
            self.err(
                "E112",
                format!("'{}' has no variant or method '{}'", lhs, rhs),
                sp,
                None,
            );
        }
        self.dummy_expr(t_err, sp)
    }

    /// Lower a prelude constructor (`Some`, `None`, `Ok`, `Err`) with expected-type
    /// propagation (invariant `Option`/`Result`, including `Some(1)` -> `Option[float]`
    /// widening through `check_expr_with_code`).
    fn check_prelude_ctor(
        &mut self,
        ctor: PreludeCtor,
        args: &[Expr],
        sp: Span,
        expected: Option<TyId>,
    ) -> ExprId {
        let t_err = self.prog.types.error;
        let arity: usize = if ctor == PreludeCtor::None { 0 } else { 1 };
        if args.len() != arity {
            self.err(
                "E113",
                format!(
                    "'{}' expects {} argument(s), got {}",
                    match ctor {
                        PreludeCtor::Some => "Some",
                        PreludeCtor::None => "None",
                        PreludeCtor::Ok => "Ok",
                        PreludeCtor::Err => "Err",
                    },
                    arity,
                    args.len()
                ),
                sp,
                None,
            );
            for a in args {
                let aid = self.synth_expr(a);
                let aty = self.body.exprs[aid].ty;
                self.unifier.poison_infers(&self.prog.types, aty);
            }
            return self.dummy_expr(t_err, sp);
        }
        let exp_r = expected.map(|e| self.unifier.shallow_resolve(&self.prog.types, e));
        if exp_r == Some(t_err) {
            for a in args {
                let aid = self.synth_expr(a);
                let aty = self.body.exprs[aid].ty;
                self.unifier.poison_infers(&self.prog.types, aty);
            }
            return self.dummy_expr(t_err, sp);
        }

        match ctor {
            PreludeCtor::None => {
                let opt_ty = match exp_r {
                    Some(ex) => match self.prog.types.get(ex).clone() {
                        TyKind::Option(_) => ex,
                        TyKind::Infer(_) => {
                            let iv = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::None,
                            );
                            let ot = self.prog.types.intern_option(iv);
                            let _ = self.unifier.unify(&mut self.prog.types, ex, ot);
                            ot
                        }
                        _ => {
                            let iv = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::None,
                            );
                            self.prog.types.intern_option(iv)
                        }
                    },
                    None => {
                        let iv = self.unifier.fresh(
                            &mut self.prog.types,
                            sp,
                            InferOriginKind::None,
                        );
                        self.prog.types.intern_option(iv)
                    }
                };
                self.alloc_expr(
                    HirExprKind::EnumConstruct {
                        adt: HirAdt::Option,
                        variant_idx: 0,
                        fields: vec![],
                    },
                    opt_ty,
                    sp,
                )
            }
            PreludeCtor::Some => {
                let (inner, opt_ty) = match exp_r {
                    Some(ex) => match self.prog.types.get(ex).clone() {
                        TyKind::Option(et) => (et, ex),
                        TyKind::Infer(_) => {
                            let iv = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::General,
                            );
                            let ot = self.prog.types.intern_option(iv);
                            let _ = self.unifier.unify(&mut self.prog.types, ex, ot);
                            (iv, ot)
                        }
                        _ => {
                            let iv = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::General,
                            );
                            let ot = self.prog.types.intern_option(iv);
                            (iv, ot)
                        }
                    },
                    None => {
                        let iv = self.unifier.fresh(
                            &mut self.prog.types,
                            sp,
                            InferOriginKind::General,
                        );
                        let ot = self.prog.types.intern_option(iv);
                        (iv, ot)
                    }
                };
                let aid = self.check_expr_with_code(&args[0], inner, "E135");
                self.alloc_expr(
                    HirExprKind::EnumConstruct {
                        adt: HirAdt::Option,
                        variant_idx: 1,
                        fields: vec![(0, aid)],
                    },
                    opt_ty,
                    sp,
                )
            }
            PreludeCtor::Ok => {
                let (ok_t, err_t, res_ty) = match exp_r {
                    Some(ex) => match self.prog.types.get(ex).clone() {
                        TyKind::Result(ot, et) => (ot, et, ex),
                        TyKind::Infer(_) => {
                            let ot = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::General,
                            );
                            let et = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::Ok,
                            );
                            let rt = self.prog.types.intern_result(ot, et);
                            let _ = self.unifier.unify(&mut self.prog.types, ex, rt);
                            (ot, et, rt)
                        }
                        _ => {
                            let ot = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::General,
                            );
                            let et = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::Ok,
                            );
                            let rt = self.prog.types.intern_result(ot, et);
                            (ot, et, rt)
                        }
                    },
                    None => {
                        let ot = self.unifier.fresh(
                            &mut self.prog.types,
                            sp,
                            InferOriginKind::General,
                        );
                        let et = self.unifier.fresh(
                            &mut self.prog.types,
                            sp,
                            InferOriginKind::Ok,
                        );
                        let rt = self.prog.types.intern_result(ot, et);
                        (ot, et, rt)
                    }
                };
                let _ = err_t;
                let aid = self.check_expr_with_code(&args[0], ok_t, "E135");
                self.alloc_expr(
                    HirExprKind::EnumConstruct {
                        adt: HirAdt::Result,
                        variant_idx: 0,
                        fields: vec![(0, aid)],
                    },
                    res_ty,
                    sp,
                )
            }
            PreludeCtor::Err => {
                let (ok_t, err_t, res_ty) = match exp_r {
                    Some(ex) => match self.prog.types.get(ex).clone() {
                        TyKind::Result(ot, et) => (ot, et, ex),
                        TyKind::Infer(_) => {
                            let ot = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::Err,
                            );
                            let et = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::General,
                            );
                            let rt = self.prog.types.intern_result(ot, et);
                            let _ = self.unifier.unify(&mut self.prog.types, ex, rt);
                            (ot, et, rt)
                        }
                        _ => {
                            let ot = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::Err,
                            );
                            let et = self.unifier.fresh(
                                &mut self.prog.types,
                                sp,
                                InferOriginKind::General,
                            );
                            let rt = self.prog.types.intern_result(ot, et);
                            (ot, et, rt)
                        }
                    },
                    None => {
                        let ot = self.unifier.fresh(
                            &mut self.prog.types,
                            sp,
                            InferOriginKind::Err,
                        );
                        let et = self.unifier.fresh(
                            &mut self.prog.types,
                            sp,
                            InferOriginKind::General,
                        );
                        let rt = self.prog.types.intern_result(ot, et);
                        (ot, et, rt)
                    }
                };
                let _ = ok_t;
                let aid = self.check_expr_with_code(&args[0], err_t, "E135");
                self.alloc_expr(
                    HirExprKind::EnumConstruct {
                        adt: HirAdt::Result,
                        variant_idx: 1,
                        fields: vec![(0, aid)],
                    },
                    res_ty,
                    sp,
                )
            }
        }
    }

    fn check_fn_call(&mut self, fid: FnId, name: &str, args: &[Expr], sp: Span) -> ExprId {
        let sigs = self.prog.fns[fid].param_sigs.clone();
        let ret = self.prog.fns[fid].ret;
        if args.len() != sigs.len() {
            self.err(
                "E113",
                format!("'{}' expects {} arguments, got {}", name, sigs.len(), args.len()),
                sp,
                None,
            );
        }
        let mut arg_ids = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            if let Some(psig) = sigs.get(i) {
                arg_ids.push(self.check_expr_with_code(a, psig.ty, "E135"));
            } else {
                arg_ids.push(self.synth_expr(a));
            }
        }
        self.alloc_expr(HirExprKind::FnCall { callee: fid, args: arg_ids }, ret, sp)
    }

    fn check_enum_tuple_ctor(
        &mut self,
        enum_id: EnumId,
        vname: &str,
        args: &[Expr],
        sp: Span,
    ) -> ExprId {
        let ename = self.prog.enums[enum_id].name.clone();
        let ety = self.prog.types.intern_enum(enum_id);
        let Some((vidx, vfields)) = self.prog.enums[enum_id]
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == vname)
            .map(|(i, v)| (i as u32, v.fields.clone()))
        else {
            self.err("E111", format!("enum '{}' has no variant '{}'", ename, vname), sp, None);
            for a in args {
                let aid = self.synth_expr(a);
                let aty = self.body.exprs[aid].ty;
                self.unifier.poison_infers(&self.prog.types, aty);
            }
            return self.dummy_expr(ety, sp);
        };
        let tys = match vfields {
            HirVariantFields::Tuple(ts) => ts,
            HirVariantFields::Unit => Vec::new(),
            HirVariantFields::Named(_) => {
                self.err(
                    "E112",
                    format!("variant '{}.{}' uses named fields", ename, vname),
                    sp,
                    Some("construct it with `{ field: value }`"),
                );
                for a in args {
                    let aid = self.synth_expr(a);
                    let aty = self.body.exprs[aid].ty;
                    self.unifier.poison_infers(&self.prog.types, aty);
                }
                return self.dummy_expr(ety, sp);
            }
        };
        if args.len() != tys.len() {
            self.err(
                "E112",
                format!(
                    "variant '{}.{}' expects {} fields, got {}",
                    ename,
                    vname,
                    tys.len(),
                    args.len()
                ),
                sp,
                None,
            );
        }
        let mut fields = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            let aid = if let Some(&fty) = tys.get(i) {
                self.check_expr_with_code(a, fty, "E135")
            } else {
                self.synth_expr(a)
            };
            fields.push((i as u32, aid));
        }
        self.alloc_expr(
            HirExprKind::EnumConstruct { adt: HirAdt::Enum(enum_id), variant_idx: vidx, fields },
            ety,
            sp,
        )
    }

    #[inline(never)]
    fn check_builtin(&mut self, name: &str, args: &[Expr], sp: Span) -> Option<ExprId> {
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;
        let t_bool = self.prog.types.bool_;
        let t_str = self.prog.types.str_;
        let t_unit = self.prog.types.unit;
        let t_never = self.prog.types.never;
        let t_err = self.prog.types.error;

        let check_num_float = |c: &mut Self, a: &Expr| -> ExprId {
            c.check_expr_with_code(a, t_float, "E135")
        };

        match name {
            "print" | "println" => {
                let mut ids = Vec::with_capacity(args.len());
                for a in args {
                    let id = self.synth_expr(a);
                    let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                    if !matches!(t, x if x == t_str || x == t_int || x == t_float || x == t_bool || x == t_err || x == t_never) {
                        let s = self.fmt_ty(t);
                        self.unifier.poison_infers(&self.prog.types, t);
                        self.err(
                            "E150",
                            format!("cannot print a value of type {}", s),
                            a.span,
                            Some("convert it to str first"),
                        );
                    }
                    ids.push(id);
                }
                let op = if name == "print" { BuiltinOp::Print } else { BuiltinOp::Println };
                Some(self.alloc_expr(HirExprKind::BuiltinCall { op, args: ids }, t_unit, sp))
            }
            "eprint" => {
                let mut ids = Vec::with_capacity(args.len());
                for a in args {
                    let id = self.synth_expr(a);
                    let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                    if !matches!(t, x if x == t_str || x == t_int || x == t_float || x == t_bool || x == t_err || x == t_never) {
                        let s = self.fmt_ty(t);
                        self.unifier.poison_infers(&self.prog.types, t);
                        self.err(
                            "E150",
                            format!("cannot print a value of type {}", s),
                            a.span,
                            Some("convert it to str first"),
                        );
                    }
                    ids.push(id);
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Eprint, args: ids },
                    t_unit,
                    sp,
                ))
            }
            "str" | "to_str" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_str, sp));
                }
                let id = self.synth_expr(&args[0]);
                let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                if !(t == t_int || t == t_float || t == t_bool || t == t_str || t == t_err || t == t_never) {
                    let s = self.fmt_ty(t);
                    self.unifier.poison_infers(&self.prog.types, t);
                    self.err("E151", format!("cannot convert {} to str", s), args[0].span, None);
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Str, args: vec![id] },
                    t_str,
                    sp,
                ))
            }
            "int" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_int, sp));
                }
                let id = self.synth_expr(&args[0]);
                let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                if !(t == t_int || t == t_float || t == t_bool || t == t_str || t == t_err || t == t_never) {
                    let s = self.fmt_ty(t);
                    self.unifier.poison_infers(&self.prog.types, t);
                    self.err("E151", format!("cannot convert {} to int", s), args[0].span, None);
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Int, args: vec![id] },
                    t_int,
                    sp,
                ))
            }
            "float" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_float, sp));
                }
                let id = self.synth_expr(&args[0]);
                let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                if !(t == t_float || t == t_int || t == t_str || t == t_err || t == t_never) {
                    let s = self.fmt_ty(t);
                    self.unifier.poison_infers(&self.prog.types, t);
                    self.err("E151", format!("cannot convert {} to float", s), args[0].span, None);
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Float, args: vec![id] },
                    t_float,
                    sp,
                ))
            }
            "len" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_int, sp));
                }
                let id = self.synth_expr(&args[0]);
                let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                let ok = matches!(
                    self.prog.types.get(t),
                    TyKind::Str | TyKind::Array(_) | TyKind::Map(_, _) | TyKind::Error | TyKind::Never
                );
                if !ok {
                    let s = self.fmt_ty(t);
                    self.unifier.poison_infers(&self.prog.types, t);
                    self.err("E152", format!("len is not defined for {}", s), sp, None);
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Len, args: vec![id] },
                    t_int,
                    sp,
                ))
            }
            "abs" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_int, sp));
                }
                let id = self.synth_expr(&args[0]);
                let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                let out_ty = if t == t_int || t == t_float || t == t_err || t == t_never {
                    t
                } else {
                    let s = self.fmt_ty(t);
                    self.unifier.poison_infers(&self.prog.types, t);
                    self.err("E153", format!("abs is not defined for {}", s), sp, None);
                    t_err
                };
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Abs, args: vec![id] },
                    out_ty,
                    sp,
                ))
            }
            "min" | "max" => {
                let op = if name == "min" { BuiltinOp::Min } else { BuiltinOp::Max };
                if !self.check_arity(name, args, 2, sp) {
                    return Some(self.dummy_expr(t_err, sp));
                }
                let mut a = self.synth_expr(&args[0]);
                let mut b = self.synth_expr(&args[1]);
                let ta = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[a].ty);
                let tb = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[b].ty);
                let out_ty = if ta == t_err || tb == t_err {
                    self.unifier.poison_infers(&self.prog.types, ta);
                    self.unifier.poison_infers(&self.prog.types, tb);
                    t_err
                } else if ta == t_int && tb == t_int {
                    t_int
                } else if (ta == t_int || ta == t_float) && (tb == t_int || tb == t_float) {
                    if ta == t_int {
                        a = self.alloc_expr(HirExprKind::IntToFloat(a), t_float, args[0].span);
                    }
                    if tb == t_int {
                        b = self.alloc_expr(HirExprKind::IntToFloat(b), t_float, args[1].span);
                    }
                    t_float
                } else {
                    self.unifier.poison_infers(&self.prog.types, ta);
                    self.unifier.poison_infers(&self.prog.types, tb);
                    self.err("E153", "min/max require numeric arguments", sp, None);
                    t_err
                };
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op, args: vec![a, b] },
                    out_ty,
                    sp,
                ))
            }
            "sqrt" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan" | "log" | "exp" => {
                let op = match name {
                    "sqrt" => BuiltinOp::Sqrt,
                    "floor" => BuiltinOp::Floor,
                    "ceil" => BuiltinOp::Ceil,
                    "round" => BuiltinOp::Round,
                    "sin" => BuiltinOp::Sin,
                    "cos" => BuiltinOp::Cos,
                    "tan" => BuiltinOp::Tan,
                    "log" => BuiltinOp::Log,
                    _ => BuiltinOp::Exp,
                };
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_float, sp));
                }
                let a = check_num_float(self, &args[0]);
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op, args: vec![a] },
                    t_float,
                    sp,
                ))
            }
            "pow" => {
                if !self.check_arity(name, args, 2, sp) {
                    return Some(self.dummy_expr(t_float, sp));
                }
                let a = check_num_float(self, &args[0]);
                let b = check_num_float(self, &args[1]);
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Pow, args: vec![a, b] },
                    t_float,
                    sp,
                ))
            }
            "panic" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_never, sp));
                }
                let id = self.check_expr_with_code(&args[0], t_str, "E154");
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Panic, args: vec![id] },
                    t_never,
                    sp,
                ))
            }
            "assert" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_unit, sp));
                }
                let id = self.check_expr_with_code(&args[0], t_bool, "E120");
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Assert, args: vec![id] },
                    t_unit,
                    sp,
                ))
            }
            "read_line" => {
                if !self.check_arity(name, args, 0, sp) {
                    return Some(self.dummy_expr(t_str, sp));
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::ReadLine, args: vec![] },
                    t_str,
                    sp,
                ))
            }
            "read_file" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_str, sp));
                }
                let id = self.check_expr_with_code(&args[0], t_str, "E135");
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::ReadFile, args: vec![id] },
                    t_str,
                    sp,
                ))
            }
            "write_file" => {
                if !self.check_arity(name, args, 2, sp) {
                    return Some(self.dummy_expr(t_bool, sp));
                }
                let p = self.check_expr_with_code(&args[0], t_str, "E135");
                let d = self.check_expr_with_code(&args[1], t_str, "E135");
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::WriteFile, args: vec![p, d] },
                    t_bool,
                    sp,
                ))
            }
            "args" => {
                if !self.check_arity(name, args, 0, sp) {
                    let arr_s = self.prog.types.intern_array(t_str);
                    return Some(self.dummy_expr(arr_s, sp));
                }
                let arr_s = self.prog.types.intern_array(t_str);
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Args, args: vec![] },
                    arr_s,
                    sp,
                ))
            }
            "exit" => {
                if !self.check_arity(name, args, 1, sp) {
                    return Some(self.dummy_expr(t_never, sp));
                }
                let id = self.check_expr_with_code(&args[0], t_int, "E135");
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Exit, args: vec![id] },
                    t_never,
                    sp,
                ))
            }
            "clock_ms" => {
                if !self.check_arity(name, args, 0, sp) {
                    return Some(self.dummy_expr(t_int, sp));
                }
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::ClockMs, args: vec![] },
                    t_int,
                    sp,
                ))
            }
            "random" => {
                if !self.check_arity(name, args, 2, sp) {
                    return Some(self.dummy_expr(t_int, sp));
                }
                let a = self.check_expr_with_code(&args[0], t_int, "E135");
                let b = self.check_expr_with_code(&args[1], t_int, "E135");
                Some(self.alloc_expr(
                    HirExprKind::BuiltinCall { op: BuiltinOp::Random, args: vec![a, b] },
                    t_int,
                    sp,
                ))
            }
            _ => None,
        }
    }

    #[inline(never)]
    fn check_stdlib(
        &mut self,
        bm: BuiltinModule,
        name: &str,
        args: &[Expr],
        sp: Span,
    ) -> ExprId {
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;
        let t_bool = self.prog.types.bool_;
        let t_str = self.prog.types.str_;
        let t_json = self.prog.types.json;
        let t_unit = self.prog.types.unit;
        let t_never = self.prog.types.never;
        let t_err = self.prog.types.error;

        let check_num_float = |c: &mut Self, a: &Expr| -> ExprId {
            c.check_expr_with_code(a, t_float, "E135")
        };

        let unknown = |c: &mut Self, m: &str| {
            c.err("E110", format!("unknown function '{}.{}'", m, name), sp, None);
            for a in args {
                let aid = c.synth_expr(a);
                let aty = c.body.exprs[aid].ty;
                c.unifier.poison_infers(&c.prog.types, aty);
            }
            c.dummy_expr(t_err, sp)
        };

        match bm {
            BuiltinModule::Json => match name {
                "parse" => {
                    if !self.check_arity("json.parse", args, 1, sp) {
                        return self.dummy_expr(t_json, sp);
                    }
                    let id = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonParse, args: vec![id] }, t_json, sp)
                }
                "is_valid" => {
                    if !self.check_arity("json.is_valid", args, 1, sp) {
                        return self.dummy_expr(t_bool, sp);
                    }
                    let id = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonIsValid, args: vec![id] }, t_bool, sp)
                }
                "try_parse" => {
                    if !self.check_arity("json.try_parse", args, 1, sp) {
                        return self.dummy_expr(t_err, sp);
                    }
                    let id = self.check_expr_with_code(&args[0], t_str, "E135");
                    let rt = self.prog.types.intern_result(t_json, t_str);
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonTryParse, args: vec![id] }, rt, sp)
                }
                "stringify" => {
                    if args.len() != 1 && args.len() != 2 {
                        self.err(
                            "E113",
                            format!("'json.stringify' expects 1 or 2 arguments, got {}", args.len()),
                            sp,
                            None,
                        );
                        return self.dummy_expr(t_str, sp);
                    }
                    let j = self.check_expr_with_code(&args[0], t_json, "E135");
                    let mut ids = vec![j];
                    if let Some(p) = args.get(1) {
                        ids.push(self.check_expr_with_code(p, t_bool, "E135"));
                    }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonStringify, args: ids }, t_str, sp)
                }
                "null" => {
                    if !self.check_arity("json.null", args, 0, sp) { return self.dummy_expr(t_json, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonNull, args: vec![] }, t_json, sp)
                }
                "bool" | "boolean" => {
                    if !self.check_arity("json.bool", args, 1, sp) { return self.dummy_expr(t_json, sp); }
                    let id = self.check_expr_with_code(&args[0], t_bool, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonBool, args: vec![id] }, t_json, sp)
                }
                "int" => {
                    if !self.check_arity("json.int", args, 1, sp) { return self.dummy_expr(t_json, sp); }
                    let id = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonInt, args: vec![id] }, t_json, sp)
                }
                "float" | "number" => {
                    if !self.check_arity("json.float", args, 1, sp) { return self.dummy_expr(t_json, sp); }
                    let id = check_num_float(self, &args[0]);
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonFloat, args: vec![id] }, t_json, sp)
                }
                "str" => {
                    if !self.check_arity("json.str", args, 1, sp) { return self.dummy_expr(t_json, sp); }
                    let id = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonStr, args: vec![id] }, t_json, sp)
                }
                "array" => {
                    if !self.check_arity("json.array", args, 0, sp) { return self.dummy_expr(t_json, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonArray, args: vec![] }, t_json, sp)
                }
                "object" => {
                    if !self.check_arity("json.object", args, 0, sp) { return self.dummy_expr(t_json, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::JsonObject, args: vec![] }, t_json, sp)
                }
                _ => unknown(self, "json"),
            },
            BuiltinModule::Math => match name {
                "pi" => {
                    if !self.check_arity("math.pi", args, 0, sp) { return self.dummy_expr(t_float, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::MathPi, args: vec![] }, t_float, sp)
                }
                "e" => {
                    if !self.check_arity("math.e", args, 0, sp) { return self.dummy_expr(t_float, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::MathE, args: vec![] }, t_float, sp)
                }
                "abs" => {
                    if !self.check_arity("math.abs", args, 1, sp) { return self.dummy_expr(t_err, sp); }
                    let id = self.synth_expr(&args[0]);
                    let t = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[id].ty);
                    let out = if t == t_int || t == t_float || t == t_err || t == t_never {
                        t
                    } else {
                        let s = self.fmt_ty(t);
                        self.unifier.poison_infers(&self.prog.types, t);
                        self.err("E153", format!("abs is not defined for {}", s), sp, None);
                        t_err
                    };
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::MathAbs, args: vec![id] }, out, sp)
                }
                "min" | "max" => {
                    let op = if name == "min" { StdlibOp::MathMin } else { StdlibOp::MathMax };
                    if !self.check_arity(name, args, 2, sp) { return self.dummy_expr(t_err, sp); }
                    let mut a = self.synth_expr(&args[0]);
                    let mut b = self.synth_expr(&args[1]);
                    let ta = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[a].ty);
                    let tb = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[b].ty);
                    let out = if ta == t_err || tb == t_err {
                        self.unifier.poison_infers(&self.prog.types, ta);
                        self.unifier.poison_infers(&self.prog.types, tb);
                        t_err
                    } else if ta == t_int && tb == t_int {
                        t_int
                    } else if (ta == t_int || ta == t_float) && (tb == t_int || tb == t_float) {
                        if ta == t_int {
                            a = self.alloc_expr(HirExprKind::IntToFloat(a), t_float, args[0].span);
                        }
                        if tb == t_int {
                            b = self.alloc_expr(HirExprKind::IntToFloat(b), t_float, args[1].span);
                        }
                        t_float
                    } else {
                        self.unifier.poison_infers(&self.prog.types, ta);
                        self.unifier.poison_infers(&self.prog.types, tb);
                        self.err("E153", "min/max require numeric arguments", sp, None);
                        t_err
                    };
                    self.alloc_expr(HirExprKind::StdlibCall { op, args: vec![a, b] }, out, sp)
                }
                "sqrt" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan" | "log" | "log2"
                | "log10" | "exp" => {
                    let op = match name {
                        "sqrt" => StdlibOp::MathSqrt,
                        "floor" => StdlibOp::MathFloor,
                        "ceil" => StdlibOp::MathCeil,
                        "round" => StdlibOp::MathRound,
                        "sin" => StdlibOp::MathSin,
                        "cos" => StdlibOp::MathCos,
                        "tan" => StdlibOp::MathTan,
                        "log" => StdlibOp::MathLog,
                        "log2" => StdlibOp::MathLog2,
                        "log10" => StdlibOp::MathLog10,
                        _ => StdlibOp::MathExp,
                    };
                    if !self.check_arity(name, args, 1, sp) { return self.dummy_expr(t_float, sp); }
                    let a = check_num_float(self, &args[0]);
                    self.alloc_expr(HirExprKind::StdlibCall { op, args: vec![a] }, t_float, sp)
                }
                "pow" | "atan2" => {
                    let op = if name == "pow" { StdlibOp::MathPow } else { StdlibOp::MathAtan2 };
                    if !self.check_arity(name, args, 2, sp) { return self.dummy_expr(t_float, sp); }
                    let a = check_num_float(self, &args[0]);
                    let b = check_num_float(self, &args[1]);
                    self.alloc_expr(HirExprKind::StdlibCall { op, args: vec![a, b] }, t_float, sp)
                }
                _ => unknown(self, "math"),
            },
            BuiltinModule::Fs => match name {
                "read" | "read_file" => {
                    if !self.check_arity("fs.read", args, 1, sp) { return self.dummy_expr(t_str, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::FsRead, args: vec![p] }, t_str, sp)
                }
                "try_read" => {
                    if !self.check_arity("fs.try_read", args, 1, sp) { return self.dummy_expr(t_err, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    let rt = self.prog.types.intern_result(t_str, t_str);
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::FsTryRead, args: vec![p] }, rt, sp)
                }
                "write" | "write_file" => {
                    if !self.check_arity("fs.write", args, 2, sp) { return self.dummy_expr(t_bool, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    let d = self.check_expr_with_code(&args[1], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::FsWrite, args: vec![p, d] }, t_bool, sp)
                }
                "write_atomic" => {
                    if !self.check_arity("fs.write_atomic", args, 2, sp) { return self.dummy_expr(t_bool, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    let d = self.check_expr_with_code(&args[1], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::FsWriteAtomic, args: vec![p, d] }, t_bool, sp)
                }
                "append" => {
                    if !self.check_arity("fs.append", args, 2, sp) { return self.dummy_expr(t_bool, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    let d = self.check_expr_with_code(&args[1], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::FsAppend, args: vec![p, d] }, t_bool, sp)
                }
                "exists" | "is_dir" | "is_symlink" | "remove" | "mkdir" => {
                    let op = match name {
                        "exists" => StdlibOp::FsExists,
                        "is_dir" => StdlibOp::FsIsDir,
                        "is_symlink" => StdlibOp::FsIsSymlink,
                        "remove" => StdlibOp::FsRemove,
                        _ => StdlibOp::FsMkdir,
                    };
                    if !self.check_arity(name, args, 1, sp) { return self.dummy_expr(t_bool, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op, args: vec![p] }, t_bool, sp)
                }
                "list_dir" | "list" => {
                    let arr_s = self.prog.types.intern_array(t_str);
                    if !self.check_arity("fs.list_dir", args, 1, sp) { return self.dummy_expr(arr_s, sp); }
                    let p = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::FsListDir, args: vec![p] }, arr_s, sp)
                }
                _ => unknown(self, "fs"),
            },
            BuiltinModule::Os | BuiltinModule::Cli => match name {
                "args" => {
                    let arr_s = self.prog.types.intern_array(t_str);
                    if !self.check_arity("os.args", args, 0, sp) { return self.dummy_expr(arr_s, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::OsArgs, args: vec![] }, arr_s, sp)
                }
                "env" | "getenv" => {
                    if !self.check_arity("os.env", args, 1, sp) { return self.dummy_expr(t_str, sp); }
                    let k = self.check_expr_with_code(&args[0], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::OsEnv, args: vec![k] }, t_str, sp)
                }
                "cwd" => {
                    if !self.check_arity("os.cwd", args, 0, sp) { return self.dummy_expr(t_str, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::OsCwd, args: vec![] }, t_str, sp)
                }
                "platform" => {
                    if !self.check_arity("os.platform", args, 0, sp) { return self.dummy_expr(t_str, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::OsPlatform, args: vec![] }, t_str, sp)
                }
                "exit" => {
                    if !self.check_arity("os.exit", args, 1, sp) { return self.dummy_expr(t_never, sp); }
                    let c = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::OsExit, args: vec![c] }, t_never, sp)
                }
                "sleep_ms" => {
                    if !self.check_arity("os.sleep_ms", args, 1, sp) { return self.dummy_expr(t_unit, sp); }
                    let c = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::OsSleepMs, args: vec![c] }, t_unit, sp)
                }
                _ => unknown(self, bm.as_str()),
            },
            BuiltinModule::Time => match name {
                "clock_ms" => {
                    if !self.check_arity("time.clock_ms", args, 0, sp) { return self.dummy_expr(t_int, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::TimeClockMs, args: vec![] }, t_int, sp)
                }
                "unix" | "now" => {
                    if !self.check_arity("time.unix", args, 0, sp) { return self.dummy_expr(t_int, sp); }
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::TimeUnix, args: vec![] }, t_int, sp)
                }
                "sleep_ms" => {
                    if !self.check_arity("time.sleep_ms", args, 1, sp) { return self.dummy_expr(t_unit, sp); }
                    let c = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::TimeSleepMs, args: vec![c] }, t_unit, sp)
                }
                _ => unknown(self, "time"),
            },
            BuiltinModule::Thread => match name {
                "join" => {
                    if !self.check_arity("thread.join", args, 1, sp) { return self.dummy_expr(t_unit, sp); }
                    let c = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::ThreadJoin, args: vec![c] }, t_unit, sp)
                }
                "spawn" => {
                    self.err("E267", "thread.spawn expects a closure literal: thread.spawn(|| { ... })".to_string(), sp, Some("spawn takes no parameters and returns unit"));
                    self.dummy_expr(t_int, sp)
                }
                _ => unknown(self, "thread"),
            },
            BuiltinModule::Net => match name {
                "tcp_connect" => {
                    if !self.check_arity("net.tcp_connect", args, 2, sp) { return self.dummy_expr(t_int, sp); }
                    let h = self.check_expr_with_code(&args[0], t_str, "E135");
                    let port = self.check_expr_with_code(&args[1], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetTcpConnect, args: vec![h, port] }, t_int, sp)
                }
                "tcp_connect_timeout" => {
                    if !self.check_arity("net.tcp_connect_timeout", args, 3, sp) { return self.dummy_expr(t_int, sp); }
                    let h = self.check_expr_with_code(&args[0], t_str, "E135");
                    let port = self.check_expr_with_code(&args[1], t_int, "E135");
                    let ms = self.check_expr_with_code(&args[2], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetTcpConnectTimeout, args: vec![h, port, ms] }, t_int, sp)
                }
                "tcp_listen" | "tcp_listen_shared" => {
                    let name2 = format!("net.{}", name);
                    if !self.check_arity(&name2, args, 1, sp) { return self.dummy_expr(t_int, sp); }
                    let port = self.check_expr_with_code(&args[0], t_int, "E135");
                    let op = if name == "tcp_listen" { StdlibOp::NetTcpListen } else { StdlibOp::NetTcpListenShared };
                    self.alloc_expr(HirExprKind::StdlibCall { op, args: vec![port] }, t_int, sp)
                }
                "accept" => {
                    if !self.check_arity("net.accept", args, 1, sp) { return self.dummy_expr(t_int, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetAccept, args: vec![fd] }, t_int, sp)
                }
                "send" => {
                    if !self.check_arity("net.send", args, 2, sp) { return self.dummy_expr(t_int, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let s = self.check_expr_with_code(&args[1], t_str, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetSend, args: vec![fd, s] }, t_int, sp)
                }
                "recv" => {
                    if !self.check_arity("net.recv", args, 2, sp) { return self.dummy_expr(t_str, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let n = self.check_expr_with_code(&args[1], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetRecv, args: vec![fd, n] }, t_str, sp)
                }
                "try_recv" => {
                    if !self.check_arity("net.try_recv", args, 2, sp) { return self.dummy_expr(t_err, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let n = self.check_expr_with_code(&args[1], t_int, "E135");
                    let rt = self.prog.types.intern_result(t_str, t_str);
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetTryRecv, args: vec![fd, n] }, rt, sp)
                }
                "set_nonblocking" => {
                    if !self.check_arity("net.set_nonblocking", args, 2, sp) { return self.dummy_expr(t_bool, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let on = self.check_expr_with_code(&args[1], t_bool, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetSetNonblocking, args: vec![fd, on] }, t_bool, sp)
                }
                "try_send" => {
                    if !self.check_arity("net.try_send", args, 2, sp) { return self.dummy_expr(t_err, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let data = self.check_expr_with_code(&args[1], t_str, "E135");
                    let rt = self.prog.types.intern_result(t_int, t_str);
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetTrySend, args: vec![fd, data] }, rt, sp)
                }
                "poll_read" | "poll_write" => {
                    let arr_i = self.prog.types.intern_array(t_int);
                    let name2 = format!("net.{}", name);
                    if !self.check_arity(&name2, args, 2, sp) { return self.dummy_expr(arr_i, sp); }
                    let fds = self.check_expr_with_code(&args[0], arr_i, "E135");
                    let ms = self.check_expr_with_code(&args[1], t_int, "E135");
                    let op = if name == "poll_read" { StdlibOp::NetPollRead } else { StdlibOp::NetPollWrite };
                    self.alloc_expr(HirExprKind::StdlibCall { op, args: vec![fds, ms] }, arr_i, sp)
                }
                "set_timeout" => {
                    if !self.check_arity("net.set_timeout", args, 2, sp) { return self.dummy_expr(t_bool, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let ms = self.check_expr_with_code(&args[1], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetSetTimeout, args: vec![fd, ms] }, t_bool, sp)
                }
                "shutdown" => {
                    if !self.check_arity("net.shutdown", args, 2, sp) { return self.dummy_expr(t_bool, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    let how = self.check_expr_with_code(&args[1], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetShutdown, args: vec![fd, how] }, t_bool, sp)
                }
                "close" => {
                    if !self.check_arity("net.close", args, 1, sp) { return self.dummy_expr(t_unit, sp); }
                    let fd = self.check_expr_with_code(&args[0], t_int, "E135");
                    self.alloc_expr(HirExprKind::StdlibCall { op: StdlibOp::NetClose, args: vec![fd] }, t_unit, sp)
                }
                _ => unknown(self, "net"),
            },
        }
    }

    #[inline(never)]
    fn check_method(
        &mut self,
        recv: &Expr,
        name: &str,
        args: &[Expr],
        call_sp: Span,
        name_sp: Span,
        expected: Option<TyId>,
    ) -> ExprId {
        // Module-qualified call or lowercase enum tuple ctor parsed as MethodCall.
        if let ExprKind::Ident(m) = &recv.kind {
            if self.lookup_local(m).is_none() {
                if m == "Map" && name == "new" {
                    return self.check_map_new(args, call_sp, expected);
                }
                let is_alias = self.prog.modules[self.cur_mod].import_aliases.contains_key(m);
                let is_builtin = BuiltinModule::from_name(m).is_some();
                if is_alias || is_builtin {
                    return self.check_call(name, Some(m), args, call_sp, expected);
                }
                if let Some(eid) = self.resolve_enum_in_mod(m, call_sp) {
                    return self.check_enum_tuple_ctor(eid, name, args, call_sp);
                }
            }
        }

        let rid = self.synth_expr(recv);
        let rt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[rid].ty);
        let t_int = self.prog.types.int;
        let t_float = self.prog.types.float;
        let t_bool = self.prog.types.bool_;
        let t_str = self.prog.types.str_;
        let t_json = self.prog.types.json;
        let t_unit = self.prog.types.unit;
        let t_err = self.prog.types.error;

        if rt == t_err {
            for a in args {
                let aid = self.synth_expr(a);
                let aty = self.body.exprs[aid].ty;
                self.unifier.poison_infers(&self.prog.types, aty);
            }
            return self.dummy_expr(t_err, call_sp);
        }
        if rt == self.prog.types.never {
            // Synthesize arguments so invalid expressions still report their
            // own diagnostics, but do not poison inferred variables: these
            // argument nodes are discarded (the receiver already diverges),
            // and poisoning would leave unreachable nodes with `Error` types
            // that monomorphization reports as an internal E999 instead of
            // the normal inference diagnostics (E129/E180/E181).
            for a in args {
                let _ = self.synth_expr(a);
            }
            // A method call on a diverging receiver never produces a value; the
            // receiver itself already diverges at runtime. Keep the receiver as
            // a statement so its effect is preserved, and give the block a
            // never-typed tail so HIR verification and codegen see a valid `!`.
            let msg = self.alloc_expr(HirExprKind::Str("unreachable".to_string()), t_str, call_sp);
            let tail = self.alloc_expr(
                HirExprKind::BuiltinCall { op: BuiltinOp::Panic, args: vec![msg] },
                self.prog.types.never,
                call_sp,
            );
            let recv_sp = self.body.exprs[rid].span;
            let stmt = self.alloc_stmt(HirStmtKind::Expr(rid), recv_sp);
            return self.alloc_expr(
                HirExprKind::Block { stmts: vec![stmt], tail: Some(tail) },
                self.prog.types.never,
                call_sp,
            );
        }

        let emit = |c: &mut Self, op: MethodOp, arg_ids: Vec<ExprId>, ret: TyId| -> ExprId {
            c.alloc_expr(
                HirExprKind::MethodCall { recv: rid, op, args: arg_ids, name_span: name_sp },
                ret,
                call_sp,
            )
        };

        match self.prog.types.get(rt).clone() {
            TyKind::Str => match name {
                "len" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrLen, vec![], t_int) }
                "is_empty" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrIsEmpty, vec![], t_bool) }
                "trim" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrTrim, vec![], t_str) }
                "trim_start" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrTrimStart, vec![], t_str) }
                "trim_end" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrTrimEnd, vec![], t_str) }
                "upper" | "to_upper" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrUpper, vec![], t_str) }
                "lower" | "to_lower" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrLower, vec![], t_str) }
                "find" | "index_of" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_int, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::StrFind, vec![a], t_int)
                }
                "contains" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_bool, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::StrContains, vec![a], t_bool)
                }
                "starts_with" | "ends_with" => {
                    let op = if name == "starts_with" { MethodOp::StrStartsWith } else { MethodOp::StrEndsWith };
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_bool, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, op, vec![a], t_bool)
                }
                "replace" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(t_str, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    let b = self.check_expr_with_code(&args[1], t_str, "E135");
                    emit(self, MethodOp::StrReplace, vec![a, b], t_str)
                }
                "repeat" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_str, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::StrRepeat, vec![a], t_str)
                }
                "slice" | "substr" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(t_str, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    let b = self.check_expr_with_code(&args[1], t_int, "E135");
                    emit(self, MethodOp::StrSlice, vec![a, b], t_str)
                }
                "char_at" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_str, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::StrCharAt, vec![a], t_str)
                }
                "split" => {
                    let arr_s = self.prog.types.intern_array(t_str);
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(arr_s, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::StrSplit, vec![a], arr_s)
                }
                "chars" => {
                    let arr_s = self.prog.types.intern_array(t_str);
                    self.check_arity(name, args, 0, name_sp);
                    emit(self, MethodOp::StrChars, vec![], arr_s)
                }
                "char_len" | "chars_count" => {
                    self.check_arity(name, args, 0, name_sp);
                    emit(self, MethodOp::StrCharLen, vec![], t_int)
                }
                "lines" => {
                    let arr_s = self.prog.types.intern_array(t_str);
                    self.check_arity(name, args, 0, name_sp);
                    emit(self, MethodOp::StrLines, vec![], arr_s)
                }
                "to_int" | "parse_int" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrToInt, vec![], t_int) }
                "to_float" | "parse_float" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrToFloat, vec![], t_float) }
                "to_str" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::StrToStr, vec![], t_str) }
                _ => {
                    self.err("E160", format!("str has no method '{}'", name), name_sp, Some("available: len, is_empty, trim, upper, lower, find, contains, starts_with, ends_with, replace, repeat, slice, char_at, char_len, split, lines, chars, to_int, to_float, to_str"));
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Array(el) => match name {
                "len" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrLen, vec![], t_int) }
                "is_empty" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrIsEmpty, vec![], t_bool) }
                "push" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let a = self.check_expr_with_code(&args[0], el, "E135");
                    emit(self, MethodOp::ArrPush, vec![a], t_unit)
                }
                "pop" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrPop, vec![], el) }
                "get" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(el, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::ArrGet, vec![a], el)
                }
                "first" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrFirst, vec![], el) }
                "last" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrLast, vec![], el) }
                "clear" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrClear, vec![], t_unit) }
                "reserve" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::ArrReserve, vec![a], t_unit)
                }
                "copy" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrCopy, vec![], rt) }
                "slice" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(rt, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    let b = self.check_expr_with_code(&args[1], t_int, "E135");
                    emit(self, MethodOp::ArrSlice, vec![a, b], rt)
                }
                "join" => {
                    let el_r = self.unifier.shallow_resolve(&self.prog.types, el);
                    if el_r != t_err && self.unifier.unify(&self.prog.types, el_r, t_str).is_err() {
                        self.unifier.poison_infers(&self.prog.types, el_r);
                        self.err("E161", "join is only available on [str]", name_sp, None);
                    }
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_str, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::ArrJoin, vec![a], t_str)
                }
                "sort" => {
                    self.check_arity(name, args, 0, name_sp);
                    self.pending_sort_checks.push((el, name_sp));
                    emit(self, MethodOp::ArrSort, vec![], t_unit)
                }
                "reverse" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::ArrReverse, vec![], t_unit) }
                "index_of" | "contains" => {
                    let op = if name == "contains" { MethodOp::ArrContains } else { MethodOp::ArrIndexOf };
                    let ret = if name == "contains" { t_bool } else { t_int };
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(ret, call_sp); }
                    let a = self.check_expr_with_code(&args[0], el, "E135");
                    self.pending_eq_checks.push((el, name_sp, "E163"));
                    emit(self, op, vec![a], ret)
                }
                "remove" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(el, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::ArrRemove, vec![a], el)
                }
                "insert" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let idx = self.check_expr_with_code(&args[0], t_int, "E135");
                    let val = self.check_expr_with_code(&args[1], el, "E135");
                    emit(self, MethodOp::ArrInsert, vec![idx, val], t_unit)
                }
                _ => {
                    let es = self.fmt_ty(el);
                    self.unifier.poison_infers(&self.prog.types, el);
                    self.err("E164", format!("[{}] has no method '{}'", es, name), name_sp, Some("available: len, is_empty, push, pop, get, first, last, clear, copy, slice, join, sort, reverse, contains, index_of, remove, insert, reserve"));
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Map(kt, vt) => match name {
                "len" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::MapLen, vec![], t_int) }
                "is_empty" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::MapIsEmpty, vec![], t_bool) }
                "has" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_bool, call_sp); }
                    let k = self.check_expr_with_code(&args[0], kt, "E135");
                    emit(self, MethodOp::MapHas, vec![k], t_bool)
                }
                "get" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(vt, call_sp); }
                    let k = self.check_expr_with_code(&args[0], kt, "E135");
                    emit(self, MethodOp::MapGet, vec![k], vt)
                }
                "get_or" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(vt, call_sp); }
                    let k = self.check_expr_with_code(&args[0], kt, "E135");
                    let d = self.check_expr_with_code(&args[1], vt, "E135");
                    emit(self, MethodOp::MapGetOr, vec![k, d], vt)
                }
                "set" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let k = self.check_expr_with_code(&args[0], kt, "E135");
                    let v = self.check_expr_with_code(&args[1], vt, "E135");
                    emit(self, MethodOp::MapSet, vec![k, v], t_unit)
                }
                "remove" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_bool, call_sp); }
                    let k = self.check_expr_with_code(&args[0], kt, "E135");
                    emit(self, MethodOp::MapRemove, vec![k], t_bool)
                }
                "clear" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::MapClear, vec![], t_unit) }
                "reserve" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let n = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::MapReserve, vec![n], t_unit)
                }
                "keys" => {
                    let arr_k = self.prog.types.intern_array(kt);
                    self.check_arity(name, args, 0, name_sp);
                    emit(self, MethodOp::MapKeys, vec![], arr_k)
                }
                "values" => {
                    let arr_v = self.prog.types.intern_array(vt);
                    self.check_arity(name, args, 0, name_sp);
                    emit(self, MethodOp::MapValues, vec![], arr_v)
                }
                _ => {
                    self.unifier.poison_infers(&self.prog.types, kt);
                    self.unifier.poison_infers(&self.prog.types, vt);
                    self.err("E165", format!("Map has no method '{}'", name), name_sp, Some("available: len, is_empty, has, get, get_or, set, remove, keys, values, clear, reserve"));
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Option(el) => match name {
                "is_some" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_bool, call_sp);
                    }
                    emit(self, MethodOp::OptIsSome, vec![], t_bool)
                }
                "is_none" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_bool, call_sp);
                    }
                    emit(self, MethodOp::OptIsNone, vec![], t_bool)
                }
                "unwrap" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(el, call_sp);
                    }
                    emit(self, MethodOp::OptUnwrap, vec![], el)
                }
                "expect" => {
                    if !self.check_arity(name, args, 1, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(el, call_sp);
                    }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::OptExpect, vec![a], el)
                }
                "unwrap_or" => {
                    if !self.check_arity(name, args, 1, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(el, call_sp);
                    }
                    let a = self.check_expr_with_code(&args[0], el, "E135");
                    emit(self, MethodOp::OptUnwrapOr, vec![a], el)
                }
                "ok_or" => {
                    if !self.check_arity(name, args, 1, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_err, call_sp);
                    }
                    let exp_result = expected.map(|e| self.unifier.shallow_resolve(&self.prog.types, e));
                    let (err_ty, ret_ty) = match exp_result {
                        Some(ex) if ex != t_err => match self.prog.types.get(ex).clone() {
                            TyKind::Result(ok_t, err_t) => {
                                match self.unifier.unify(&self.prog.types, el, ok_t) {
                                    Ok(_) => (err_t, self.prog.types.intern_result(el, err_t)),
                                    Err(UnifyError::Mismatch { .. }) => {
                                        let es = self.fmt_ty(el);
                                        let os = self.fmt_ty(ok_t);
                                        self.unifier.poison_infers(&self.prog.types, el);
                                        self.unifier.poison_infers(&self.prog.types, ok_t);
                                        self.err(
                                            "E135",
                                            format!("expected {}, found {}", os, es),
                                            name_sp,
                                            Some("use `as` for an explicit conversion"),
                                        );
                                        (t_err, t_err)
                                    }
                                    Err(UnifyError::InfiniteType { var, ty }) => {
                                        let ts = self.fmt_ty(ty);
                                        self.unifier.poison_infers(&self.prog.types, el);
                                        self.unifier.poison_infers(&self.prog.types, ok_t);
                                        self.err(
                                            "E135",
                                            format!("recursive type: ?{} cannot contain {}", var.0, ts),
                                            name_sp,
                                            None,
                                        );
                                        (t_err, t_err)
                                    }
                                }
                            }
                            _ => {
                                let fresh_e = self.unifier.fresh(&mut self.prog.types, name_sp, InferOriginKind::General);
                                (fresh_e, self.prog.types.intern_result(el, fresh_e))
                            }
                        },
                        _ => {
                            let fresh_e = self.unifier.fresh(&mut self.prog.types, name_sp, InferOriginKind::General);
                            (fresh_e, self.prog.types.intern_result(el, fresh_e))
                        }
                    };
                    let a = self.check_expr_with_code(&args[0], err_ty, "E135");
                    if ret_ty == t_err {
                        return self.dummy_expr(t_err, call_sp);
                    }
                    emit(self, MethodOp::OptOkOr, vec![a], ret_ty)
                }
                _ => {
                    self.err(
                        "E171",
                        format!("Option has no method '{}'", name),
                        name_sp,
                        Some("available: is_some, is_none, unwrap, expect, unwrap_or, ok_or"),
                    );
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Result(ok_ty, err_ty) => match name {
                "is_ok" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_bool, call_sp);
                    }
                    emit(self, MethodOp::ResIsOk, vec![], t_bool)
                }
                "is_err" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_bool, call_sp);
                    }
                    emit(self, MethodOp::ResIsErr, vec![], t_bool)
                }
                "unwrap" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(ok_ty, call_sp);
                    }
                    emit(self, MethodOp::ResUnwrap, vec![], ok_ty)
                }
                "expect" => {
                    if !self.check_arity(name, args, 1, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(ok_ty, call_sp);
                    }
                    let a = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::ResExpect, vec![a], ok_ty)
                }
                "unwrap_err" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(err_ty, call_sp);
                    }
                    emit(self, MethodOp::ResUnwrapErr, vec![], err_ty)
                }
                "unwrap_or" => {
                    if !self.check_arity(name, args, 1, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(ok_ty, call_sp);
                    }
                    let a = self.check_expr_with_code(&args[0], ok_ty, "E135");
                    emit(self, MethodOp::ResUnwrapOr, vec![a], ok_ty)
                }
                "ok" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_err, call_sp);
                    }
                    let ot = self.prog.types.intern_option(ok_ty);
                    emit(self, MethodOp::ResOk, vec![], ot)
                }
                "err" => {
                    if !self.check_arity(name, args, 0, name_sp) {
                        for a in args { let aid = self.synth_expr(a); let aty = self.body.exprs[aid].ty; self.unifier.poison_infers(&self.prog.types, aty); }
                        return self.dummy_expr(t_err, call_sp);
                    }
                    let et = self.prog.types.intern_option(err_ty);
                    emit(self, MethodOp::ResErr, vec![], et)
                }
                _ => {
                    self.err(
                        "E172",
                        format!("Result has no method '{}'", name),
                        name_sp,
                        Some("available: is_ok, is_err, unwrap, expect, unwrap_err, unwrap_or, ok, err"),
                    );
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Json => match name {
                "kind" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonKind, vec![], t_str) }
                "is_null" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonIsNull, vec![], t_bool) }
                "len" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonLen, vec![], t_int) }
                "as_int" | "int" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonAsInt, vec![], t_int) }
                "as_float" | "float" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonAsFloat, vec![], t_float) }
                "as_bool" | "bool" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonAsBool, vec![], t_bool) }
                "as_str" | "str" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonAsStr, vec![], t_str) }
                "get" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_json, call_sp); }
                    let k = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::JsonGet, vec![k], t_json)
                }
                "get_or" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(t_json, call_sp); }
                    let k = self.check_expr_with_code(&args[0], t_str, "E135");
                    let d = self.check_expr_with_code(&args[1], t_json, "E135");
                    emit(self, MethodOp::JsonGetOr, vec![k, d], t_json)
                }
                "has" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_bool, call_sp); }
                    let k = self.check_expr_with_code(&args[0], t_str, "E135");
                    emit(self, MethodOp::JsonHas, vec![k], t_bool)
                }
                "at" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_json, call_sp); }
                    let i = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::JsonAt, vec![i], t_json)
                }
                "set" => {
                    if !self.check_arity(name, args, 2, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let k = self.check_expr_with_code(&args[0], t_str, "E135");
                    let v = self.check_expr_with_code(&args[1], t_json, "E135");
                    emit(self, MethodOp::JsonSet, vec![k, v], t_unit)
                }
                "push" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_unit, call_sp); }
                    let v = self.check_expr_with_code(&args[0], t_json, "E135");
                    emit(self, MethodOp::JsonPush, vec![v], t_unit)
                }
                "stringify" | "to_str" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonStringify, vec![], t_str) }
                "pretty" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::JsonPretty, vec![], t_str) }
                _ => {
                    self.err("E170", format!("Json has no method '{}'", name), name_sp, Some("available: kind, is_null, len, as_int, as_float, as_bool, as_str, get, get_or, has, at, set, push, stringify, pretty"));
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Int => match name {
                "abs" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::IntAbs, vec![], t_int) }
                "to_str" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::IntToStr, vec![], t_str) }
                "to_float" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::IntToFloat, vec![], t_float) }
                "min" | "max" | "wrapping_add" | "wrapping_sub" | "wrapping_mul"
                | "saturating_add" | "saturating_sub" | "saturating_mul" => {
                    let op = match name {
                        "min" => MethodOp::IntMin,
                        "max" => MethodOp::IntMax,
                        "wrapping_add" => MethodOp::IntWrappingAdd,
                        "wrapping_sub" => MethodOp::IntWrappingSub,
                        "wrapping_mul" => MethodOp::IntWrappingMul,
                        "saturating_add" => MethodOp::IntSaturatingAdd,
                        "saturating_sub" => MethodOp::IntSaturatingSub,
                        _ => MethodOp::IntSaturatingMul,
                    };
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_int, call_sp); }
                    let a = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, op, vec![a], t_int)
                }
                _ => {
                    self.err("E166", format!("int has no method '{}'", name), name_sp, Some("available: abs, to_str, to_float, min, max, wrapping_add, wrapping_sub, wrapping_mul, saturating_add, saturating_sub, saturating_mul"));
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Float => match name {
                "abs" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::FloatAbs, vec![], t_float) }
                "to_int" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::FloatToInt, vec![], t_int) }
                "to_str" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::FloatToStr, vec![], t_str) }
                "round" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::FloatRound, vec![], t_float) }
                "floor" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::FloatFloor, vec![], t_float) }
                "ceil" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::FloatCeil, vec![], t_float) }
                "fmt" => {
                    if !self.check_arity(name, args, 1, name_sp) { return self.dummy_expr(t_str, call_sp); }
                    let d = self.check_expr_with_code(&args[0], t_int, "E135");
                    emit(self, MethodOp::FloatFmt, vec![d], t_str)
                }
                _ => {
                    self.err("E167", format!("float has no method '{}'", name), name_sp, Some("available: abs, to_int, to_str, round, floor, ceil, fmt"));
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            TyKind::Bool => match name {
                "to_str" => { self.check_arity(name, args, 0, name_sp); emit(self, MethodOp::BoolToStr, vec![], t_str) }
                _ => {
                    self.err("E168", format!("bool has no method '{}'", name), name_sp, None);
                    for a in args {
                        let aid = self.synth_expr(a);
                        let aty = self.body.exprs[aid].ty;
                        self.unifier.poison_infers(&self.prog.types, aty);
                    }
                    self.dummy_expr(t_err, call_sp)
                }
            },
            _ => {
                let s = self.fmt_ty(rt);
                self.unifier.poison_infers(&self.prog.types, rt);
                self.err("E169", format!("type '{}' has no methods", s), name_sp, None);
                for a in args {
                    let aid = self.synth_expr(a);
                    let aty = self.body.exprs[aid].ty;
                    self.unifier.poison_infers(&self.prog.types, aty);
                }
                self.dummy_expr(t_err, call_sp)
            }
        }
    }

    /* ---------- Field, Index, Struct/Enum Lit, Array Lit ---------- */

    fn check_field(&mut self, base: &Expr, name: &str, sp: Span, expected: Option<TyId>) -> ExprId {
        let t_err = self.prog.types.error;
        let t_int = self.prog.types.int;

        if let ExprKind::Ident(en) = &base.kind {
            if self.lookup_local(en).is_none() {
                if is_reserved_prelude_name(en) {
                    match (en.as_str(), name) {
                        ("Option", "None") => {
                            return self.check_prelude_ctor(PreludeCtor::None, &[], sp, expected);
                        }
                        ("Option", "Some") => {
                            self.err(
                                "E112",
                                "variant 'Option.Some' requires fields",
                                sp,
                                Some("use `Option.Some(value)`"),
                            );
                            return self.dummy_expr(t_err, sp);
                        }
                        ("Option", _) => {
                            self.err(
                                "E111",
                                format!("enum 'Option' has no variant '{}'", name),
                                sp,
                                Some("available variants: Some, None"),
                            );
                            return self.dummy_expr(t_err, sp);
                        }
                        ("Result", "Ok" | "Err") => {
                            self.err(
                                "E112",
                                format!("variant 'Result.{}' requires fields", name),
                                sp,
                                Some("use `Result.Ok(value)` or `Result.Err(value)`"),
                            );
                            return self.dummy_expr(t_err, sp);
                        }
                        ("Result", _) => {
                            self.err(
                                "E111",
                                format!("enum 'Result' has no variant '{}'", name),
                                sp,
                                Some("available variants: Ok, Err"),
                            );
                            return self.dummy_expr(t_err, sp);
                        }
                        (_, _) => {
                            self.err(
                                "E112",
                                format!("type '{}' cannot be used as a value", en),
                                sp,
                                Some("use `Option.Some(value)`, `Option.None`, `Result.Ok(value)`, or `Result.Err(value)`"),
                            );
                            return self.dummy_expr(t_err, sp);
                        }
                    }
                }
                if let Some(eid) = self.resolve_enum_in_mod(en, sp) {
                    let ety = self.prog.types.intern_enum(eid);
                    if let Some((vidx, vfields)) = self.prog.enums[eid]
                        .variants
                        .iter()
                        .enumerate()
                        .find(|(_, v)| v.name == name)
                        .map(|(i, v)| (i as u32, v.fields.clone()))
                    {
                        if !matches!(vfields, HirVariantFields::Unit) {
                            self.err(
                                "E112",
                                format!("variant '{}.{}' requires fields", en, name),
                                sp,
                                None,
                            );
                        }
                        return self.alloc_expr(
                            HirExprKind::EnumConstruct {
                                adt: HirAdt::Enum(eid),
                                variant_idx: vidx,
                                fields: vec![],
                            },
                            ety,
                            sp,
                        );
                    }
                    self.err("E111", format!("enum '{}' has no variant '{}'", en, name), sp, None);
                    return self.dummy_expr(ety, sp);
                }
            }
        }

        let bid = self.synth_expr(base);
        let bt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[bid].ty);
        if bt == t_err {
            return self.dummy_expr(t_err, sp);
        }
        match self.prog.types.get(bt).clone() {
            TyKind::Struct(sid) => {
                if let Some((fidx, f)) = self.prog.structs[sid]
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.name == name)
                {
                    let fty = f.ty;
                    self.alloc_expr(
                        HirExprKind::FieldAccess { base: bid, field_idx: fidx as u32 },
                        fty,
                        sp,
                    )
                } else {
                    let sname = self.prog.structs[sid].name.clone();
                    self.err(
                        "E125",
                        format!("type '{}' has no field '{}'", sname, name),
                        sp,
                        Some("check the struct definition"),
                    );
                    self.dummy_expr(t_err, sp)
                }
            }
            TyKind::Array(_) if name == "len" => self.alloc_expr(
                HirExprKind::MethodCall {
                    recv: bid,
                    op: MethodOp::ArrLen,
                    args: vec![],
                    name_span: sp,
                },
                t_int,
                sp,
            ),
            TyKind::Str if name == "len" => self.alloc_expr(
                HirExprKind::MethodCall {
                    recv: bid,
                    op: MethodOp::StrLen,
                    args: vec![],
                    name_span: sp,
                },
                t_int,
                sp,
            ),
            TyKind::Map(_, _) if name == "len" => self.alloc_expr(
                HirExprKind::MethodCall {
                    recv: bid,
                    op: MethodOp::MapLen,
                    args: vec![],
                    name_span: sp,
                },
                t_int,
                sp,
            ),
            _ => {
                let s = self.fmt_ty(bt);
                self.unifier.poison_infers(&self.prog.types, bt);
                self.err("E125", format!("type '{}' has no field '{}'", s, name), sp, None);
                self.dummy_expr(t_err, sp)
            }
        }
    }

    fn check_index(&mut self, base: &Expr, index: &Expr, sp: Span) -> ExprId {
        let t_int = self.prog.types.int;
        let t_str = self.prog.types.str_;
        let t_err = self.prog.types.error;

        let bid = self.synth_expr(base);
        let bt = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[bid].ty);
        if bt == t_err {
            let idx_id = self.synth_expr(index);
            let idx_ty = self.body.exprs[idx_id].ty;
            self.unifier.poison_infers(&self.prog.types, idx_ty);
            return self.dummy_expr(t_err, sp);
        }
        match self.prog.types.get(bt).clone() {
            TyKind::Array(el) => {
                let iid = self.check_expr_with_code(index, t_int, "E140");
                self.alloc_expr(HirExprKind::Index { base: bid, index: iid }, el, sp)
            }
            TyKind::Str => {
                let iid = self.check_expr_with_code(index, t_int, "E140");
                self.alloc_expr(HirExprKind::Index { base: bid, index: iid }, t_str, sp)
            }
            TyKind::Map(kt, vt) => {
                let iid = self.check_expr_with_code(index, kt, "E135");
                self.alloc_expr(HirExprKind::Index { base: bid, index: iid }, vt, sp)
            }
            _ => {
                let s = self.fmt_ty(bt);
                self.unifier.poison_infers(&self.prog.types, bt);
                self.err("E142", format!("cannot index a value of type {}", s), sp, None);
                let idx_id = self.synth_expr(index);
                let idx_ty = self.body.exprs[idx_id].ty;
                self.unifier.poison_infers(&self.prog.types, idx_ty);
                self.dummy_expr(t_err, sp)
            }
        }
    }

    #[inline(never)]
    fn check_struct_lit(
        &mut self,
        name: &str,
        fields: &[(String, Expr)],
        sp: Span,
        expected: Option<TyId>,
    ) -> ExprId {
        let t_err = self.prog.types.error;

        if name == "None" {
            if fields.is_empty() {
                return self.check_prelude_ctor(PreludeCtor::None, &[], sp, expected);
            }
            for (_, fe) in fields {
                let fid = self.synth_expr(fe);
                let fty = self.body.exprs[fid].ty;
                self.unifier.poison_infers(&self.prog.types, fty);
            }
            self.err(
                "E112",
                "variant 'Option.None' does not take named fields",
                sp,
                Some("use `None`"),
            );
            return self.dummy_expr(t_err, sp);
        }
        if name == "Some" || name == "Ok" || name == "Err" {
            for (_, fe) in fields {
                let fid = self.synth_expr(fe);
                let fty = self.body.exprs[fid].ty;
                self.unifier.poison_infers(&self.prog.types, fty);
            }
            self.err(
                "E112",
                format!("'{}' cannot be used in a struct literal", name),
                sp,
                Some("use positional constructor syntax"),
            );
            return self.dummy_expr(t_err, sp);
        }
        if is_reserved_prelude_name(name) {
            for (_, fe) in fields {
                let fid = self.synth_expr(fe);
                let fty = self.body.exprs[fid].ty;
                self.unifier.poison_infers(&self.prog.types, fty);
            }
            self.err(
                "E112",
                format!("type '{}' cannot be used in a struct literal", name),
                sp,
                Some("use `Option.Some(value)`, `Option.None`, `Result.Ok(value)`, or `Result.Err(value)`"),
            );
            return self.dummy_expr(t_err, sp);
        }

        if let Some((en, vn)) = name.split_once('.') {
            if is_reserved_prelude_name(en) {
                if en == "Option" && vn == "None" && fields.is_empty() {
                    return self.check_prelude_ctor(PreludeCtor::None, &[], sp, expected);
                }
                for (_, fe) in fields {
                    let fid = self.synth_expr(fe);
                    let fty = self.body.exprs[fid].ty;
                    self.unifier.poison_infers(&self.prog.types, fty);
                }
                match (en, vn) {
                    ("Option", "None") => {
                        self.err(
                            "E112",
                            "variant 'Option.None' does not take named fields",
                            sp,
                            Some("use `Option.None`"),
                        );
                    }
                    ("Option", "Some") | ("Result", "Ok") | ("Result", "Err") => {
                        self.err(
                            "E112",
                            format!("variant '{}.{}' does not use named fields", en, vn),
                            sp,
                            Some("use positional constructor syntax"),
                        );
                    }
                    ("Option", _) => {
                        self.err(
                            "E111",
                            format!("enum 'Option' has no variant '{}'", vn),
                            sp,
                            Some("available variants: Some, None"),
                        );
                    }
                    ("Result", _) => {
                        self.err(
                            "E111",
                            format!("enum 'Result' has no variant '{}'", vn),
                            sp,
                            Some("available variants: Ok, Err"),
                        );
                    }
                    _ => {
                        self.err(
                            "E112",
                            format!("type '{}' cannot be used in a struct literal", en),
                            sp,
                            Some("use `Option.Some(value)`, `Option.None`, `Result.Ok(value)`, or `Result.Err(value)`"),
                        );
                    }
                }
                return self.dummy_expr(t_err, sp);
            }
            let Some(eid) = self.resolve_enum_in_mod(en, sp) else {
                self.err(
                    "E126",
                    format!("unknown enum '{}'", en),
                    sp,
                    Some("declare an enum with that name"),
                );
                for (_, fe) in fields {
                    let fid = self.synth_expr(fe);
                    let fty = self.body.exprs[fid].ty;
                    self.unifier.poison_infers(&self.prog.types, fty);
                }
                return self.dummy_expr(t_err, sp);
            };
            let ety = self.prog.types.intern_enum(eid);
            let Some((vidx, vfields)) = self.prog.enums[eid]
                .variants
                .iter()
                .enumerate()
                .find(|(_, v)| v.name == vn)
                .map(|(i, v)| (i as u32, v.fields.clone()))
            else {
                self.err("E111", format!("enum '{}' has no variant '{}'", en, vn), sp, None);
                for (_, fe) in fields {
                    let fid = self.synth_expr(fe);
                    let fty = self.body.exprs[fid].ty;
                    self.unifier.poison_infers(&self.prog.types, fty);
                }
                return self.dummy_expr(ety, sp);
            };
            let def_fields = match vfields {
                HirVariantFields::Named(fs) => fs,
                _ => {
                    self.err(
                        "E112",
                        format!("variant '{}.{}' does not use named fields", en, vn),
                        sp,
                        None,
                    );
                    for (_, fe) in fields {
                        let fid = self.synth_expr(fe);
                        let fty = self.body.exprs[fid].ty;
                        self.unifier.poison_infers(&self.prog.types, fty);
                    }
                    return self.dummy_expr(ety, sp);
                }
            };
            let mut inits = Vec::with_capacity(fields.len());
            let mut seen = HashSet::new();
            for (fname, fexpr) in fields {
                let Some((fidx, fdef)) =
                    def_fields.iter().enumerate().find(|(_, f)| &f.name == fname)
                else {
                    self.err(
                        "E127",
                        format!("variant '{}.{}' has no field '{}'", en, vn, fname),
                        sp,
                        None,
                    );
                    let fid = self.synth_expr(fexpr);
                    let fty = self.body.exprs[fid].ty;
                    self.unifier.poison_infers(&self.prog.types, fty);
                    continue;
                };
                if !seen.insert(fname.as_str()) {
                    self.err(
                        "E127",
                        format!("duplicate field '{}' in '{}.{}'", fname, en, vn),
                        fexpr.span,
                        Some("specify each field only once"),
                    );
                    let fid = self.synth_expr(fexpr);
                    let fty = self.body.exprs[fid].ty;
                    self.unifier.poison_infers(&self.prog.types, fty);
                    continue;
                }
                let fid = self.check_expr_with_code(fexpr, fdef.ty, "E135");
                inits.push((fidx as u32, fid));
            }
            for fdef in &def_fields {
                if !seen.contains(fdef.name.as_str()) {
                    self.err(
                        "E128",
                        format!("missing field '{}' in '{}.{}'", fdef.name, en, vn),
                        sp,
                        Some("all fields must be provided"),
                    );
                }
            }
            return self.alloc_expr(
                HirExprKind::EnumConstruct {
                    adt: HirAdt::Enum(eid),
                    variant_idx: vidx,
                    fields: inits,
                },
                ety,
                sp,
            );
        }

        let Some(sid) = self.resolve_struct_in_mod(name, sp) else {
            self.err(
                "E126",
                format!("unknown struct '{}'", name),
                sp,
                Some("declare a struct with that name"),
            );
            for (_, fe) in fields {
                let fid = self.synth_expr(fe);
                let fty = self.body.exprs[fid].ty;
                self.unifier.poison_infers(&self.prog.types, fty);
            }
            return self.dummy_expr(t_err, sp);
        };
        let sty = self.prog.types.intern_struct(sid);
        let def_fields = self.prog.structs[sid].fields.clone();
        let mut inits = Vec::with_capacity(fields.len());
        let mut seen = HashSet::new();
        for (fname, fexpr) in fields {
            let Some((fidx, fdef)) =
                def_fields.iter().enumerate().find(|(_, f)| &f.name == fname)
            else {
                self.err(
                    "E127",
                    format!("struct '{}' has no field '{}'", name, fname),
                    sp,
                    None,
                );
                let fid = self.synth_expr(fexpr);
                let fty = self.body.exprs[fid].ty;
                self.unifier.poison_infers(&self.prog.types, fty);
                continue;
            };
            if !seen.insert(fname.as_str()) {
                self.err(
                    "E127",
                    format!("duplicate field '{}' in literal of '{}'", fname, name),
                    fexpr.span,
                    Some("specify each field only once"),
                );
                let fid = self.synth_expr(fexpr);
                let fty = self.body.exprs[fid].ty;
                self.unifier.poison_infers(&self.prog.types, fty);
                continue;
            }
            let fid = self.check_expr_with_code(fexpr, fdef.ty, "E135");
            inits.push((fidx as u32, fid));
        }
        for fdef in &def_fields {
            if !seen.contains(fdef.name.as_str()) {
                self.err(
                    "E128",
                    format!("missing field '{}' in literal of '{}'", fdef.name, name),
                    sp,
                    Some("all fields must be provided"),
                );
            }
        }
        self.alloc_expr(HirExprKind::StructConstruct { struct_id: sid, fields: inits }, sty, sp)
    }

    fn check_array_lit(&mut self, items: &[Expr], sp: Span, expected: Option<TyId>) -> ExprId {
        // Only treat `expected` as a concrete element constraint when it is
        // `Array(el)` and `el` is NOT an unbound inference variable. Otherwise,
        // run two-pass LUB first to preserve element-order symmetry.
        let exp_elem = expected.and_then(|e| {
            let r = self.unifier.shallow_resolve(&self.prog.types, e);
            match self.prog.types.get(r).clone() {
                TyKind::Array(el) => {
                    let el_r = self.unifier.shallow_resolve(&self.prog.types, el);
                    if matches!(self.prog.types.get(el_r), TyKind::Infer(_)) {
                        None
                    } else {
                        Some(el_r)
                    }
                }
                _ => None,
            }
        });

        if items.is_empty() {
            let elem_ty = exp_elem.unwrap_or_else(|| {
                self.unifier.fresh(&mut self.prog.types, sp, InferOriginKind::EmptyArray)
            });
            let arr_ty = self.prog.types.intern_array(elem_ty);
            return self.alloc_expr(
                HirExprKind::ArrayLit { elems: vec![], elem_ty },
                arr_ty,
                sp,
            );
        }

        if let Some(el_ty) = exp_elem {
            let mut elems = Vec::with_capacity(items.len());
            for it in items {
                elems.push(self.check_expr_with_code(it, el_ty, "E135"));
            }
            let arr_ty = self.prog.types.intern_array(el_ty);
            return self.alloc_expr(HirExprKind::ArrayLit { elems, elem_ty: el_ty }, arr_ty, sp);
        }

        // Two-pass LUB join: synthesize all elements, compute LUB, coerce every element.
        let mut elems = Vec::with_capacity(items.len());
        let mut tys = Vec::with_capacity(items.len());
        for it in items {
            let id = self.synth_expr(it);
            tys.push((self.body.exprs[id].ty, it.span));
            elems.push(id);
        }
        let lub = self.compute_lub(&tys);
        let elem_ty = if lub == self.prog.types.never {
            self.unifier.fresh(&mut self.prog.types, sp, InferOriginKind::EmptyArray)
        } else {
            lub
        };
        for (i, it) in items.iter().enumerate() {
            elems[i] = self.coerce_expr(elems[i], elem_ty, it.span, "E135");
        }
        let arr_ty = if elem_ty == self.prog.types.error {
            self.prog.types.error
        } else {
            self.prog.types.intern_array(elem_ty)
        };
        self.alloc_expr(HirExprKind::ArrayLit { elems, elem_ty }, arr_ty, sp)
    }

    /* ---------- Block, If, Match ---------- */

    /// Lower a statement block that may yield a tail value. Handles trailing
    /// `Stmt::Expr { semi: false }`, `Stmt::Block`, and `Stmt::If { else_: Some(..) }`.
    fn check_block_with_tail(
        &mut self,
        body: &Block,
        expected: Option<TyId>,
        err_code: &'static str,
    ) -> (Vec<StmtId>, Option<ExprId>) {
        if let Some(last) = body.last() {
            let prefix = &body[..body.len() - 1];
            let is_stmt_tail = matches!(
                last,
                Stmt::Block { .. }
                    | Stmt::If { .. }
                    | Stmt::Expr {
                        expr: Expr { kind: ExprKind::Match { .. } | ExprKind::If { .. } | ExprKind::Block(_), .. },
                        semi: false,
                    }
            );
            let has_terminal_else = |mut eb: &[Stmt]| -> bool {
                loop {
                    match eb {
                        [Stmt::If { else_: Some(inner), .. }] => eb = inner.as_slice(),
                        [Stmt::If { else_: None, .. }] => return false,
                        _ => return true,
                    }
                }
            };
            let tail_ast: Option<Expr> = match last {
                Stmt::Expr { expr, semi: false } => Some(expr.clone()),
                Stmt::Block { body: inner, span } => {
                    Some(Expr { kind: ExprKind::Block(inner.clone()), span: *span })
                }
                Stmt::If { cond, then, else_: Some(eb), span } if has_terminal_else(eb.as_slice()) => {
                    Some(Expr {
                        kind: ExprKind::If {
                            cond: Box::new(cond.clone()),
                            then: then.clone(),
                            else_: Some(Box::new(Expr { kind: ExprKind::Block(eb.clone()), span: *span })),
                        },
                        span: *span,
                    })
                }
                _ => None,
            };
            if let Some(last_expr) = tail_ast {
                let mut s = self.check_stmts(prefix);
                // Do not promote an unreachable trailing `if`/`else` or `{ ... }`
                // statement to a return tail after an unconditionally diverging prefix.
                if is_stmt_tail && stmts_diverge(&self.body, &s) {
                    s.push(self.check_stmt(last));
                    return (s, None);
                }
                let t = match expected {
                    Some(exp) => self.check_expr_with_code(&last_expr, exp, err_code),
                    None => self.synth_expr(&last_expr),
                };
                return (s, Some(t));
            }
        }
        (self.check_stmts(body), None)
    }

    fn check_block_expr(
        &mut self,
        body: &Block,
        sp: Span,
        expected: Option<TyId>,
        err_code: &'static str,
    ) -> ExprId {
        let concrete_exp = expected.and_then(|ex| {
            let r = self.unifier.shallow_resolve(&self.prog.types, ex);
            (!matches!(self.prog.types.get(r), TyKind::Infer(_))).then_some(r)
        });
        self.push_scope();
        let (stmts, tail_opt) = self.check_block_with_tail(body, concrete_exp, err_code);
        self.pop_scope();

        let ty = if let Some(tid) = tail_opt {
            self.body.exprs[tid].ty
        } else if stmts_diverge(&self.body, &stmts) {
            self.prog.types.never
        } else {
            self.prog.types.unit
        };
        let eid = self.alloc_expr(HirExprKind::Block { stmts, tail: tail_opt }, ty, sp);
        if let Some(exp) = expected {
            if concrete_exp.is_none() || tail_opt.is_none() {
                return self.coerce_expr(eid, exp, sp, err_code);
            }
        }
        eid
    }

    #[inline(never)]
    fn check_if_expr(
        &mut self,
        cond: &Expr,
        then: &Block,
        else_: Option<&Expr>,
        sp: Span,
        expected: Option<TyId>,
        err_code: &'static str,
    ) -> ExprId {
        let bty = self.prog.types.bool_;
        let t_unit = self.prog.types.unit;
        let t_never = self.prog.types.never;
        let cid = self.check_expr_with_code(cond, bty, "E120");

        let Some(else_ast) = else_ else {
            self.push_scope();
            let (then_stmts, then_tail) = if let Some(Stmt::Expr { expr, semi: false }) = then.last() {
                let s = self.check_stmts(&then[..then.len() - 1]);
                let t = self.check_expr_with_code(expr, t_unit, "E306");
                (s, Some(t))
            } else {
                (self.check_stmts(then), None)
            };
            self.pop_scope();
            let eid = self.alloc_expr(
                HirExprKind::If { cond: cid, then_stmts, then_tail, else_expr: None },
                t_unit,
                sp,
            );
            if let Some(exp) = expected {
                let er = self.unifier.shallow_resolve(&self.prog.types, exp);
                if er != self.prog.types.error && er != t_never {
                    if self.unifier.unify(&self.prog.types, er, t_unit).is_err() {
                        self.unifier.poison_infers(&self.prog.types, er);
                        self.err(
                            "E306",
                            "if used as a value requires an `else` branch",
                            sp,
                            Some("add `else { ... }`"),
                        );
                    }
                }
            }
            return eid;
        };

        // If `expected` is an unbound `InferVarId`, run two-pass LUB first so
        // branch order cannot prematurely lock the type variable.
        let concrete_exp = expected.and_then(|ex| {
            let r = self.unifier.shallow_resolve(&self.prog.types, ex);
            (!matches!(self.prog.types.get(r), TyKind::Infer(_))).then_some(r)
        });

        // Check `then` branch.
        self.push_scope();
        let (then_stmts, mut then_tail) =
            self.check_block_with_tail(then, concrete_exp, err_code);
        self.pop_scope();

        let then_ty = if let Some(tid) = then_tail {
            self.body.exprs[tid].ty
        } else if stmts_diverge(&self.body, &then_stmts) {
            t_never
        } else {
            t_unit
        };

        // Check `else` branch.
        let mut else_id = match concrete_exp {
            Some(exp) => self.check_expr_with_code(else_ast, exp, err_code),
            None => self.synth_expr(else_ast),
        };
        let else_ty = self.body.exprs[else_id].ty;

        let res_ty = if let Some(exp) = concrete_exp {
            if then_tail.is_none() && then_ty != t_never && then_ty != exp && exp != self.prog.types.error {
                let ts = self.fmt_ty(then_ty);
                let es = self.fmt_ty(exp);
                self.err(
                    err_code,
                    format!("expected {}, found {}", es, ts),
                    sp,
                    Some("use `as` for an explicit conversion"),
                );
            }
            exp
        } else {
            let lub = self.compute_lub(&[(then_ty, sp), (else_ty, else_ast.span)]);
            if let Some(tid) = then_tail {
                then_tail = Some(self.coerce_expr(tid, lub, self.body.exprs[tid].span, err_code));
            }
            else_id = self.coerce_expr(else_id, lub, else_ast.span, err_code);
            lub
        };

        let eid = self.alloc_expr(
            HirExprKind::If { cond: cid, then_stmts, then_tail, else_expr: Some(else_id) },
            res_ty,
            sp,
        );
        if let Some(exp) = expected {
            if concrete_exp.is_none() {
                return self.coerce_expr(eid, exp, sp, err_code);
            }
        }
        eid
    }

    #[inline(never)]
    fn check_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[Arm],
        sp: Span,
        expected: Option<TyId>,
        err_code: &'static str,
    ) -> ExprId {
        let sc_id = self.synth_expr(scrutinee);
        let sc_ty = self.unifier.shallow_resolve(&self.prog.types, self.body.exprs[sc_id].ty);
        let t_bool = self.prog.types.bool_;
        let t_unit = self.prog.types.unit;
        let t_never = self.prog.types.never;

        let concrete_exp = expected.and_then(|ex| {
            let r = self.unifier.shallow_resolve(&self.prog.types, ex);
            (!matches!(self.prog.types.get(r), TyKind::Infer(_))).then_some(r)
        });

        let mut hir_arms = Vec::with_capacity(arms.len());
        let mut arm_tys = Vec::with_capacity(arms.len());
        for arm in arms {
            self.push_scope();
            let mut seen_binds = HashSet::new();
            let pat_id = self.check_pat(&arm.pat, sc_ty, arm.span, &mut seen_binds);
            let guard_id = arm
                .guard
                .as_ref()
                .map(|g| self.check_expr_with_code(g, t_bool, "E120"));
            let body_id = match concrete_exp {
                Some(exp) => self.check_expr_with_code(&arm.body, exp, err_code),
                None => self.synth_expr(&arm.body),
            };
            self.pop_scope();
            arm_tys.push((self.body.exprs[body_id].ty, arm.body.span));
            hir_arms.push(HirArm { pat: pat_id, guard: guard_id, body: body_id, span: arm.span });
        }

        let res_ty = if hir_arms.is_empty() {
            if sc_ty == t_never { t_never } else { t_unit }
        } else if let Some(exp) = concrete_exp {
            exp
        } else {
            let lub = self.compute_lub(&arm_tys);
            for arm in &mut hir_arms {
                arm.body = self.coerce_expr(arm.body, lub, self.body.exprs[arm.body].span, err_code);
            }
            lub
        };

        let arms_empty = hir_arms.is_empty();
        let eid = self.alloc_expr(HirExprKind::Match { scrutinee: sc_id, arms: hir_arms }, res_ty, sp);
        if let Some(exp) = expected {
            if arms_empty || concrete_exp.is_none() {
                return self.coerce_expr(eid, exp, sp, err_code);
            }
        }
        eid
    }

    fn bind_never_variant_fields(
        &mut self,
        fields: &PatFields,
        sub_ty: TyId,
        span: Span,
        seen_binds: &mut HashSet<String>,
    ) {
        match fields {
            PatFields::None => {}
            PatFields::Tuple(ps) => {
                for p in ps {
                    let _ = self.check_pat(p, sub_ty, span, seen_binds);
                }
            }
            PatFields::Named(fs) => {
                let mut seen_f = HashSet::new();
                for (fname, p) in fs {
                    if !seen_f.insert(fname.as_str()) {
                        self.err(
                            "E315",
                            format!("duplicate field '{}' in variant pattern", fname),
                            span,
                            None,
                        );
                        continue;
                    }
                    let _ = self.check_pat(p, sub_ty, span, seen_binds);
                }
            }
        }
    }

    #[inline(never)]
    fn check_pat(
        &mut self,
        pat: &Pat,
        expected: TyId,
        span: Span,
        seen_binds: &mut HashSet<String>,
    ) -> PatId {
        let exp = self.unifier.shallow_resolve(&self.prog.types, expected);
        let t_int = self.prog.types.int;
        let t_str = self.prog.types.str_;
        let t_bool = self.prog.types.bool_;
        let t_unit = self.prog.types.unit;
        let t_err = self.prog.types.error;

        match pat {
            Pat::Wildcard => self.alloc_pat(HirPatKind::Wildcard, exp, span),
            Pat::Unit => {
                if self.unifier.unify(&self.prog.types, exp, t_unit).is_err() {
                    let s = self.fmt_ty(exp);
                    self.unifier.poison_infers(&self.prog.types, exp);
                    self.err("E311", format!("unit pattern used on a {} value", s), span, None);
                }
                self.alloc_pat(HirPatKind::Unit, exp, span)
            }
            Pat::Ident(name) => {
                if is_reserved_prelude_name(name) {
                    return self.check_prelude_pat(
                        None,
                        name,
                        &PatFields::None,
                        exp,
                        span,
                        seen_binds,
                    );
                }
                if !seen_binds.insert(name.clone()) {
                    self.err(
                        "E317",
                        format!("identifier '{}' is bound more than once in this pattern", name),
                        span,
                        Some("give each binding in the pattern a distinct name"),
                    );
                }
                let bind_ty = if exp == self.prog.types.never { t_unit } else { exp };
                let lid = self.alloc_local(name, bind_ty, false, false, span);
                self.bind_local(name.clone(), lid);
                self.alloc_pat(HirPatKind::Bind(lid), bind_ty, span)
            }
            Pat::Int(v) => {
                if self.unifier.unify(&self.prog.types, exp, t_int).is_err() {
                    let s = self.fmt_ty(exp);
                    self.unifier.poison_infers(&self.prog.types, exp);
                    self.err("E311", format!("integer pattern used on a {} value", s), span, None);
                }
                self.alloc_pat(HirPatKind::Int(*v), exp, span)
            }
            Pat::Str(s) => {
                if self.unifier.unify(&self.prog.types, exp, t_str).is_err() {
                    let es = self.fmt_ty(exp);
                    self.unifier.poison_infers(&self.prog.types, exp);
                    self.err("E311", format!("string pattern used on a {} value", es), span, None);
                }
                self.alloc_pat(HirPatKind::Str(s.clone()), exp, span)
            }
            Pat::Bool(b) => {
                if self.unifier.unify(&self.prog.types, exp, t_bool).is_err() {
                    let s = self.fmt_ty(exp);
                    self.unifier.poison_infers(&self.prog.types, exp);
                    self.err("E311", format!("bool pattern used on a {} value", s), span, None);
                }
                self.alloc_pat(HirPatKind::Bool(*b), exp, span)
            }
            Pat::Variant { qualifier, name, fields } => {
                if qualifier.as_deref().is_some_and(is_reserved_prelude_name)
                    || (qualifier.is_none() && is_reserved_prelude_name(name))
                {
                    return self.check_prelude_pat(
                        qualifier.as_deref(),
                        name,
                        fields,
                        exp,
                        span,
                        seen_binds,
                    );
                }
                let (eid, pat_ty) = match self.prog.types.get(exp).clone() {
                    TyKind::Enum(eid) => {
                        if let Some(q) = qualifier {
                            if self.resolve_enum_in_mod(q, span) != Some(eid) {
                                let ename = self.prog.enums[eid].name.clone();
                                self.err(
                                    "E312",
                                    format!("pattern qualifier '{}' does not match enum '{}'", q, ename),
                                    span,
                                    None,
                                );
                            }
                        }
                        (eid, exp)
                    }
                    TyKind::Infer(_) => {
                        if let Some(q) = qualifier {
                            if let Some(eid) = self.resolve_enum_in_mod(q, span) {
                                let enum_ty = self.prog.types.intern_enum(eid);
                                let _ = self.unifier.unify(&self.prog.types, exp, enum_ty);
                                (eid, enum_ty)
                            } else {
                                self.unifier.poison_infers(&self.prog.types, exp);
                                self.err(
                                    "E312",
                                    format!("unknown enum '{}' in pattern", q),
                                    span,
                                    None,
                                );
                                self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                                return self.alloc_pat(HirPatKind::Wildcard, t_err, span);
                            }
                        } else {
                            self.unifier.poison_infers(&self.prog.types, exp);
                            self.err("E312", "variant pattern used on a non-enum value", span, None);
                            self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                            return self.alloc_pat(HirPatKind::Wildcard, t_err, span);
                        }
                    }
                    TyKind::Never => {
                        if let Some(q) = qualifier {
                            if let Some(eid) = self.resolve_enum_in_mod(q, span) {
                                let enum_ty = self.prog.types.intern_enum(eid);
                                (eid, enum_ty)
                            } else {
                                self.err(
                                    "E312",
                                    format!("unknown enum '{}' in pattern", q),
                                    span,
                                    None,
                                );
                                self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                                return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                            }
                        } else {
                            // Note (D7-4): unqualified variant patterns on `Never` allocate
                            // dead `Unit`-typed locals in the unreachable arm scope so
                            // `arm.body` resolves without cascading E100; `arm.pat` remains
                            // `Wildcard` because no enum definition exists.
                            self.bind_never_variant_fields(
                                fields,
                                self.prog.types.never,
                                span,
                                seen_binds,
                            );
                            return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                        }
                    }
                    TyKind::Error => {
                        self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                        return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                    }
                    _ => {
                        self.unifier.poison_infers(&self.prog.types, exp);
                        self.err("E312", "variant pattern used on a non-enum value", span, None);
                        self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                        return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                    }
                };
                let ename = self.prog.enums[eid].name.clone();
                let Some((vidx, vfields)) = self.prog.enums[eid]
                    .variants
                    .iter()
                    .enumerate()
                    .find(|(_, v)| v.name == *name)
                    .map(|(i, v)| (i as u32, v.fields.clone()))
                else {
                    self.err(
                        "E313",
                        format!("enum '{}' has no variant '{}'", ename, name),
                        span,
                        None,
                    );
                    self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                    return self.alloc_pat(HirPatKind::Wildcard, pat_ty, span);
                };
                let mut pfields = Vec::new();
                match (fields, &vfields) {
                    (PatFields::None, HirVariantFields::Unit) => {}
                    (PatFields::None, _) => {
                        self.err(
                            "E314",
                            format!("variant '{}.{}' requires field patterns", ename, name),
                            span,
                            None,
                        );
                    }
                    (PatFields::Tuple(ps), HirVariantFields::Tuple(ts)) => {
                        if ps.len() != ts.len() {
                            self.err(
                                "E314",
                                format!(
                                    "variant '{}.{}' expects {} field pattern(s), got {}",
                                    ename,
                                    name,
                                    ts.len(),
                                    ps.len()
                                ),
                                span,
                                None,
                            );
                        }
                        for (i, p) in ps.iter().enumerate() {
                            let fty = ts.get(i).copied().unwrap_or(t_err);
                            let pid = self.check_pat(p, fty, span, seen_binds);
                            pfields.push((i as u32, pid));
                        }
                    }
                    (PatFields::Named(fs), HirVariantFields::Named(defs)) => {
                        let mut seen_f = HashSet::new();
                        for (fname, p) in fs {
                            if !seen_f.insert(fname.as_str()) {
                                self.err(
                                    "E315",
                                    format!(
                                        "duplicate field '{}' in pattern '{}.{}'",
                                        fname, ename, name
                                    ),
                                    span,
                                    None,
                                );
                                continue;
                            }
                            if let Some((fidx, fdef)) =
                                defs.iter().enumerate().find(|(_, f)| f.name == *fname)
                            {
                                let pid = self.check_pat(p, fdef.ty, span, seen_binds);
                                pfields.push((fidx as u32, pid));
                            } else {
                                self.err(
                                    "E315",
                                    format!("variant '{}.{}' has no field '{}'", ename, name, fname),
                                    span,
                                    None,
                                );
                                let _ = self.check_pat(p, t_err, span, seen_binds);
                            }
                        }
                    }
                    (PatFields::Tuple(_), HirVariantFields::Unit) => {
                        self.err(
                            "E314",
                            format!("unit variant '{}.{}' takes no fields", ename, name),
                            span,
                            None,
                        );
                        self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                    }
                    (PatFields::Named(_), _) | (PatFields::Tuple(_), HirVariantFields::Named(_)) => {
                        self.err(
                            "E314",
                            format!("mismatched pattern fields for variant '{}.{}'", ename, name),
                            span,
                            None,
                        );
                        self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                    }
                }
                self.alloc_pat(
                    HirPatKind::Variant { adt: HirAdt::Enum(eid), variant_idx: vidx, fields: pfields },
                    pat_ty,
                    span,
                )
            }
        }
    }

    fn check_prelude_pat(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        fields: &PatFields,
        exp: TyId,
        span: Span,
        seen_binds: &mut HashSet<String>,
    ) -> PatId {
        let t_err = self.prog.types.error;
        let t_never = self.prog.types.never;
        let kind_opt = matches!(name, "Some" | "None");
        let kind_res = matches!(name, "Ok" | "Err");

        let want_opt = match qualifier {
            Some("Option") => true,
            Some("Result") => false,
            Some(q) => {
                self.unifier.poison_infers(&self.prog.types, exp);
                self.err(
                    "E312",
                    format!("pattern qualifier '{}' does not name Option or Result", q),
                    span,
                    None,
                );
                self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                return self.alloc_pat(HirPatKind::Wildcard, t_err, span);
            }
            None => {
                if kind_opt {
                    true
                } else if kind_res {
                    false
                } else {
                    self.unifier.poison_infers(&self.prog.types, exp);
                    self.err(
                        "E312",
                        format!("type '{}' cannot be used as a pattern", name),
                        span,
                        None,
                    );
                    self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                    return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                }
            }
        };

        if want_opt {
            if !kind_opt {
                self.unifier.poison_infers(&self.prog.types, exp);
                self.err(
                    "E313",
                    format!("enum 'Option' has no variant '{}'", name),
                    span,
                    Some("available variants: Some, None"),
                );
                self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                return self.alloc_pat(HirPatKind::Wildcard, exp, span);
            }
            let vidx: u32 = if name == "Some" { 1 } else { 0 };
            let (el_ty, pat_ty) = match self.prog.types.get(exp).clone() {
                TyKind::Option(el) => (el, exp),
                TyKind::Infer(_) => {
                    let origin = if name == "None" {
                        InferOriginKind::None
                    } else {
                        InferOriginKind::General
                    };
                    let iv = self.unifier.fresh(&mut self.prog.types, span, origin);
                    let ot = self.prog.types.intern_option(iv);
                    let _ = self.unifier.unify(&mut self.prog.types, exp, ot);
                    (iv, ot)
                }
                TyKind::Never => {
                    self.bind_never_variant_fields(fields, t_never, span, seen_binds);
                    return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                }
                TyKind::Error => {
                    self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                    return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                }
                _ => {
                    self.unifier.poison_infers(&self.prog.types, exp);
                    self.err("E312", "Option pattern used on a non-Option value", span, None);
                    self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                    return self.alloc_pat(HirPatKind::Wildcard, exp, span);
                }
            };
            let mut pfields = Vec::new();
            if name == "None" {
                match fields {
                    PatFields::None => {}
                    PatFields::Tuple(ps) if ps.is_empty() => {}
                    PatFields::Named(fs) if fs.is_empty() => {}
                    PatFields::Tuple(ps) => {
                        self.err(
                            "E314",
                            format!(
                                "variant 'Option.None' expects 0 field pattern(s), got {}",
                                ps.len()
                            ),
                            span,
                            None,
                        );
                        self.unifier.poison_infers(&self.prog.types, pat_ty);
                        for p in ps {
                            let _ = self.check_pat(p, t_err, span, seen_binds);
                        }
                    }
                    PatFields::Named(fs) => {
                        self.err(
                            "E314",
                            "variant 'Option.None' takes no fields",
                            span,
                            None,
                        );
                        self.unifier.poison_infers(&self.prog.types, pat_ty);
                        for (_, p) in fs {
                            let _ = self.check_pat(p, t_err, span, seen_binds);
                        }
                    }
                }
            } else {
                match fields {
                    PatFields::Tuple(ps) => {
                        if ps.len() != 1 {
                            self.err(
                                "E314",
                                format!(
                                    "variant 'Option.Some' expects 1 field pattern(s), got {}",
                                    ps.len()
                                ),
                                span,
                                None,
                            );
                            self.unifier.poison_infers(&self.prog.types, pat_ty);
                        }
                        for (i, p) in ps.iter().enumerate() {
                            let fty = if i == 0 { el_ty } else { t_err };
                            let pid = self.check_pat(p, fty, span, seen_binds);
                            if i == 0 {
                                pfields.push((0u32, pid));
                            }
                        }
                    }
                    PatFields::None => {
                        self.err(
                            "E314",
                            "variant 'Option.Some' requires field patterns",
                            span,
                            None,
                        );
                        self.unifier.poison_infers(&self.prog.types, pat_ty);
                    }
                    PatFields::Named(fs) => {
                        self.err(
                            "E314",
                            "variant 'Option.Some' does not use named fields",
                            span,
                            None,
                        );
                        self.unifier.poison_infers(&self.prog.types, pat_ty);
                        for (_, p) in fs {
                            let _ = self.check_pat(p, t_err, span, seen_binds);
                        }
                    }
                }
            }
            return self.alloc_pat(
                HirPatKind::Variant { adt: HirAdt::Option, variant_idx: vidx, fields: pfields },
                pat_ty,
                span,
            );
        }

        if !kind_res {
            self.unifier.poison_infers(&self.prog.types, exp);
            self.err(
                "E313",
                format!("enum 'Result' has no variant '{}'", name),
                span,
                Some("available variants: Ok, Err"),
            );
            self.bind_never_variant_fields(fields, t_err, span, seen_binds);
            return self.alloc_pat(HirPatKind::Wildcard, exp, span);
        }
        let vidx: u32 = if name == "Ok" { 0 } else { 1 };
        let (ok_ty, err_ty, pat_ty) = match self.prog.types.get(exp).clone() {
            TyKind::Result(ok, err) => (ok, err, exp),
            TyKind::Infer(_) => {
                let (ok_o, err_o) = if name == "Ok" {
                    (InferOriginKind::General, InferOriginKind::Ok)
                } else {
                    (InferOriginKind::Err, InferOriginKind::General)
                };
                let ok = self.unifier.fresh(&mut self.prog.types, span, ok_o);
                let err = self.unifier.fresh(&mut self.prog.types, span, err_o);
                let rt = self.prog.types.intern_result(ok, err);
                let _ = self.unifier.unify(&mut self.prog.types, exp, rt);
                (ok, err, rt)
            }
            TyKind::Never => {
                self.bind_never_variant_fields(fields, t_never, span, seen_binds);
                return self.alloc_pat(HirPatKind::Wildcard, exp, span);
            }
            TyKind::Error => {
                self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                return self.alloc_pat(HirPatKind::Wildcard, exp, span);
            }
            _ => {
                self.unifier.poison_infers(&self.prog.types, exp);
                self.err("E312", "Result pattern used on a non-Result value", span, None);
                self.bind_never_variant_fields(fields, t_err, span, seen_binds);
                return self.alloc_pat(HirPatKind::Wildcard, exp, span);
            }
        };
        let payload_ty = if name == "Ok" { ok_ty } else { err_ty };
        let mut pfields = Vec::new();
        match fields {
            PatFields::Tuple(ps) => {
                if ps.len() != 1 {
                    self.err(
                        "E314",
                        format!(
                            "variant 'Result.{}' expects 1 field pattern(s), got {}",
                            name,
                            ps.len()
                        ),
                        span,
                        None,
                    );
                    self.unifier.poison_infers(&self.prog.types, pat_ty);
                }
                for (i, p) in ps.iter().enumerate() {
                    let fty = if i == 0 { payload_ty } else { t_err };
                    let pid = self.check_pat(p, fty, span, seen_binds);
                    if i == 0 {
                        pfields.push((0u32, pid));
                    }
                }
            }
            PatFields::None => {
                self.err(
                    "E314",
                    format!("variant 'Result.{}' requires field patterns", name),
                    span,
                    None,
                );
                self.unifier.poison_infers(&self.prog.types, pat_ty);
            }
            PatFields::Named(fs) => {
                self.err(
                    "E314",
                    format!("variant 'Result.{}' does not use named fields", name),
                    span,
                    None,
                );
                self.unifier.poison_infers(&self.prog.types, pat_ty);
                for (_, p) in fs {
                    let _ = self.check_pat(p, t_err, span, seen_binds);
                }
            }
        }
        self.alloc_pat(
            HirPatKind::Variant { adt: HirAdt::Result, variant_idx: vidx, fields: pfields },
            pat_ty,
            span,
        )
    }

    /* ---------- Zonk & Finalize ---------- */

    fn zonk_and_finalize(&mut self) {
        let mut memo = HashMap::new();
        let mut reported_vars: HashSet<InferVarId> = HashSet::new();
        let mut reported_map_spans: HashSet<(usize, usize)> = HashSet::new();
        let t_err = self.prog.types.error;

        let mut zonk = |prog: &mut HirProgram,
                        unifier: &mut Unifier,
                        diags: &mut Vec<Diagnostic>,
                        file: &str,
                        ty: TyId,
                        fallback_span: Span|
         -> TyId {
            let resolved = unifier.deep_resolve(&mut prog.types, ty, &mut memo);
            if !prog.types.has_infer(resolved) {
                return resolved;
            }
            // Collect unresolved infer vars and emit at most one diagnostic per var
            // (and at most one E320 per Map.new() span).
            let mut stack = vec![resolved];
            let mut visited: HashSet<TyId> = HashSet::new();
            while let Some(cur) = stack.pop() {
                if !prog.types.has_infer(cur) || !visited.insert(cur) {
                    continue;
                }
                match prog.types.get(cur) {
                    TyKind::Infer(v) => {
                        if reported_vars.insert(*v) {
                            let origin = unifier.origin(*v);
                            let sp = if origin.span.line > 0 { origin.span } else { fallback_span };
                            if matches!(origin.kind, InferOriginKind::MapKey | InferOriginKind::MapVal)
                                && !reported_map_spans.insert((sp.start, sp.end))
                            {
                                continue;
                            }
                            let (code, msg, hint) = match origin.kind {
                                InferOriginKind::EmptyArray => (
                                    "E129",
                                    "cannot infer element type of empty array literal",
                                    Some("annotate the variable: `let xs: [int] = []`"),
                                ),
                                InferOriginKind::MapKey | InferOriginKind::MapVal => (
                                    "E320",
                                    "cannot infer type parameter(s) of Map.new()",
                                    Some("write `let m: Map[str, int] = Map.new();`"),
                                ),
                                InferOriginKind::None => (
                                    "E180",
                                    "cannot infer type parameter T for None",
                                    Some("add a type annotation, e.g. `let x: Option[int] = None;`"),
                                ),
                                InferOriginKind::Ok => (
                                    "E181",
                                    "cannot infer missing type parameter for Ok",
                                    Some("add a type annotation, e.g. `let r: Result[int, str] = Ok(1);`"),
                                ),
                                InferOriginKind::Err => (
                                    "E181",
                                    "cannot infer missing type parameter for Err",
                                    Some("add a type annotation, e.g. `let r: Result[int, str] = Err(\"x\");`"),
                                ),
                                InferOriginKind::General => (
                                    "E300",
                                    "cannot infer the type of this variable",
                                    Some("add a type annotation: `let x: int = ...`"),
                                ),
                            };
                            diags.push(Diagnostic {
                                code,
                                msg: msg.to_string(),
                                span: sp,
                                hint: hint.map(|s| s.to_string()),
                                file: file.to_string(),
                            });
                        }
                    }
                    kind => kind.visit_children(|child| stack.push(child)),
                }
            }
            t_err
        };

        for (_, loc) in self.body.locals.iter_mut() {
            loc.ty = zonk(self.prog, &mut self.unifier, self.diags, self.file, loc.ty, loc.span);
        }
        for (_, expr) in self.body.exprs.iter_mut() {
            let sp = expr.span;
            expr.ty = zonk(self.prog, &mut self.unifier, self.diags, self.file, expr.ty, sp);
            match &mut expr.kind {
                HirExprKind::Cast { target, .. } => {
                    *target = zonk(self.prog, &mut self.unifier, self.diags, self.file, *target, sp);
                }
                HirExprKind::ArrayLit { elem_ty, .. }
                | HirExprKind::ArrayRepeat { elem_ty, .. } => {
                    *elem_ty = zonk(self.prog, &mut self.unifier, self.diags, self.file, *elem_ty, sp);
                }
                HirExprKind::MapNew { key_ty, val_ty } => {
                    *key_ty = zonk(self.prog, &mut self.unifier, self.diags, self.file, *key_ty, sp);
                    *val_ty = zonk(self.prog, &mut self.unifier, self.diags, self.file, *val_ty, sp);
                }
                _ => {}
            }
        }
        for (_, pat) in self.body.pats.iter_mut() {
            pat.ty = zonk(self.prog, &mut self.unifier, self.diags, self.file, pat.ty, pat.span);
        }

        // Deferred post-zonk checks: local Map annotations, casts, and MapNew (including nested).
        // Deduplicate by span containment (a `let` span encloses its `Map.new()` initializer,
        // while two separate maps on the same line have disjoint spans).
        let mut reported_map_keys: Vec<(TyId, Span)> = Vec::new();
        let already_reported = |reported: &[(TyId, Span)], k: TyId, sp: Span| {
            reported.iter().any(|&(rk, rsp)| {
                rk == k
                    && ((rsp.start <= sp.start && sp.end <= rsp.end)
                        || (sp.start <= rsp.start && rsp.end <= sp.end))
            })
        };
        let map_ty_checks = std::mem::take(&mut self.pending_map_ty_checks);
        let map_news = std::mem::take(&mut self.pending_map_news);
        for (raw_ty, sp) in map_ty_checks {
            let ty = self.unifier.deep_resolve(&mut self.prog.types, raw_ty, &mut memo);
            for k in find_unhashable_map_keys(self.prog, ty) {
                if !already_reported(&reported_map_keys, k, sp) {
                    reported_map_keys.push((k, sp));
                    let ks = self.prog.format_ty(k);
                    self.err(
                        "E103",
                        format!("type '{}' cannot be used as a Map key", ks),
                        sp,
                        Some("keys must be int, str, bool, (), or hashable structs/enums (no float)"),
                    );
                }
            }
        }
        for (eid, sp) in map_news {
            let mty = self.body.exprs[eid].ty;
            for k in find_unhashable_map_keys(self.prog, mty) {
                if !already_reported(&reported_map_keys, k, sp) {
                    reported_map_keys.push((k, sp));
                    let ks = self.prog.format_ty(k);
                    self.err(
                        "E103",
                        format!("type '{}' cannot be used as a Map key", ks),
                        sp,
                        Some("keys must be int, str, bool, (), or hashable structs/enums (no float)"),
                    );
                }
            }
        }
        let eq_checks = std::mem::take(&mut self.pending_eq_checks);
        for (raw_ty, sp, code) in eq_checks {
            let ty = self.unifier.deep_resolve(&mut self.prog.types, raw_ty, &mut memo);
            if ty != t_err && !self.prog.types.has_infer(ty) && !is_equatable(self.prog, ty) {
                let s = self.prog.format_ty(ty);
                let msg = if code == "E163" {
                    format!("contains/index_of is not supported for [{}]", s)
                } else {
                    format!("cannot compare {} with {}", s, s)
                };
                self.err(code, msg, sp, Some("both sides must be an equatable type"));
            }
        }
        let sort_checks = std::mem::take(&mut self.pending_sort_checks);
        for (raw_ty, sp) in sort_checks {
            let ty = self.unifier.deep_resolve(&mut self.prog.types, raw_ty, &mut memo);
            if ty != t_err
                && !self.prog.types.has_infer(ty)
                && ty != self.prog.types.int
                && ty != self.prog.types.float
                && ty != self.prog.types.str_
            {
                let s = self.prog.format_ty(ty);
                self.err("E162", format!("sort is not supported for [{}]", s), sp, None);
            }
        }
    }
}

/* ---------- Constant int & divergence helpers ---------- */

#[inline]
fn op_span_or(sp: Span) -> Span {
    sp
}

/// Iterative constant-int evaluator (O(1) Rust call stack depth).
fn const_int(e: &Expr) -> Option<i64> {
    enum Frame<'a> {
        Eval(&'a Expr),
        Neg,
        Bin(BinOp),
    }
    let mut work = vec![Frame::Eval(e)];
    let mut vals: Vec<i64> = Vec::new();
    while let Some(f) = work.pop() {
        match f {
            Frame::Eval(node) => match &node.kind {
                ExprKind::Int(v) => vals.push(*v),
                ExprKind::Unary(UnOp::Neg, x) => {
                    work.push(Frame::Neg);
                    work.push(Frame::Eval(x));
                }
                ExprKind::Binary(op, l, r, _)
                    if matches!(
                        op,
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                    ) =>
                {
                    work.push(Frame::Bin(*op));
                    work.push(Frame::Eval(r));
                    work.push(Frame::Eval(l));
                }
                _ => return None,
            },
            Frame::Neg => {
                let v = vals.pop()?;
                vals.push(v.checked_neg()?);
            }
            Frame::Bin(op) => {
                let b = vals.pop()?;
                let a = vals.pop()?;
                let r = match op {
                    BinOp::Add => a.checked_add(b)?,
                    BinOp::Sub => a.checked_sub(b)?,
                    BinOp::Mul => a.checked_mul(b)?,
                    BinOp::Div => a.checked_div(b)?,
                    BinOp::Rem => a.checked_rem(b)?,
                    _ => return None,
                };
                vals.push(r);
            }
        }
    }
    vals.pop()
}

pub(crate) fn stmts_always_return(body: &HirBody, stmts: &[StmtId]) -> bool {
    stmts.iter().any(|&sid| stmt_always_returns(body, sid))
}

pub(crate) fn stmts_diverge(body: &HirBody, stmts: &[StmtId]) -> bool {
    stmts.iter().any(|&sid| stmt_diverges(body, sid))
}

fn stmt_always_returns(body: &HirBody, sid: StmtId) -> bool {
    match &body.stmts[sid].kind {
        HirStmtKind::Return(_) => true,
        HirStmtKind::Let { init, .. } => expr_diverges(body, *init),
        HirStmtKind::Assign { target, value, .. } => {
            expr_diverges(body, *target) || expr_diverges(body, *value)
        }
        HirStmtKind::Expr(eid) => expr_diverges(body, *eid),
        HirStmtKind::If { cond, then_body, else_body, .. } => {
            expr_diverges(body, *cond)
                || else_body
                    .as_ref()
                    .is_some_and(|eb| stmts_always_return(body, then_body) && stmts_always_return(body, eb))
        }
        HirStmtKind::While { cond, .. } => expr_diverges(body, *cond),
        HirStmtKind::ForRange { from, to, .. } => {
            expr_diverges(body, *from) || expr_diverges(body, *to)
        }
        HirStmtKind::ForIter { iter, .. } => expr_diverges(body, *iter),
        HirStmtKind::Block(b) => stmts_always_return(body, b),
        HirStmtKind::Loop { body: b } => !stmts_have_break(body, b),
        HirStmtKind::Break | HirStmtKind::Continue => false,
    }
}

fn stmt_diverges(body: &HirBody, sid: StmtId) -> bool {
    match &body.stmts[sid].kind {
        HirStmtKind::Break | HirStmtKind::Continue | HirStmtKind::Return(_) => true,
        HirStmtKind::Let { init, .. } => expr_diverges(body, *init),
        HirStmtKind::Assign { target, value, .. } => {
            expr_diverges(body, *target) || expr_diverges(body, *value)
        }
        HirStmtKind::Expr(eid) => expr_diverges(body, *eid),
        HirStmtKind::If { cond, then_body, else_body, .. } => {
            expr_diverges(body, *cond)
                || else_body
                    .as_ref()
                    .is_some_and(|eb| stmts_diverge(body, then_body) && stmts_diverge(body, eb))
        }
        HirStmtKind::While { cond, .. } => expr_diverges(body, *cond),
        HirStmtKind::ForRange { from, to, .. } => {
            expr_diverges(body, *from) || expr_diverges(body, *to)
        }
        HirStmtKind::ForIter { iter, .. } => expr_diverges(body, *iter),
        HirStmtKind::Block(b) => stmts_diverge(body, b),
        HirStmtKind::Loop { body: b } => !stmts_have_break(body, b),
    }
}

fn expr_diverges(body: &HirBody, eid: ExprId) -> bool {
    match &body.exprs[eid].kind {
        HirExprKind::BuiltinCall { op: BuiltinOp::Panic | BuiltinOp::Exit, .. }
        | HirExprKind::StdlibCall { op: StdlibOp::OsExit, .. } => true,
        HirExprKind::Unary { expr, .. }
        | HirExprKind::IntToFloat(expr)
        | HirExprKind::Cast { expr, .. }
        | HirExprKind::FieldAccess { base: expr, .. }
        | HirExprKind::Try { expr, .. } => expr_diverges(body, *expr),
        HirExprKind::Binary { op: BinOp::And | BinOp::Or, lhs, .. } => expr_diverges(body, *lhs),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs }
        | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
            expr_diverges(body, *lhs) || expr_diverges(body, *rhs)
        }
        HirExprKind::FnCall { args, .. }
        | HirExprKind::BuiltinCall { args, .. }
        | HirExprKind::StdlibCall { args, .. } => args.iter().any(|&a| expr_diverges(body, a)),
        HirExprKind::MethodCall { recv, args, .. } => {
            expr_diverges(body, *recv) || args.iter().any(|&a| expr_diverges(body, a))
        }
        HirExprKind::StructConstruct { fields, .. }
        | HirExprKind::EnumConstruct { fields, .. } => {
            fields.iter().any(|&(_, fe)| expr_diverges(body, fe))
        }
        HirExprKind::ArrayLit { elems, .. } => elems.iter().any(|&el| expr_diverges(body, el)),
        HirExprKind::Block { stmts, tail } => {
            stmts_diverge(body, stmts) || tail.is_some_and(|t| expr_diverges(body, t))
        }
        HirExprKind::If { cond, then_stmts, then_tail, else_expr, .. } => {
            if expr_diverges(body, *cond) {
                return true;
            }
            match else_expr {
                Some(eb) => {
                    let then_div = stmts_diverge(body, then_stmts)
                        || then_tail.is_some_and(|t| expr_diverges(body, t));
                    then_div && expr_diverges(body, *eb)
                }
                None => false,
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            if expr_diverges(body, *scrutinee) {
                return true;
            }
            // Exhaustiveness is enforced as a hard error (E187) before any match
            // reaches codegen, so all arms diverging means the match diverges.
            // A non-exhaustive match here is still rejected by E187.
            !arms.is_empty() && arms.iter().all(|a| expr_diverges(body, a.body))
        }
        _ => false,
    }
}

fn stmts_have_break(body: &HirBody, stmts: &[StmtId]) -> bool {
    stmts.iter().any(|&sid| match &body.stmts[sid].kind {
        HirStmtKind::Break => true,
        HirStmtKind::Let { init, .. } => expr_has_break(body, *init),
        HirStmtKind::Assign { target, value, .. } => {
            expr_has_break(body, *target) || expr_has_break(body, *value)
        }
        HirStmtKind::Expr(e) | HirStmtKind::Return(Some(e)) => expr_has_break(body, *e),
        HirStmtKind::If { cond, then_body, else_body, .. } => {
            expr_has_break(body, *cond)
                || stmts_have_break(body, then_body)
                || else_body.as_ref().is_some_and(|eb| stmts_have_break(body, eb))
        }
        HirStmtKind::Block(b) => stmts_have_break(body, b),
        // Loop headers execute at the enclosing loop depth; inner loop bodies target the inner loop.
        HirStmtKind::While { cond, .. } => expr_has_break(body, *cond),
        HirStmtKind::ForRange { from, to, .. } => {
            expr_has_break(body, *from) || expr_has_break(body, *to)
        }
        HirStmtKind::ForIter { iter, .. } => expr_has_break(body, *iter),
        HirStmtKind::Loop { .. } | HirStmtKind::Continue | HirStmtKind::Return(None) => false,
    })
}

fn expr_has_break(body: &HirBody, eid: ExprId) -> bool {
    match &body.exprs[eid].kind {
        HirExprKind::Block { stmts, tail } => {
            stmts_have_break(body, stmts) || tail.is_some_and(|t| expr_has_break(body, t))
        }
        HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
            expr_has_break(body, *cond)
                || stmts_have_break(body, then_stmts)
                || then_tail.is_some_and(|t| expr_has_break(body, t))
                || else_expr.is_some_and(|e| expr_has_break(body, e))
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_has_break(body, *scrutinee)
                || arms.iter().any(|a| {
                    a.guard.is_some_and(|g| expr_has_break(body, g))
                        || expr_has_break(body, a.body)
                })
        }
        HirExprKind::Unary { expr, .. }
        | HirExprKind::IntToFloat(expr)
        | HirExprKind::Cast { expr, .. }
        | HirExprKind::FieldAccess { base: expr, .. }
        | HirExprKind::Try { expr, .. } => expr_has_break(body, *expr),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs }
        | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
            expr_has_break(body, *lhs) || expr_has_break(body, *rhs)
        }
        HirExprKind::FnCall { args, .. }
        | HirExprKind::BuiltinCall { args, .. }
        | HirExprKind::StdlibCall { args, .. } => args.iter().any(|&a| expr_has_break(body, a)),
        HirExprKind::MethodCall { recv, args, .. } => {
            expr_has_break(body, *recv) || args.iter().any(|&a| expr_has_break(body, a))
        }
        HirExprKind::StructConstruct { fields, .. }
        | HirExprKind::EnumConstruct { fields, .. } => {
            fields.iter().any(|&(_, fe)| expr_has_break(body, fe))
        }
        HirExprKind::ArrayLit { elems, .. } => elems.iter().any(|&el| expr_has_break(body, el)),
        HirExprKind::Int(_)
        | HirExprKind::Float(_)
        | HirExprKind::Str(_)
        | HirExprKind::Bool(_)
        | HirExprKind::Unit
        | HirExprKind::Local(_)
        | HirExprKind::MapNew { .. }
        | HirExprKind::ThreadSpawn { .. } => false,
    }
}
