//! Pass 4b — Iterative static `match` exhaustiveness & reachability checker.
//!
//! Checks every `HirExprKind::Match` in the program:
//! - Reports `E187` with a formatted witness pattern when a match is not exhaustive.
//! - Records unreachable arms in `ExhaustResult::unreachable_arms` (without
//!   turning warnings into hard errors).
//! - Treats guarded arms as potentially failing (they are checked for
//!   reachability against earlier unguarded arms, but do not contribute to
//!   coverage).
//! - Uses a fully iterative stack machine bounded by `MAX_EXHAUST_STEPS`.

use super::{
    ExprId, FnId, HirAdt, HirBody, HirExprKind, HirPatKind, HirProgram, HirVariantFields,
    MonoAdtId, MonoAdtKind, PatId, TyId, TyKind,
};
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::HashSet;

/// Step budget per `match` expression to prevent exponential blowup on
/// adversarial nested patterns.
pub const MAX_EXHAUST_STEPS: usize = 50_000;

/// Metadata for an arm that is already fully covered by earlier unguarded arms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreachableArm {
    pub fn_id: FnId,
    pub match_expr: ExprId,
    pub arm_idx: usize,
    pub span: Span,
}

/// Output of `check_exhaustiveness`.
#[derive(Clone, Debug, Default)]
pub struct ExhaustResult {
    pub diagnostics: Vec<Diagnostic>,
    pub unreachable_arms: Vec<UnreachableArm>,
}

/// Normalized pattern used by the usefulness/exhaustiveness matrix algorithm.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NPat {
    Wild,
    Unit,
    Bool(bool),
    Int(i64),
    Str(String),
    Variant { adt: MonoAdtId, tag: u32, args: Vec<NPat> },
}

/// Run static exhaustiveness checking over all function bodies in `prog`.
pub fn check_exhaustiveness(prog: &HirProgram) -> ExhaustResult {
    let mut res = ExhaustResult::default();
    for (fid, hf) in prog.fns.iter() {
        let Some(body) = &hf.body else {
            continue;
        };
        let file = prog.modules.get(hf.module).map(|m| m.file.as_str()).unwrap_or("");
        for (eid, expr) in body.exprs.iter() {
            let HirExprKind::Match { scrutinee, arms } = &expr.kind else {
                continue;
            };
            let sty = body.exprs[*scrutinee].ty;
            // `match` on a diverging scrutinee is vacuously exhaustive.
            if sty == prog.types.never {
                continue;
            }
            let mut covered: Vec<Vec<NPat>> = Vec::new();
            let mut reach_steps = 0usize;
            for (arm_idx, arm) in arms.iter().enumerate() {
                let np = normalize_pat(prog, body, arm.pat);
                if matches!(
                    find_witness_iter(
                        prog,
                        &covered,
                        std::slice::from_ref(&np),
                        &[sty],
                        &mut reach_steps,
                    ),
                    SearchOutcome::Exhaustive
                ) {
                    res.unreachable_arms.push(UnreachableArm {
                        fn_id: fid,
                        match_expr: eid,
                        arm_idx,
                        span: arm.span,
                    });
                }
                if arm.guard.is_none() {
                    covered.push(vec![np]);
                }
            }
            // Dedicated budget for final exhaustiveness check so arm reachability checks
            // cannot starve it.
            let mut exh_steps = 0usize;
            match find_witness_iter(prog, &covered, &[NPat::Wild], &[sty], &mut exh_steps) {
                SearchOutcome::Witness(witness) => {
                    if let Some(w) = witness.first() {
                        res.diagnostics.push(Diagnostic {
                            code: "E187",
                            msg: format!(
                                "non-exhaustive match on {}: missing pattern {}",
                                prog.format_ty(sty),
                                fmt_witness(prog, w)
                            ),
                            span: expr.span,
                            hint: Some("add the missing arm(s) or a wildcard '_' arm".to_string()),
                            file: file.to_string(),
                        });
                    }
                }
                SearchOutcome::BudgetExceeded => {
                    res.diagnostics.push(Diagnostic {
                        code: "E187",
                        msg: format!(
                            "match exhaustiveness check on {} exceeded complexity limit",
                            prog.format_ty(sty)
                        ),
                        span: expr.span,
                        hint: Some("simplify nested patterns or add a wildcard '_' arm".to_string()),
                        file: file.to_string(),
                    });
                }
                SearchOutcome::Exhaustive => {}
            }
        }
    }
    res
}

