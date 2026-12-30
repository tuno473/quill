//! Pass 4c — HIR ownership, borrow/escape, move, contract, and fusion analysis.
//!
//! Runs after monomorphization and exhaustiveness checking. All analyses operate
//! on exact `LocalId` identities (never variable names) and are fully iterative,
//! cycle-safe, and deterministic.

use super::{
    EnsuresStrategy, ExprId, FusionInfo, HirBody, HirExprKind, HirProgram, HirStmtKind, LocalId,
    MethodOp, StmtId, TyId, TyKind,
};
use std::collections::HashSet;

/// Returns `true` if `op` does not mutate its receiver.
///
/// Exhaustive over all `MethodOp` variants so new methods must classify their
/// mutability explicitly.
pub fn method_is_read_only(op: MethodOp) -> bool {
    match op {
        // str (all immutable)
        MethodOp::StrLen
        | MethodOp::StrIsEmpty
        | MethodOp::StrTrim
        | MethodOp::StrTrimStart
        | MethodOp::StrTrimEnd
        | MethodOp::StrUpper
        | MethodOp::StrLower
        | MethodOp::StrFind
        | MethodOp::StrContains
        | MethodOp::StrStartsWith
        | MethodOp::StrEndsWith
        | MethodOp::StrReplace
        | MethodOp::StrRepeat
        | MethodOp::StrSlice
        | MethodOp::StrCharAt
        | MethodOp::StrSplit
        | MethodOp::StrChars
        | MethodOp::StrCharLen
        | MethodOp::StrLines
        | MethodOp::StrToInt
        | MethodOp::StrToFloat
        | MethodOp::StrToStr => true,
        // Array
        MethodOp::ArrLen
        | MethodOp::ArrIsEmpty
        | MethodOp::ArrGet
        | MethodOp::ArrFirst
        | MethodOp::ArrLast
        | MethodOp::ArrCopy
        | MethodOp::ArrSlice
        | MethodOp::ArrJoin
        | MethodOp::ArrIndexOf
        | MethodOp::ArrContains => true,
        MethodOp::ArrPush
        | MethodOp::ArrPop
        | MethodOp::ArrClear
        | MethodOp::ArrReserve
        | MethodOp::ArrSort
        | MethodOp::ArrReverse
        | MethodOp::ArrRemove
        | MethodOp::ArrInsert => false,
        // Map
        MethodOp::MapLen
        | MethodOp::MapIsEmpty
        | MethodOp::MapHas
        | MethodOp::MapGet
        | MethodOp::MapGetOr
        | MethodOp::MapKeys
        | MethodOp::MapValues => true,
        MethodOp::MapSet | MethodOp::MapRemove | MethodOp::MapClear | MethodOp::MapReserve => false,
        // Json
        MethodOp::JsonKind
        | MethodOp::JsonIsNull
        | MethodOp::JsonLen
        | MethodOp::JsonAsInt
        | MethodOp::JsonAsFloat
        | MethodOp::JsonAsBool
        | MethodOp::JsonAsStr
        | MethodOp::JsonGet
        | MethodOp::JsonGetOr
        | MethodOp::JsonHas
        | MethodOp::JsonAt
        | MethodOp::JsonStringify
        | MethodOp::JsonPretty => true,
        MethodOp::JsonSet | MethodOp::JsonPush => false,
        // int / float / bool (all value types, read-only)
        MethodOp::IntAbs
        | MethodOp::IntToStr
        | MethodOp::IntToFloat
        | MethodOp::IntMin
        | MethodOp::IntMax
        | MethodOp::IntWrappingAdd
        | MethodOp::IntWrappingSub
        | MethodOp::IntWrappingMul
        | MethodOp::IntSaturatingAdd
        | MethodOp::IntSaturatingSub
        | MethodOp::IntSaturatingMul
        | MethodOp::FloatAbs
        | MethodOp::FloatToInt
        | MethodOp::FloatToStr
        | MethodOp::FloatRound
        | MethodOp::FloatFloor
        | MethodOp::FloatCeil
        | MethodOp::FloatFmt
        | MethodOp::BoolToStr
        // Option / Result: tag tests and payload getters never mutate the receiver.
        | MethodOp::OptIsSome
        | MethodOp::OptIsNone
        | MethodOp::OptUnwrap
        | MethodOp::OptExpect
        | MethodOp::OptUnwrapOr
        | MethodOp::OptOkOr
        | MethodOp::ResIsOk
        | MethodOp::ResIsErr
        | MethodOp::ResUnwrap
        | MethodOp::ResExpect
        | MethodOp::ResUnwrapErr
        | MethodOp::ResUnwrapOr
        | MethodOp::ResOk
        | MethodOp::ResErr => true,
    }
}

