//! Pass 4a — Monomorphization of enums, `Option[T]`, and `Result[T, E]`.
//!
//! Responsibilities:
//! - Register every user enum in `prog.mono_adts` / `prog.mono_adt_by_kind`.
//! - Iteratively discover and instantiate every concrete `Option[T]` and
//!   `Result[T, E]` referenced anywhere in headers or function bodies.
//! - Assign deterministic, collision-free Polish-notation mangled C names
//!   (`Q_G...`, falling back to `Q_G_{id}` when longer than 120 characters).
//! - Rewrite every `HirAdt::{Enum, Option, Result}` in `EnumConstruct` and
//!   `HirPatKind::Variant` nodes to `HirAdt::Mono(MonoAdtId)`.
//! - Compute a strict topological by-value emission order in
//!   `prog.type_emit_order` using an iterative 3-color DFS.
//!
//! Zero recursion, zero `unsafe`, bounded by `MAX_MONO_ADTS`.

use super::{
    EmitType, HirAdt, HirExprKind, HirPatKind, HirProgram, HirVariant, HirVariantFields, MonoAdt,
    MonoAdtId, MonoAdtKind, StructId, TyId, TyKind,
};
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Safety cap on total monomorphized ADTs to prevent runaway instantiation.
pub const MAX_MONO_ADTS: usize = 16_384;

/// Maximum length of a Polish-mangled C identifier before falling back to `Q_G_{id}`.
const MAX_MANGLED_LEN: usize = 120;