fn normalize_pat(prog: &HirProgram, body: &HirBody, root: PatId) -> NPat {
    enum Work {
        Enter(PatId),
        BuildVariant { adt: MonoAdtId, tag: u32, arity: usize, positions: Vec<usize> },
    }
    let mut work = vec![Work::Enter(root)];
    let mut out: Vec<NPat> = Vec::new();

    while let Some(item) = work.pop() {
        match item {
            Work::Enter(pid) => match &body.pats[pid].kind {
                HirPatKind::Wildcard | HirPatKind::Bind(_) => out.push(NPat::Wild),
                HirPatKind::Unit => out.push(NPat::Unit),
                HirPatKind::Bool(b) => out.push(NPat::Bool(*b)),
                HirPatKind::Int(n) => out.push(NPat::Int(*n)),
                HirPatKind::Str(s) => out.push(NPat::Str(s.clone())),
                HirPatKind::Variant { adt, variant_idx, fields } => {
                    let mid = match *adt {
                        HirAdt::Mono(m) => m,
                        HirAdt::Enum(e) => {
                            let Some(&m) = prog.mono_adt_by_kind.get(&MonoAdtKind::UserEnum(e))
                            else {
                                out.push(NPat::Wild);
                                continue;
                            };
                            m
                        }
                        HirAdt::Option => {
                            let TyKind::Option(inner) = prog.types.get(body.pats[pid].ty) else {
                                out.push(NPat::Wild);
                                continue;
                            };
                            let Some(&m) = prog.mono_adt_by_kind.get(&MonoAdtKind::Option(*inner))
                            else {
                                out.push(NPat::Wild);
                                continue;
                            };
                            m
                        }
                        HirAdt::Result => {
                            let TyKind::Result(ok, err) = prog.types.get(body.pats[pid].ty) else {
                                out.push(NPat::Wild);
                                continue;
                            };
                            let Some(&m) =
                                prog.mono_adt_by_kind.get(&MonoAdtKind::Result(*ok, *err))
                            else {
                                out.push(NPat::Wild);
                                continue;
                            };
                            m
                        }
                    };
                    let arity = match &prog.mono_adts[mid].variants[*variant_idx as usize].fields {
                        HirVariantFields::Unit => 0,
                        HirVariantFields::Tuple(ts) => ts.len(),
                        HirVariantFields::Named(fs) => fs.len(),
                    };
                    let mut positions = Vec::with_capacity(fields.len());
                    let mut sorted = fields.clone();
                    sorted.sort_by_key(|(idx, _)| *idx);
                    for &(fidx, _) in &sorted {
                        positions.push(fidx as usize);
                    }
                    work.push(Work::BuildVariant {
                        adt: mid,
                        tag: *variant_idx,
                        arity,
                        positions,
                    });
                    // Push children in reverse order so they pop into `out` in sorted order.
                    for &(_, fp) in sorted.iter().rev() {
                        work.push(Work::Enter(fp));
                    }
                }
            },
            Work::BuildVariant { adt, tag, arity, positions } => {
                let n = positions.len();
                let start = out.len().saturating_sub(n);
                let parsed: Vec<NPat> = out.drain(start..).collect();
                let mut args = vec![NPat::Wild; arity];
                for (pos, np) in positions.into_iter().zip(parsed.into_iter()) {
                    if pos < arity {
                        args[pos] = np;
                    }
                }
                out.push(NPat::Variant { adt, tag, args });
            }
        }
    }

    out.pop().unwrap_or(NPat::Wild)
}

#[derive(Clone, Debug)]
enum Ctor {
    Unit,
    Bool(bool),
    Int(i64),
    Str(String),
    Variant { adt: MonoAdtId, tag: u32, field_tys: Vec<TyId> },
}

impl Ctor {
    fn arity(&self) -> usize {
        match self {
            Ctor::Variant { field_tys, .. } => field_tys.len(),
            _ => 0,
        }
    }

