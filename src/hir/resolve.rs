//! Pass 2 — Signature & Nominal Header Resolution.
//!
//! Responsibilities (strictly Pass 2 only):
//! - Resolve struct field types, enum variant payload types, and function
//!   parameter/return types into canonical `TyId`s in `prog.types`.
//! - Enforce uniqueness checks: `E025` (duplicate field), `E026` (duplicate
//!   variant), `E027` (duplicate parameter).
//! - Reject reserved prelude names in function parameter positions (`E029`).
//! - Enforce type resolution diagnostics: `E101` (unknown type), `E104`
//!   (ambiguous type across imported modules), `E106` (unimplemented fixed-width
//!   types / `[T; N]`), `E107` (wrong generic arity on `Map`/`Option`/`Result`/
//!   `Json`/user types).
//! - Reject 0-variant enums (`E030`) to prevent illegal empty C11 `union {}`.
//! - Enforce transitive `extern fn` ban on `Option`/`Result` (`E188`) with an
//!   iterative, cycle-safe worklist.
//! - Validate `fn main` signature in the root module (`E031`) and set
//!   `prog.main_fn` / `prog.main_kind`.
//!
//! Pass 2 does NOT perform Pass 3 body checking/inference or Pass 4
//! monomorphization, cycle checking, or `is_hashable` checks.

use super::collect::{is_reserved_prelude_name, CollectIndex, ModuleInput};
use super::{
    ArenaId, EnumId, FnId, HirField, HirParamSig, HirProgram, HirVariant, HirVariantFields,
    MainKind, ModuleId, StructId, TyId, TyKind,
};
use crate::ast::{Ty, VariantFields};
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::HashSet;

fn ty_span(ty: &Ty, fallback: Span) -> Span {
    match ty {
        Ty::Named { span, .. } => *span,
        Ty::Array(inner) | Ty::Fixed(inner, _) => ty_span(inner, fallback),
        _ => fallback,
    }
}

fn push_diag(
    diags: &mut Vec<Diagnostic>,
    file: &str,
    code: &'static str,
    msg: impl Into<String>,
    span: Span,
    hint: Option<&str>,
) {
    diags.push(Diagnostic {
        code,
        msg: msg.into(),
        span,
        hint: hint.map(|s| s.to_string()),
        file: file.to_string(),
    });
}

