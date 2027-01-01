//! Independent structural and semantic verifier for Quill's Typed HIR.
//!
//! Runs after Pass 3 (`check_bodies`) and verifies invariants independently of
//! the type checker:
//! - All Pass 1–2 header invariants (`verify_hir_headers`).
//! - Function/body consistency (`has_body`, `params`, `requires`, `ensures`, `tail`).
//! - Zero `TyKind::Infer`, zero `TyKind::Error`, and zero `TyKind::Param` anywhere in HIR.
//! - Arena bounds, self-ID equality, and unified iterative DAG acyclicity on
//!   `ExprId`, `StmtId`, and `PatId` graphs.
//! - Independent typing checks for every `HirExprKind`, `HirStmtKind`, and `HirPatKind`
//!   (including receiver types for all `MethodOp`s, compound assigns, lvalue mutability,
//!   loop-only `break`/`continue`, and `Binary` with `Never`).
//! - No `HirExprKind::Try` or `HirStmtKind::Return` inside `requires`/`ensures`
//!   (including nested blocks/ifs).
//! - Fully iterative traversal throughout (zero recursion, O(1) Rust call stack depth).

use super::resolve::{is_equatable, is_hashable};
use super::{
    verify_hir_headers, ArenaId, BuiltinOp, EnumId, ExprId, HirAdt, HirBody, HirExprKind,
    HirPatKind, HirProgram, HirStmtKind, HirVariantFields, LocalId, MethodOp, MonoAdtKind, PatId, StdlibOp,
    StmtId, StructId, TyId, TyKind,
};
use crate::ast::{BinOp, UnOp};
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::HashSet;
use std::fmt;

/// Structured invariant violation reported by `verify_hir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirVerifyError {
    pub file: String,
    pub location: String,
    pub span: Option<Span>,
    pub message: String,
}

impl HirVerifyError {
    fn new(
        file: impl Into<String>,
        location: impl Into<String>,
        span: Option<Span>,
        message: impl Into<String>,
    ) -> Self {
        HirVerifyError {
            file: file.into(),
            location: location.into(),
            span,
            message: message.into(),
        }
    }

    pub fn to_diagnostic(&self, fallback_file: &str) -> Diagnostic {
        let f = if self.file.is_empty() { fallback_file } else { self.file.as_str() };
        Diagnostic {
            code: "E999",
            msg: format!("internal HIR verification error in {}: {}", self.location, self.message),
            span: self.span.unwrap_or(Span { start: 0, end: 0, line: 1, col: 1 }),
            hint: None,
            file: f.to_string(),
        }
    }
}

impl fmt::Display for HirVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(sp) => write!(f, "{} ({}:{}): {}", self.location, sp.line, sp.col, self.message),
            None => write!(f, "{}: {}", self.location, self.message),
        }
    }
}

/// Independently verify all structural and semantic invariants of `prog`.
pub fn verify_hir(prog: &HirProgram) -> Result<(), Vec<HirVerifyError>> {
    let mut errs = Vec::new();

    // 1. Header invariants from Passes 1–2.
    if let Err(hdr_errs) = verify_hir_headers(prog) {
        for e in hdr_errs {
            errs.push(HirVerifyError::new("", "headers", None, e));
        }
    }

    // 1b. Independent by-value recursive type cycle check.
    verify_no_by_value_cycles(prog, &mut errs);

    // 1c. Independent Map key hashability check across headers and bodies.
    let mut map_keys_ok = vec![false; prog.types.len()];
    for (_, s) in prog.structs.iter() {
        let file = prog.modules.get(s.module).map(|m| m.file.as_str()).unwrap_or("");
        let loc = format!("struct {}", s.name);
        for f in &s.fields {
            verify_map_keys_in_ty(
                prog,
                f.ty,
                &mut map_keys_ok,
                file,
                &loc,
                Some(f.span),
                &format!("field {}", f.name),
                &mut errs,
            );
        }
    }
    for (_, e) in prog.enums.iter() {
        let file = prog.modules.get(e.module).map(|m| m.file.as_str()).unwrap_or("");
        let loc = format!("enum {}", e.name);
        for v in &e.variants {
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    for (j, &t) in ts.iter().enumerate() {
                        verify_map_keys_in_ty(
                            prog,
                            t,
                            &mut map_keys_ok,
                            file,
                            &loc,
                            Some(v.span),
                            &format!("variant {}[{}]", v.name, j),
                            &mut errs,
                        );
                    }
                }
                HirVariantFields::Named(fs) => {
                    for f in fs {
                        verify_map_keys_in_ty(
                            prog,
                            f.ty,
                            &mut map_keys_ok,
                            file,
                            &loc,
                            Some(f.span),
                            &format!("variant {}.{}", v.name, f.name),
                            &mut errs,
                        );
                    }
                }
            }
        }
    }
    for (fid, hf) in prog.fns.iter() {
        let file = prog.modules.get(hf.module).map(|m| m.file.as_str()).unwrap_or("");
        let loc = format!("fn {} ({:?})", hf.name, fid);
        for p in &hf.param_sigs {
            verify_map_keys_in_ty(
                prog,
                p.ty,
                &mut map_keys_ok,
                file,
                &loc,
                Some(p.span),
                &format!("param {}", p.name),
                &mut errs,
            );
        }
        verify_map_keys_in_ty(
            prog,
            hf.ret,
            &mut map_keys_ok,
            file,
            &loc,
            Some(hf.span),
            "ret",
            &mut errs,
        );
    }

    // 2. Per-function body invariants.
    for (fid, hf) in prog.fns.iter() {
        let file = prog
            .modules
            .get(hf.module)
            .map(|m| m.file.as_str())
            .unwrap_or("");
        let loc = format!("fn {} ({:?})", hf.name, fid);
        if hf.has_body != hf.body.is_some() {
            errs.push(HirVerifyError::new(
                file,
                &loc,
                Some(hf.span),
                format!("has_body={} != body.is_some()={}", hf.has_body, hf.body.is_some()),
            ));
            continue;
        }
        let Some(body) = &hf.body else {
            if !hf.params.is_empty() || !hf.requires.is_empty() || !hf.ensures.is_empty() {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    "body-less function must have empty params, requires, and ensures",
                ));
            }
            continue;
        };

        // Params consistency.
        if hf.params.len() != hf.param_sigs.len() {
            errs.push(HirVerifyError::new(
                file,
                &loc,
                Some(hf.span),
                format!(
                    "params.len()={} != param_sigs.len()={}",
                    hf.params.len(),
                    hf.param_sigs.len()
                ),
            ));
        }
        let mut seen_params = HashSet::new();
        for (i, &lp) in hf.params.iter().enumerate() {
            if !seen_params.insert(lp) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("duplicate param {:?}", lp),
                ));
                continue;
            }
            if !body.locals.contains(lp) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("param {:?} out of bounds", lp),
                ));
                continue;
            }
            let info = &body.locals[lp];
            if !info.is_param || info.mutable {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(info.span),
                    format!("param {:?} must have is_param=true and mutable=false", lp),
                ));
            }
            if let Some(sig) = hf.param_sigs.get(i) {
                if info.ty != sig.ty {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(info.span),
                        format!("param {:?} type {:?} != sig type {:?}", lp, info.ty, sig.ty),
                    ));
                }
            }
        }

        // Check zero Infer/Error/Param on all locals, exprs, and pats.
        for (lid, info) in body.locals.iter() {
            if info.id != lid {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(info.span),
                    format!("local {:?} self-id mismatch {:?}", lid, info.id),
                ));
            }
            check_concrete_ty(
                prog,
                info.ty,
                &mut map_keys_ok,
                false,
                file,
                &loc,
                Some(info.span),
                "local",
                &mut errs,
            );
        }
        for (_eid, expr) in body.exprs.iter() {
            check_concrete_ty(
                prog,
                expr.ty,
                &mut map_keys_ok,
                true,
                file,
                &loc,
                Some(expr.span),
                "expr",
                &mut errs,
            );
            match &expr.kind {
                HirExprKind::Cast { target, .. } => {
                    check_concrete_ty(
                        prog,
                        *target,
                        &mut map_keys_ok,
                        false,
                        file,
                        &loc,
                        Some(expr.span),
                        "cast target",
                        &mut errs,
                    );
                }
                HirExprKind::ArrayLit { elem_ty, .. }
                | HirExprKind::ArrayRepeat { elem_ty, .. } => {
                    check_concrete_ty(
                        prog,
                        *elem_ty,
                        &mut map_keys_ok,
                        false,
                        file,
                        &loc,
                        Some(expr.span),
                        "array elem_ty",
                        &mut errs,
                    );
                }
                HirExprKind::MapNew { key_ty, val_ty } => {
                    check_concrete_ty(
                        prog,
                        *key_ty,
                        &mut map_keys_ok,
                        false,
                        file,
                        &loc,
                        Some(expr.span),
                        "map key_ty",
                        &mut errs,
                    );
                    check_concrete_ty(
                        prog,
                        *val_ty,
                        &mut map_keys_ok,
                        false,
                        file,
                        &loc,
                        Some(expr.span),
                        "map val_ty",
                        &mut errs,
                    );
                }
                _ => {}
            }
        }
        for (pid, pat) in body.pats.iter() {
            check_concrete_ty(
                prog,
                pat.ty,
                &mut map_keys_ok,
                true,
                file,
                &loc,
                Some(pat.span),
                &format!("pat {:?}", pid),
                &mut errs,
            );
        }

        // Unified mutual ExprId/StmtId and PatId acyclicity checks.
        let acyclic = check_body_acyclic(body, file, &loc, &mut errs);
        check_pat_acyclic(body, file, &loc, &mut errs);

        // Requires / ensures contracts.
        for &req in &hf.requires {
            if !body.exprs.contains(req) {
                errs.push(HirVerifyError::new(file, &loc, Some(hf.span), format!("requires {:?} out of bounds", req)));
                continue;
            }
            let rty = body.exprs[req].ty;
            if rty != prog.types.bool_ && rty != prog.types.never {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(body.exprs[req].span),
                    format!("requires clause must be bool, got {}", prog.format_ty(rty)),
                ));
            }
            check_contract_restrictions(body, req, file, &loc, "requires", &mut errs);
        }
        if !hf.ensures.is_empty() {
            match body.ensures_result {
                Some(rlid) if body.locals.contains(rlid) => {
                    let rinfo = &body.locals[rlid];
                    if rinfo.ty != hf.ret || rinfo.is_param {
                        errs.push(HirVerifyError::new(
                            file,
                            &loc,
                            Some(rinfo.span),
                            "ensures_result must have function return type and is_param=false",
                        ));
                    }
                }
                _ => errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    "ensures clauses present but ensures_result is missing or out of bounds",
                )),
            }
        }
        for &ens in &hf.ensures {
            if !body.exprs.contains(ens) {
                errs.push(HirVerifyError::new(file, &loc, Some(hf.span), format!("ensures {:?} out of bounds", ens)));
                continue;
            }
            let ety = body.exprs[ens].ty;
            if ety != prog.types.bool_ && ety != prog.types.never {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(body.exprs[ens].span),
                    format!("ensures clause must be bool, got {}", prog.format_ty(ety)),
                ));
            }
            check_contract_restrictions(body, ens, file, &loc, "ensures", &mut errs);
        }

        // Safe-zero contract (H-3): every local referenced by an `ensures`
        // clause must be a parameter, the result binding, a root-scope `let`
        // local, or a binder introduced inside the clause expression itself
        // (match pattern / nested `let`). Codegen initializes the first three
        // at entry to a canonical valid zero; a body local from a nested scope
        // could not be kept valid across an early exit.
        if !hf.ensures.is_empty() {
            let mut hoisted_root: HashSet<LocalId> = HashSet::new();
            for &sid in &body.root_stmts {
                if !body.stmts.contains(sid) {
                    continue;
                }
                if let HirStmtKind::Let { local, .. } = &body.stmts[sid].kind {
                    hoisted_root.insert(*local);
                }
            }
            let contract_bound = collect_contract_bound_locals(body, &hf.ensures);
            let mut ensures_locals: Vec<LocalId> =
                crate::hir::analysis::collect_expr_locals(body, &hf.ensures)
                    .into_iter()
                    .collect();
            ensures_locals.sort_by_key(|l| l.0);
            for lid in ensures_locals {
                let allowed = body.locals.contains(lid)
                    && (hf.params.contains(&lid)
                        || body.ensures_result == Some(lid)
                        || hoisted_root.contains(&lid)
                        || contract_bound.contains(&lid));
                if !allowed {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(hf.span),
                        format!(
                            "ensures reads local {:?} that is not a parameter, result, or root `let` local",
                            lid
                        ),
                    ));
                }
            }
        }

        // Tail return compatibility.
        if let Some(tid) = body.tail {
            if !body.exprs.contains(tid) {
                errs.push(HirVerifyError::new(file, &loc, Some(hf.span), format!("tail {:?} out of bounds", tid)));
            } else {
                let tty = body.exprs[tid].ty;
                if tty != hf.ret && tty != prog.types.never {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(body.exprs[tid].span),
                        format!("body tail type {} != fn ret {}", prog.format_ty(tty), prog.format_ty(hf.ret)),
                    ));
                }
            }
        }

        // Independent expression, statement, and pattern verification.
        verify_exprs(prog, body, hf.ret, acyclic, file, &loc, &mut errs);
        verify_stmts(prog, body, hf.ret, acyclic, file, &loc, &mut errs);
        verify_loop_control(body, &hf.requires, &hf.ensures, file, &loc, &mut errs);
        verify_pats(prog, body, file, &loc, &mut errs);
    }

    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