/// Run monomorphization on `prog`.
///
/// Returns diagnostics if any non-concrete type (`Infer`, `Error`, `Param`,
/// `GenericStruct`, `GenericEnum`) survives into Pass 4 or if `MAX_MONO_ADTS`
/// is exceeded.
pub fn monomorphize(prog: &mut HirProgram) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut cap_reported = false;

    // 1. Register all user enums in deterministic EnumId order.
    let enum_ids: Vec<_> = prog.enums.iter().map(|(eid, _)| eid).collect();
    for eid in enum_ids {
        let kind = MonoAdtKind::UserEnum(eid);
        if prog.mono_adt_by_kind.contains_key(&kind) {
            continue;
        }
        let c_name = prog.enums[eid].c_name.clone();
        let variants = prog.enums[eid].variants.clone();
        let id = prog.mono_adts.alloc(MonoAdt {
            id: MonoAdtId(0),
            kind,
            c_name,
            variants,
        });
        prog.mono_adts[id].id = id;
        prog.mono_adt_by_kind.insert(kind, id);
    }

    // 2. Collect all root TyIds from headers and function bodies.
    let mut worklist: Vec<(TyId, String, Span)> = Vec::new();
    for (_, s) in prog.structs.iter() {
        let file = prog.modules.get(s.module).map(|m| m.file.clone()).unwrap_or_default();
        for f in &s.fields {
            worklist.push((f.ty, file.clone(), f.span));
        }
    }
    for (_, e) in prog.enums.iter() {
        let file = prog.modules.get(e.module).map(|m| m.file.clone()).unwrap_or_default();
        for v in &e.variants {
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    for &t in ts {
                        worklist.push((t, file.clone(), v.span));
                    }
                }
                HirVariantFields::Named(fs) => {
                    for f in fs {
                        worklist.push((f.ty, file.clone(), f.span));
                    }
                }
            }
        }
    }
    for (_, hf) in prog.fns.iter() {
        let file = prog.modules.get(hf.module).map(|m| m.file.clone()).unwrap_or_default();
        for p in &hf.param_sigs {
            worklist.push((p.ty, file.clone(), p.span));
        }
        worklist.push((hf.ret, file.clone(), hf.span));
        if let Some(body) = &hf.body {
            for (_, local) in body.locals.iter() {
                worklist.push((local.ty, file.clone(), local.span));
            }
            for (_, expr) in body.exprs.iter() {
                worklist.push((expr.ty, file.clone(), expr.span));
                match &expr.kind {
                    HirExprKind::Cast { target, .. } => {
                        worklist.push((*target, file.clone(), expr.span));
                    }
                    HirExprKind::ArrayLit { elem_ty, .. }
                    | HirExprKind::ArrayRepeat { elem_ty, .. } => {
                        worklist.push((*elem_ty, file.clone(), expr.span));
                    }
                    HirExprKind::MapNew { key_ty, val_ty } => {
                        worklist.push((*key_ty, file.clone(), expr.span));
                        worklist.push((*val_ty, file.clone(), expr.span));
                    }
                    _ => {}
                }
            }
            for (_, pat) in body.pats.iter() {
                worklist.push((pat.ty, file.clone(), pat.span));
            }
        }
    }

    // 3. Iteratively validate types and instantiate Option/Result MonoAdts.
    let mut visited: HashSet<TyId> = HashSet::new();
    let mut used_c_names: HashSet<String> =
        prog.mono_adts.iter().map(|(_, m)| m.c_name.clone()).collect();
    let dummy_span = Span { start: 0, end: 0, line: 1, col: 1 };

    while let Some((tid, file, span)) = worklist.pop() {
        if !visited.insert(tid) {
            continue;
        }
        if !prog.types.contains(tid) {
            diags.push(Diagnostic {
                code: "E999",
                msg: format!("internal monomorphization error: invalid {:?}", tid),
                span,
                hint: None,
                file,
            });
            continue;
        }
        let kind = prog.types.get(tid).clone();
        match kind {
            TyKind::Infer(_)
            | TyKind::Error
            | TyKind::Param(_)
            | TyKind::Fn { .. }
            | TyKind::GenericStruct { .. }
            | TyKind::GenericEnum { .. } => {
                diags.push(Diagnostic {
                    code: "E999",
                    msg: format!(
                        "internal monomorphization error: non-concrete type {}",
                        prog.format_ty(tid)
                    ),
                    span,
                    hint: None,
                    file,
                });
            }
            TyKind::Option(inner) => {
                let mk = MonoAdtKind::Option(inner);
                if !prog.mono_adt_by_kind.contains_key(&mk) {
                    if prog.mono_adts.len() >= MAX_MONO_ADTS {
                        if !cap_reported {
                            cap_reported = true;
                            diags.push(Diagnostic {
                                code: "E999",
                                msg: format!(
                                    "monomorphization limit exceeded ({} ADTs)",
                                    MAX_MONO_ADTS
                                ),
                                span,
                                hint: None,
                                file: file.clone(),
                            });
                        }
                    } else {
                        let variants = vec![
                            HirVariant {
                                name: "None".to_string(),
                                tag: 0,
                                fields: HirVariantFields::Unit,
                                span: dummy_span,
                            },
                            HirVariant {
                                name: "Some".to_string(),
                                tag: 1,
                                fields: HirVariantFields::Tuple(vec![inner]),
                                span: dummy_span,
                            },
                        ];
                        let id = alloc_mono_adt(prog, tid, mk, variants, &mut used_c_names);
                        let _ = id;
                    }
                }
                worklist.push((inner, file, span));
            }
            TyKind::Result(ok, err) => {
                let mk = MonoAdtKind::Result(ok, err);
                if !prog.mono_adt_by_kind.contains_key(&mk) {
                    if prog.mono_adts.len() >= MAX_MONO_ADTS {
                        if !cap_reported {
                            cap_reported = true;
                            diags.push(Diagnostic {
                                code: "E999",
                                msg: format!(
                                    "monomorphization limit exceeded ({} ADTs)",
                                    MAX_MONO_ADTS
                                ),
                                span,
                                hint: None,
                                file: file.clone(),
                            });
                        }
                    } else {
                        let variants = vec![
                            HirVariant {
                                name: "Ok".to_string(),
                                tag: 0,
                                fields: HirVariantFields::Tuple(vec![ok]),
                                span: dummy_span,
                            },
                            HirVariant {
                                name: "Err".to_string(),
                                tag: 1,
                                fields: HirVariantFields::Tuple(vec![err]),
                                span: dummy_span,
                            },
                        ];
                        let id = alloc_mono_adt(prog, tid, mk, variants, &mut used_c_names);
                        let _ = id;
                    }
                }
                worklist.push((ok, file.clone(), span));
                worklist.push((err, file, span));
            }
            TyKind::Array(elem) => {
                worklist.push((elem, file, span));
            }
            TyKind::Map(k, v) => {
                worklist.push((k, file.clone(), span));
                worklist.push((v, file, span));
            }
            TyKind::Int
            | TyKind::Float
            | TyKind::Bool
            | TyKind::Str
            | TyKind::Unit
            | TyKind::Json
            | TyKind::Never
            | TyKind::Struct(_)
            | TyKind::Enum(_) => {}
        }
    }

    if !diags.is_empty() {
        return diags;
    }

    // 4. Rewrite all HirAdt::{Enum, Option, Result} -> HirAdt::Mono across all bodies.
    let fn_ids: Vec<_> = prog.fns.iter().map(|(fid, _)| fid).collect();
    for fid in fn_ids {
        let file = prog.modules.get(prog.fns[fid].module).map(|m| m.file.clone()).unwrap_or_default();
        let Some(mut body) = prog.fns[fid].body.take() else {
            continue;
        };
        for (_, expr) in body.exprs.iter_mut() {
            if let HirExprKind::EnumConstruct { adt, .. } = &mut expr.kind {
                if let Some(mid) = resolve_mono_adt(prog, *adt, expr.ty) {
                    *adt = HirAdt::Mono(mid);
                } else if !matches!(*adt, HirAdt::Mono(_)) {
                    diags.push(Diagnostic {
                        code: "E999",
                        msg: format!(
                            "internal monomorphization error: could not resolve {:?} for {}",
                            adt,
                            prog.format_ty(expr.ty)
                        ),
                        span: expr.span,
                        hint: None,
                        file: file.clone(),
                    });
                }
            }
        }
        for (_, pat) in body.pats.iter_mut() {
            if let HirPatKind::Variant { adt, .. } = &mut pat.kind {
                if let Some(mid) = resolve_mono_adt(prog, *adt, pat.ty) {
                    *adt = HirAdt::Mono(mid);
                } else if !matches!(*adt, HirAdt::Mono(_)) {
                    diags.push(Diagnostic {
                        code: "E999",
                        msg: format!(
                            "internal monomorphization error: could not resolve {:?} for {}",
                            adt,
                            prog.format_ty(pat.ty)
                        ),
                        span: pat.span,
                        hint: None,
                        file: file.clone(),
                    });
                }
            }
        }
        prog.fns[fid].body = Some(body);
    }

    // 5. Compute strict topological by-value emission order (iterative 3-color DFS).
    prog.type_emit_order = compute_type_emit_order(prog);

    diags
}