    fn matches_pat(&self, p: &NPat) -> bool {
        match (self, p) {
            (_, NPat::Wild) => true,
            (Ctor::Unit, NPat::Unit) => true,
            (Ctor::Bool(a), NPat::Bool(b)) => a == b,
            (Ctor::Int(a), NPat::Int(b)) => a == b,
            (Ctor::Str(a), NPat::Str(b)) => a == b,
            (Ctor::Variant { adt: a1, tag: t1, .. }, NPat::Variant { adt: a2, tag: t2, .. }) => {
                a1 == a2 && t1 == t2
            }
            _ => false,
        }
    }

    fn to_witness(&self, args: Vec<NPat>) -> NPat {
        match self {
            Ctor::Unit => NPat::Unit,
            Ctor::Bool(b) => NPat::Bool(*b),
            Ctor::Int(n) => NPat::Int(*n),
            Ctor::Str(s) => NPat::Str(s.clone()),
            Ctor::Variant { adt, tag, .. } => NPat::Variant { adt: *adt, tag: *tag, args },
        }
    }
}

fn variant_field_tys(prog: &HirProgram, adt: MonoAdtId, tag: u32) -> Vec<TyId> {
    match &prog.mono_adts[adt].variants[tag as usize].fields {
        HirVariantFields::Unit => Vec::new(),
        HirVariantFields::Tuple(ts) => ts.clone(),
        HirVariantFields::Named(fs) => fs.iter().map(|f| f.ty).collect(),
    }
}

fn mono_adt_for_ty(prog: &HirProgram, ty: TyId) -> Option<MonoAdtId> {
    match prog.types.get(ty) {
        TyKind::Enum(eid) => prog.mono_adt_by_kind.get(&MonoAdtKind::UserEnum(*eid)).copied(),
        TyKind::Option(inner) => prog.mono_adt_by_kind.get(&MonoAdtKind::Option(*inner)).copied(),
        TyKind::Result(ok, err) => {
            prog.mono_adt_by_kind.get(&MonoAdtKind::Result(*ok, *err)).copied()
        }
        _ => None,
    }
}

fn specialize_matrix(matrix: &[Vec<NPat>], ctor: &Ctor) -> Vec<Vec<NPat>> {
    let arity = ctor.arity();
    let mut out = Vec::new();
    for row in matrix {
        let Some(first) = row.first() else {
            continue;
        };
        if !ctor.matches_pat(first) {
            continue;
        }
        let mut new_row = Vec::with_capacity(arity + row.len() - 1);
        match first {
            NPat::Wild => {
                new_row.extend(std::iter::repeat_n(NPat::Wild, arity));
            }
            NPat::Variant { args, .. } => {
                new_row.extend(args.iter().cloned());
            }
            _ => {}
        }
        new_row.extend(row[1..].iter().cloned());
        out.push(new_row);
    }
    out
}

fn default_matrix(matrix: &[Vec<NPat>]) -> Vec<Vec<NPat>> {
    let mut out = Vec::new();
    for row in matrix {
        if matches!(row.first(), Some(NPat::Wild)) {
            out.push(row[1..].to_vec());
        }
    }
    out
}

enum SearchOutcome {
    Witness(Vec<NPat>),
    Exhaustive,
    BudgetExceeded,
}