/// Independent iterative 3-color cycle detector for by-value recursive structs/enums.
fn verify_no_by_value_cycles(prog: &HirProgram, errs: &mut Vec<HirVerifyError>) {
    #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
    enum Node {
        Struct(StructId),
        Enum(EnumId),
    }

    let collect_edges = |node: Node| -> Vec<Node> {
        let mut out = Vec::new();
        let mut push_ty = |tid: TyId| {
            let mut stk = vec![tid];
            let mut seen = HashSet::new();
            while let Some(t) = stk.pop() {
                if !prog.types.contains(t) || !seen.insert(t) {
                    continue;
                }
                match prog.types.get(t) {
                    TyKind::Struct(s) if prog.structs.contains(*s) => out.push(Node::Struct(*s)),
                    TyKind::Enum(e) if prog.enums.contains(*e) => out.push(Node::Enum(*e)),
                    TyKind::Option(inner) => stk.push(*inner),
                    TyKind::Result(ok, err) => {
                        stk.push(*ok);
                        stk.push(*err);
                    }
                    _ => {} // Array / Map are heap-indirected pointers.
                }
            }
        };
        match node {
            Node::Struct(sid) => {
                for f in &prog.structs[sid].fields {
                    push_ty(f.ty);
                }
            }
            Node::Enum(eid) => {
                for v in &prog.enums[eid].variants {
                    match &v.fields {
                        HirVariantFields::Unit => {}
                        HirVariantFields::Tuple(ts) => {
                            for &t in ts {
                                push_ty(t);
                            }
                        }
                        HirVariantFields::Named(fs) => {
                            for f in fs {
                                push_ty(f.ty);
                            }
                        }
                    }
                }
            }
        }
        out
    };

    let mut state: std::collections::HashMap<Node, u8> = std::collections::HashMap::new();
    let mut reported: HashSet<Node> = HashSet::new();
    let mut roots: Vec<Node> = Vec::with_capacity(prog.structs.len() + prog.enums.len());
    for (sid, _) in prog.structs.iter() {
        roots.push(Node::Struct(sid));
    }
    for (eid, _) in prog.enums.iter() {
        roots.push(Node::Enum(eid));
    }

    let report_cycle = |node: Node, reported: &mut HashSet<Node>, errs: &mut Vec<HirVerifyError>| {
        if !reported.insert(node) {
            return;
        }
        let (kind, name, span, mid) = match node {
            Node::Struct(sid) => {
                let s = &prog.structs[sid];
                ("struct", s.name.as_str(), s.span, s.module)
            }
            Node::Enum(eid) => {
                let e = &prog.enums[eid];
                ("enum", e.name.as_str(), e.span, e.module)
            }
        };
        let file = prog.modules.get(mid).map(|m| m.file.as_str()).unwrap_or("");
        errs.push(HirVerifyError::new(
            file,
            format!("{} {}", kind, name),
            Some(span),
            format!("by-value recursive type '{}' has infinite size", name),
        ));
    };

    for root in roots {
        if state.get(&root).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut stack = vec![(root, false)];
        while let Some((node, exit)) = stack.pop() {
            if exit {
                state.insert(node, 2);
                continue;
            }
            match state.get(&node).copied().unwrap_or(0) {
                2 => continue,
                1 => {
                    report_cycle(node, &mut reported, errs);
                    continue;
                }
                _ => {
                    state.insert(node, 1);
                    stack.push((node, true));
                    for dep in collect_edges(node) {
                        let dst = state.get(&dep).copied().unwrap_or(0);
                        if dst == 1 {
                            report_cycle(node, &mut reported, errs);
                        } else if dst == 0 {
                            stack.push((dep, false));
                        }
                    }
                }
            }
        }
    }
}