fn alloc_mono_adt(
    prog: &mut HirProgram,
    ty: TyId,
    kind: MonoAdtKind,
    variants: Vec<HirVariant>,
    used_c_names: &mut HashSet<String>,
) -> MonoAdtId {
    let provisional = mangle_type_polish_bounded(prog, ty, MAX_MANGLED_LEN);
    let id = prog.mono_adts.alloc(MonoAdt {
        id: MonoAdtId(0),
        kind,
        c_name: String::new(),
        variants,
    });
    prog.mono_adts[id].id = id;
    let c_name = match provisional {
        Some(p) if !used_c_names.contains(&p) => p,
        _ => format!("Q_G_{}", id.0),
    };
    used_c_names.insert(c_name.clone());
    prog.mono_adts[id].c_name = c_name;
    prog.mono_adt_by_kind.insert(kind, id);
    id
}

/// Prefix-free Polish-notation mangling for `TyId` under `Q_G`.
///
/// Guarantees injectivity across all concrete Quill types:
/// - `i` = int, `f` = float, `b` = bool, `s` = str, `u` = unit, `j` = json
/// - `O <T>` = Option[T]
/// - `R <T> <E>` = Result[T, E]
/// - `A <T>` = [T]
/// - `M <K> <V>` = Map[K, V]
/// - `N <mlen>_<mod>_<nlen>_<name>_` = user struct
/// - `E <mlen>_<mod>_<nlen>_<name>_` = user enum
pub fn mangle_type_polish(prog: &HirProgram, tid: TyId) -> String {
    mangle_type_polish_bounded(prog, tid, usize::MAX).unwrap_or_else(|| "Q_G_OVERFLOW".to_string())
}

/// Bounded Polish-notation mangling that bails out early as soon as `out.len() > max_len`,
/// preventing exponential expansion on DAG-shaped generic types.
pub fn mangle_type_polish_bounded(prog: &HirProgram, tid: TyId, max_len: usize) -> Option<String> {
    let mut out = String::from("Q_G");
    let mut stack = vec![tid];
    while let Some(t) = stack.pop() {
        if out.len() > max_len {
            return None;
        }
        match prog.types.get(t) {
            TyKind::Int => out.push('i'),
            TyKind::Float => out.push('f'),
            TyKind::Bool => out.push('b'),
            TyKind::Str => out.push('s'),
            TyKind::Unit => out.push('u'),
            TyKind::Json => out.push('j'),
            TyKind::Never => out.push('v'),
            TyKind::Option(inner) => {
                out.push('O');
                stack.push(*inner);
            }
            TyKind::Result(ok, err) => {
                out.push('R');
                // Push err first so ok is popped and emitted first.
                stack.push(*err);
                stack.push(*ok);
            }
            TyKind::Array(elem) => {
                out.push('A');
                stack.push(*elem);
            }
            TyKind::Map(k, v) => {
                out.push('M');
                stack.push(*v);
                stack.push(*k);
            }
            TyKind::Struct(sid) => {
                let s = &prog.structs[*sid];
                let m = crate::codegen::encode_c_ident_fragment(&prog.modules[s.module].name);
                let n = crate::codegen::encode_c_ident_fragment(&s.name);
                let _ = write!(out, "N{}_{}_{}_{}_", m.len(), m, n.len(), n);
            }
            TyKind::Enum(eid) => {
                let e = &prog.enums[*eid];
                let m = crate::codegen::encode_c_ident_fragment(&prog.modules[e.module].name);
                let n = crate::codegen::encode_c_ident_fragment(&e.name);
                let _ = write!(out, "E{}_{}_{}_{}_", m.len(), m, n.len(), n);
            }
            TyKind::Infer(v) => {
                let _ = write!(out, "?{}", v.0);
            }
            TyKind::Param(i) => {
                let _ = write!(out, "P{}", i);
            }
            TyKind::Error => out.push('!'),
            TyKind::Fn { .. } => out.push('C'),
            TyKind::GenericStruct { .. } => out.push('S'),
            TyKind::GenericEnum { .. } => out.push('G'),
        }
    }
    if out.len() > max_len { None } else { Some(out) }
}