/// Returns `true` if values of type `ty` carry heap-owned reference counts.
pub fn is_owned_ty(prog: &HirProgram, ty: TyId) -> bool {
    match prog.types.get(ty) {
        TyKind::Str
        | TyKind::Array(_)
        | TyKind::Map(_, _)
        | TyKind::Json
        | TyKind::Struct(_)
        | TyKind::Enum(_)
        | TyKind::Option(_)
        | TyKind::Result(_, _) => true,
        TyKind::Int
        | TyKind::Float
        | TyKind::Bool
        | TyKind::Unit
        | TyKind::Never
        | TyKind::Infer(_)
        | TyKind::Param(_)
        | TyKind::Error
        | TyKind::Fn { .. }
        | TyKind::GenericStruct { .. }
        | TyKind::GenericEnum { .. } => false,
    }
}

/// Run all Pass 4c analyses on `prog`.
pub fn analyze_program(prog: &mut HirProgram) {
    let fn_ids: Vec<_> = prog.fns.iter().map(|(fid, _)| fid).collect();
    for fid in fn_ids {
        if prog.fns[fid].body.is_none() {
            prog.fns[fid].ensures_strategy = EnsuresStrategy::None;
            prog.fns[fid].borrow = vec![false; prog.fns[fid].param_sigs.len()];
            continue;
        }
        let export = prog.fns[fid].export;
        let params = prog.fns[fid].params.clone();
        let ensures = prog.fns[fid].ensures.clone();
        let mut body = prog.fns[fid].body.take().unwrap();

        // 1. EnsuresStrategy.
        let ensures_locals = collect_expr_locals(&body, &ensures);
        let strategy = compute_ensures_strategy(&body, &ensures);

        // 2. Parameter borrow / escape analysis.
        let borrow = compute_param_borrows(prog, &body, export, &params);
        for (i, &lp) in params.iter().enumerate() {
            body.locals[lp].borrowed = borrow[i];
        }

        // 3. Move plan & tail move plan.
        body.move_plan.clear();
        body.tail_move_plan.clear();
        compute_move_plan(prog, &mut body, &ensures_locals);

        // 4. Fusion plan (`if m.has(k) { ... m[k] ... }`).
        body.fusion_plan.clear();
        compute_fusion_plan(prog, &mut body);

        prog.fns[fid].ensures_strategy = strategy;
        prog.fns[fid].borrow = borrow;
        prog.fns[fid].body = Some(body);
    }
}

fn compute_ensures_strategy(body: &HirBody, ensures: &[ExprId]) -> EnsuresStrategy {
    if ensures.is_empty() {
        return EnsuresStrategy::None;
    }
    if has_any_return(body) {
        return EnsuresStrategy::Inline;
    }
    // A shared epilogue consults the function-wide `moved_locals` set, which
    // includes moves that only happen after an early `?` exit; deferring root
    // releases there leaks locals on the failure path (M-1). Inline ensures at
    // each exit keeps cleanup path-aware.
    if body_has_try(body) {
        return EnsuresStrategy::Inline;
    }
    EnsuresStrategy::SingleEpilogue
}

/// Returns `true` if any expression in the body is a `?` propagation node.
fn body_has_try(body: &HirBody) -> bool {
    body.exprs
        .iter()
        .any(|(_, e)| matches!(e.kind, HirExprKind::Try { .. }))
}