/// Independent iterative check that every `Map[K, V]` anywhere inside `tid`
/// has a hashable key type `K`.
#[allow(clippy::too_many_arguments)]
fn verify_map_keys_in_ty(
    prog: &HirProgram,
    tid: TyId,
    map_keys_ok: &mut [bool],
    file: &str,
    loc: &str,
    span: Option<Span>,
    what: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    if !prog.types.contains(tid) {
        return;
    }
    if map_keys_ok.get(tid.index()).copied().unwrap_or(false) {
        return;
    }
    let mut stack = vec![tid];
    let mut seen = HashSet::new();
    let mut found_bad = false;
    while let Some(t) = stack.pop() {
        if !prog.types.contains(t)
            || map_keys_ok.get(t.index()).copied().unwrap_or(false)
            || !seen.insert(t)
        {
            continue;
        }
        match prog.types.get(t) {
            TyKind::Map(k, v) => {
                if !is_hashable(prog, *k) {
                    found_bad = true;
                    errs.push(HirVerifyError::new(
                        file,
                        loc,
                        span,
                        format!("{}: Map key type {} is not hashable", what, prog.format_ty(*k)),
                    ));
                }
                stack.push(*k);
                stack.push(*v);
            }
            kind => kind.visit_children(|child| stack.push(child)),
        }
    }
    if !found_bad {
        for t in seen {
            if let Some(slot) = map_keys_ok.get_mut(t.index()) {
                *slot = true;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_concrete_ty(
    prog: &HirProgram,
    tid: TyId,
    map_keys_ok: &mut [bool],
    allow_bare_never: bool,
    file: &str,
    loc: &str,
    span: Option<Span>,
    what: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    if !prog.types.contains(tid) {
        errs.push(HirVerifyError::new(file, loc, span, format!("{}: {:?} out of bounds", what, tid)));
        return;
    }
    if prog.types.has_infer(tid) {
        errs.push(HirVerifyError::new(
            file,
            loc,
            span,
            format!("{}: unresolved TyKind::Infer in {}", what, prog.format_ty(tid)),
        ));
    }
    if prog.types.has_error(tid) {
        errs.push(HirVerifyError::new(
            file,
            loc,
            span,
            format!("{}: forbidden TyKind::Error in {}", what, prog.format_ty(tid)),
        ));
    }
    if prog.types.has_param(tid) {
        errs.push(HirVerifyError::new(
            file,
            loc,
            span,
            format!("{}: forbidden TyKind::Param in {}", what, prog.format_ty(tid)),
        ));
    }
    if prog.types.has_never(tid) && (!allow_bare_never || tid != prog.types.never) {
        errs.push(HirVerifyError::new(
            file,
            loc,
            span,
            format!("{}: forbidden TyKind::Never in {}", what, prog.format_ty(tid)),
        ));
    }
    verify_map_keys_in_ty(prog, tid, map_keys_ok, file, loc, span, what, errs);
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
enum ChildNode {
    Expr(ExprId),
    Stmt(StmtId),
}

/// Unified iterative 3-color cycle detector across both `ExprId` and `StmtId`
/// arenas (catches `Expr -> Expr`, `Stmt -> Stmt`, and `Expr -> Stmt -> Expr` cycles).
fn check_body_acyclic(
    body: &HirBody,
    file: &str,
    loc: &str,
    errs: &mut Vec<HirVerifyError>,
) -> bool {
    let mut expr_state = vec![0u8; body.exprs.len()];
    let mut stmt_state = vec![0u8; body.stmts.len()];
    let mut ok = true;

    let mut visit_node = |start: ChildNode, expr_state: &mut [u8], stmt_state: &mut [u8], errs: &mut Vec<HirVerifyError>| {
        let mut stack = vec![(start, false)];
        while let Some((node, exit)) = stack.pop() {
            match node {
                ChildNode::Expr(eid) => {
                    if !body.exprs.contains(eid) {
                        continue;
                    }
                    if exit {
                        expr_state[eid.index()] = 2;
                        continue;
                    }
                    match expr_state[eid.index()] {
                        2 => continue,
                        1 => {
                            errs.push(HirVerifyError::new(
                                file,
                                loc,
                                Some(body.exprs[eid].span),
                                format!("cyclic ExprId graph at {:?}", eid),
                            ));
                            ok = false;
                            continue;
                        }
                        _ => {
                            expr_state[eid.index()] = 1;
                            stack.push((node, true));
                            visit_expr_children_full(&body.exprs[eid].kind, |c| {
                                stack.push((c, false));
                            });
                        }
                    }
                }
                ChildNode::Stmt(sid) => {
                    if !body.stmts.contains(sid) {
                        continue;
                    }
                    if exit {
                        stmt_state[sid.index()] = 2;
                        continue;
                    }
                    match stmt_state[sid.index()] {
                        2 => continue,
                        1 => {
                            errs.push(HirVerifyError::new(
                                file,
                                loc,
                                Some(body.stmts[sid].span),
                                format!("cyclic StmtId graph at {:?}", sid),
                            ));
                            ok = false;
                            continue;
                        }
                        _ => {
                            stmt_state[sid.index()] = 1;
                            stack.push((node, true));
                            visit_stmt_children(&body.stmts[sid].kind, |c| {
                                stack.push((c, false));
                            });
                        }
                    }
                }
            }
        }
    };

    for i in 0..body.exprs.len() {
        if expr_state[i] == 0 {
            visit_node(ChildNode::Expr(ExprId::from_index(i)), &mut expr_state, &mut stmt_state, errs);
        }
    }
    for i in 0..body.stmts.len() {
        if stmt_state[i] == 0 {
            visit_node(ChildNode::Stmt(StmtId::from_index(i)), &mut expr_state, &mut stmt_state, errs);
        }
    }
    ok
}

fn check_pat_acyclic(
    body: &HirBody,
    file: &str,
    loc: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    let n = body.pats.len();
    let mut state = vec![0u8; n];
    for i in 0..n {
        if state[i] != 0 {
            continue;
        }
        let mut stack = vec![(PatId::from_index(i), false)];
        while let Some((pid, exit)) = stack.pop() {
            if !body.pats.contains(pid) {
                continue;
            }
            if exit {
                state[pid.index()] = 2;
                continue;
            }
            match state[pid.index()] {
                2 => continue,
                1 => {
                    errs.push(HirVerifyError::new(
                        file,
                        loc,
                        Some(body.pats[pid].span),
                        format!("cyclic PatId graph at {:?}", pid),
                    ));
                    continue;
                }
                _ => {
                    state[pid.index()] = 1;
                    stack.push((pid, true));
                    if let HirPatKind::Variant { fields, .. } = &body.pats[pid].kind {
                        for &(_, fp) in fields {
                            stack.push((fp, false));
                        }
                    }
                }
            }
        }
    }
}

fn visit_expr_children_full(kind: &HirExprKind, mut f: impl FnMut(ChildNode)) {
    match kind {
        HirExprKind::Int(_)
        | HirExprKind::Float(_)
        | HirExprKind::Str(_)
        | HirExprKind::Bool(_)
        | HirExprKind::Unit
        | HirExprKind::Local(_)
        | HirExprKind::MapNew { .. }
        | HirExprKind::ThreadSpawn { .. } => {}
        HirExprKind::Unary { expr, .. }
        | HirExprKind::IntToFloat(expr)
        | HirExprKind::Cast { expr, .. }
        | HirExprKind::FieldAccess { base: expr, .. }
        | HirExprKind::Try { expr, .. } => f(ChildNode::Expr(*expr)),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs }
        | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
            f(ChildNode::Expr(*lhs));
            f(ChildNode::Expr(*rhs));
        }
        HirExprKind::FnCall { args, .. }
        | HirExprKind::BuiltinCall { args, .. }
        | HirExprKind::StdlibCall { args, .. } => {
            for &a in args {
                f(ChildNode::Expr(a));
            }
        }
        HirExprKind::MethodCall { recv, args, .. } => {
            f(ChildNode::Expr(*recv));
            for &a in args {
                f(ChildNode::Expr(a));
            }
        }
        HirExprKind::StructConstruct { fields, .. }
        | HirExprKind::EnumConstruct { fields, .. } => {
            for &(_, fe) in fields {
                f(ChildNode::Expr(fe));
            }
        }
        HirExprKind::ArrayLit { elems, .. } => {
            for &el in elems {
                f(ChildNode::Expr(el));
            }
        }
        HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
            f(ChildNode::Expr(*cond));
            for &s in then_stmts {
                f(ChildNode::Stmt(s));
            }
            if let Some(t) = then_tail {
                f(ChildNode::Expr(*t));
            }
            if let Some(el) = else_expr {
                f(ChildNode::Expr(*el));
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            f(ChildNode::Expr(*scrutinee));
            for arm in arms {
                if let Some(g) = arm.guard {
                    f(ChildNode::Expr(g));
                }
                f(ChildNode::Expr(arm.body));
            }
        }
        HirExprKind::Block { stmts, tail } => {
            for &s in stmts {
                f(ChildNode::Stmt(s));
            }
            if let Some(t) = tail {
                f(ChildNode::Expr(*t));
            }
        }
    }
}

fn visit_stmt_children(kind: &HirStmtKind, mut f: impl FnMut(ChildNode)) {
    match kind {
        HirStmtKind::Let { init, .. } => f(ChildNode::Expr(*init)),
        HirStmtKind::Assign { target, value, .. } => {
            f(ChildNode::Expr(*target));
            f(ChildNode::Expr(*value));
        }
        HirStmtKind::Expr(e) | HirStmtKind::Return(Some(e)) => f(ChildNode::Expr(*e)),
        HirStmtKind::Return(None) | HirStmtKind::Break | HirStmtKind::Continue => {}
        HirStmtKind::While { cond, body } => {
            f(ChildNode::Expr(*cond));
            for &s in body {
                f(ChildNode::Stmt(s));
            }
        }
        HirStmtKind::ForRange { from, to, body, .. } => {
            f(ChildNode::Expr(*from));
            f(ChildNode::Expr(*to));
            for &s in body {
                f(ChildNode::Stmt(s));
            }
        }
        HirStmtKind::ForIter { iter, body, .. } => {
            f(ChildNode::Expr(*iter));
            for &s in body {
                f(ChildNode::Stmt(s));
            }
        }
        HirStmtKind::Loop { body } | HirStmtKind::Block(body) => {
            for &s in body {
                f(ChildNode::Stmt(s));
            }
        }
        HirStmtKind::If { cond, then_body, else_body } => {
            f(ChildNode::Expr(*cond));
            for &s in then_body {
                f(ChildNode::Stmt(s));
            }
            if let Some(eb) = else_body {
                for &s in eb {
                    f(ChildNode::Stmt(s));
                }
            }
        }
    }
}

/// Collect locals bound *inside* a contract expression (match-pattern bindings
/// and nested `let`/loop binders). Such locals are initialized while the
/// contract expression itself evaluates, so they need no entry zero.
fn collect_contract_bound_locals(body: &HirBody, roots: &[ExprId]) -> HashSet<LocalId> {
    let mut out = HashSet::new();
    let mut estk: Vec<ExprId> = roots.to_vec();
    let mut sstk: Vec<StmtId> = Vec::new();
    let mut pstk: Vec<PatId> = Vec::new();
    let mut seen_e = HashSet::new();
    let mut seen_s = HashSet::new();
    let mut seen_p = HashSet::new();
    while !estk.is_empty() || !sstk.is_empty() || !pstk.is_empty() {
        while let Some(pid) = pstk.pop() {
            if !body.pats.contains(pid) || !seen_p.insert(pid) {
                continue;
            }
            match &body.pats[pid].kind {
                HirPatKind::Bind(l) => {
                    out.insert(*l);
                }
                HirPatKind::Variant { fields, .. } => {
                    for &(_, fp) in fields {
                        pstk.push(fp);
                    }
                }
                _ => {}
            }
        }
        while let Some(eid) = estk.pop() {
            if !body.exprs.contains(eid) || !seen_e.insert(eid) {
                continue;
            }
            match &body.exprs[eid].kind {
                HirExprKind::Match { scrutinee, arms } => {
                    estk.push(*scrutinee);
                    for arm in arms {
                        pstk.push(arm.pat);
                        if let Some(g) = arm.guard {
                            estk.push(g);
                        }
                        estk.push(arm.body);
                    }
                }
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
                HirExprKind::Block { stmts, tail } => {
                    sstk.extend_from_slice(stmts);
                    if let Some(t) = tail {
                        estk.push(*t);
                    }
                }
                other => visit_expr_children_full(other, |c| match c {
                    ChildNode::Expr(x) => estk.push(x),
                    ChildNode::Stmt(s) => sstk.push(s),
                }),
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
                other => visit_stmt_children(other, |c| match c {
                    ChildNode::Expr(x) => estk.push(x),
                    ChildNode::Stmt(s) => sstk.push(s),
                }),
            }
        }
    }
    out
}

/// Verify that a contract expression subgraph contains no `Try` (`?`) and no `Return`.
fn check_contract_restrictions(
    body: &HirBody,
    root: ExprId,
    file: &str,
    loc: &str,
    ctx: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    let mut stack = vec![ChildNode::Expr(root)];
    let mut visited = HashSet::new();
    while let Some(node) = stack.pop() {
        if !visited.insert(node) {
            continue;
        }
        match node {
            ChildNode::Expr(eid) => {
                if !body.exprs.contains(eid) {
                    continue;
                }
                let expr = &body.exprs[eid];
                if matches!(expr.kind, HirExprKind::Try { .. }) {
                    errs.push(HirVerifyError::new(
                        file,
                        loc,
                        Some(expr.span),
                        format!("`?` is forbidden inside {} contract", ctx),
                    ));
                }
                visit_expr_children_full(&expr.kind, |c| stack.push(c));
            }
            ChildNode::Stmt(sid) => {
                if !body.stmts.contains(sid) {
                    continue;
                }
                let stmt = &body.stmts[sid];
                if matches!(stmt.kind, HirStmtKind::Return(_)) {
                    errs.push(HirVerifyError::new(
                        file,
                        loc,
                        Some(stmt.span),
                        format!("`return` is forbidden inside {} contract", ctx),
                    ));
                }
                visit_stmt_children(&stmt.kind, |c| stack.push(c));
            }
        }
    }
}

/// Verify `Break` / `Continue` only appear inside loop bodies (also inspects contracts).
fn verify_loop_control(
    body: &HirBody,
    requires: &[ExprId],
    ensures: &[ExprId],
    file: &str,
    loc: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    #[derive(Copy, Clone)]
    enum Item {
        Stmt(StmtId, bool),
        Expr(ExprId, bool),
    }
    let mut stack: Vec<Item> = body
        .root_stmts
        .iter()
        .map(|&s| Item::Stmt(s, false))
        .collect();
    if let Some(t) = body.tail {
        stack.push(Item::Expr(t, false));
    }
    for &req in requires {
        stack.push(Item::Expr(req, false));
    }
    for &ens in ensures {
        stack.push(Item::Expr(ens, false));
    }
    let mut seen_stmt: HashSet<(StmtId, bool)> = HashSet::new();
    let mut seen_expr: HashSet<(ExprId, bool)> = HashSet::new();

    while let Some(item) = stack.pop() {
        match item {
            Item::Stmt(sid, in_loop) => {
                if !body.stmts.contains(sid) || !seen_stmt.insert((sid, in_loop)) {
                    continue;
                }
                let stmt = &body.stmts[sid];
                match &stmt.kind {
                    HirStmtKind::Break | HirStmtKind::Continue => {
                        if !in_loop {
                            errs.push(HirVerifyError::new(
                                file,
                                loc,
                                Some(stmt.span),
                                "break/continue outside of any loop",
                            ));
                        }
                    }
                    HirStmtKind::While { cond, body: b } => {
                        stack.push(Item::Expr(*cond, in_loop));
                        for &s in b {
                            stack.push(Item::Stmt(s, true));
                        }
                    }
                    HirStmtKind::ForRange { from, to, body: b, .. } => {
                        stack.push(Item::Expr(*from, in_loop));
                        stack.push(Item::Expr(*to, in_loop));
                        for &s in b {
                            stack.push(Item::Stmt(s, true));
                        }
                    }
                    HirStmtKind::ForIter { iter, body: b, .. } => {
                        stack.push(Item::Expr(*iter, in_loop));
                        for &s in b {
                            stack.push(Item::Stmt(s, true));
                        }
                    }
                    HirStmtKind::Loop { body: b } => {
                        for &s in b {
                            stack.push(Item::Stmt(s, true));
                        }
                    }
                    other => visit_stmt_children(other, |c| match c {
                        ChildNode::Expr(e) => stack.push(Item::Expr(e, in_loop)),
                        ChildNode::Stmt(s) => stack.push(Item::Stmt(s, in_loop)),
                    }),
                }
            }
            Item::Expr(eid, in_loop) => {
                if !body.exprs.contains(eid) || !seen_expr.insert((eid, in_loop)) {
                    continue;
                }
                visit_expr_children_full(&body.exprs[eid].kind, |c| match c {
                    ChildNode::Expr(e) => stack.push(Item::Expr(e, in_loop)),
                    ChildNode::Stmt(s) => stack.push(Item::Stmt(s, in_loop)),
                });
            }
        }
    }
}

/// Fully iterative, post-order memoized divergence check (zero recursion, O(V+E)).
/// Call only after `check_body_acyclic` passes.
fn stmts_diverge_iter(body: &HirBody, stmts: &[StmtId]) -> bool {
    let mut expr_memo: std::collections::HashMap<ExprId, bool> = std::collections::HashMap::new();
    let mut stmt_memo: std::collections::HashMap<StmtId, bool> = std::collections::HashMap::new();
    eval_stmts_diverge(body, stmts, &mut expr_memo, &mut stmt_memo)
}

fn eval_stmts_diverge(
    body: &HirBody,
    root_stmts: &[StmtId],
    expr_memo: &mut std::collections::HashMap<ExprId, bool>,
    stmt_memo: &mut std::collections::HashMap<StmtId, bool>,
) -> bool {
    enum Frame {
        EnterStmt(StmtId),
        ExitStmt(StmtId),
        EnterExpr(ExprId),
        ExitExpr(ExprId),
    }

    let mut work: Vec<Frame> = Vec::with_capacity(root_stmts.len());
    for &s in root_stmts {
        if !stmt_memo.contains_key(&s) {
            work.push(Frame::EnterStmt(s));
        }
    }

    while let Some(frame) = work.pop() {
        match frame {
            Frame::EnterStmt(sid) => {
                if !body.stmts.contains(sid) || stmt_memo.contains_key(&sid) {
                    continue;
                }
                work.push(Frame::ExitStmt(sid));
                match &body.stmts[sid].kind {
                    HirStmtKind::Break | HirStmtKind::Continue | HirStmtKind::Return(_) => {}
                    HirStmtKind::Let { init, .. } => work.push(Frame::EnterExpr(*init)),
                    HirStmtKind::Assign { target, value, .. } => {
                        work.push(Frame::EnterExpr(*target));
                        work.push(Frame::EnterExpr(*value));
                    }
                    HirStmtKind::Expr(e) => work.push(Frame::EnterExpr(*e)),
                    HirStmtKind::If { cond, then_body, else_body } => {
                        work.push(Frame::EnterExpr(*cond));
                        if let Some(eb) = else_body {
                            for &s in then_body {
                                work.push(Frame::EnterStmt(s));
                            }
                            for &s in eb {
                                work.push(Frame::EnterStmt(s));
                            }
                        }
                    }
                    HirStmtKind::Block(b) => {
                        for &s in b {
                            work.push(Frame::EnterStmt(s));
                        }
                    }
                    HirStmtKind::Loop { .. } => {}
                    HirStmtKind::While { cond, .. } => work.push(Frame::EnterExpr(*cond)),
                    HirStmtKind::ForRange { from, to, .. } => {
                        work.push(Frame::EnterExpr(*from));
                        work.push(Frame::EnterExpr(*to));
                    }
                    HirStmtKind::ForIter { iter, .. } => work.push(Frame::EnterExpr(*iter)),
                }
            }
            Frame::ExitStmt(sid) => {
                if stmt_memo.contains_key(&sid) {
                    continue;
                }
                let diverges = match &body.stmts[sid].kind {
                    HirStmtKind::Break | HirStmtKind::Continue | HirStmtKind::Return(_) => true,
                    HirStmtKind::Let { init, .. } => expr_memo.get(init).copied().unwrap_or(false),
                    HirStmtKind::Assign { target, value, .. } => {
                        expr_memo.get(target).copied().unwrap_or(false)
                            || expr_memo.get(value).copied().unwrap_or(false)
                    }
                    HirStmtKind::Expr(e) => expr_memo.get(e).copied().unwrap_or(false),
                    HirStmtKind::If { cond, then_body, else_body } => {
                        expr_memo.get(cond).copied().unwrap_or(false)
                            || else_body.as_ref().is_some_and(|eb| {
                                then_body.iter().any(|s| stmt_memo.get(s).copied().unwrap_or(false))
                                    && eb.iter().any(|s| stmt_memo.get(s).copied().unwrap_or(false))
                            })
                    }
                    HirStmtKind::Block(b) => {
                        b.iter().any(|s| stmt_memo.get(s).copied().unwrap_or(false))
                    }
                    HirStmtKind::Loop { body: b } => !stmts_have_break_iter(body, b),
                    HirStmtKind::While { cond, .. } => expr_memo.get(cond).copied().unwrap_or(false),
                    HirStmtKind::ForRange { from, to, .. } => {
                        expr_memo.get(from).copied().unwrap_or(false)
                            || expr_memo.get(to).copied().unwrap_or(false)
                    }
                    HirStmtKind::ForIter { iter, .. } => expr_memo.get(iter).copied().unwrap_or(false),
                };
                stmt_memo.insert(sid, diverges);
            }
            Frame::EnterExpr(eid) => {
                if !body.exprs.contains(eid) || expr_memo.contains_key(&eid) {
                    continue;
                }
                work.push(Frame::ExitExpr(eid));
                match &body.exprs[eid].kind {
                    HirExprKind::BuiltinCall { op: BuiltinOp::Panic | BuiltinOp::Exit, .. }
                    | HirExprKind::StdlibCall { op: StdlibOp::OsExit, .. } => {}
                    HirExprKind::Binary { op: BinOp::And | BinOp::Or, lhs, .. } => {
                        work.push(Frame::EnterExpr(*lhs));
                    }
                    HirExprKind::Block { stmts, tail } => {
                        for &s in stmts {
                            work.push(Frame::EnterStmt(s));
                        }
                        if let Some(t) = tail {
                            work.push(Frame::EnterExpr(*t));
                        }
                    }
                    HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                        work.push(Frame::EnterExpr(*cond));
                        if let Some(eb) = else_expr {
                            for &s in then_stmts {
                                work.push(Frame::EnterStmt(s));
                            }
                            if let Some(t) = then_tail {
                                work.push(Frame::EnterExpr(*t));
                            }
                            work.push(Frame::EnterExpr(*eb));
                        }
                    }
                    HirExprKind::Match { scrutinee, arms } => {
                        work.push(Frame::EnterExpr(*scrutinee));
                        for a in arms {
                            work.push(Frame::EnterExpr(a.body));
                        }
                    }
                    other => visit_expr_children_full(other, |c| {
                        if let ChildNode::Expr(e) = c {
                            work.push(Frame::EnterExpr(e));
                        }
                    }),
                }
            }
            Frame::ExitExpr(eid) => {
                if expr_memo.contains_key(&eid) {
                    continue;
                }
                let diverges = match &body.exprs[eid].kind {
                    HirExprKind::BuiltinCall { op: BuiltinOp::Panic | BuiltinOp::Exit, .. }
                    | HirExprKind::StdlibCall { op: StdlibOp::OsExit, .. } => true,
                    HirExprKind::Binary { op: BinOp::And | BinOp::Or, lhs, .. } => {
                        expr_memo.get(lhs).copied().unwrap_or(false)
                    }
                    HirExprKind::Block { stmts, tail } => {
                        stmts.iter().any(|s| stmt_memo.get(s).copied().unwrap_or(false))
                            || tail.is_some_and(|t| expr_memo.get(&t).copied().unwrap_or(false))
                    }
                    HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                        expr_memo.get(cond).copied().unwrap_or(false)
                            || else_expr.is_some_and(|eb| {
                                let then_div = then_stmts
                                    .iter()
                                    .any(|s| stmt_memo.get(s).copied().unwrap_or(false))
                                    || then_tail
                                        .is_some_and(|t| expr_memo.get(&t).copied().unwrap_or(false));
                                then_div && expr_memo.get(&eb).copied().unwrap_or(false)
                            })
                    }
                    HirExprKind::Match { scrutinee, arms } => {
                        if expr_memo.get(scrutinee).copied().unwrap_or(false) {
                            true
                        } else {
                            // Runs after Pass 4b (E187), so every reachable match
                            // is exhaustive; all arms diverging suffices.
                            !arms.is_empty()
                                && arms.iter().all(|a| expr_memo.get(&a.body).copied().unwrap_or(false))
                        }
                    }
                    other => {
                        let mut any_div = false;
                        visit_expr_children_full(other, |c| {
                            if let ChildNode::Expr(e) = c {
                                if expr_memo.get(&e).copied().unwrap_or(false) {
                                    any_div = true;
                                }
                            }
                        });
                        any_div
                    }
                };
                expr_memo.insert(eid, diverges);
            }
        }
    }

    root_stmts.iter().any(|s| stmt_memo.get(s).copied().unwrap_or(false))
}

fn stmts_have_break_iter(body: &HirBody, stmts: &[StmtId]) -> bool {
    let mut stack: Vec<(Option<StmtId>, Option<ExprId>)> =
        stmts.iter().map(|&s| (Some(s), None)).collect();
    let mut seen_stmt: HashSet<StmtId> = HashSet::new();
    let mut seen_expr: HashSet<ExprId> = HashSet::new();
    while let Some((so, eo)) = stack.pop() {
        if let Some(sid) = so {
            if !body.stmts.contains(sid) || !seen_stmt.insert(sid) {
                continue;
            }
            match &body.stmts[sid].kind {
                HirStmtKind::Break => return true,
                HirStmtKind::Let { init, .. } => stack.push((None, Some(*init))),
                HirStmtKind::Assign { target, value, .. } => {
                    stack.push((None, Some(*target)));
                    stack.push((None, Some(*value)));
                }
                HirStmtKind::Expr(e) | HirStmtKind::Return(Some(e)) => stack.push((None, Some(*e))),
                HirStmtKind::If { cond, then_body, else_body } => {
                    stack.push((None, Some(*cond)));
                    for &s in then_body {
                        stack.push((Some(s), None));
                    }
                    if let Some(eb) = else_body {
                        for &s in eb {
                            stack.push((Some(s), None));
                        }
                    }
                }
                HirStmtKind::Block(b) => {
                    for &s in b {
                        stack.push((Some(s), None));
                    }
                }
                HirStmtKind::While { cond, .. } => stack.push((None, Some(*cond))),
                HirStmtKind::ForRange { from, to, .. } => {
                    stack.push((None, Some(*from)));
                    stack.push((None, Some(*to)));
                }
                HirStmtKind::ForIter { iter, .. } => stack.push((None, Some(*iter))),
                HirStmtKind::Loop { .. }
                | HirStmtKind::Continue
                | HirStmtKind::Return(None) => {}
            }
        } else if let Some(eid) = eo {
            if !body.exprs.contains(eid) || !seen_expr.insert(eid) {
                continue;
            }
            visit_expr_children_full(&body.exprs[eid].kind, |c| match c {
                ChildNode::Expr(e) => stack.push((None, Some(e))),
                ChildNode::Stmt(s) => stack.push((Some(s), None)),
            });
        }
    }
    false
}

fn compat(prog: &HirProgram, actual: TyId, expected: TyId) -> bool {
    actual == expected || actual == prog.types.never
}

fn verify_exprs(
    prog: &HirProgram,
    body: &HirBody,
    fn_ret: TyId,
    acyclic: bool,
    file: &str,
    loc: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    let t_int = prog.types.int;
    let t_float = prog.types.float;
    let t_bool = prog.types.bool_;
    let t_str = prog.types.str_;
    let t_unit = prog.types.unit;
    let t_never = prog.types.never;

    for (eid, expr) in body.exprs.iter() {
        let sp = Some(expr.span);
        let ty = expr.ty;
        if !prog.types.contains(ty) {
            continue;
        }
        match &expr.kind {
            HirExprKind::Int(_) => {
                if ty != t_int { errs.push(HirVerifyError::new(file, loc, sp, "Int literal must have type int")); }
            }
            HirExprKind::Float(_) => {
                if ty != t_float { errs.push(HirVerifyError::new(file, loc, sp, "Float literal must have type float")); }
            }
            HirExprKind::Str(_) => {
                if ty != t_str { errs.push(HirVerifyError::new(file, loc, sp, "Str literal must have type str")); }
            }
            HirExprKind::Bool(_) => {
                if ty != t_bool { errs.push(HirVerifyError::new(file, loc, sp, "Bool literal must have type bool")); }
            }
            HirExprKind::Unit => {
                if ty != t_unit { errs.push(HirVerifyError::new(file, loc, sp, "Unit literal must have type ()")); }
            }
            HirExprKind::Local(lid) => {
                if body.locals.contains(*lid) && body.locals[*lid].ty != ty {
                    errs.push(HirVerifyError::new(file, loc, sp, format!("{:?} Local({:?}) type mismatch", eid, lid)));
                }
            }
            HirExprKind::IntToFloat(inner) => {
                if body.exprs.contains(*inner) && (body.exprs[*inner].ty != t_int || ty != t_float) {
                    errs.push(HirVerifyError::new(file, loc, sp, "IntToFloat must map int -> float"));
                }
            }
            HirExprKind::Unary { op: UnOp::Neg, expr: inner } => {
                if body.exprs.contains(*inner) {
                    let it = body.exprs[*inner].ty;
                    if (it != t_int && it != t_float && it != t_never) || ty != it {
                        errs.push(HirVerifyError::new(file, loc, sp, "Unary Neg must preserve int or float"));
                    }
                }
            }
            HirExprKind::Unary { op: UnOp::Not, expr: inner } => {
                if body.exprs.contains(*inner) {
                    let it = body.exprs[*inner].ty;
                    if (it != t_bool && it != t_never) || ty != t_bool {
                        errs.push(HirVerifyError::new(file, loc, sp, "Unary Not must take bool and return bool"));
                    }
                }
            }
            HirExprKind::Binary { op, lhs, rhs, .. } => {
                if !body.exprs.contains(*lhs) || !body.exprs.contains(*rhs) {
                    continue;
                }
                let lt = body.exprs[*lhs].ty;
                let rt = body.exprs[*rhs].ty;
                match op {
                    BinOp::And | BinOp::Or => {
                        if !compat(prog, lt, t_bool) || !compat(prog, rt, t_bool) || ty != t_bool {
                            errs.push(HirVerifyError::new(file, loc, sp, "logical op requires bool operands and bool result"));
                        }
                    }
                    BinOp::Add if (lt == t_str || lt == t_never) && (rt == t_str || rt == t_never) && (lt == t_str || rt == t_str) => {
                        if ty != t_str { errs.push(HirVerifyError::new(file, loc, sp, "str + str must have type str")); }
                    }
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                        let ok = if lt == t_never && rt == t_never {
                            ty == t_never
                        } else if lt == t_never {
                            (rt == t_int || rt == t_float) && ty == rt
                        } else if rt == t_never {
                            (lt == t_int || lt == t_float) && ty == lt
                        } else {
                            lt == rt && (lt == t_int || lt == t_float) && ty == lt
                        };
                        if !ok {
                            errs.push(HirVerifyError::new(
                                file,
                                loc,
                                sp,
                                format!(
                                    "binary {:?} requires matching numeric operands (no implicit mixed int/float without IntToFloat): {} vs {} -> {}",
                                    op, prog.format_ty(lt), prog.format_ty(rt), prog.format_ty(ty)
                                ),
                            ));
                        }
                    }
                    BinOp::Eq | BinOp::NotEq => {
                        if ty != t_bool {
                            errs.push(HirVerifyError::new(file, loc, sp, "equality op must return bool"));
                        }
                        let check_ty = if lt == t_never { rt } else { lt };
                        let ok = (lt == rt || lt == t_never || rt == t_never) && is_equatable(prog, check_ty);
                        if !ok {
                            errs.push(HirVerifyError::new(file, loc, sp, "equality op requires matching equatable operands"));
                        }
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        if ty != t_bool {
                            errs.push(HirVerifyError::new(file, loc, sp, "ordering op must return bool"));
                        }
                        let check_ty = if lt == t_never { rt } else { lt };
                        let ok = (lt == rt || lt == t_never || rt == t_never)
                            && (check_ty == t_int || check_ty == t_float || check_ty == t_str || check_ty == t_never);
                        if !ok {
                            errs.push(HirVerifyError::new(file, loc, sp, "ordering op requires matching int/float/str operands"));
                        }
                    }
                }
            }
            HirExprKind::Cast { expr: inner, target, .. } => {
                if ty != *target {
                    errs.push(HirVerifyError::new(file, loc, sp, "Cast result type must equal target"));
                }
                if body.exprs.contains(*inner) {
                    let it = body.exprs[*inner].ty;
                    let ok = it == *target
                        || it == t_never
                        || (it == t_int && *target == t_float)
                        || (it == t_float && *target == t_int);
                    if !ok {
                        errs.push(HirVerifyError::new(file, loc, sp, "invalid Cast operand/target pair"));
                    }
                }
            }
            HirExprKind::FnCall { callee, args } => {
                if !prog.fns.contains(*callee) {
                    continue;
                }
                let sig = &prog.fns[*callee];
                if args.len() != sig.param_sigs.len() {
                    errs.push(HirVerifyError::new(file, loc, sp, format!("FnCall to '{}' arity mismatch", sig.name)));
                }
                if ty != sig.ret {
                    errs.push(HirVerifyError::new(file, loc, sp, format!("FnCall to '{}' return type mismatch", sig.name)));
                }
                for (i, &a) in args.iter().enumerate() {
                    if let Some(ps) = sig.param_sigs.get(i) {
                        if body.exprs.contains(a) && !compat(prog, body.exprs[a].ty, ps.ty) {
                            errs.push(HirVerifyError::new(file, loc, sp, format!("FnCall to '{}' arg {} type mismatch", sig.name, i)));
                        }
                    }
                }
            }
            HirExprKind::ThreadSpawn { callee } => {
                if !prog.fns.contains(*callee) {
                    continue;
                }
                let sig = &prog.fns[*callee];
                if !sig.param_sigs.is_empty() {
                    errs.push(HirVerifyError::new(file, loc, sp, "ThreadSpawn callee must take no parameters"));
                }
                if sig.ret != prog.types.unit {
                    errs.push(HirVerifyError::new(file, loc, sp, "ThreadSpawn callee must return unit"));
                }
                if ty != prog.types.int {
                    errs.push(HirVerifyError::new(file, loc, sp, "ThreadSpawn must return int"));
                }
            }
            HirExprKind::BuiltinCall { op, args } => verify_builtin_call(prog, body, *op, args, ty, file, loc, sp, errs),
            HirExprKind::StdlibCall { op, args } => verify_stdlib_call(prog, body, *op, args, ty, file, loc, sp, errs),
            HirExprKind::MethodCall { recv, op, args, .. } => {
                if body.exprs.contains(*recv) {
                    verify_method_call(prog, body, *recv, *op, args, ty, file, loc, sp, errs);
                }
            }
            HirExprKind::StructConstruct { struct_id, fields } => {
                if !prog.structs.contains(*struct_id) {
                    continue;
                }
                let sdef = &prog.structs[*struct_id];
                if !matches!(prog.types.get(ty), TyKind::Struct(sid) if sid == struct_id) {
                    errs.push(HirVerifyError::new(file, loc, sp, "StructConstruct type mismatch"));
                }
                if fields.len() != sdef.fields.len() {
                    errs.push(HirVerifyError::new(file, loc, sp, "StructConstruct field count mismatch"));
                }
                let mut seen = HashSet::new();
                for &(fidx, fe) in fields {
                    if !seen.insert(fidx) {
                        errs.push(HirVerifyError::new(file, loc, sp, "StructConstruct duplicate field index"));
                    }
                    let Some(fdef) = sdef.fields.get(fidx as usize) else {
                        errs.push(HirVerifyError::new(file, loc, sp, "StructConstruct field index out of bounds"));
                        continue;
                    };
                    if body.exprs.contains(fe) && !compat(prog, body.exprs[fe].ty, fdef.ty) {
                        errs.push(HirVerifyError::new(file, loc, sp, "StructConstruct field type mismatch"));
                    }
                }
            }
            HirExprKind::EnumConstruct { adt, variant_idx, fields } => {
                let Some(vfields) = lookup_adt_variant(prog, *adt, *variant_idx, ty) else {
                    errs.push(HirVerifyError::new(file, loc, sp, "EnumConstruct invalid adt/variant/type"));
                    continue;
                };
                verify_variant_expr_fields(prog, body, &vfields, fields, file, loc, sp, errs);
            }
            HirExprKind::ArrayLit { elems, elem_ty } => {
                if !matches!(prog.types.get(ty), TyKind::Array(t) if t == elem_ty) {
                    errs.push(HirVerifyError::new(file, loc, sp, "ArrayLit type must be Array(elem_ty)"));
                }
                for &el in elems {
                    if body.exprs.contains(el) && !compat(prog, body.exprs[el].ty, *elem_ty) {
                        errs.push(HirVerifyError::new(file, loc, sp, "ArrayLit element type mismatch"));
                    }
                }
            }
            HirExprKind::ArrayRepeat { value, count, elem_ty } => {
                if !matches!(prog.types.get(ty), TyKind::Array(t) if t == elem_ty) {
                    errs.push(HirVerifyError::new(file, loc, sp, "ArrayRepeat type must be Array(elem_ty)"));
                }
                if body.exprs.contains(*value) && !compat(prog, body.exprs[*value].ty, *elem_ty) {
                    errs.push(HirVerifyError::new(file, loc, sp, "ArrayRepeat value type mismatch"));
                }
                if body.exprs.contains(*count) && !compat(prog, body.exprs[*count].ty, t_int) {
                    errs.push(HirVerifyError::new(file, loc, sp, "ArrayRepeat count must be int"));
                }
            }
            HirExprKind::MapNew { key_ty, val_ty } => {
                if !matches!(prog.types.get(ty), TyKind::Map(k, v) if k == key_ty && v == val_ty) {
                    errs.push(HirVerifyError::new(file, loc, sp, "MapNew type must be Map(key_ty, val_ty)"));
                }
                if !is_hashable(prog, *key_ty) {
                    errs.push(HirVerifyError::new(
                        file,
                        loc,
                        sp,
                        format!("MapNew key type {} is not hashable", prog.format_ty(*key_ty)),
                    ));
                }
            }
            HirExprKind::FieldAccess { base, field_idx } => {
                if !body.exprs.contains(*base) {
                    continue;
                }
                match prog.types.get(body.exprs[*base].ty) {
                    TyKind::Struct(sid) if prog.structs.contains(*sid) => {
                        match prog.structs[*sid].fields.get(*field_idx as usize) {
                            Some(fdef) if fdef.ty == ty => {}
                            Some(_) => errs.push(HirVerifyError::new(file, loc, sp, "FieldAccess type mismatch")),
                            None => errs.push(HirVerifyError::new(file, loc, sp, "FieldAccess field_idx out of bounds")),
                        }
                    }
                    _ => errs.push(HirVerifyError::new(file, loc, sp, "FieldAccess base must be a struct")),
                }
            }
            HirExprKind::Index { base, index } => {
                if !body.exprs.contains(*base) || !body.exprs.contains(*index) {
                    continue;
                }
                let it = body.exprs[*index].ty;
                match prog.types.get(body.exprs[*base].ty) {
                    TyKind::Array(el) => {
                        if !compat(prog, it, t_int) || ty != *el {
                            errs.push(HirVerifyError::new(file, loc, sp, "Array Index type mismatch"));
                        }
                    }
                    TyKind::Str => {
                        if !compat(prog, it, t_int) || ty != t_str {
                            errs.push(HirVerifyError::new(file, loc, sp, "Str Index type mismatch"));
                        }
                    }
                    TyKind::Map(kt, vt) => {
                        if !compat(prog, it, *kt) || ty != *vt {
                            errs.push(HirVerifyError::new(file, loc, sp, "Map Index type mismatch"));
                        }
                    }
                    _ => errs.push(HirVerifyError::new(file, loc, sp, "Index base must be Array, Str, or Map")),
                }
            }
            HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                if body.exprs.contains(*cond) && !compat(prog, body.exprs[*cond].ty, t_bool) {
                    errs.push(HirVerifyError::new(file, loc, sp, "If cond must be bool"));
                }
                match else_expr {
                    None => {
                        if ty != t_unit {
                            errs.push(HirVerifyError::new(file, loc, sp, "If without else must have type ()"));
                        }
                        if let Some(tt) = then_tail {
                            if body.exprs.contains(*tt) && !compat(prog, body.exprs[*tt].ty, t_unit) {
                                errs.push(HirVerifyError::new(
                                    file,
                                    loc,
                                    Some(body.exprs[*tt].span),
                                    "If without else must have () or ! then_tail",
                                ));
                            }
                        }
                    }
                    Some(el) => {
                        if body.exprs.contains(*el) && !compat(prog, body.exprs[*el].ty, ty) {
                            errs.push(HirVerifyError::new(file, loc, sp, "If else branch type mismatch"));
                        }
                        if let Some(tt) = then_tail {
                            if body.exprs.contains(*tt) && !compat(prog, body.exprs[*tt].ty, ty) {
                                errs.push(HirVerifyError::new(file, loc, sp, "If then tail type mismatch"));
                            }
                        } else if acyclic && ty != t_unit {
                            if !stmts_diverge_iter(body, then_stmts) {
                                errs.push(HirVerifyError::new(
                                    file,
                                    loc,
                                    sp,
                                    "If with non-unit type and no then_tail must diverge",
                                ));
                            }
                        }
                    }
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                if !body.exprs.contains(*scrutinee) {
                    continue;
                }
                let st = body.exprs[*scrutinee].ty;
                if arms.is_empty() && st != t_never && ty != t_unit {
                    errs.push(HirVerifyError::new(
                        file,
                        loc,
                        sp,
                        "empty Match on inhabited scrutinee cannot produce non-unit type",
                    ));
                }
                for arm in arms {
                    if body.pats.contains(arm.pat) && body.pats[arm.pat].ty != st && st != t_never {
                        errs.push(HirVerifyError::new(file, loc, Some(arm.span), "Match arm pattern type != scrutinee type"));
                    }
                    if let Some(g) = arm.guard {
                        if body.exprs.contains(g) && !compat(prog, body.exprs[g].ty, t_bool) {
                            errs.push(HirVerifyError::new(file, loc, Some(arm.span), "Match arm guard must be bool"));
                        }
                    }
                    if body.exprs.contains(arm.body) && !compat(prog, body.exprs[arm.body].ty, ty) {
                        errs.push(HirVerifyError::new(file, loc, Some(arm.span), "Match arm body type mismatch"));
                    }
                }
            }
            HirExprKind::Block { stmts, tail } => {
                match tail {
                    Some(t) => {
                        if body.exprs.contains(*t) && body.exprs[*t].ty != ty {
                            errs.push(HirVerifyError::new(file, loc, sp, "Block tail type mismatch"));
                        }
                    }
                    None => {
                        if acyclic
                            && ty != t_unit
                            && !(ty == t_never && stmts_diverge_iter(body, stmts))
                        {
                            errs.push(HirVerifyError::new(
                                file,
                                loc,
                                sp,
                                "Tail-less Block must have type () or diverging !",
                            ));
                        }
                    }
                }
            }
            HirExprKind::Try { expr: inner, kind, .. } => {
                if !body.exprs.contains(*inner) {
                    continue;
                }
                let it = body.exprs[*inner].ty;
                match (kind, prog.types.get(it), prog.types.get(fn_ret)) {
                    (super::TryKind::Option, TyKind::Option(t), TyKind::Option(_)) => {
                        if ty != *t { errs.push(HirVerifyError::new(file, loc, sp, "Try Option result mismatch")); }
                    }
                    (super::TryKind::Result, TyKind::Result(t, e1), TyKind::Result(_, e2)) if e1 == e2 => {
                        if ty != *t { errs.push(HirVerifyError::new(file, loc, sp, "Try Result result mismatch")); }
                    }
                    _ => errs.push(HirVerifyError::new(file, loc, sp, "Try operand/return type mismatch")),
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_builtin_call(
    prog: &HirProgram,
    body: &HirBody,
    op: BuiltinOp,
    args: &[ExprId],
    ty: TyId,
    file: &str,
    loc: &str,
    sp: Option<Span>,
    errs: &mut Vec<HirVerifyError>,
) {
    let t_int = prog.types.int;
    let t_float = prog.types.float;
    let t_bool = prog.types.bool_;
    let t_str = prog.types.str_;
    let t_unit = prog.types.unit;
    let t_never = prog.types.never;

    let arg_ty = |i: usize| args.get(i).and_then(|&a| body.exprs.get(a)).map(|e| e.ty);
    let ok_arity = |n: usize, errs: &mut Vec<HirVerifyError>| {
        if args.len() != n {
            errs.push(HirVerifyError::new(file, loc, sp, format!("Builtin {:?} expects {} args, got {}", op, n, args.len())));
            return false;
        }
        true
    };
    match op {
        BuiltinOp::Print | BuiltinOp::Println | BuiltinOp::Eprint => {
            if ty != t_unit { errs.push(HirVerifyError::new(file, loc, sp, "print/println/eprint must return ()")); }
            for &a in args {
                if let Some(e) = body.exprs.get(a) {
                    if ![t_str, t_int, t_float, t_bool, t_never].contains(&e.ty) {
                        errs.push(HirVerifyError::new(file, loc, sp, "print arg must be str/int/float/bool"));
                    }
                }
            }
        }
        BuiltinOp::ReadLine => {
            ok_arity(0, errs);
            if ty != t_str { errs.push(HirVerifyError::new(file, loc, sp, "read_line must return str")); }
        }
        BuiltinOp::Args => {
            ok_arity(0, errs);
            if !matches!(prog.types.get(ty), TyKind::Array(el) if *el == t_str) {
                errs.push(HirVerifyError::new(file, loc, sp, "args must return [str]"));
            }
        }
        BuiltinOp::ClockMs => {
            ok_arity(0, errs);
            if ty != t_int { errs.push(HirVerifyError::new(file, loc, sp, "clock_ms must return int")); }
        }
        BuiltinOp::Assert => {
            if ok_arity(1, errs) && arg_ty(0).is_some_and(|t| !compat(prog, t, t_bool)) {
                errs.push(HirVerifyError::new(file, loc, sp, "assert expects bool"));
            }
            if ty != t_unit { errs.push(HirVerifyError::new(file, loc, sp, "assert must return ()")); }
        }
        BuiltinOp::Panic => {
            if ok_arity(1, errs) && arg_ty(0).is_some_and(|t| !compat(prog, t, t_str)) {
                errs.push(HirVerifyError::new(file, loc, sp, "panic expects str"));
            }
            if ty != t_never { errs.push(HirVerifyError::new(file, loc, sp, "panic must return !")); }
        }
        BuiltinOp::Exit => {
            if ok_arity(1, errs) && arg_ty(0).is_some_and(|t| !compat(prog, t, t_int)) {
                errs.push(HirVerifyError::new(file, loc, sp, "exit expects int"));
            }
            if ty != t_never { errs.push(HirVerifyError::new(file, loc, sp, "exit must return !")); }
        }
        BuiltinOp::Int => {
            if ok_arity(1, errs)
                && arg_ty(0).is_some_and(|t| ![t_int, t_float, t_bool, t_str, t_never].contains(&t))
            {
                errs.push(HirVerifyError::new(file, loc, sp, "int() expects int/float/bool/str"));
            }
            if ty != t_int { errs.push(HirVerifyError::new(file, loc, sp, "int() must return int")); }
        }
        BuiltinOp::Float => {
            if ok_arity(1, errs)
                && arg_ty(0).is_some_and(|t| ![t_float, t_int, t_str, t_never].contains(&t))
            {
                errs.push(HirVerifyError::new(file, loc, sp, "float() expects float/int/str"));
            }
            if ty != t_float { errs.push(HirVerifyError::new(file, loc, sp, "float() must return float")); }
        }
        BuiltinOp::Str => {
            if ok_arity(1, errs)
                && arg_ty(0).is_some_and(|t| ![t_int, t_float, t_bool, t_str, t_never].contains(&t))
            {
                errs.push(HirVerifyError::new(file, loc, sp, "str() expects int/float/bool/str"));
            }
            if ty != t_str { errs.push(HirVerifyError::new(file, loc, sp, "str() must return str")); }
        }
        BuiltinOp::Len => {
            if ok_arity(1, errs) {
                if let Some(t) = arg_ty(0) {
                    if !matches!(
                        prog.types.get(t),
                        TyKind::Str | TyKind::Array(_) | TyKind::Map(_, _) | TyKind::Never
                    ) {
                        errs.push(HirVerifyError::new(file, loc, sp, "len() expects str, Array, or Map"));
                    }
                }
            }
            if ty != t_int { errs.push(HirVerifyError::new(file, loc, sp, "len() must return int")); }
        }
        BuiltinOp::Abs => {
            if ok_arity(1, errs) {
                if let Some(t) = arg_ty(0) {
                    if t != t_int && t != t_float && t != t_never {
                        errs.push(HirVerifyError::new(file, loc, sp, "abs expects int or float"));
                    }
                    if ty != t { errs.push(HirVerifyError::new(file, loc, sp, "abs return must match arg type")); }
                }
            }
        }
        BuiltinOp::Min | BuiltinOp::Max => {
            if ok_arity(2, errs) {
                if let (Some(a), Some(b)) = (arg_ty(0), arg_ty(1)) {
                    let check_t = if a == t_never { b } else { a };
                    if (a != b && a != t_never && b != t_never)
                        || (check_t != t_int && check_t != t_float && check_t != t_never)
                        || ty != check_t
                    {
                        errs.push(HirVerifyError::new(file, loc, sp, "min/max require matching numeric args"));
                    }
                }
            }
        }
        BuiltinOp::Sqrt | BuiltinOp::Floor | BuiltinOp::Ceil | BuiltinOp::Round
        | BuiltinOp::Sin | BuiltinOp::Cos | BuiltinOp::Tan | BuiltinOp::Log | BuiltinOp::Exp => {
            if ok_arity(1, errs) && arg_ty(0).is_some_and(|t| !compat(prog, t, t_float)) {
                errs.push(HirVerifyError::new(file, loc, sp, format!("{:?} expects float", op)));
            }
            if ty != t_float { errs.push(HirVerifyError::new(file, loc, sp, format!("{:?} must return float", op))); }
        }
        BuiltinOp::Pow => {
            if ok_arity(2, errs) {
                if arg_ty(0).is_some_and(|t| !compat(prog, t, t_float))
                    || arg_ty(1).is_some_and(|t| !compat(prog, t, t_float))
                {
                    errs.push(HirVerifyError::new(file, loc, sp, "pow expects (float, float)"));
                }
            }
            if ty != t_float { errs.push(HirVerifyError::new(file, loc, sp, "pow must return float")); }
        }
        BuiltinOp::ReadFile => {
            if ok_arity(1, errs) && arg_ty(0).is_some_and(|t| !compat(prog, t, t_str)) {
                errs.push(HirVerifyError::new(file, loc, sp, "read_file expects str"));
            }
            if ty != t_str { errs.push(HirVerifyError::new(file, loc, sp, "read_file must return str")); }
        }
        BuiltinOp::WriteFile => {
            if ok_arity(2, errs) {
                if arg_ty(0).is_some_and(|t| !compat(prog, t, t_str))
                    || arg_ty(1).is_some_and(|t| !compat(prog, t, t_str))
                {
                    errs.push(HirVerifyError::new(file, loc, sp, "write_file expects (str, str)"));
                }
            }
            if ty != t_bool { errs.push(HirVerifyError::new(file, loc, sp, "write_file must return bool")); }
        }
        BuiltinOp::Random => {
            if ok_arity(2, errs) {
                if arg_ty(0).is_some_and(|t| !compat(prog, t, t_int))
                    || arg_ty(1).is_some_and(|t| !compat(prog, t, t_int))
                {
                    errs.push(HirVerifyError::new(file, loc, sp, "random expects (int, int)"));
                }
            }
            if ty != t_int { errs.push(HirVerifyError::new(file, loc, sp, "random must return int")); }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_stdlib_call(
    prog: &HirProgram,
    body: &HirBody,
    op: StdlibOp,
    args: &[ExprId],
    ty: TyId,
    file: &str,
    loc: &str,
    sp: Option<Span>,
    errs: &mut Vec<HirVerifyError>,
) {
    let t_int = prog.types.int;
    let t_float = prog.types.float;
    let t_bool = prog.types.bool_;
    let t_str = prog.types.str_;
    let t_json = prog.types.json;
    let t_unit = prog.types.unit;
    let t_never = prog.types.never;

    let arg_ty = |i: usize| args.get(i).and_then(|&a| body.exprs.get(a)).map(|e| e.ty);
    let check_sig = |expected_args: &[TyId], ret: TyId, errs: &mut Vec<HirVerifyError>| {
        if args.len() != expected_args.len() {
            errs.push(HirVerifyError::new(file, loc, sp, format!("Stdlib {:?} arity mismatch", op)));
        }
        for (i, &exp) in expected_args.iter().enumerate() {
            if arg_ty(i).is_some_and(|t| !compat(prog, t, exp)) {
                errs.push(HirVerifyError::new(file, loc, sp, format!("Stdlib {:?} arg {} type mismatch", op, i)));
            }
        }
        if ty != ret {
            errs.push(HirVerifyError::new(file, loc, sp, format!("Stdlib {:?} return type mismatch", op)));
        }
    };

    match op {
        StdlibOp::MathPi | StdlibOp::MathE => check_sig(&[], t_float, errs),
        StdlibOp::MathAbs => {
            if args.len() != 1 {
                errs.push(HirVerifyError::new(file, loc, sp, "math.abs expects 1 arg"));
            } else if let Some(t) = arg_ty(0) {
                if (t != t_int && t != t_float && t != t_never) || ty != t {
                    errs.push(HirVerifyError::new(file, loc, sp, "math.abs invalid type"));
                }
            }
        }
        StdlibOp::MathMin | StdlibOp::MathMax => {
            if args.len() != 2 {
                errs.push(HirVerifyError::new(file, loc, sp, "math.min/max expect 2 args"));
            } else if let (Some(a), Some(b)) = (arg_ty(0), arg_ty(1)) {
                let check_t = if a == t_never { b } else { a };
                if (a != b && a != t_never && b != t_never)
                    || (check_t != t_int && check_t != t_float && check_t != t_never)
                    || ty != check_t
                {
                    errs.push(HirVerifyError::new(file, loc, sp, "math.min/max invalid types"));
                }
            }
        }
        StdlibOp::MathSqrt
        | StdlibOp::MathFloor
        | StdlibOp::MathCeil
        | StdlibOp::MathRound
        | StdlibOp::MathSin
        | StdlibOp::MathCos
        | StdlibOp::MathTan
        | StdlibOp::MathLog
        | StdlibOp::MathLog2
        | StdlibOp::MathLog10
        | StdlibOp::MathExp => check_sig(&[t_float], t_float, errs),
        StdlibOp::MathPow | StdlibOp::MathAtan2 => check_sig(&[t_float, t_float], t_float, errs),
        StdlibOp::JsonParse => check_sig(&[t_str], t_json, errs),
        StdlibOp::JsonTryParse => {
            if args.len() != 1
                || arg_ty(0).is_some_and(|t| !compat(prog, t, t_str))
                || !matches!(prog.types.get(ty), TyKind::Result(ok, err) if *ok == t_json && *err == t_str)
            {
                errs.push(HirVerifyError::new(file, loc, sp, "json.try_parse must be (str) -> Result[Json, str]"));
            }
        }
        StdlibOp::JsonIsValid => check_sig(&[t_str], t_bool, errs),
        StdlibOp::JsonStringify => {
            if args.len() != 1 && args.len() != 2 {
                errs.push(HirVerifyError::new(file, loc, sp, "json.stringify expects 1 or 2 args"));
            }
            if arg_ty(0).is_some_and(|t| !compat(prog, t, t_json)) {
                errs.push(HirVerifyError::new(file, loc, sp, "json.stringify arg 0 must be Json"));
            }
            if args.len() == 2 && arg_ty(1).is_some_and(|t| !compat(prog, t, t_bool)) {
                errs.push(HirVerifyError::new(file, loc, sp, "json.stringify arg 1 must be bool"));
            }
            if ty != t_str { errs.push(HirVerifyError::new(file, loc, sp, "json.stringify must return str")); }
        }
        StdlibOp::JsonNull | StdlibOp::JsonArray | StdlibOp::JsonObject => check_sig(&[], t_json, errs),
        StdlibOp::JsonBool => check_sig(&[t_bool], t_json, errs),
        StdlibOp::JsonInt => check_sig(&[t_int], t_json, errs),
        StdlibOp::JsonFloat => check_sig(&[t_float], t_json, errs),
        StdlibOp::JsonStr => check_sig(&[t_str], t_json, errs),
        StdlibOp::FsRead => check_sig(&[t_str], t_str, errs),
        StdlibOp::FsTryRead => {
            if args.len() != 1
                || arg_ty(0).is_some_and(|t| !compat(prog, t, t_str))
                || !matches!(prog.types.get(ty), TyKind::Result(ok, err) if *ok == t_str && *err == t_str)
            {
                errs.push(HirVerifyError::new(file, loc, sp, "fs.try_read must be (str) -> Result[str, str]"));
            }
        }
        StdlibOp::FsWrite | StdlibOp::FsWriteAtomic | StdlibOp::FsAppend => {
            check_sig(&[t_str, t_str], t_bool, errs)
        }
        StdlibOp::FsExists | StdlibOp::FsIsDir | StdlibOp::FsIsSymlink | StdlibOp::FsRemove | StdlibOp::FsMkdir => {
            check_sig(&[t_str], t_bool, errs)
        }
        StdlibOp::FsListDir => {
            if args.len() != 1 || arg_ty(0).is_some_and(|t| !compat(prog, t, t_str)) {
                errs.push(HirVerifyError::new(file, loc, sp, "fs.list_dir expects (str)"));
            }
            if !matches!(prog.types.get(ty), TyKind::Array(el) if *el == t_str) {
                errs.push(HirVerifyError::new(file, loc, sp, "fs.list_dir must return [str]"));
            }
        }
        StdlibOp::OsArgs => {
            if !args.is_empty() || !matches!(prog.types.get(ty), TyKind::Array(el) if *el == t_str) {
                errs.push(HirVerifyError::new(file, loc, sp, "os.args must take 0 args and return [str]"));
            }
        }
        StdlibOp::OsEnv => check_sig(&[t_str], t_str, errs),
        StdlibOp::OsCwd | StdlibOp::OsPlatform => check_sig(&[], t_str, errs),
        StdlibOp::OsExit => check_sig(&[t_int], t_never, errs),
        StdlibOp::OsSleepMs | StdlibOp::TimeSleepMs => check_sig(&[t_int], t_unit, errs),
        StdlibOp::TimeClockMs | StdlibOp::TimeUnix => check_sig(&[], t_int, errs),
        StdlibOp::ThreadJoin => check_sig(&[t_int], t_unit, errs),
        StdlibOp::NetTcpConnect => check_sig(&[t_str, t_int], t_int, errs),
        StdlibOp::NetTcpConnectTimeout => check_sig(&[t_str, t_int, t_int], t_int, errs),
        StdlibOp::NetTcpListen | StdlibOp::NetTcpListenShared | StdlibOp::NetAccept => check_sig(&[t_int], t_int, errs),
        StdlibOp::NetSend => check_sig(&[t_int, t_str], t_int, errs),
        StdlibOp::NetRecv => check_sig(&[t_int, t_int], t_str, errs),
        StdlibOp::NetTryRecv => {
            if args.len() != 2
                || arg_ty(0).is_some_and(|t| !compat(prog, t, t_int))
                || arg_ty(1).is_some_and(|t| !compat(prog, t, t_int))
                || !matches!(prog.types.get(ty), TyKind::Result(ok, err) if *ok == t_str && *err == t_str)
            {
                errs.push(HirVerifyError::new(file, loc, sp, "net.try_recv must be (int, int) -> Result[str, str]"));
            }
        }
        StdlibOp::NetSetNonblocking => check_sig(&[t_int, t_bool], t_bool, errs),
        StdlibOp::NetTrySend => {
            if args.len() != 2
                || arg_ty(0).is_some_and(|t| !compat(prog, t, t_int))
                || arg_ty(1).is_some_and(|t| !compat(prog, t, t_str))
                || !matches!(prog.types.get(ty), TyKind::Result(ok, err) if *ok == t_int && *err == t_str)
            {
                errs.push(HirVerifyError::new(file, loc, sp, "net.try_send must be (int, str) -> Result[int, str]"));
            }
        }
        StdlibOp::NetPollRead | StdlibOp::NetPollWrite => {
            let name = if op == StdlibOp::NetPollRead { "net.poll_read" } else { "net.poll_write" };
            if args.len() != 2
                || arg_ty(0).is_some_and(|t| !matches!(prog.types.get(t), TyKind::Array(el) if *el == t_int))
                || arg_ty(1).is_some_and(|t| !compat(prog, t, t_int))
                || !matches!(prog.types.get(ty), TyKind::Array(el) if *el == t_int)
            {
                errs.push(HirVerifyError::new(file, loc, sp, format!("{} must be ([int], int) -> [int]", name)));
            }
        }
        StdlibOp::NetSetTimeout | StdlibOp::NetShutdown => check_sig(&[t_int, t_int], t_bool, errs),
        StdlibOp::NetClose => check_sig(&[t_int], t_unit, errs),
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_method_call(
    prog: &HirProgram,
    body: &HirBody,
    recv: ExprId,
    op: MethodOp,
    args: &[ExprId],
    ty: TyId,
    file: &str,
    loc: &str,
    sp: Option<Span>,
    errs: &mut Vec<HirVerifyError>,
) {
    let rt = body.exprs[recv].ty;
    let t_int = prog.types.int;
    let t_float = prog.types.float;
    let t_bool = prog.types.bool_;
    let t_str = prog.types.str_;
    let t_json = prog.types.json;
    let t_unit = prog.types.unit;

    let arg_ty = |i: usize| args.get(i).and_then(|&a| body.exprs.get(a)).map(|e| e.ty);
    let check_sig = |exp_args: &[TyId], ret: TyId, errs: &mut Vec<HirVerifyError>| {
        if args.len() != exp_args.len() {
            errs.push(HirVerifyError::new(file, loc, sp, format!("Method {:?} arity mismatch", op)));
        }
        for (i, &ea) in exp_args.iter().enumerate() {
            if arg_ty(i).is_some_and(|t| !compat(prog, t, ea)) {
                errs.push(HirVerifyError::new(file, loc, sp, format!("Method {:?} arg {} type mismatch", op, i)));
            }
        }
        if ty != ret {
            errs.push(HirVerifyError::new(file, loc, sp, format!("Method {:?} return type mismatch", op)));
        }
    };
    let require_recv = |want: TyId, errs: &mut Vec<HirVerifyError>| {
        if rt != want {
            errs.push(HirVerifyError::new(
                file,
                loc,
                sp,
                format!("Method {:?} receiver must be {}, got {}", op, prog.format_ty(want), prog.format_ty(rt)),
            ));
        }
    };

    match op {
        MethodOp::StrLen | MethodOp::StrCharLen | MethodOp::StrToInt => {
            require_recv(t_str, errs);
            check_sig(&[], t_int, errs);
        }
        MethodOp::StrIsEmpty => {
            require_recv(t_str, errs);
            check_sig(&[], t_bool, errs);
        }
        MethodOp::StrToFloat => {
            require_recv(t_str, errs);
            check_sig(&[], t_float, errs);
        }
        MethodOp::StrTrim | MethodOp::StrTrimStart | MethodOp::StrTrimEnd | MethodOp::StrUpper
        | MethodOp::StrLower | MethodOp::StrToStr => {
            require_recv(t_str, errs);
            check_sig(&[], t_str, errs);
        }
        MethodOp::StrFind => {
            require_recv(t_str, errs);
            check_sig(&[t_str], t_int, errs);
        }
        MethodOp::StrContains | MethodOp::StrStartsWith | MethodOp::StrEndsWith => {
            require_recv(t_str, errs);
            check_sig(&[t_str], t_bool, errs);
        }
        MethodOp::StrReplace => {
            require_recv(t_str, errs);
            check_sig(&[t_str, t_str], t_str, errs);
        }
        MethodOp::StrRepeat | MethodOp::StrCharAt => {
            require_recv(t_str, errs);
            check_sig(&[t_int], t_str, errs);
        }
        MethodOp::StrSlice => {
            require_recv(t_str, errs);
            check_sig(&[t_int, t_int], t_str, errs);
        }
        MethodOp::StrSplit => {
            require_recv(t_str, errs);
            if args.len() != 1 || arg_ty(0).is_some_and(|t| !compat(prog, t, t_str)) {
                errs.push(HirVerifyError::new(file, loc, sp, "str.split expects (str)"));
            }
            if !matches!(prog.types.get(ty), TyKind::Array(el) if *el == t_str) {
                errs.push(HirVerifyError::new(file, loc, sp, "str.split must return [str]"));
            }
        }
        MethodOp::StrChars | MethodOp::StrLines => {
            require_recv(t_str, errs);
            if !args.is_empty() || !matches!(prog.types.get(ty), TyKind::Array(el) if *el == t_str) {
                errs.push(HirVerifyError::new(file, loc, sp, "str.chars/lines must return [str]"));
            }
        }
        MethodOp::ArrLen
        | MethodOp::ArrIsEmpty
        | MethodOp::ArrClear
        | MethodOp::ArrSort
        | MethodOp::ArrReverse
        | MethodOp::ArrReserve
        | MethodOp::ArrCopy
        | MethodOp::ArrSlice
        | MethodOp::ArrJoin
        | MethodOp::ArrPush
        | MethodOp::ArrPop
        | MethodOp::ArrGet
        | MethodOp::ArrFirst
        | MethodOp::ArrLast
        | MethodOp::ArrIndexOf
        | MethodOp::ArrContains
        | MethodOp::ArrRemove
        | MethodOp::ArrInsert => {
            let TyKind::Array(el) = prog.types.get(rt).clone() else {
                errs.push(HirVerifyError::new(file, loc, sp, "Array method on non-Array receiver"));
                return;
            };
            match op {
                MethodOp::ArrLen => check_sig(&[], t_int, errs),
                MethodOp::ArrIsEmpty => check_sig(&[], t_bool, errs),
                MethodOp::ArrClear | MethodOp::ArrReverse => check_sig(&[], t_unit, errs),
                MethodOp::ArrSort => {
                    if el != t_int && el != t_float && el != t_str {
                        errs.push(HirVerifyError::new(file, loc, sp, "Array.sort requires [int], [float], or [str]"));
                    }
                    check_sig(&[], t_unit, errs);
                }
                MethodOp::ArrReserve => check_sig(&[t_int], t_unit, errs),
                MethodOp::ArrCopy => check_sig(&[], rt, errs),
                MethodOp::ArrSlice => check_sig(&[t_int, t_int], rt, errs),
                MethodOp::ArrJoin => {
                    if el != t_str {
                        errs.push(HirVerifyError::new(file, loc, sp, "Array.join requires [str]"));
                    }
                    check_sig(&[t_str], t_str, errs);
                }
                MethodOp::ArrPush => check_sig(&[el], t_unit, errs),
                MethodOp::ArrPop | MethodOp::ArrFirst | MethodOp::ArrLast => check_sig(&[], el, errs),
                MethodOp::ArrGet | MethodOp::ArrRemove => check_sig(&[t_int], el, errs),
                MethodOp::ArrIndexOf => {
                    if !is_equatable(prog, el) {
                        errs.push(HirVerifyError::new(file, loc, sp, "Array.index_of requires equatable element type"));
                    }
                    check_sig(&[el], t_int, errs);
                }
                MethodOp::ArrContains => {
                    if !is_equatable(prog, el) {
                        errs.push(HirVerifyError::new(file, loc, sp, "Array.contains requires equatable element type"));
                    }
                    check_sig(&[el], t_bool, errs);
                }
                MethodOp::ArrInsert => check_sig(&[t_int, el], t_unit, errs),
                _ => unreachable!(),
            }
        }
        MethodOp::MapLen
        | MethodOp::MapIsEmpty
        | MethodOp::MapClear
        | MethodOp::MapReserve
        | MethodOp::MapHas
        | MethodOp::MapGet
        | MethodOp::MapGetOr
        | MethodOp::MapSet
        | MethodOp::MapRemove
        | MethodOp::MapKeys
        | MethodOp::MapValues => {
            let TyKind::Map(kt, vt) = prog.types.get(rt).clone() else {
                errs.push(HirVerifyError::new(file, loc, sp, "Map method on non-Map receiver"));
                return;
            };
            match op {
                MethodOp::MapLen => check_sig(&[], t_int, errs),
                MethodOp::MapIsEmpty => check_sig(&[], t_bool, errs),
                MethodOp::MapClear => check_sig(&[], t_unit, errs),
                MethodOp::MapReserve => check_sig(&[t_int], t_unit, errs),
                MethodOp::MapHas | MethodOp::MapRemove => check_sig(&[kt], t_bool, errs),
                MethodOp::MapGet => check_sig(&[kt], vt, errs),
                MethodOp::MapGetOr => check_sig(&[kt, vt], vt, errs),
                MethodOp::MapSet => check_sig(&[kt, vt], t_unit, errs),
                MethodOp::MapKeys => {
                    if !args.is_empty() || !matches!(prog.types.get(ty), TyKind::Array(el) if *el == kt) {
                        errs.push(HirVerifyError::new(file, loc, sp, "Map.keys return mismatch"));
                    }
                }
                MethodOp::MapValues => {
                    if !args.is_empty() || !matches!(prog.types.get(ty), TyKind::Array(el) if *el == vt) {
                        errs.push(HirVerifyError::new(file, loc, sp, "Map.values return mismatch"));
                    }
                }
                _ => unreachable!(),
            }
        }
        MethodOp::OptIsSome
        | MethodOp::OptIsNone
        | MethodOp::OptUnwrap
        | MethodOp::OptExpect
        | MethodOp::OptUnwrapOr
        | MethodOp::OptOkOr => {
            let TyKind::Option(el) = prog.types.get(rt).clone() else {
                errs.push(HirVerifyError::new(file, loc, sp, "Option method on non-Option receiver"));
                return;
            };
            match op {
                MethodOp::OptIsSome | MethodOp::OptIsNone => check_sig(&[], t_bool, errs),
                MethodOp::OptUnwrap => check_sig(&[], el, errs),
                MethodOp::OptExpect => check_sig(&[t_str], el, errs),
                MethodOp::OptUnwrapOr => check_sig(&[el], el, errs),
                MethodOp::OptOkOr => {
                    if args.len() != 1 {
                        errs.push(HirVerifyError::new(file, loc, sp, "Method OptOkOr arity mismatch"));
                    }
                    let TyKind::Result(ok, err) = prog.types.get(ty).clone() else {
                        errs.push(HirVerifyError::new(file, loc, sp, "Option.ok_or must return Result"));
                        return;
                    };
                    if ok != el {
                        errs.push(HirVerifyError::new(file, loc, sp, "Option.ok_or Ok type mismatch"));
                    }
                    if arg_ty(0).is_some_and(|t| !compat(prog, t, err)) {
                        errs.push(HirVerifyError::new(file, loc, sp, "Method OptOkOr arg 0 type mismatch"));
                    }
                }
                _ => unreachable!(),
            }
        }
        MethodOp::ResIsOk
        | MethodOp::ResIsErr
        | MethodOp::ResUnwrap
        | MethodOp::ResExpect
        | MethodOp::ResUnwrapErr
        | MethodOp::ResUnwrapOr
        | MethodOp::ResOk
        | MethodOp::ResErr => {
            let TyKind::Result(ok, err) = prog.types.get(rt).clone() else {
                errs.push(HirVerifyError::new(file, loc, sp, "Result method on non-Result receiver"));
                return;
            };
            match op {
                MethodOp::ResIsOk | MethodOp::ResIsErr => check_sig(&[], t_bool, errs),
                MethodOp::ResUnwrap => check_sig(&[], ok, errs),
                MethodOp::ResExpect => check_sig(&[t_str], ok, errs),
                MethodOp::ResUnwrapErr => check_sig(&[], err, errs),
                MethodOp::ResUnwrapOr => check_sig(&[ok], ok, errs),
                MethodOp::ResOk => {
                    if !args.is_empty()
                        || !matches!(prog.types.get(ty), TyKind::Option(e) if *e == ok)
                    {
                        errs.push(HirVerifyError::new(file, loc, sp, "Result.ok must return Option[T]"));
                    }
                }
                MethodOp::ResErr => {
                    if !args.is_empty()
                        || !matches!(prog.types.get(ty), TyKind::Option(e) if *e == err)
                    {
                        errs.push(HirVerifyError::new(file, loc, sp, "Result.err must return Option[E]"));
                    }
                }
                _ => unreachable!(),
            }
        }
        MethodOp::JsonKind | MethodOp::JsonAsStr | MethodOp::JsonStringify | MethodOp::JsonPretty => {
            require_recv(t_json, errs);
            check_sig(&[], t_str, errs);
        }
        MethodOp::JsonIsNull | MethodOp::JsonAsBool => {
            require_recv(t_json, errs);
            check_sig(&[], t_bool, errs);
        }
        MethodOp::JsonLen | MethodOp::JsonAsInt => {
            require_recv(t_json, errs);
            check_sig(&[], t_int, errs);
        }
        MethodOp::JsonAsFloat => {
            require_recv(t_json, errs);
            check_sig(&[], t_float, errs);
        }
        MethodOp::JsonGet => {
            require_recv(t_json, errs);
            check_sig(&[t_str], t_json, errs);
        }
        MethodOp::JsonGetOr => {
            require_recv(t_json, errs);
            check_sig(&[t_str, t_json], t_json, errs);
        }
        MethodOp::JsonHas => {
            require_recv(t_json, errs);
            check_sig(&[t_str], t_bool, errs);
        }
        MethodOp::JsonAt => {
            require_recv(t_json, errs);
            check_sig(&[t_int], t_json, errs);
        }
        MethodOp::JsonSet => {
            require_recv(t_json, errs);
            check_sig(&[t_str, t_json], t_unit, errs);
        }
        MethodOp::JsonPush => {
            require_recv(t_json, errs);
            check_sig(&[t_json], t_unit, errs);
        }
        MethodOp::IntAbs => {
            require_recv(t_int, errs);
            check_sig(&[], t_int, errs);
        }
        MethodOp::IntToStr => {
            require_recv(t_int, errs);
            check_sig(&[], t_str, errs);
        }
        MethodOp::IntToFloat => {
            require_recv(t_int, errs);
            check_sig(&[], t_float, errs);
        }
        MethodOp::IntMin | MethodOp::IntMax | MethodOp::IntWrappingAdd | MethodOp::IntWrappingSub
        | MethodOp::IntWrappingMul | MethodOp::IntSaturatingAdd | MethodOp::IntSaturatingSub
        | MethodOp::IntSaturatingMul => {
            require_recv(t_int, errs);
            check_sig(&[t_int], t_int, errs);
        }
        MethodOp::FloatAbs | MethodOp::FloatRound | MethodOp::FloatFloor | MethodOp::FloatCeil => {
            require_recv(t_float, errs);
            check_sig(&[], t_float, errs);
        }
        MethodOp::FloatToInt => {
            require_recv(t_float, errs);
            check_sig(&[], t_int, errs);
        }
        MethodOp::FloatToStr => {
            require_recv(t_float, errs);
            check_sig(&[], t_str, errs);
        }
        MethodOp::FloatFmt => {
            require_recv(t_float, errs);
            check_sig(&[t_int], t_str, errs);
        }
        MethodOp::BoolToStr => {
            require_recv(t_bool, errs);
            check_sig(&[], t_str, errs);
        }
    }
}

fn is_valid_assign_target(prog: &HirProgram, body: &HirBody, eid: ExprId) -> bool {
    fn check(
        prog: &HirProgram,
        body: &HirBody,
        eid: ExprId,
        visited: &mut HashSet<ExprId>,
    ) -> bool {
        if !visited.insert(eid) {
            return false;
        }
        let Some(expr) = body.exprs.get(eid) else { return false };
        match &expr.kind {
            HirExprKind::Local(lid) => body.locals.get(*lid).is_some_and(|l| l.mutable),
            HirExprKind::FieldAccess { base, .. } => check(prog, body, *base, visited),
            HirExprKind::Index { base, .. } => {
                let Some(b) = body.exprs.get(*base) else { return false };
                if !prog.types.contains(b.ty)
                    || !matches!(prog.types.get(b.ty), TyKind::Array(_) | TyKind::Map(_, _))
                {
                    return false;
                }
                if let HirExprKind::Local(lid) = &b.kind {
                    return body.locals.get(*lid).is_some_and(|l| l.mutable);
                }
                true
            }
            _ => false,
        }
    }
    let mut visited: HashSet<ExprId> = HashSet::new();
    check(prog, body, eid, &mut visited)
}

fn verify_stmts(
    prog: &HirProgram,
    body: &HirBody,
    fn_ret: TyId,
    acyclic: bool,
    file: &str,
    loc: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    let t_int = prog.types.int;
    let t_float = prog.types.float;
    let t_bool = prog.types.bool_;
    let t_str = prog.types.str_;
    let t_unit = prog.types.unit;
    let t_never = prog.types.never;

    for (sid, stmt) in body.stmts.iter() {
        let sp = Some(stmt.span);
        match &stmt.kind {
            HirStmtKind::Let { local, init } => {
                if body.locals.contains(*local) && body.exprs.contains(*init) {
                    let lt = body.locals[*local].ty;
                    let it = body.exprs[*init].ty;
                    if !compat(prog, it, lt) && !(lt == t_unit && it == t_never) {
                        errs.push(HirVerifyError::new(
                            file,
                            loc,
                            sp,
                            format!("{:?} Let init type {} != local type {}", sid, prog.format_ty(it), prog.format_ty(lt)),
                        ));
                    }
                }
            }
            HirStmtKind::Assign { target, op, value, .. } => {
                if acyclic && body.exprs.contains(*target) && !is_valid_assign_target(prog, body, *target) {
                    errs.push(HirVerifyError::new(file, loc, sp, "Assign target is not a mutable lvalue"));
                }
                if body.exprs.contains(*target) && body.exprs.contains(*value) {
                    let tt = body.exprs[*target].ty;
                    let vt = body.exprs[*value].ty;
                    match op {
                        None => {
                            if !compat(prog, vt, tt) {
                                errs.push(HirVerifyError::new(file, loc, sp, "Assign value type != target type"));
                            }
                        }
                        Some(BinOp::Add) if tt == t_str => {
                            if !compat(prog, vt, t_str) {
                                errs.push(HirVerifyError::new(file, loc, sp, "str += requires str operand"));
                            }
                        }
                        Some(bop)
                            if matches!(
                                bop,
                                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                            ) && (tt == t_int || tt == t_float) =>
                        {
                            if !compat(prog, vt, tt) {
                                errs.push(HirVerifyError::new(
                                    file,
                                    loc,
                                    sp,
                                    format!("compound assign {:?}= type mismatch: {} vs {}", bop, prog.format_ty(tt), prog.format_ty(vt)),
                                ));
                            }
                        }
                        Some(bop) => {
                            errs.push(HirVerifyError::new(
                                file,
                                loc,
                                sp,
                                format!("invalid compound assign operator {:?}= for {}", bop, prog.format_ty(tt)),
                            ));
                        }
                    }
                }
            }
            HirStmtKind::Return(Some(e)) => {
                if body.exprs.contains(*e) && !compat(prog, body.exprs[*e].ty, fn_ret) {
                    errs.push(HirVerifyError::new(file, loc, sp, "Return value type != fn return type"));
                }
            }
            HirStmtKind::Return(None) => {
                if fn_ret != t_unit {
                    errs.push(HirVerifyError::new(file, loc, sp, "bare Return in non-unit function"));
                }
            }
            HirStmtKind::While { cond, .. } | HirStmtKind::If { cond, .. } => {
                if body.exprs.contains(*cond) && !compat(prog, body.exprs[*cond].ty, t_bool) {
                    errs.push(HirVerifyError::new(file, loc, sp, "While/If condition must be bool"));
                }
            }
            HirStmtKind::ForRange { local, from, to, .. } => {
                if body.locals.contains(*local) && body.locals[*local].ty != t_int {
                    errs.push(HirVerifyError::new(file, loc, sp, "ForRange local must be int"));
                }
                if body.exprs.contains(*from) && !compat(prog, body.exprs[*from].ty, t_int) {
                    errs.push(HirVerifyError::new(file, loc, sp, "ForRange from must be int"));
                }
                if body.exprs.contains(*to) && !compat(prog, body.exprs[*to].ty, t_int) {
                    errs.push(HirVerifyError::new(file, loc, sp, "ForRange to must be int"));
                }
            }
            HirStmtKind::ForIter { local, iter, .. } => {
                if body.locals.contains(*local) && body.exprs.contains(*iter) {
                    match prog.types.get(body.exprs[*iter].ty) {
                        TyKind::Array(el) if *el == body.locals[*local].ty => {}
                        TyKind::Never if body.locals[*local].ty == t_unit => {}
                        _ => errs.push(HirVerifyError::new(file, loc, sp, "ForIter must iterate over Array matching local type")),
                    }
                }
            }
            HirStmtKind::Expr(_) | HirStmtKind::Break | HirStmtKind::Continue | HirStmtKind::Loop { .. } | HirStmtKind::Block(_) => {}
        }
    }
}

fn verify_pats(
    prog: &HirProgram,
    body: &HirBody,
    file: &str,
    loc: &str,
    errs: &mut Vec<HirVerifyError>,
) {
    for (pid, pat) in body.pats.iter() {
        let sp = Some(pat.span);
        let ty = pat.ty;
        if !prog.types.contains(ty) {
            continue;
        }
        match &pat.kind {
            HirPatKind::Wildcard => {}
            HirPatKind::Unit => {
                if ty != prog.types.unit && ty != prog.types.never {
                    errs.push(HirVerifyError::new(file, loc, sp, format!("{:?} Unit pat on non-unit type", pid)));
                }
            }
            HirPatKind::Bind(lid) => {
                if body.locals.contains(*lid) && body.locals[*lid].ty != ty {
                    errs.push(HirVerifyError::new(file, loc, sp, format!("{:?} Bind pat local type mismatch", pid)));
                }
            }
            HirPatKind::Int(_) => {
                if ty != prog.types.int && ty != prog.types.never {
                    errs.push(HirVerifyError::new(file, loc, sp, "Int pat on non-int type"));
                }
            }
            HirPatKind::Str(_) => {
                if ty != prog.types.str_ && ty != prog.types.never {
                    errs.push(HirVerifyError::new(file, loc, sp, "Str pat on non-str type"));
                }
            }
            HirPatKind::Bool(_) => {
                if ty != prog.types.bool_ && ty != prog.types.never {
                    errs.push(HirVerifyError::new(file, loc, sp, "Bool pat on non-bool type"));
                }
            }
            HirPatKind::Variant { adt, variant_idx, fields } => {
                let Some(vfields) = lookup_adt_variant(prog, *adt, *variant_idx, ty) else {
                    errs.push(HirVerifyError::new(file, loc, sp, "Variant pat invalid adt/variant/type"));
                    continue;
                };
                if let HirVariantFields::Tuple(ts) = &vfields {
                    if fields.len() != ts.len() {
                        errs.push(HirVerifyError::new(
                            file,
                            loc,
                            sp,
                            format!("Variant tuple pat arity mismatch: expected {}, got {}", ts.len(), fields.len()),
                        ));
                    }
                }
                let mut seen = HashSet::new();
                for &(fidx, fp) in fields {
                    if !seen.insert(fidx) {
                        errs.push(HirVerifyError::new(file, loc, sp, "Variant pat duplicate field index"));
                    }
                    let expected_fty = match &vfields {
                        HirVariantFields::Unit => None,
                        HirVariantFields::Tuple(ts) => ts.get(fidx as usize).copied(),
                        HirVariantFields::Named(fs) => fs.get(fidx as usize).map(|f| f.ty),
                    };
                    match expected_fty {
                        Some(fty) if body.pats.contains(fp) && body.pats[fp].ty == fty => {}
                        Some(_) => errs.push(HirVerifyError::new(file, loc, sp, "Variant pat field type mismatch")),
                        None => errs.push(HirVerifyError::new(file, loc, sp, "Variant pat field index out of bounds")),
                    }
                }
            }
        }
    }
}

fn lookup_adt_variant(
    prog: &HirProgram,
    adt: HirAdt,
    variant_idx: u32,
    ty: TyId,
) -> Option<HirVariantFields> {
    match adt {
        HirAdt::Enum(eid) => {
            if !prog.enums.contains(eid) || !matches!(prog.types.get(ty), TyKind::Enum(e) if *e == eid) {
                return None;
            }
            prog.enums[eid].variants.get(variant_idx as usize).map(|v| v.fields.clone())
        }
        HirAdt::Option => {
            let TyKind::Option(inner) = prog.types.get(ty).clone() else { return None };
            match variant_idx {
                0 => Some(HirVariantFields::Unit),
                1 => Some(HirVariantFields::Tuple(vec![inner])),
                _ => None,
            }
        }
        HirAdt::Result => {
            let TyKind::Result(ok, err) = prog.types.get(ty).clone() else { return None };
            match variant_idx {
                0 => Some(HirVariantFields::Tuple(vec![ok])),
                1 => Some(HirVariantFields::Tuple(vec![err])),
                _ => None,
            }
        }
        HirAdt::Mono(mid) => {
            if !prog.mono_adts.contains(mid) {
                return None;
            }
            let mono = &prog.mono_adts[mid];
            let kind_matches = match (mono.kind, prog.types.get(ty)) {
                (MonoAdtKind::UserEnum(e1), TyKind::Enum(e2)) => e1 == *e2,
                (MonoAdtKind::Option(t1), TyKind::Option(t2)) => t1 == *t2,
                (MonoAdtKind::Result(ok1, er1), TyKind::Result(ok2, er2)) => ok1 == *ok2 && er1 == *er2,
                _ => false,
            };
            if !kind_matches {
                return None;
            }
            mono.variants.get(variant_idx as usize).map(|v| v.fields.clone())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_variant_expr_fields(
    prog: &HirProgram,
    body: &HirBody,
    vfields: &HirVariantFields,
    fields: &[(u32, ExprId)],
    file: &str,
    loc: &str,
    sp: Option<Span>,
    errs: &mut Vec<HirVerifyError>,
) {
    let expected_len = match vfields {
        HirVariantFields::Unit => 0,
        HirVariantFields::Tuple(ts) => ts.len(),
        HirVariantFields::Named(fs) => fs.len(),
    };
    if fields.len() != expected_len {
        errs.push(HirVerifyError::new(file, loc, sp, "EnumConstruct field count mismatch"));
    }
    let mut seen = HashSet::new();
    for &(fidx, fe) in fields {
        if !seen.insert(fidx) {
            errs.push(HirVerifyError::new(file, loc, sp, "EnumConstruct duplicate field index"));
        }
        let expected_fty = match vfields {
            HirVariantFields::Unit => None,
            HirVariantFields::Tuple(ts) => ts.get(fidx as usize).copied(),
            HirVariantFields::Named(fs) => fs.get(fidx as usize).map(|f| f.ty),
        };
        match expected_fty {
            Some(fty) if body.exprs.contains(fe) && compat(prog, body.exprs[fe].ty, fty) => {}
            Some(_) => errs.push(HirVerifyError::new(file, loc, sp, "EnumConstruct field type mismatch")),
            None => errs.push(HirVerifyError::new(file, loc, sp, "EnumConstruct field index out of bounds")),
        }
    }
}

/// Independently verify all structural and semantic invariants of `prog`
/// after Pass 4 (`monomorphize`, `check_exhaustiveness`, `analyze_program`).
pub fn verify_hir_post_m4(prog: &HirProgram) -> Result<(), Vec<HirVerifyError>> {
    let mut errs = match verify_hir(prog) {
        Ok(()) => Vec::new(),
        Err(e) => e,
    };

    let mut map_keys_ok = vec![false; prog.types.len()];

    // 1. MonoAdt table bijection, unique c_name, dense variant tags, concrete/hashable fields.
    if prog.mono_adt_by_kind.len() != prog.mono_adts.len() {
        errs.push(HirVerifyError::new(
            "",
            "mono_adts",
            None,
            format!(
                "mono_adt_by_kind.len()={} != mono_adts.len()={}",
                prog.mono_adt_by_kind.len(),
                prog.mono_adts.len()
            ),
        ));
    }
    let mut seen_c_names: HashSet<&str> = prog.structs.iter().map(|(_, s)| s.c_name.as_str()).collect();
    for (mid, mono) in prog.mono_adts.iter() {
        let loc = format!("mono_adt {:?} ({})", mid, mono.c_name);
        if mono.id != mid {
            errs.push(HirVerifyError::new(
                "",
                &loc,
                None,
                format!("self-id mismatch {:?}", mono.id),
            ));
        }
        if prog.mono_adt_by_kind.get(&mono.kind) != Some(&mid) {
            errs.push(HirVerifyError::new(
                "",
                &loc,
                None,
                "missing or mismatched entry in mono_adt_by_kind",
            ));
        }
        if !seen_c_names.insert(mono.c_name.as_str()) {
            errs.push(HirVerifyError::new(
                "",
                &loc,
                None,
                format!("duplicate MonoAdt c_name '{}'", mono.c_name),
            ));
        }
        match mono.kind {
            MonoAdtKind::UserEnum(eid) => {
                if !prog.enums.contains(eid) {
                    errs.push(HirVerifyError::new(
                        "",
                        &loc,
                        None,
                        format!("UserEnum {:?} out of bounds", eid),
                    ));
                } else if mono.variants.len() != prog.enums[eid].variants.len() {
                    errs.push(HirVerifyError::new(
                        "",
                        &loc,
                        None,
                        "UserEnum variant count mismatch",
                    ));
                }
            }
            MonoAdtKind::Option(t) => {
                check_concrete_ty(prog, t, &mut map_keys_ok, false, "", &loc, None, "Option inner", &mut errs);
                if mono.variants.len() != 2 {
                    errs.push(HirVerifyError::new("", &loc, None, "Option must have 2 variants"));
                }
            }
            MonoAdtKind::Result(ok, err) => {
                check_concrete_ty(prog, ok, &mut map_keys_ok, false, "", &loc, None, "Result ok", &mut errs);
                check_concrete_ty(prog, err, &mut map_keys_ok, false, "", &loc, None, "Result err", &mut errs);
                if mono.variants.len() != 2 {
                    errs.push(HirVerifyError::new("", &loc, None, "Result must have 2 variants"));
                }
            }
        }
        if mono.variants.is_empty() {
            errs.push(HirVerifyError::new("", &loc, None, "MonoAdt has zero variants"));
        }
        for (idx, v) in mono.variants.iter().enumerate() {
            if v.tag != idx as u32 {
                errs.push(HirVerifyError::new(
                    "",
                    &loc,
                    Some(v.span),
                    format!("variant '{}' has non-dense tag {} (expected {})", v.name, v.tag, idx),
                ));
            }
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    for (j, &t) in ts.iter().enumerate() {
                        check_concrete_ty(
                            prog,
                            t,
                            &mut map_keys_ok,
                            false,
                            "",
                            &loc,
                            Some(v.span),
                            &format!("variant {}[{}]", v.name, j),
                            &mut errs,
                        );
                    }
                }
                HirVariantFields::Named(fs) => {
                    for f in fs {
                        check_concrete_ty(
                            prog,
                            f.ty,
                            &mut map_keys_ok,
                            false,
                            "",
                            &loc,
                            Some(f.span),
                            &format!("variant {}.{}", v.name, f.name),
                            &mut errs,
                        );
                    }
                }
            }
        }
    }

    // 2. Every EnumId must be registered as MonoAdtKind::UserEnum(eid).
    for (eid, e) in prog.enums.iter() {
        if !prog.mono_adt_by_kind.contains_key(&MonoAdtKind::UserEnum(eid)) {
            let file = prog.modules.get(e.module).map(|m| m.file.as_str()).unwrap_or("");
            errs.push(HirVerifyError::new(
                file,
                format!("enum {}", e.name),
                Some(e.span),
                format!("enum {:?} missing from mono_adt_by_kind", eid),
            ));
        }
    }

    // 3. type_emit_order completeness, uniqueness, and strict topological by-value order.
    let mut emit_pos: std::collections::HashMap<super::EmitType, usize> =
        std::collections::HashMap::with_capacity(prog.type_emit_order.len());
    for (idx, &et) in prog.type_emit_order.iter().enumerate() {
        let valid = match et {
            super::EmitType::Struct(sid) => prog.structs.contains(sid),
            super::EmitType::MonoAdt(mid) => prog.mono_adts.contains(mid),
        };
        if !valid {
            errs.push(HirVerifyError::new(
                "",
                "type_emit_order",
                None,
                format!("out-of-bounds entry {:?} at index {}", et, idx),
            ));
            continue;
        }
        if emit_pos.insert(et, idx).is_some() {
            errs.push(HirVerifyError::new(
                "",
                "type_emit_order",
                None,
                format!("duplicate entry {:?}", et),
            ));
        }
    }
    let expected_total = prog.structs.len() + prog.mono_adts.len();
    if emit_pos.len() != expected_total {
        errs.push(HirVerifyError::new(
            "",
            "type_emit_order",
            None,
            format!(
                "incomplete type_emit_order: got {} unique entries, expected {}",
                emit_pos.len(),
                expected_total
            ),
        ));
    }
    let check_dep = |prog: &HirProgram,
                     emit_pos: &std::collections::HashMap<super::EmitType, usize>,
                     owner: super::EmitType,
                     owner_pos: usize,
                     ty: TyId,
                     errs: &mut Vec<HirVerifyError>| {
        if !prog.types.contains(ty) {
            return;
        }
        let dep = match prog.types.get(ty) {
            TyKind::Struct(sid) => Some(super::EmitType::Struct(*sid)),
            TyKind::Enum(eid) => prog
                .mono_adt_by_kind
                .get(&MonoAdtKind::UserEnum(*eid))
                .copied()
                .map(super::EmitType::MonoAdt),
            TyKind::Option(t) => prog
                .mono_adt_by_kind
                .get(&MonoAdtKind::Option(*t))
                .copied()
                .map(super::EmitType::MonoAdt),
            TyKind::Result(ok, err) => prog
                .mono_adt_by_kind
                .get(&MonoAdtKind::Result(*ok, *err))
                .copied()
                .map(super::EmitType::MonoAdt),
            _ => None, // Array / Map are heap-indirected pointers.
        };
        if let Some(d) = dep {
            match emit_pos.get(&d).copied() {
                Some(dp) if dp < owner_pos => {}
                Some(dp) => errs.push(HirVerifyError::new(
                    "",
                    "type_emit_order",
                    None,
                    format!("{:?} (pos {}) depends by value on {:?} (pos {})", owner, owner_pos, d, dp),
                )),
                None => errs.push(HirVerifyError::new(
                    "",
                    "type_emit_order",
                    None,
                    format!("{:?} depends by value on {:?} missing from type_emit_order", owner, d),
                )),
            }
        }
    };
    for (idx, &et) in prog.type_emit_order.iter().enumerate() {
        match et {
            super::EmitType::Struct(sid) if prog.structs.contains(sid) => {
                for f in &prog.structs[sid].fields {
                    check_dep(prog, &emit_pos, et, idx, f.ty, &mut errs);
                }
            }
            super::EmitType::MonoAdt(mid) if prog.mono_adts.contains(mid) => {
                for v in &prog.mono_adts[mid].variants {
                    match &v.fields {
                        HirVariantFields::Unit => {}
                        HirVariantFields::Tuple(ts) => {
                            for &t in ts {
                                check_dep(prog, &emit_pos, et, idx, t, &mut errs);
                            }
                        }
                        HirVariantFields::Named(fs) => {
                            for f in fs {
                                check_dep(prog, &emit_pos, et, idx, f.ty, &mut errs);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // 4. Per-function M4 invariants: Mono rewrite, borrow, move_plan, tail_move_plan, fusion_plan.
    for (fid, hf) in prog.fns.iter() {
        let file = prog.modules.get(hf.module).map(|m| m.file.as_str()).unwrap_or("");
        let loc = format!("fn {} ({:?})", hf.name, fid);
        let Some(body) = &hf.body else {
            continue;
        };

        // All EnumConstruct and Pat::Variant must be rewritten to HirAdt::Mono.
        for (eid, expr) in body.exprs.iter() {
            if let HirExprKind::EnumConstruct { adt, .. } = expr.kind {
                match adt {
                    HirAdt::Mono(mid) if prog.mono_adts.contains(mid) => {}
                    other => errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(expr.span),
                        format!("expr {:?} EnumConstruct not rewritten to valid MonoAdt: {:?}", eid, other),
                    )),
                }
            }
        }
        for (pid, pat) in body.pats.iter() {
            if let HirPatKind::Variant { adt, .. } = pat.kind {
                match adt {
                    HirAdt::Mono(mid) if prog.mono_adts.contains(mid) => {}
                    other => errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(pat.span),
                        format!("pat {:?} Variant not rewritten to valid MonoAdt: {:?}", pid, other),
                    )),
                }
            }
        }

        // Borrow consistency.
        if hf.borrow.len() != hf.params.len() {
            errs.push(HirVerifyError::new(
                file,
                &loc,
                Some(hf.span),
                format!("borrow.len()={} != params.len()={}", hf.borrow.len(), hf.params.len()),
            ));
        } else {
            for (i, &lp) in hf.params.iter().enumerate() {
                if hf.export && hf.borrow[i] {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(hf.span),
                        format!("export fn param {} must not be borrowed", i),
                    ));
                }
                if body.locals.contains(lp) && body.locals[lp].borrowed != hf.borrow[i] {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(body.locals[lp].span),
                        format!(
                            "param {:?} borrowed={} != hf.borrow[{}]={}",
                            lp, body.locals[lp].borrowed, i, hf.borrow[i]
                        ),
                    ));
                }
            }
        }

        // Collect locals referenced inside ensures clauses (must never be moved).
        let mut ensures_locals = HashSet::new();
        let mut stk: Vec<ChildNode> = hf.ensures.iter().copied().map(ChildNode::Expr).collect();
        let mut seen_e = HashSet::new();
        let mut seen_s = HashSet::new();
        while let Some(node) = stk.pop() {
            match node {
                ChildNode::Expr(e) => {
                    if !body.exprs.contains(e) || !seen_e.insert(e) {
                        continue;
                    }
                    if let HirExprKind::Local(l) = body.exprs[e].kind {
                        ensures_locals.insert(l);
                    }
                    visit_expr_children_full(&body.exprs[e].kind, |c| stk.push(c));
                }
                ChildNode::Stmt(s) => {
                    if !body.stmts.contains(s) || !seen_s.insert(s) {
                        continue;
                    }
                    visit_stmt_children(&body.stmts[s].kind, |c| stk.push(c));
                }
            }
        }

        // move_plan checks.
        for (&sid, locals) in &body.move_plan {
            if !body.stmts.contains(sid) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("move_plan key {:?} out of bounds", sid),
                ));
                continue;
            }
            for &lid in locals {
                if !body.locals.contains(lid) {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(body.stmts[sid].span),
                        format!("move_plan local {:?} out of bounds", lid),
                    ));
                    continue;
                }
                if body.locals[lid].borrowed {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(body.stmts[sid].span),
                        format!("move_plan moves borrowed local {:?}", lid),
                    ));
                }
                if ensures_locals.contains(&lid) {
                    errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        Some(body.stmts[sid].span),
                        format!("move_plan moves local {:?} referenced in ensures", lid),
                    ));
                }
            }
        }

        // tail_move_plan checks.
        for &lid in &body.tail_move_plan {
            if !body.locals.contains(lid) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("tail_move_plan local {:?} out of bounds", lid),
                ));
                continue;
            }
            if body.locals[lid].borrowed {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("tail_move_plan moves borrowed local {:?}", lid),
                ));
            }
            if ensures_locals.contains(&lid) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("tail_move_plan moves local {:?} referenced in ensures", lid),
                ));
            }
        }

        // fusion_plan checks.
        for (&sid, info) in &body.fusion_plan {
            if !body.stmts.contains(sid) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    Some(hf.span),
                    format!("fusion_plan key {:?} out of bounds", sid),
                ));
                continue;
            }
            let sp = Some(body.stmts[sid].span);
            if !matches!(body.stmts[sid].kind, HirStmtKind::If { .. }) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    sp,
                    format!("fusion_plan key {:?} is not HirStmtKind::If", sid),
                ));
            }
            if !body.locals.contains(info.map_local) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    sp,
                    format!("fusion_plan map_local {:?} out of bounds", info.map_local),
                ));
            } else {
                let mty = body.locals[info.map_local].ty;
                match prog.types.get(mty) {
                    TyKind::Map(_, v) if *v == info.val_ty => {}
                    _ => errs.push(HirVerifyError::new(
                        file,
                        &loc,
                        sp,
                        "fusion_plan map_local is not a Map with matching val_ty",
                    )),
                }
            }
            if !body.exprs.contains(info.key_expr) {
                errs.push(HirVerifyError::new(
                    file,
                    &loc,
                    sp,
                    format!("fusion_plan key_expr {:?} out of bounds", info.key_expr),
                ));
            }
        }
    }

    if errs.is_empty() { Ok(()) } else { Err(errs) }
}