/// Iterative Maranget usefulness / witness search.
///
/// Returns `Witness(row)` if `query` matches at least one value not covered by
/// `matrix`, `Exhaustive` if fully covered, or `BudgetExceeded` if
/// `MAX_EXHAUST_STEPS` is hit before proving exhaustiveness.
fn find_witness_iter(
    prog: &HirProgram,
    matrix: &[Vec<NPat>],
    query: &[NPat],
    tys: &[TyId],
    steps: &mut usize,
) -> SearchOutcome {
    // Each stack frame represents a subproblem to test; `wrap` reconstructs the
    // witness vector for the parent frame once a leaf succeeds.
    #[derive(Clone)]
    enum Wrap {
        /// Prepend a fixed witness pattern to the tail witness.
        Prepend(NPat),
        /// Fold the first `arity` elements into a `Ctor` variant witness.
        FoldCtor(Ctor),
    }

    struct Task {
        matrix: Vec<Vec<NPat>>,
        query: Vec<NPat>,
        tys: Vec<TyId>,
        wraps: Vec<Wrap>,
    }

    let mut stack = vec![Task {
        matrix: matrix.to_vec(),
        query: query.to_vec(),
        tys: tys.to_vec(),
        wraps: Vec::new(),
    }];

    while let Some(task) = stack.pop() {
        *steps += 1;
        if *steps > MAX_EXHAUST_STEPS {
            return SearchOutcome::BudgetExceeded;
        }
        if task.query.is_empty() {
            if task.matrix.is_empty() {
                // Witness found! Unwind `wraps` in reverse.
                let mut wit: Vec<NPat> = Vec::new();
                for w in task.wraps.into_iter().rev() {
                    match w {
                        Wrap::Prepend(p) => wit.insert(0, p),
                        Wrap::FoldCtor(ctor) => {
                            let arity = ctor.arity();
                            let args: Vec<NPat> = wit.drain(0..arity).collect();
                            wit.insert(0, ctor.to_witness(args));
                        }
                    }
                }
                return SearchOutcome::Witness(wit);
            }
            continue;
        }

        let head_q = &task.query[0];
        let head_ty = task.tys[0];
        let tail_q = &task.query[1..];
        let tail_tys = &task.tys[1..];

        match head_q {
            NPat::Wild => {
                if head_ty == prog.types.unit {
                    let ctor = Ctor::Unit;
                    let mut wraps = task.wraps;
                    wraps.push(Wrap::FoldCtor(ctor.clone()));
                    stack.push(Task {
                        matrix: specialize_matrix(&task.matrix, &ctor),
                        query: tail_q.to_vec(),
                        tys: tail_tys.to_vec(),
                        wraps,
                    });
                } else if head_ty == prog.types.bool_ {
                    // Push `true` then `false` so `false` is checked first (deterministic).
                    for b in [true, false] {
                        let ctor = Ctor::Bool(b);
                        let mut wraps = task.wraps.clone();
                        wraps.push(Wrap::FoldCtor(ctor.clone()));
                        stack.push(Task {
                            matrix: specialize_matrix(&task.matrix, &ctor),
                            query: tail_q.to_vec(),
                            tys: tail_tys.to_vec(),
                            wraps,
                        });
                    }
                } else if let Some(mid) = mono_adt_for_ty(prog, head_ty) {
                    let num_variants = prog.mono_adts[mid].variants.len();
                    let mut present: HashSet<u32> = HashSet::new();
                    for row in &task.matrix {
                        if let Some(NPat::Variant { adt, tag, .. }) = row.first() {
                            if *adt == mid {
                                present.insert(*tag);
                            }
                        }
                    }
                    if present.len() == num_variants {
                        // Complete signature: specialize on every variant in reverse
                        // so variant 0 is tried first.
                        for tag in (0..num_variants as u32).rev() {
                            let ftys = variant_field_tys(prog, mid, tag);
                            let arity = ftys.len();
                            let ctor = Ctor::Variant { adt: mid, tag, field_tys: ftys.clone() };
                            let mut new_q = vec![NPat::Wild; arity];
                            new_q.extend_from_slice(tail_q);
                            let mut new_tys = ftys;
                            new_tys.extend_from_slice(tail_tys);
                            let mut wraps = task.wraps.clone();
                            wraps.push(Wrap::FoldCtor(ctor.clone()));
                            stack.push(Task {
                                matrix: specialize_matrix(&task.matrix, &ctor),
                                query: new_q,
                                tys: new_tys,
                                wraps,
                            });
                        }
                    } else {
                        // Incomplete signature: pick the first missing variant as witness.
                        let missing_tag =
                            (0..num_variants as u32).find(|t| !present.contains(t)).unwrap_or(0);
                        let ftys = variant_field_tys(prog, mid, missing_tag);
                        let w_pat = NPat::Variant {
                            adt: mid,
                            tag: missing_tag,
                            args: vec![NPat::Wild; ftys.len()],
                        };
                        let mut wraps = task.wraps;
                        wraps.push(Wrap::Prepend(w_pat));
                        stack.push(Task {
                            matrix: default_matrix(&task.matrix),
                            query: tail_q.to_vec(),
                            tys: tail_tys.to_vec(),
                            wraps,
                        });
                    }
                } else {
                    // Infinite / unenumerated domain (int, str, float, etc.).
                    let mut wraps = task.wraps;
                    wraps.push(Wrap::Prepend(NPat::Wild));
                    stack.push(Task {
                        matrix: default_matrix(&task.matrix),
                        query: tail_q.to_vec(),
                        tys: tail_tys.to_vec(),
                        wraps,
                    });
                }
            }
            NPat::Unit => {
                let ctor = Ctor::Unit;
                let mut wraps = task.wraps;
                wraps.push(Wrap::FoldCtor(ctor.clone()));
                stack.push(Task {
                    matrix: specialize_matrix(&task.matrix, &ctor),
                    query: tail_q.to_vec(),
                    tys: tail_tys.to_vec(),
                    wraps,
                });
            }
            NPat::Bool(b) => {
                let ctor = Ctor::Bool(*b);
                let mut wraps = task.wraps;
                wraps.push(Wrap::FoldCtor(ctor.clone()));
                stack.push(Task {
                    matrix: specialize_matrix(&task.matrix, &ctor),
                    query: tail_q.to_vec(),
                    tys: tail_tys.to_vec(),
                    wraps,
                });
            }
            NPat::Int(n) => {
                let ctor = Ctor::Int(*n);
                let mut wraps = task.wraps;
                wraps.push(Wrap::FoldCtor(ctor.clone()));
                stack.push(Task {
                    matrix: specialize_matrix(&task.matrix, &ctor),
                    query: tail_q.to_vec(),
                    tys: tail_tys.to_vec(),
                    wraps,
                });
            }
            NPat::Str(s) => {
                let ctor = Ctor::Str(s.clone());
                let mut wraps = task.wraps;
                wraps.push(Wrap::FoldCtor(ctor.clone()));
                stack.push(Task {
                    matrix: specialize_matrix(&task.matrix, &ctor),
                    query: tail_q.to_vec(),
                    tys: tail_tys.to_vec(),
                    wraps,
                });
            }
            NPat::Variant { adt, tag, args } => {
                let ftys = variant_field_tys(prog, *adt, *tag);
                let ctor = Ctor::Variant { adt: *adt, tag: *tag, field_tys: ftys.clone() };
                let mut new_q = args.clone();
                new_q.extend_from_slice(tail_q);
                let mut new_tys = ftys;
                new_tys.extend_from_slice(tail_tys);
                let mut wraps = task.wraps;
                wraps.push(Wrap::FoldCtor(ctor.clone()));
                stack.push(Task {
                    matrix: specialize_matrix(&task.matrix, &ctor),
                    query: new_q,
                    tys: new_tys,
                    wraps,
                });
            }
        }
    }

    SearchOutcome::Exhaustive
}

fn fmt_witness(prog: &HirProgram, pat: &NPat) -> String {
    match pat {
        NPat::Wild => "_".to_string(),
        NPat::Unit => "()".to_string(),
        NPat::Bool(b) => b.to_string(),
        NPat::Int(n) => n.to_string(),
        NPat::Str(s) => format!("{:?}", s),
        NPat::Variant { adt, tag, args } => {
            let v = &prog.mono_adts[*adt].variants[*tag as usize];
            match &v.fields {
                HirVariantFields::Unit => v.name.clone(),
                HirVariantFields::Tuple(_) => {
                    let inner: Vec<String> = args.iter().map(|a| fmt_witness(prog, a)).collect();
                    format!("{}({})", v.name, inner.join(", "))
                }
                HirVariantFields::Named(fs) => {
                    let inner: Vec<String> = fs
                        .iter()
                        .zip(args.iter())
                        .map(|(f, a)| format!("{}: {}", f.name, fmt_witness(prog, a)))
                        .collect();
                    format!("{} {{ {} }}", v.name, inner.join(", "))
                }
            }
        }
    }
}