fn has_any_return(body: &HirBody) -> bool {
    let mut stack: Vec<StmtId> = body.root_stmts.clone();
    let mut seen_s = HashSet::new();
    while let Some(sid) = stack.pop() {
        if !seen_s.insert(sid) {
            continue;
        }
        match &body.stmts[sid].kind {
            HirStmtKind::Return(_) => return true,
            HirStmtKind::While { body: b, .. }
            | HirStmtKind::ForRange { body: b, .. }
            | HirStmtKind::ForIter { body: b, .. }
            | HirStmtKind::Loop { body: b }
            | HirStmtKind::Block(b) => stack.extend_from_slice(b),
            HirStmtKind::If { then_body, else_body, .. } => {
                stack.extend_from_slice(then_body);
                if let Some(eb) = else_body {
                    stack.extend_from_slice(eb);
                }
            }
            HirStmtKind::Let { .. }
            | HirStmtKind::Assign { .. }
            | HirStmtKind::Expr(_)
            | HirStmtKind::Break
            | HirStmtKind::Continue => {}
        }
    }
    // Also check nested expression blocks/ifs inside any expr.
    for (_, expr) in body.exprs.iter() {
        match &expr.kind {
            HirExprKind::If { then_stmts, .. } => {
                for &s in then_stmts {
                    if stmt_tree_has_return(body, s) {
                        return true;
                    }
                }
            }
            HirExprKind::Block { stmts, .. } => {
                for &s in stmts {
                    if stmt_tree_has_return(body, s) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn stmt_tree_has_return(body: &HirBody, root: StmtId) -> bool {
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(sid) = stack.pop() {
        if !seen.insert(sid) {
            continue;
        }
        match &body.stmts[sid].kind {
            HirStmtKind::Return(_) => return true,
            HirStmtKind::While { body: b, .. }
            | HirStmtKind::ForRange { body: b, .. }
            | HirStmtKind::ForIter { body: b, .. }
            | HirStmtKind::Loop { body: b }
            | HirStmtKind::Block(b) => stack.extend_from_slice(b),
            HirStmtKind::If { then_body, else_body, .. } => {
                stack.extend_from_slice(then_body);
                if let Some(eb) = else_body {
                    stack.extend_from_slice(eb);
                }
            }
            HirStmtKind::Let { .. }
            | HirStmtKind::Assign { .. }
            | HirStmtKind::Expr(_)
            | HirStmtKind::Break
            | HirStmtKind::Continue => {}
        }
    }
    false
}

fn compute_param_borrows(
    prog: &HirProgram,
    body: &HirBody,
    export: bool,
    params: &[LocalId],
) -> Vec<bool> {
    if export || params.is_empty() {
        return vec![false; params.len()];
    }
    let mut escaped: HashSet<LocalId> = HashSet::new();
    let param_set: HashSet<LocalId> = params.iter().copied().collect();

    let mark_expr_escaped = |body: &HirBody, root: ExprId, escaped: &mut HashSet<LocalId>| {
        if let HirExprKind::Local(lid) = body.exprs[root].kind {
            if param_set.contains(&lid) {
                escaped.insert(lid);
            }
        }
    };

    // Any direct escape position marks the LocalId as escaping.
    for (_, expr) in body.exprs.iter() {
        match &expr.kind {
            HirExprKind::FnCall { args, .. }
            | HirExprKind::BuiltinCall { args, .. }
            | HirExprKind::StdlibCall { args, .. } => {
                for &a in args {
                    mark_expr_escaped(body, a, &mut escaped);
                }
            }
            HirExprKind::MethodCall { recv, op, args, .. } => {
                if !method_is_read_only(*op) || *op == MethodOp::StrToStr {
                    mark_expr_escaped(body, *recv, &mut escaped);
                }
                for (idx, &a) in args.iter().enumerate() {
                    // `MapGetOr` / `JsonGetOr` arg 1 can be returned directly; all args escape.
                    let _ = idx;
                    mark_expr_escaped(body, a, &mut escaped);
                }
            }
            HirExprKind::StructConstruct { fields, .. }
            | HirExprKind::EnumConstruct { fields, .. } => {
                for &(_, fe) in fields {
                    mark_expr_escaped(body, fe, &mut escaped);
                }
            }
            HirExprKind::ArrayLit { elems, .. } => {
                for &el in elems {
                    mark_expr_escaped(body, el, &mut escaped);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => {
                mark_expr_escaped(body, *value, &mut escaped);
            }
            HirExprKind::If { then_tail, else_expr, .. } => {
                if let Some(t) = then_tail {
                    mark_expr_escaped(body, *t, &mut escaped);
                }
                if let Some(e) = else_expr {
                    mark_expr_escaped(body, *e, &mut escaped);
                }
            }
            HirExprKind::Block { tail: Some(t), .. } => {
                mark_expr_escaped(body, *t, &mut escaped);
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    mark_expr_escaped(body, arm.body, &mut escaped);
                }
            }
            _ => {}
        }
    }
    for (_, stmt) in body.stmts.iter() {
        match &stmt.kind {
            HirStmtKind::Let { init, .. } => mark_expr_escaped(body, *init, &mut escaped),
            HirStmtKind::Assign { target, value, .. } => {
                mark_expr_escaped(body, *value, &mut escaped);
                // Mutating through a param's index or field doesn't reassign the param itself,
                // except direct target mutation is impossible for immutable params.
                let _ = target;
            }
            HirStmtKind::Return(Some(e)) => mark_expr_escaped(body, *e, &mut escaped),
            _ => {}
        }
    }
    if let Some(t) = body.tail {
        mark_expr_escaped(body, t, &mut escaped);
    }

    params
        .iter()
        .map(|&lp| is_owned_ty(prog, body.locals[lp].ty) && !escaped.contains(&lp))
        .collect()
}

pub(crate) fn collect_expr_locals(body: &HirBody, roots: &[ExprId]) -> HashSet<LocalId> {
    let mut out = HashSet::new();
    let mut estk = roots.to_vec();
    let mut sstk: Vec<StmtId> = Vec::new();
    let mut seen_e = HashSet::new();
    let mut seen_s = HashSet::new();
    while !estk.is_empty() || !sstk.is_empty() {
        while let Some(eid) = estk.pop() {
            if !body.exprs.contains(eid) || !seen_e.insert(eid) {
                continue;
            }
            match &body.exprs[eid].kind {
                HirExprKind::Local(l) => {
                    out.insert(*l);
                }
                HirExprKind::Unary { expr, .. }
                | HirExprKind::IntToFloat(expr)
                | HirExprKind::Cast { expr, .. }
                | HirExprKind::FieldAccess { base: expr, .. }
                | HirExprKind::Try { expr, .. } => estk.push(*expr),
                HirExprKind::Binary { lhs, rhs, .. }
                | HirExprKind::Index { base: lhs, index: rhs }
                | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                    estk.push(*lhs);
                    estk.push(*rhs);
                }
                HirExprKind::FnCall { args, .. }
                | HirExprKind::BuiltinCall { args, .. }
                | HirExprKind::StdlibCall { args, .. } => estk.extend_from_slice(args),
                HirExprKind::MethodCall { recv, args, .. } => {
                    estk.push(*recv);
                    estk.extend_from_slice(args);
                }
                HirExprKind::StructConstruct { fields, .. }
                | HirExprKind::EnumConstruct { fields, .. } => {
                    for &(_, fe) in fields {
                        estk.push(fe);
                    }
                }
                HirExprKind::ArrayLit { elems, .. } => estk.extend_from_slice(elems),
                HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                    estk.push(*cond);
                    sstk.extend_from_slice(then_stmts);
                    if let Some(t) = then_tail {
                        estk.push(*t);
                    }
                    if let Some(e) = else_expr {
                        estk.push(*e);
                    }
                }
                HirExprKind::Match { scrutinee, arms } => {
                    estk.push(*scrutinee);
                    for arm in arms {
                        if let Some(g) = arm.guard {
                            estk.push(g);
                        }
                        estk.push(arm.body);
                    }
                }
                HirExprKind::Block { stmts, tail } => {
                    sstk.extend_from_slice(stmts);
                    if let Some(t) = tail {
                        estk.push(*t);
                    }
                }
                _ => {}
            }
        }
        while let Some(sid) = sstk.pop() {
            if !body.stmts.contains(sid) || !seen_s.insert(sid) {
                continue;
            }
            match &body.stmts[sid].kind {
                HirStmtKind::Let { local, init } => {
                    out.insert(*local);
                    estk.push(*init);
                }
                HirStmtKind::Assign { target, value, .. } => {
                    estk.push(*target);
                    estk.push(*value);
                }
                HirStmtKind::Expr(e) | HirStmtKind::Return(Some(e)) => estk.push(*e),
                HirStmtKind::While { cond, body: b } => {
                    estk.push(*cond);
                    sstk.extend_from_slice(b);
                }
                HirStmtKind::ForRange { local, from, to, body: b, .. } => {
                    out.insert(*local);
                    estk.push(*from);
                    estk.push(*to);
                    sstk.extend_from_slice(b);
                }
                HirStmtKind::ForIter { local, iter, body: b } => {
                    out.insert(*local);
                    estk.push(*iter);
                    sstk.extend_from_slice(b);
                }
                HirStmtKind::Loop { body: b } | HirStmtKind::Block(b) => sstk.extend_from_slice(b),
                HirStmtKind::If { cond, then_body, else_body } => {
                    estk.push(*cond);
                    sstk.extend_from_slice(then_body);
                    if let Some(eb) = else_body {
                        sstk.extend_from_slice(eb);
                    }
                }
                HirStmtKind::Return(None) | HirStmtKind::Break | HirStmtKind::Continue => {}
            }
        }
    }
    out
}

fn collect_stmt_locals(body: &HirBody, root: StmtId, out: &mut HashSet<LocalId>) {
    let mut sstk = vec![root];
    let mut seen_s = HashSet::new();
    let mut estk = Vec::new();
    while let Some(sid) = sstk.pop() {
        if !body.stmts.contains(sid) || !seen_s.insert(sid) {
            continue;
        }
        match &body.stmts[sid].kind {
            HirStmtKind::Let { local, init } => {
                out.insert(*local);
                estk.push(*init);
            }
            HirStmtKind::Assign { target, value, .. } => {
                estk.push(*target);
                estk.push(*value);
            }
            HirStmtKind::Expr(e) | HirStmtKind::Return(Some(e)) => estk.push(*e),
            HirStmtKind::While { cond, body: b } => {
                estk.push(*cond);
                sstk.extend_from_slice(b);
            }
            HirStmtKind::ForRange { local, from, to, body: b, .. } => {
                out.insert(*local);
                estk.push(*from);
                estk.push(*to);
                sstk.extend_from_slice(b);
            }
            HirStmtKind::ForIter { local, iter, body: b } => {
                out.insert(*local);
                estk.push(*iter);
                sstk.extend_from_slice(b);
            }
            HirStmtKind::Loop { body: b } | HirStmtKind::Block(b) => sstk.extend_from_slice(b),
            HirStmtKind::If { cond, then_body, else_body } => {
                estk.push(*cond);
                sstk.extend_from_slice(then_body);
                if let Some(eb) = else_body {
                    sstk.extend_from_slice(eb);
                }
            }
            HirStmtKind::Return(None) | HirStmtKind::Break | HirStmtKind::Continue => {}
        }
    }
    let expr_locals = collect_expr_locals(body, &estk);
    out.extend(expr_locals);
}

/// Compute straight-line last-use move opportunities in `root_stmts` and `tail`.
fn compute_move_plan(prog: &HirProgram, body: &mut HirBody, ensures_locals: &HashSet<LocalId>) {
    let root_stmts = body.root_stmts.clone();
    let tail = body.tail;

    // Reverse scan: `live` holds locals referenced strictly after position i.
    let n = root_stmts.len();
    let mut stmt_locals: Vec<HashSet<LocalId>> = Vec::with_capacity(n);
    for &sid in &root_stmts {
        let mut set = HashSet::new();
        collect_stmt_locals(body, sid, &mut set);
        stmt_locals.push(set);
    }
    let mut live: HashSet<LocalId> = tail
        .map(|t| collect_expr_locals(body, &[t]))
        .unwrap_or_default();
    let mut moves: Vec<(StmtId, LocalId)> = Vec::new();
    for i in (0..n).rev() {
        let sid = root_stmts[i];
        match body.stmts[sid].kind {
            HirStmtKind::Let { init, .. } => {
                if let HirExprKind::Local(src) = body.exprs[init].kind {
                    if can_move_local(prog, body, src, ensures_locals)
                        && !live.contains(&src)
                    {
                        moves.push((sid, src));
                    }
                }
            }
            HirStmtKind::Return(Some(e)) => {
                if let HirExprKind::Local(src) = body.exprs[e].kind {
                    if can_move_local(prog, body, src, ensures_locals) {
                        moves.push((sid, src));
                    }
                }
            }
            _ => {}
        }
        live.extend(stmt_locals[i].iter().copied());
    }
    for (sid, src) in moves {
        body.move_plan.entry(sid).or_default().push(src);
    }

    if let Some(t) = tail {
        if let HirExprKind::Local(src) = body.exprs[t].kind {
            if can_move_local(prog, body, src, ensures_locals) {
                body.tail_move_plan.push(src);
            }
        }
    }
}

fn can_move_local(
    prog: &HirProgram,
    body: &HirBody,
    lid: LocalId,
    ensures_locals: &HashSet<LocalId>,
) -> bool {
    let info = &body.locals[lid];
    is_owned_ty(prog, info.ty) && !info.borrowed && !ensures_locals.contains(&lid)
}

/// Detect `if m.has(k) { ... m[k] ... }` patterns safe for single-lookup fusion.
fn compute_fusion_plan(prog: &HirProgram, body: &mut HirBody) {
    let stmt_ids: Vec<StmtId> = body.stmts.iter().map(|(sid, _)| sid).collect();
    for sid in stmt_ids {
        let HirStmtKind::If { cond, then_body, .. } = &body.stmts[sid].kind else {
            continue;
        };
        let HirExprKind::MethodCall { recv, op: MethodOp::MapHas, args, .. } =
            &body.exprs[*cond].kind
        else {
            continue;
        };
        if args.len() != 1 {
            continue;
        }
        let HirExprKind::Local(map_local) = body.exprs[*recv].kind else {
            continue;
        };
        let TyKind::Map(_, val_ty) = *prog.types.get(body.locals[map_local].ty) else {
            continue;
        };
        let key_expr = args[0];
        if !is_pure_key_expr(body, key_expr) {
            continue;
        }
        let key_locals = collect_expr_locals(body, &[key_expr]);
        if then_body_allows_fusion(body, then_body, map_local, key_expr, &key_locals) {
            body.fusion_plan.insert(
                sid,
                FusionInfo { map_local, key_expr, val_ty },
            );
        }
    }
}

pub(crate) fn is_pure_key_expr(body: &HirBody, eid: ExprId) -> bool {
    match &body.exprs[eid].kind {
        HirExprKind::Local(_)
        | HirExprKind::Int(_)
        | HirExprKind::Bool(_)
        | HirExprKind::Str(_)
        | HirExprKind::Unit => true,
        // Pure arithmetic/comparison expressions over pure keys (e.g. i % 1000).
        // They have no side effects and read no mutable state; the body check
        // rejects assignments to any local the key expression mentions.
        HirExprKind::Unary { expr, .. } => is_pure_key_expr(body, *expr),
        HirExprKind::Binary { lhs, rhs, .. } => {
            is_pure_key_expr(body, *lhs) && is_pure_key_expr(body, *rhs)
        }
        _ => false,
    }
}

/// Structural equality of two pure-key HIR expressions. Used to match the
/// fused lookup index against the key evaluated by the enclosing has().
pub(crate) fn expr_matches_key(body: &HirBody, a: ExprId, b: ExprId) -> bool {
    match (&body.exprs[a].kind, &body.exprs[b].kind) {
        (HirExprKind::Local(la), HirExprKind::Local(lb)) => la == lb,
        (HirExprKind::Int(na), HirExprKind::Int(nb)) => na == nb,
        (HirExprKind::Bool(ba), HirExprKind::Bool(bb)) => ba == bb,
        (HirExprKind::Str(sa), HirExprKind::Str(sb)) => sa == sb,
        (HirExprKind::Unit, HirExprKind::Unit) => true,
        (
            HirExprKind::Unary { op: oa, expr: ea },
            HirExprKind::Unary { op: ob, expr: eb },
        ) => oa == ob && expr_matches_key(body, *ea, *eb),
        (
            HirExprKind::Binary { op: oa, lhs: la, rhs: ra, .. },
            HirExprKind::Binary { op: ob, lhs: lb, rhs: rb, .. },
        ) => oa == ob && expr_matches_key(body, *la, *lb) && expr_matches_key(body, *ra, *rb),
        _ => false,
    }
}

fn then_body_allows_fusion(
    body: &HirBody,
    then_body: &[StmtId],
    map_local: LocalId,
    key_expr: ExprId,
    key_locals: &HashSet<LocalId>,
) -> bool {
    let mut found_lookup = false;
    let mut sstk: Vec<StmtId> = then_body.to_vec();
    let mut estk: Vec<ExprId> = Vec::new();
    let mut seen_s = HashSet::new();
    let mut seen_e = HashSet::new();

    while !sstk.is_empty() || !estk.is_empty() {
        while let Some(sid) = sstk.pop() {
            if !seen_s.insert(sid) {
                continue;
            }
            match &body.stmts[sid].kind {
                HirStmtKind::Return(_) => return false,
                HirStmtKind::Assign { target, value, .. } => {
                    match body.exprs[*target].kind {
                        HirExprKind::Local(lid) => {
                            if lid == map_local || key_locals.contains(&lid) {
                                return false;
                            }
                        }
                        HirExprKind::Index { .. } | HirExprKind::FieldAccess { .. } => return false,
                        _ => return false,
                    }
                    estk.push(*value);
                }
                HirStmtKind::Let { init, .. } => estk.push(*init),
                HirStmtKind::Expr(e) => estk.push(*e),
                HirStmtKind::While { cond, body: b } => {
                    estk.push(*cond);
                    sstk.extend_from_slice(b);
                }
                HirStmtKind::ForRange { from, to, body: b, .. } => {
                    estk.push(*from);
                    estk.push(*to);
                    sstk.extend_from_slice(b);
                }
                HirStmtKind::ForIter { iter, body: b, .. } => {
                    estk.push(*iter);
                    sstk.extend_from_slice(b);
                }
                HirStmtKind::Loop { body: b } | HirStmtKind::Block(b) => sstk.extend_from_slice(b),
                HirStmtKind::If { cond, then_body: tb, else_body: eb } => {
                    estk.push(*cond);
                    sstk.extend_from_slice(tb);
                    if let Some(eb) = eb {
                        sstk.extend_from_slice(eb);
                    }
                }
                HirStmtKind::Break | HirStmtKind::Continue => {}
            }
        }

        while let Some(eid) = estk.pop() {
            if !seen_e.insert(eid) {
                continue;
            }
            match &body.exprs[eid].kind {
                HirExprKind::Try { .. } | HirExprKind::FnCall { .. } => return false,
                HirExprKind::MethodCall { recv, op, args, .. } => {
                    if !method_is_read_only(*op) {
                        return false;
                    }
                    estk.push(*recv);
                    estk.extend_from_slice(args);
                }
                HirExprKind::Index { base, index } => {
                    if matches!(body.exprs[*base].kind, HirExprKind::Local(l) if l == map_local)
                        && expr_matches_key(body, *index, key_expr)
                    {
                        found_lookup = true;
                    }
                    estk.push(*base);
                    estk.push(*index);
                }
                HirExprKind::Unary { expr, .. }
                | HirExprKind::IntToFloat(expr)
                | HirExprKind::Cast { expr, .. }
                | HirExprKind::FieldAccess { base: expr, .. } => estk.push(*expr),
                HirExprKind::Binary { lhs, rhs, .. }
                | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                    estk.push(*lhs);
                    estk.push(*rhs);
                }
                HirExprKind::BuiltinCall { args, .. } | HirExprKind::StdlibCall { args, .. } => {
                    estk.extend_from_slice(args);
                }
                HirExprKind::StructConstruct { fields, .. }
                | HirExprKind::EnumConstruct { fields, .. } => {
                    for &(_, fe) in fields {
                        estk.push(fe);
                    }
                }
                HirExprKind::ArrayLit { elems, .. } => estk.extend_from_slice(elems),
                HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                    estk.push(*cond);
                    sstk.extend_from_slice(then_stmts);
                    if let Some(t) = then_tail {
                        estk.push(*t);
                    }
                    if let Some(e) = else_expr {
                        estk.push(*e);
                    }
                }
                HirExprKind::Match { scrutinee, arms } => {
                    estk.push(*scrutinee);
                    for arm in arms {
                        if let Some(g) = arm.guard {
                            estk.push(g);
                        }
                        estk.push(arm.body);
                    }
                }
                HirExprKind::Block { stmts, tail } => {
                    sstk.extend_from_slice(stmts);
                    if let Some(t) = tail {
                        estk.push(*t);
                    }
                }
                _ => {}
            }
        }
    }
    found_lookup
}