fn resolve_mono_adt(prog: &HirProgram, adt: HirAdt, ty: TyId) -> Option<MonoAdtId> {
    match adt {
        HirAdt::Mono(mid) => Some(mid),
        HirAdt::Enum(eid) => prog.mono_adt_by_kind.get(&MonoAdtKind::UserEnum(eid)).copied(),
        HirAdt::Option => {
            if let TyKind::Option(inner) = prog.types.get(ty) {
                prog.mono_adt_by_kind.get(&MonoAdtKind::Option(*inner)).copied()
            } else {
                None
            }
        }
        HirAdt::Result => {
            if let TyKind::Result(ok, err) = prog.types.get(ty) {
                prog.mono_adt_by_kind.get(&MonoAdtKind::Result(*ok, *err)).copied()
            } else {
                None
            }
        }
    }
}

fn compute_type_emit_order(prog: &HirProgram) -> Vec<EmitType> {
    let mut roots: Vec<EmitType> = Vec::with_capacity(prog.structs.len() + prog.mono_adts.len());
    for (sid, _) in prog.structs.iter() {
        roots.push(EmitType::Struct(sid));
    }
    // UserEnum MonoAdts first, then Option/Result MonoAdts (deterministic order).
    for (mid, mono) in prog.mono_adts.iter() {
        if matches!(mono.kind, MonoAdtKind::UserEnum(_)) {
            roots.push(EmitType::MonoAdt(mid));
        }
    }
    for (mid, mono) in prog.mono_adts.iter() {
        if !matches!(mono.kind, MonoAdtKind::UserEnum(_)) {
            roots.push(EmitType::MonoAdt(mid));
        }
    }

    let mut state: HashMap<EmitType, u8> = HashMap::with_capacity(roots.len());
    let mut order: Vec<EmitType> = Vec::with_capacity(roots.len());

    let push_ty_dep = |tid: TyId, out: &mut Vec<EmitType>| {
        if !prog.types.contains(tid) {
            return;
        }
        match prog.types.get(tid) {
            TyKind::Struct(sid) => out.push(EmitType::Struct(*sid)),
            TyKind::Enum(eid) => {
                if let Some(&mid) = prog.mono_adt_by_kind.get(&MonoAdtKind::UserEnum(*eid)) {
                    out.push(EmitType::MonoAdt(mid));
                }
            }
            TyKind::Option(inner) => {
                if let Some(&mid) = prog.mono_adt_by_kind.get(&MonoAdtKind::Option(*inner)) {
                    out.push(EmitType::MonoAdt(mid));
                }
            }
            TyKind::Result(ok, err) => {
                if let Some(&mid) = prog.mono_adt_by_kind.get(&MonoAdtKind::Result(*ok, *err)) {
                    out.push(EmitType::MonoAdt(mid));
                }
            }
            _ => {} // Array / Map are heap-indirected pointers.
        }
    };

    for root in roots {
        if state.get(&root).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut stack = vec![(root, false)];
        while let Some((node, exit)) = stack.pop() {
            if exit {
                if state.get(&node).copied().unwrap_or(0) != 2 {
                    state.insert(node, 2);
                    order.push(node);
                }
                continue;
            }
            match state.get(&node).copied().unwrap_or(0) {
                2 | 1 => continue,
                _ => {
                    state.insert(node, 1);
                    stack.push((node, true));
                    let mut deps = Vec::new();
                    match node {
                        EmitType::Struct(sid) => {
                            let sid: StructId = sid;
                            for f in &prog.structs[sid].fields {
                                push_ty_dep(f.ty, &mut deps);
                            }
                        }
                        EmitType::MonoAdt(mid) => {
                            for v in &prog.mono_adts[mid].variants {
                                match &v.fields {
                                    HirVariantFields::Unit => {}
                                    HirVariantFields::Tuple(ts) => {
                                        for &t in ts {
                                            push_ty_dep(t, &mut deps);
                                        }
                                    }
                                    HirVariantFields::Named(fs) => {
                                        for f in fs {
                                            push_ty_dep(f.ty, &mut deps);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Reverse so earlier deps are popped and emitted first.
                    for d in deps.into_iter().rev() {
                        if state.get(&d).copied().unwrap_or(0) == 0 {
                            stack.push((d, false));
                        }
                    }
                }
            }
        }
    }
    order
}