/// Resolve an AST type within `cur_mod` into a canonical `TyId`.
pub(crate) fn resolve_ty(
    prog: &mut HirProgram,
    cur_mod: ModuleId,
    file: &str,
    ty: &Ty,
    fallback_span: Span,
    diags: &mut Vec<Diagnostic>,
) -> TyId {
    match ty {
        Ty::Int | Ty::I64 => prog.types.int,
        Ty::Float => prog.types.float,
        Ty::Bool => prog.types.bool_,
        Ty::Str => prog.types.str_,
        // QUnit allows () in structs, enums, params, arrays, maps, Option, and Result.
        Ty::Unit => prog.types.unit,
        Ty::Fn(_, _) => {
            push_diag(
                diags,
                file,
                "E106",
                "function types are not supported at this stage".to_string(),
                fallback_span,
                Some("closures are lowered before type resolution"),
            );
            prog.types.error
        }
        Ty::I32 | Ty::U64 | Ty::U32 | Ty::U8 | Ty::F32 => {
            push_diag(
                diags,
                file,
                "E106",
                format!("type '{}' is not implemented yet", ty),
                fallback_span,
                Some("use `int` or `float` instead"),
            );
            prog.types.error
        }
        Ty::Fixed(_, _) => {
            push_diag(
                diags,
                file,
                "E106",
                format!("fixed-length array type '{}' is not implemented yet", ty),
                fallback_span,
                Some("use a dynamic array `[T]` instead"),
            );
            prog.types.error
        }
        Ty::Array(inner) => {
            let it = resolve_ty(prog, cur_mod, file, inner, fallback_span, diags);
            if it == prog.types.error {
                prog.types.error
            } else {
                prog.types.intern_array(it)
            }
        }
        Ty::Named { name, args, span } => match name.as_str() {
            "Json" => {
                if !args.is_empty() {
                    push_diag(
                        diags,
                        file,
                        "E107",
                        format!("type 'Json' does not take type arguments, found {}", args.len()),
                        *span,
                        Some("write `Json` without type arguments"),
                    );
                    prog.types.error
                } else {
                    prog.types.json
                }
            }
            "Map" => {
                if args.len() != 2 {
                    push_diag(
                        diags,
                        file,
                        "E107",
                        format!("type 'Map' expects 2 type arguments, found {}", args.len()),
                        *span,
                        Some("write `Map[K, V]`"),
                    );
                    return prog.types.error;
                }
                let k = resolve_ty(prog, cur_mod, file, &args[0], *span, diags);
                let v = resolve_ty(prog, cur_mod, file, &args[1], *span, diags);
                if k == prog.types.error || v == prog.types.error {
                    prog.types.error
                } else {
                    prog.types.intern_map(k, v)
                }
            }
            "Option" => {
                if args.len() != 1 {
                    push_diag(
                        diags,
                        file,
                        "E107",
                        format!("type 'Option' expects 1 type argument, found {}", args.len()),
                        *span,
                        Some("write `Option[T]`"),
                    );
                    return prog.types.error;
                }
                let t = resolve_ty(prog, cur_mod, file, &args[0], *span, diags);
                if t == prog.types.error {
                    prog.types.error
                } else {
                    prog.types.intern_option(t)
                }
            }
            "Result" => {
                if args.len() != 2 {
                    push_diag(
                        diags,
                        file,
                        "E107",
                        format!("type 'Result' expects 2 type arguments, found {}", args.len()),
                        *span,
                        Some("write `Result[T, E]`"),
                    );
                    return prog.types.error;
                }
                let ok = resolve_ty(prog, cur_mod, file, &args[0], *span, diags);
                let err = resolve_ty(prog, cur_mod, file, &args[1], *span, diags);
                if ok == prog.types.error || err == prog.types.error {
                    prog.types.error
                } else {
                    prog.types.intern_result(ok, err)
                }
            }
            _ => {
                let resolved = resolve_named_in_module(prog, cur_mod, name);
                let target = match resolved.len() {
                    0 => {
                        let hint = if is_reserved_prelude_name(name) {
                            Some("`Some`, `None`, `Ok`, and `Err` are constructors, not types")
                        } else {
                            Some("declare a struct or enum with that name")
                        };
                        push_diag(
                            diags,
                            file,
                            "E101",
                            format!("unknown type '{}'", name),
                            *span,
                            hint,
                        );
                        return prog.types.error;
                    }
                    1 => resolved[0],
                    _ => {
                        push_diag(
                            diags,
                            file,
                            "E104",
                            format!("type '{}' is ambiguous", name),
                            *span,
                            Some("it is defined in several imported modules"),
                        );
                        return prog.types.error;
                    }
                };
                if !args.is_empty() {
                    push_diag(
                        diags,
                        file,
                        "E107",
                        format!("type '{}' does not take type arguments", name),
                        *span,
                        Some("user-defined generic types are not implemented yet"),
                    );
                    return prog.types.error;
                }
                match target {
                    NamedTarget::Struct(sid) => prog.types.intern_struct(sid),
                    NamedTarget::Enum(eid) => prog.types.intern_enum(eid),
                }
            }
        },
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum NamedTarget {
    Struct(StructId),
    Enum(EnumId),
}

/// Lookup order matching Quill's existing module semantics:
/// 1. Current module.
/// 2. Imported user modules (deduplicated & sorted; >1 match => E104).
/// 3. Root module fallback (when `cur_mod` is not the root module).
pub(crate) fn resolve_named_in_module(prog: &HirProgram, cur_mod: ModuleId, name: &str) -> Vec<NamedTarget> {
    let find_in = |mid: ModuleId| -> Option<NamedTarget> {
        let m = &prog.modules[mid];
        if let Some(&sid) = m.struct_by_name.get(name) {
            return Some(NamedTarget::Struct(sid));
        }
        if let Some(&eid) = m.enum_by_name.get(name) {
            return Some(NamedTarget::Enum(eid));
        }
        None
    };

    if let Some(hit) = find_in(cur_mod) {
        return vec![hit];
    }

    let mut cands = Vec::new();
    for &imp_mid in &prog.modules[cur_mod].imported_user_modules {
        if let Some(hit) = find_in(imp_mid) {
            cands.push(hit);
        }
    }
    if cands.is_empty() {
        if let Some(rm) = prog.root_module {
            if rm != cur_mod {
                if let Some(hit) = find_in(rm) {
                    cands.push(hit);
                }
            }
        }
    }
    cands
}

/// Iterative, cycle-safe reachability check: returns `true` if `root_ty`
/// directly or transitively contains `Option[...]` or `Result[..., ...]`.
pub fn contains_option_or_result(prog: &HirProgram, root_ty: TyId) -> bool {
    let mut known_clean = vec![false; prog.types.len()];
    contains_option_or_result_memo(prog, root_ty, &mut known_clean)
}

/// Memoized variant of `contains_option_or_result`. When a walk finishes
/// without finding `Option`/`Result`, every visited `TyId` is marked clean so
/// subsequent queries skip it in O(1).
pub fn contains_option_or_result_memo(
    prog: &HirProgram,
    root_ty: TyId,
    known_clean: &mut [bool],
) -> bool {
    if known_clean.get(root_ty.index()).copied().unwrap_or(false) {
        return false;
    }
    let mut stack = vec![root_ty];
    let mut visited: HashSet<TyId> = HashSet::new();
    while let Some(tid) = stack.pop() {
        if known_clean.get(tid.index()).copied().unwrap_or(false) {
            continue;
        }
        if !visited.insert(tid) {
            continue;
        }
        match prog.types.get(tid) {
            TyKind::Option(_) | TyKind::Result(_, _) => return true,
            TyKind::Int
            | TyKind::Float
            | TyKind::Bool
            | TyKind::Str
            | TyKind::Unit
            | TyKind::Json
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Infer(_)
            | TyKind::Error => {}
            TyKind::Array(inner) => stack.push(*inner),
            TyKind::Map(k, v) => {
                stack.push(*k);
                stack.push(*v);
            }
            TyKind::Fn { params, ret } => {
                for &p in params {
                    stack.push(p);
                }
                stack.push(*ret);
            }
            TyKind::Struct(sid) => {
                for f in &prog.structs[*sid].fields {
                    stack.push(f.ty);
                }
            }
            TyKind::Enum(eid) => {
                for v in &prog.enums[*eid].variants {
                    match &v.fields {
                        HirVariantFields::Unit => {}
                        HirVariantFields::Tuple(ts) => {
                            for &t in ts {
                                stack.push(t);
                            }
                        }
                        HirVariantFields::Named(fs) => {
                            for f in fs {
                                stack.push(f.ty);
                            }
                        }
                    }
                }
            }
            TyKind::GenericStruct { id, args } => {
                for &a in args {
                    stack.push(a);
                }
                for f in &prog.structs[*id].fields {
                    stack.push(f.ty);
                }
            }
            TyKind::GenericEnum { id, args } => {
                for &a in args {
                    stack.push(a);
                }
                for v in &prog.enums[*id].variants {
                    match &v.fields {
                        HirVariantFields::Unit => {}
                        HirVariantFields::Tuple(ts) => {
                            for &t in ts {
                                stack.push(t);
                            }
                        }
                        HirVariantFields::Named(fs) => {
                            for f in fs {
                                stack.push(f.ty);
                            }
                        }
                    }
                }
            }
        }
    }
    for tid in visited {
        if let Some(slot) = known_clean.get_mut(tid.index()) {
            *slot = true;
        }
    }
    false
}

/// Iterative, cycle-safe check: returns `true` if `root` supports `==`/`!=`.
///
/// Allows `Int`, `Float`, `Bool`, `Str`, `Unit`, `Never`, and structs/enums/
/// `Option`/`Result` whose fields/payloads are all equatable.
pub fn is_equatable(prog: &HirProgram, root: TyId) -> bool {
    check_ty_property(prog, root, true)
}

/// Iterative, cycle-safe check: returns `true` if `root` can be used as a `Map` key.
///
/// Same as `is_equatable`, except `Float` is strictly forbidden at all depths to
/// prevent `NaN` from corrupting hash-table invariants.
pub fn is_hashable(prog: &HirProgram, root: TyId) -> bool {
    check_ty_property(prog, root, false)
}

fn check_ty_property(prog: &HirProgram, root: TyId, allow_float: bool) -> bool {
    let mut stack = vec![root];
    let mut visited: HashSet<TyId> = HashSet::new();
    while let Some(tid) = stack.pop() {
        if !prog.types.contains(tid) {
            return false;
        }
        if !visited.insert(tid) {
            continue;
        }
        match prog.types.get(tid) {
            TyKind::Int | TyKind::Bool | TyKind::Str | TyKind::Unit | TyKind::Never => {}
            TyKind::Float => {
                if !allow_float {
                    return false;
                }
            }
            TyKind::Option(inner) => stack.push(*inner),
            TyKind::Result(ok, err) => {
                stack.push(*ok);
                stack.push(*err);
            }
            TyKind::Struct(sid) => {
                if !prog.structs.contains(*sid) {
                    return false;
                }
                for f in &prog.structs[*sid].fields {
                    stack.push(f.ty);
                }
            }
            TyKind::Enum(eid) => {
                if !prog.enums.contains(*eid) {
                    return false;
                }
                for v in &prog.enums[*eid].variants {
                    match &v.fields {
                        HirVariantFields::Unit => {}
                        HirVariantFields::Tuple(ts) => {
                            for &t in ts {
                                stack.push(t);
                            }
                        }
                        HirVariantFields::Named(fs) => {
                            for f in fs {
                                stack.push(f.ty);
                            }
                        }
                    }
                }
            }
            TyKind::Array(_)
            | TyKind::Map(_, _)
            | TyKind::Json
            | TyKind::Fn { .. }
            | TyKind::GenericStruct { .. }
            | TyKind::GenericEnum { .. }
            | TyKind::Param(_)
            | TyKind::Infer(_)
            | TyKind::Error => return false,
        }
    }
    true
}

/// Iterative by-value cycle detection (`E102`) for user structs and enums.
/// `Array` and `Map` indirections do not create by-value edges.
pub fn check_by_value_cycles(prog: &HirProgram) -> Vec<Diagnostic> {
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
                    TyKind::Struct(s) => out.push(Node::Struct(*s)),
                    TyKind::Enum(e) => out.push(Node::Enum(*e)),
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
    let mut diags = Vec::new();

    let mut roots: Vec<Node> = Vec::with_capacity(prog.structs.len() + prog.enums.len());
    for (sid, _) in prog.structs.iter() {
        roots.push(Node::Struct(sid));
    }
    for (eid, _) in prog.enums.iter() {
        roots.push(Node::Enum(eid));
    }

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
                    if reported.insert(node) {
                        let (name, span, mid) = match node {
                            Node::Struct(sid) => {
                                let s = &prog.structs[sid];
                                (&s.name, s.span, s.module)
                            }
                            Node::Enum(eid) => {
                                let e = &prog.enums[eid];
                                (&e.name, e.span, e.module)
                            }
                        };
                        let file = prog.modules[mid].file.clone();
                        push_diag(
                            &mut diags,
                            &file,
                            "E102",
                            format!("recursive type '{}' has infinite size", name),
                            span,
                            Some("break the cycle with [T] or Map"),
                        );
                    }
                    continue;
                }
                _ => {
                    state.insert(node, 1);
                    stack.push((node, true));
                    for dep in collect_edges(node) {
                        let dst = state.get(&dep).copied().unwrap_or(0);
                        if dst == 1 {
                            if reported.insert(node) {
                                let (name, span, mid) = match node {
                                    Node::Struct(sid) => {
                                        let s = &prog.structs[sid];
                                        (&s.name, s.span, s.module)
                                    }
                                    Node::Enum(eid) => {
                                        let e = &prog.enums[eid];
                                        (&e.name, e.span, e.module)
                                    }
                                };
                                let file = prog.modules[mid].file.clone();
                                push_diag(
                                    &mut diags,
                                    &file,
                                    "E102",
                                    format!("recursive type '{}' has infinite size", name),
                                    span,
                                    Some("break the cycle with [T] or Map"),
                                );
                            }
                        } else if dst == 0 {
                            stack.push((dep, false));
                        }
                    }
                }
            }
        }
    }
    diags
}

/// Iteratively inspect `root` and all nested child types for any `TyKind::Map(k, _)`
/// whose key type `k` is concrete (no `Error` / `Infer`) and not hashable.
pub fn find_unhashable_map_keys(prog: &HirProgram, root: TyId) -> Vec<TyId> {
    let mut bad = Vec::new();
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(t) = stack.pop() {
        if !prog.types.contains(t) || !seen.insert(t) {
            continue;
        }
        match prog.types.get(t) {
            TyKind::Map(k, v) => {
                if !prog.types.has_error(*k)
                    && !prog.types.has_infer(*k)
                    && !is_hashable(prog, *k)
                {
                    bad.push(*k);
                }
                stack.push(*k);
                stack.push(*v);
            }
            kind => kind.visit_children(|child| stack.push(child)),
        }
    }
    bad
}

/// Validate that every `Map[K, V]` type appearing in struct fields, enum
/// variants, and function signatures has a hashable key type (`E103`).
pub fn check_map_key_hashability_in_headers(prog: &HirProgram) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let check_ty = |tid: TyId, span: Span, file: &str, diags: &mut Vec<Diagnostic>| {
        for k in find_unhashable_map_keys(prog, tid) {
            let ks = prog.format_ty(k);
            push_diag(
                diags,
                file,
                "E103",
                format!("type '{}' cannot be used as a Map key", ks),
                span,
                Some("keys must be int, str, bool, (), or hashable structs/enums (no float)"),
            );
        }
    };

    for (_, s) in prog.structs.iter() {
        let file = &prog.modules[s.module].file;
        for f in &s.fields {
            check_ty(f.ty, f.span, file, &mut diags);
        }
    }
    for (_, e) in prog.enums.iter() {
        let file = &prog.modules[e.module].file;
        for v in &e.variants {
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    for &t in ts {
                        check_ty(t, v.span, file, &mut diags);
                    }
                }
                HirVariantFields::Named(fs) => {
                    for f in fs {
                        check_ty(f.ty, f.span, file, &mut diags);
                    }
                }
            }
        }
    }
    for (_, f) in prog.fns.iter() {
        let file = &prog.modules[f.module].file;
        for p in &f.param_sigs {
            check_ty(p.ty, p.span, file, &mut diags);
        }
        check_ty(f.ret, f.span, file, &mut diags);
    }
    diags
}

/// Run Pass 2 over all items collected by Pass 1.
pub fn resolve_headers(
    prog: &mut HirProgram,
    inputs: &[ModuleInput<'_>],
    index: &CollectIndex,
) -> Vec<Diagnostic> {
    let mut diags = Vec::new();

    // 1. Resolve struct field types.
    for s_idx in 0..prog.structs.len() {
        let sid = StructId::from_index(s_idx);
        let (mid, ast_idx) = index.struct_ast[s_idx];
        let input = inputs[index.module_input[mid.0 as usize]];
        let decl = &input.program.structs[ast_idx];
        let file = input.file;

        let mut fields = Vec::with_capacity(decl.fields.len());
        let mut seen: HashSet<&str> = HashSet::new();
        for (fname, fty) in &decl.fields {
            if !seen.insert(fname.as_str()) {
                push_diag(
                    &mut diags,
                    file,
                    "E025",
                    format!("struct '{}' defines field '{}' twice", decl.name, fname),
                    decl.span,
                    Some("rename or remove the duplicate field"),
                );
                continue;
            }
            let fspan = ty_span(fty, decl.span);
            let tid = resolve_ty(prog, mid, file, fty, fspan, &mut diags);
            fields.push(HirField {
                name: fname.clone(),
                ty: tid,
                span: fspan,
            });
        }
        prog.structs[sid].fields = fields;
    }

    // 2. Resolve enum variant payload types and reject 0-variant enums.
    for e_idx in 0..prog.enums.len() {
        let eid = EnumId::from_index(e_idx);
        let (mid, ast_idx) = index.enum_ast[e_idx];
        let input = inputs[index.module_input[mid.0 as usize]];
        let decl = &input.program.enums[ast_idx];
        let file = input.file;

        if decl.variants.is_empty() {
            push_diag(
                &mut diags,
                file,
                "E030",
                format!("enum '{}' must have at least one variant", decl.name),
                decl.span,
                Some("add at least one variant to avoid an empty C11 union"),
            );
            continue;
        }

        let mut variants = Vec::with_capacity(decl.variants.len());
        let mut seen_variants: HashSet<&str> = HashSet::new();
        for v in &decl.variants {
            if !seen_variants.insert(v.name.as_str()) {
                push_diag(
                    &mut diags,
                    file,
                    "E026",
                    format!("enum '{}' defines variant '{}' twice", decl.name, v.name),
                    decl.span,
                    Some("rename or remove the duplicate variant"),
                );
                continue;
            }
            let fields = match &v.fields {
                VariantFields::Unit => HirVariantFields::Unit,
                VariantFields::Tuple(tys) => {
                    let mut resolved = Vec::with_capacity(tys.len());
                    for t in tys {
                        let fspan = ty_span(t, decl.span);
                        resolved.push(resolve_ty(prog, mid, file, t, fspan, &mut diags));
                    }
                    HirVariantFields::Tuple(resolved)
                }
                VariantFields::Named(fs) => {
                    let mut resolved = Vec::with_capacity(fs.len());
                    let mut seen_vf: HashSet<&str> = HashSet::new();
                    for (fname, t) in fs {
                        if !seen_vf.insert(fname.as_str()) {
                            push_diag(
                                &mut diags,
                                file,
                                "E025",
                                format!(
                                    "variant '{}.{}' defines field '{}' twice",
                                    decl.name, v.name, fname
                                ),
                                decl.span,
                                Some("rename or remove the duplicate field"),
                            );
                            continue;
                        }
                        let fspan = ty_span(t, decl.span);
                        let tid = resolve_ty(prog, mid, file, t, fspan, &mut diags);
                        resolved.push(HirField {
                            name: fname.clone(),
                            ty: tid,
                            span: fspan,
                        });
                    }
                    HirVariantFields::Named(resolved)
                }
            };
            let tag = variants.len() as u32;
            variants.push(HirVariant {
                name: v.name.clone(),
                tag,
                fields,
                span: decl.span,
            });
        }
        prog.enums[eid].variants = variants;
    }

    // 3. Resolve function parameter and return type signatures.
    for f_idx in 0..prog.fns.len() {
        let fid = FnId::from_index(f_idx);
        let (mid, ast_idx) = index.fn_ast[f_idx];
        let input = inputs[index.module_input[mid.0 as usize]];
        let decl = &input.program.fns[ast_idx];
        let file = input.file;

        let mut param_sigs = Vec::with_capacity(decl.params.len());
        let mut seen_params: HashSet<&str> = HashSet::new();
        for (pname, pty) in &decl.params {
            let pspan = ty_span(pty, decl.span);
            if is_reserved_prelude_name(pname) {
                push_diag(
                    &mut diags,
                    file,
                    "E029",
                    format!("parameter '{}' shadows a reserved prelude name", pname),
                    decl.span,
                    Some("rename the parameter"),
                );
            }
            if !seen_params.insert(pname.as_str()) {
                push_diag(
                    &mut diags,
                    file,
                    "E027",
                    format!("function '{}' defines parameter '{}' twice", decl.name, pname),
                    decl.span,
                    Some("rename one of the parameters"),
                );
            }
            let tid = resolve_ty(prog, mid, file, pty, pspan, &mut diags);
            param_sigs.push(HirParamSig {
                name: pname.clone(),
                ty: tid,
                span: pspan,
            });
        }
        let ret_span = ty_span(&decl.ret, decl.span);
        let ret = resolve_ty(prog, mid, file, &decl.ret, ret_span, &mut diags);
        let hf = &mut prog.fns[fid];
        hf.param_sigs = param_sigs;
        hf.ret = ret;
    }

    // 4. Transitive `extern fn` ban on Option / Result (E188) and C `main` collision (E031).
    let mut known_clean = vec![false; prog.types.len()];
    for f_idx in 0..prog.fns.len() {
        let fid = FnId::from_index(f_idx);
        if !prog.fns[fid].export {
            continue;
        }
        let (mid, ast_idx) = index.fn_ast[f_idx];
        let input = inputs[index.module_input[mid.0 as usize]];
        let decl = &input.program.fns[ast_idx];
        let file = input.file;
        let fn_name = prog.fns[fid].name.clone();

        if fn_name == "main" {
            push_diag(
                &mut diags,
                file,
                "E031",
                "extern fn 'main' is not allowed because it collides with the C entry point",
                decl.span,
                Some("remove `extern` or rename the function"),
            );
        }

        for psig in &prog.fns[fid].param_sigs {
            if contains_option_or_result_memo(prog, psig.ty, &mut known_clean) {
                push_diag(
                    &mut diags,
                    file,
                    "E188",
                    format!(
                        "extern fn '{}' parameter '{}' cannot contain Option or Result",
                        fn_name, psig.name
                    ),
                    psig.span,
                    Some("Option and Result have an internal layout not exposed across the C ABI"),
                );
            }
        }
        let ret_ty = prog.fns[fid].ret;
        if contains_option_or_result_memo(prog, ret_ty, &mut known_clean) {
            let ret_span = ty_span(&decl.ret, decl.span);
            push_diag(
                &mut diags,
                file,
                "E188",
                format!(
                    "extern fn '{}' return type cannot contain Option or Result",
                    fn_name
                ),
                ret_span,
                Some("Option and Result have an internal layout not exposed across the C ABI"),
            );
        }
    }

    // 5. Entry-point `fn main` validation (root module only).
    if let Some(rmid) = prog.root_module {
        if let Some(&main_fid) = prog.modules[rmid].fn_by_name.get("main") {
            prog.main_fn = Some(main_fid);
            let file = prog.modules[rmid].file.clone();
            let main_fn = &prog.fns[main_fid];
            let span = main_fn.span;
            let mut valid = true;
            if main_fn.export {
                // Already diagnosed in step 4 above.
                valid = false;
            }
            if !main_fn.has_body {
                push_diag(
                    &mut diags,
                    &file,
                    "E031",
                    "fn main must have a body",
                    span,
                    Some("add a function body to `fn main`"),
                );
                valid = false;
            }
            if !main_fn.param_sigs.is_empty() {
                push_diag(
                    &mut diags,
                    &file,
                    "E031",
                    "fn main cannot take parameters",
                    span,
                    Some("use `os.args()` to read command-line arguments"),
                );
                valid = false;
            }
            let ret_ty = main_fn.ret;
            let kind = if ret_ty == prog.types.unit {
                Some(MainKind::Unit)
            } else if ret_ty == prog.types.int {
                Some(MainKind::Int)
            } else if let TyKind::Result(ok, err) = prog.types.get(ret_ty) {
                if *ok == prog.types.unit && *err == prog.types.str_ {
                    Some(MainKind::ResultUnitStr)
                } else if *ok == prog.types.int && *err == prog.types.str_ {
                    Some(MainKind::ResultIntStr)
                } else if *ok != prog.types.error && *err != prog.types.error {
                    push_diag(
                        &mut diags,
                        &file,
                        "E031",
                        "fn main must return (), int, Result[(), str], or Result[int, str]",
                        span,
                        Some("change the return type to one of those four signatures"),
                    );
                    None
                } else {
                    None
                }
            } else if ret_ty != prog.types.error {
                push_diag(
                    &mut diags,
                    &file,
                    "E031",
                    "fn main must return (), int, Result[(), str], or Result[int, str]",
                    span,
                    Some("change the return type to one of those four signatures"),
                );
                None
            } else {
                None
            };
            prog.main_kind = if valid { kind.unwrap_or(MainKind::None) } else { MainKind::None };
        }
    }

    diags
}
