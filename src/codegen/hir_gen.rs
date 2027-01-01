//! Typed-HIR C11 Backend (Phase 10B M4).
//!
//! Translates a verified, monomorphized, and analyzed `HirProgram` directly
//! into portable C11 using `runtime/quill_rt.{h,c}` and the shared `PROLOGUE`
//! / `c_escape` helpers from `crate::codegen`.
//!
//! Key guarantees:
//! - Uses `QUnit` / `Q_UNIT` internally for `()` everywhere; C `void` appears
//!   only on `extern fn` return types.
//! - Uses `LocalId`-derived C identifiers (`v_<name>_<id>`) so shadowing never
//!   causes C name collisions.
//! - Emits typedefs in `prog.type_emit_order` (strict topological by-value order).
//! - Consumes `borrow`, `ensures_strategy`, `move_plan`, `tail_move_plan`, and
//!   `fusion_plan` computed by Pass 4c (`hir::analysis`).
//! - Supports `If`, `Match`, and `Block` in general expression position (lifting
//!   legacy `E130`–`E132`).
//! - Preserves the legacy `Gen` backend untouched (selectable via
//!   `QUILL_BACKEND=legacy`).

use crate::ast::{BinOp, UnOp};
use crate::codegen::{c_escape, Diagnostic, PROLOGUE};
use crate::hir::{
    BuiltinOp, EmitType, EnsuresStrategy, ExprId, FnId, FusionInfo, HirAdt, HirBody, HirField, HirExprKind,
    HirPatKind, HirProgram, HirStmtKind, HirVariantFields, LocalId, MainKind, MethodOp, MonoAdtId,
    MonoAdtKind, PatId, StdlibOp, StmtId, StructId, TryKind, TyId, TyKind,
};
use crate::lexer::Span;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Generate C11 source from a verified, monomorphized, and analyzed `HirProgram`.
#[allow(dead_code)]
pub fn generate_c(prog: &HirProgram) -> (String, Vec<Diagnostic>) {
    generate_c_with_debug(prog, false)
}

/// Split C output: a shared header (runtime include, prologue, type helpers,
/// prototypes) plus one translation unit per HIR module and the C entry point.
/// `combined` is the equivalent single-file translation unit used by
/// `--emit-c`, `--debug`, and the legacy path.
pub struct CSplit {
    pub shared: String,
    pub modules: Vec<(u32, String)>,
    pub entry: String,
    pub combined: String,
}

/// Like `generate_c`, but when `debug` is true emits C `#line` directives
/// mapping statements back to their `.quill` source lines so the C compiler
/// (invoked with `-g`) can emit DWARF usable by debuggers and profilers.
/// The result stays a single self-contained translation unit.
pub fn generate_c_with_debug(prog: &HirProgram, debug: bool) -> (String, Vec<Diagnostic>) {
    let (split, errs) = generate_c_split(prog, debug);
    (split.combined, errs)
}

/// Generate the split translation units used by incremental object caching.
pub fn generate_c_split(prog: &HirProgram, debug: bool) -> (CSplit, Vec<Diagnostic>) {
    let mut g = HirGen::new(prog, debug);
    g.emit_program();
    let mut split = g.split.take().expect("split C output was generated");
    split.combined = g.out;
    (split, g.errs)
}

#[derive(Clone, Debug)]
struct Temp {
    cname: String,
    ty: TyId,
    moved: bool,
}

#[derive(Clone, Debug)]
struct ExprVal {
    code: String,
    ty: TyId,
    temp: Option<usize>,
    /// True if `code` is an un-retained reference to a local or borrow (needs
    /// retain when stored into a new owned slot, unless moved).
    is_local: Option<LocalId>,
}

/// Shape check for a plain C integer literal (with optional `LL` suffix).
fn looks_like_int_literal(s: &str) -> bool {
    let core = s.strip_suffix("LL").unwrap_or(s);
    let digits = core.strip_prefix('-').unwrap_or(core);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Shape check for a plain C floating literal such as `0.0`, `1.5`, `1e10`.
fn looks_like_float_literal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    let bytes = body.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return false;
    }
    let mut has_digit = false;
    let mut has_dot_or_exp = false;
    for &b in bytes {
        match b {
            b'0'..=b'9' => has_digit = true,
            b'.' | b'e' | b'E' | b'+' => has_dot_or_exp = true,
            _ => return false,
        }
    }
    has_digit && has_dot_or_exp
}

const I64_MIN_I128: i128 = i64::MIN as i128;
const I64_MAX_I128: i128 = i64::MAX as i128;

fn c_i64_lit(n: i64) -> String {
    if n == i64::MIN {
        "(-9223372036854775807LL - 1)".to_string()
    } else {
        format!("{}LL", n)
    }
}

/// Constant integer expression evaluator (used for counted-loop bounds).
fn const_int_expr(body: &HirBody, eid: ExprId) -> Option<i64> {
    let e = &body.exprs[eid];
    match &e.kind {
        HirExprKind::Int(n) => Some(*n),
        HirExprKind::Unary { op: UnOp::Neg, expr } => {
            let v = const_int_expr(body, *expr)? as i128;
            let r = v.checked_neg()?;
            (r >= I64_MIN_I128 && r <= I64_MAX_I128).then_some(r as i64)
        }
        HirExprKind::Binary { op, lhs, rhs, .. } => {
            let a = const_int_expr(body, *lhs)? as i128;
            let b = const_int_expr(body, *rhs)? as i128;
            let r = match op {
                BinOp::Add => a.checked_add(b)?,
                BinOp::Sub => a.checked_sub(b)?,
                BinOp::Mul => a.checked_mul(b)?,
                BinOp::Div => {
                    if b == 0 || (a == I64_MIN_I128 && b == -1) {
                        return None;
                    }
                    a / b
                }
                BinOp::Rem => {
                    if b == 0 || (a == I64_MIN_I128 && b == -1) {
                        return None;
                    }
                    a % b
                }
                _ => return None,
            };
            (r >= I64_MIN_I128 && r <= I64_MAX_I128).then_some(r as i64)
        }
        _ => None,
    }
}

/// Sound interval for a pure arithmetic expression over `loop_local` and
/// literals. Every intermediate result must fit in i64 so plain C operators
/// (without overflow/division checks) cannot invoke undefined behaviour.
fn wrapping_op_binop(op: &MethodOp) -> Option<BinOp> {
    match op {
        MethodOp::IntWrappingAdd => Some(BinOp::Add),
        MethodOp::IntWrappingSub => Some(BinOp::Sub),
        MethodOp::IntWrappingMul => Some(BinOp::Mul),
        _ => None,
    }
}

fn int_interval_binop(
    op: &BinOp,
    (a, b): (i128, i128),
    (c, d): (i128, i128),
) -> Option<(i128, i128)> {
    let (lo, hi) = match op {
        BinOp::Add => (a.checked_add(c)?, b.checked_add(d)?),
        BinOp::Sub => (a.checked_sub(d)?, b.checked_sub(c)?),
        BinOp::Mul => {
            let p = [
                a.checked_mul(c)?,
                a.checked_mul(d)?,
                b.checked_mul(c)?,
                b.checked_mul(d)?,
            ];
            (*p.iter().min()?, *p.iter().max()?)
        }
        BinOp::Div => {
            // Divisor must exclude zero (and keep a single sign side).
            if c <= 0 && d >= 0 {
                return None;
            }
            if a <= I64_MIN_I128 && b >= I64_MIN_I128 && c <= -1 && d >= -1 {
                return None; // INT64_MIN / -1
            }
            let q = [a / c, a / d, b / c, b / d];
            (*q.iter().min()?, *q.iter().max()?)
        }
        BinOp::Rem => {
            if c != d || c == 0 {
                return None; // constant divisor only, never zero
            }
            if c == -1 && a <= I64_MIN_I128 && b >= I64_MIN_I128 {
                return None; // INT64_MIN % -1
            }
            let m = c.abs() - 1;
            (
                if a < 0 { -m } else { 0 },
                if b > 0 { m } else { 0 },
            )
        }
        _ => return None,
    };
    (lo >= I64_MIN_I128 && hi <= I64_MAX_I128).then_some((lo, hi))
}

fn u32_interval_binop(
    op: &BinOp,
    (a, b): (i128, i128),
    (c, d): (i128, i128),
) -> Option<(i128, i128)> {
    match op {
        BinOp::Add => Some((a.checked_add(c)?, b.checked_add(d)?)),
        BinOp::Sub => Some((a.checked_sub(d)?, b.checked_sub(c)?)),
        BinOp::Mul => {
            let p = [
                a.checked_mul(c)?,
                a.checked_mul(d)?,
                b.checked_mul(c)?,
                b.checked_mul(d)?,
            ];
            Some((*p.iter().min()?, *p.iter().max()?))
        }
        BinOp::Div => {
            if c != d || c <= 0 {
                return None;
            }
            Some((a / c, b / c))
        }
        BinOp::Rem => {
            if c != d || c <= 0 {
                return None;
            }
            Some((0, b.min(c - 1)))
        }
        _ => None,
    }
}

fn int_interval(
    body: &HirBody,
    eid: ExprId,
    loop_local: LocalId,
    ilo: i128,
    ihi: i128,
) -> Option<(i128, i128)> {
    let e = &body.exprs[eid];
    match &e.kind {
        HirExprKind::Int(n) => Some((*n as i128, *n as i128)),
        HirExprKind::Local(lid) if *lid == loop_local => Some((ilo, ihi)),
        HirExprKind::Unary { op: UnOp::Neg, expr } => {
            let (a, b) = int_interval(body, *expr, loop_local, ilo, ihi)?;
            if a <= I64_MIN_I128 {
                return None; // -INT64_MIN would overflow
            }
            let lo = -b;
            let hi = -a;
            (lo >= I64_MIN_I128 && hi <= I64_MAX_I128).then_some((lo, hi))
        }
        HirExprKind::Binary { op, lhs, rhs, .. } => {
            let (a, b) = int_interval(body, *lhs, loop_local, ilo, ihi)?;
            let (c, d) = int_interval(body, *rhs, loop_local, ilo, ihi)?;
            int_interval_binop(op, (a, b), (c, d))
        }
        HirExprKind::MethodCall { recv, op, args, .. } if args.len() == 1 => {
            let bin = wrapping_op_binop(op)?;
            let (a, b) = int_interval(body, *recv, loop_local, ilo, ihi)?;
            let (c, d) = int_interval(body, args[0], loop_local, ilo, ihi)?;
            int_interval_binop(&bin, (a, b), (c, d))
        }
        _ => None,
    }
}

/// Sound interval in `u32` for a pure arithmetic expression over
/// `loop_local` and literals. Every intermediate result must stay in
/// `[0, u32::MAX]`, so the same expression is UB-free in `uint32_t`.
fn u32_interval(
    body: &HirBody,
    eid: ExprId,
    loop_local: LocalId,
    ilo: i128,
    ihi: i128,
) -> Option<(i128, i128)> {
    const UMAX: i128 = u32::MAX as i128;
    let e = &body.exprs[eid];
    let (lo, hi) = match &e.kind {
        HirExprKind::Int(n) => {
            let v = *n as i128;
            (v, v)
        }
        HirExprKind::Local(lid) if *lid == loop_local => (ilo, ihi),
        HirExprKind::Binary { op, lhs, rhs, .. } => {
            let (a, b) = u32_interval(body, *lhs, loop_local, ilo, ihi)?;
            let (c, d) = u32_interval(body, *rhs, loop_local, ilo, ihi)?;
            u32_interval_binop(op, (a, b), (c, d))?
        }
        HirExprKind::MethodCall { recv, op, args, .. } if args.len() == 1 => {
            let bin = wrapping_op_binop(op)?;
            let (a, b) = u32_interval(body, *recv, loop_local, ilo, ihi)?;
            let (c, d) = u32_interval(body, args[0], loop_local, ilo, ihi)?;
            u32_interval_binop(&bin, (a, b), (c, d))?
        }
        _ => return None,
    };
    (lo >= 0 && lo <= hi && hi <= UMAX).then_some((lo, hi))
}

struct ReductionProof {
    target: LocalId,
    rhs: ExprId,
    from: i64,
    to: i64,
    guard_lo: i64,
    guard_hi: i64,
    panic_line: u32,
    /// The source used explicit `wrapping_add`; the guard-failure fallback
    /// must wrap instead of panicking.
    wrapping_accum: bool,
    /// Additional guard `(lo, hi)` for a `uint32_t` loop when the loop
    /// bounds, every term and the accumulator stay in `[0, u32::MAX]`.
    u32_guard: Option<(i64, i64)>,
}

/// Prove that `s += f(i)` over `for i in from..to` (exclusive, constant bounds)
/// cannot overflow for `s` in the returned guard range. All prefix sums are
/// bounded, and every intermediate `f(i)` operation is checked to stay in i64
/// and avoid division/remainder traps.
fn prove_unchecked_reduction(
    body: &HirBody,
    int_ty: TyId,
    loop_local: LocalId,
    from: ExprId,
    to: ExprId,
    inclusive: bool,
    fbody: &[StmtId],
) -> Option<ReductionProof> {
    if inclusive || fbody.len() != 1 {
        return None;
    }
    if body.exprs[from].ty != int_ty || body.exprs[to].ty != int_ty {
        return None;
    }
    let f = const_int_expr(body, from)?;
    let t = const_int_expr(body, to)?;
    if f >= t {
        return None; // zero iterations: no benefit, keep the normal path
    }
    let st = &body.stmts[fbody[0]];
    let (target, rhs, wrapping_accum, op_span) = match &st.kind {
        HirStmtKind::Assign { target, op: Some(BinOp::Add), value, op_span } => {
            (*target, *value, false, *op_span)
        }
        HirStmtKind::Assign { target, op: None, value, op_span } => {
            let HirExprKind::MethodCall {
                recv, op: MethodOp::IntWrappingAdd, args, ..
            } = &body.exprs[*value].kind else {
                return None;
            };
            if args.len() != 1 {
                return None;
            }
            let HirExprKind::Local(recv_lid) = body.exprs[*recv].kind else {
                return None;
            };
            let HirExprKind::Local(target_lid) = body.exprs[*target].kind else {
                return None;
            };
            if recv_lid != target_lid {
                return None;
            }
            (*target, args[0], true, *op_span)
        }
        _ => return None,
    };
    let HirExprKind::Local(tlid) = body.exprs[target].kind else {
        return None;
    };
    if tlid == loop_local
        || body.exprs[target].ty != int_ty
        || body.exprs[rhs].ty != int_ty
        || body.locals[loop_local].ty != int_ty
    {
        return None;
    }
    let ilo = f as i128;
    let ihi = (t as i128) - 1;
    let (rlo, rhi) = int_interval(body, rhs, loop_local, ilo, ihi)?;
    let n = (t as i128) - (f as i128);
    let min_prefix = if rlo < 0 { rlo.checked_mul(n)? } else { 0 };
    let max_prefix = if rhi > 0 { rhi.checked_mul(n)? } else { 0 };
    let lo = (I64_MIN_I128 - min_prefix).max(I64_MIN_I128);
    let hi = (I64_MAX_I128 - max_prefix).min(I64_MAX_I128);
    if lo > I64_MAX_I128 || hi < I64_MIN_I128 || lo > hi {
        return None;
    }
    let u32_guard = if f >= 0 && i128::from(t) <= u32::MAX as i128 {
        u32_interval(body, rhs, loop_local, ilo, ihi).and_then(|(_, term_hi)| {
            let umax = u32::MAX as i128;
            let max_inc = term_hi.checked_mul(n)?;
            if max_inc > umax {
                return None;
            }
            let nlo = lo.max(0);
            let nhi = hi.min(umax - max_inc);
            (nlo <= nhi).then_some((nlo as i64, nhi as i64))
        })
    } else {
        None
    };
    Some(ReductionProof {
        target: tlid,
        rhs,
        from: f,
        to: t,
        guard_lo: lo as i64,
        guard_hi: hi as i64,
        panic_line: op_span.line,
        wrapping_accum,
        u32_guard,
    })
}

/// Render a proven-pure reduction RHS; `checked` keeps the normal checked
/// helpers for the guard-failure fallback, unchecked uses plain C operators.
fn reduction_rhs_c(
    body: &HirBody,
    eid: ExprId,
    loop_local: LocalId,
    i_name: &str,
    checked: bool,
) -> String {
    let e = &body.exprs[eid];
    match &e.kind {
        HirExprKind::Int(n) => c_i64_lit(*n),
        HirExprKind::Local(lid) if *lid == loop_local => i_name.to_string(),
        HirExprKind::Unary { op: UnOp::Neg, expr } => {
            let inner = reduction_rhs_c(body, *expr, loop_local, i_name, checked);
            if checked {
                format!("q_neg_i({}, {})", inner, e.span.line)
            } else {
                format!("(-({}))", inner)
            }
        }
        HirExprKind::Binary { op, lhs, rhs, op_span } => {
            let l = reduction_rhs_c(body, *lhs, loop_local, i_name, checked);
            let r = reduction_rhs_c(body, *rhs, loop_local, i_name, checked);
            if checked {
                match op {
                    BinOp::Add => format!("q_add_i({}, {}, {})", l, r, op_span.line),
                    BinOp::Sub => format!("q_sub_i({}, {}, {})", l, r, op_span.line),
                    BinOp::Mul => format!("q_mul_i({}, {}, {})", l, r, op_span.line),
                    BinOp::Div => format!("q_div_i({}, {}, {})", l, r, op_span.line),
                    BinOp::Rem => format!("q_rem_i({}, {}, {})", l, r, op_span.line),
                    _ => "0LL".to_string(),
                }
            } else {
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    _ => return "0LL".to_string(),
                };
                format!("(({}) {} ({}))", l, sym, r)
            }
        }
        HirExprKind::MethodCall { recv, op, args, .. } if args.len() == 1 => {
            let Some(bin) = wrapping_op_binop(op) else {
                return "0LL".to_string();
            };
            let l = reduction_rhs_c(body, *recv, loop_local, i_name, checked);
            let r = reduction_rhs_c(body, args[0], loop_local, i_name, checked);
            if checked {
                let fun = match bin {
                    BinOp::Add => "q_wrapping_add_i",
                    BinOp::Sub => "q_wrapping_sub_i",
                    BinOp::Mul => "q_wrapping_mul_i",
                    _ => return "0LL".to_string(),
                };
                format!("{}({}, {})", fun, l, r)
            } else {
                let sym = match bin {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    _ => return "0LL".to_string(),
                };
                format!("(({}) {} ({}))", l, sym, r)
            }
        }
        _ => "0LL".to_string(),
    }
}

/// Render a reduction RHS proven to stay in `uint32_t` as unsigned C.
fn reduction_rhs_u32_c(
    body: &HirBody,
    eid: ExprId,
    loop_local: LocalId,
    i_name: &str,
) -> String {
    let e = &body.exprs[eid];
    match &e.kind {
        HirExprKind::Int(n) => format!("{}U", *n),
        HirExprKind::Local(lid) if *lid == loop_local => i_name.to_string(),
        HirExprKind::Binary { op, lhs, rhs, .. } => {
            let l = reduction_rhs_u32_c(body, *lhs, loop_local, i_name);
            let r = reduction_rhs_u32_c(body, *rhs, loop_local, i_name);
            let sym = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Rem => "%",
                _ => return "0U".to_string(),
            };
            format!("(({}) {} ({}))", l, sym, r)
        }
        HirExprKind::MethodCall { recv, op, args, .. } if args.len() == 1 => {
            let Some(bin) = wrapping_op_binop(op) else {
                return "0U".to_string();
            };
            let l = reduction_rhs_u32_c(body, *recv, loop_local, i_name);
            let r = reduction_rhs_u32_c(body, args[0], loop_local, i_name);
            let sym = match bin {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                _ => return "0U".to_string(),
            };
            format!("(({}) {} ({}))", l, sym, r)
        }
        _ => "0U".to_string(),
    }
}

#[derive(Clone, Debug)]
struct LoopFrame {
    scope_depth: usize,
    temp_mark: usize,
    break_label: String,
    continue_label: String,
}

struct HirGen<'a> {
    prog: &'a HirProgram,
    out: String,
    indent: usize,
    tmp_counter: usize,
    errs: Vec<Diagnostic>,
    /// Current function context
    cur_fn: Option<FnId>,
    cur_body: Option<&'a HirBody>,
    cur_file: String,
    cur_ret: TyId,
    cur_is_extern: bool,
    cur_strategy: EnsuresStrategy,
    /// Active scopes of declared owned locals (for release on scope exit/return)
    scopes: Vec<Vec<LocalId>>,
    /// Root-scope locals whose zero-initialized declarations were hoisted to
    /// function entry (so early `?` exits and epilogue cleanup never touch
    /// uninitialized C locals).
    hoisted_locals: HashSet<LocalId>,
    /// Tracks which locals have already been moved out (skip release at scope exit)
    moved_locals: HashSet<LocalId>,
    /// Active temporaries
    temps: Vec<Temp>,
    /// Active loop frames (for break/continue releases)
    loops: Vec<LoopFrame>,
    /// Active `ForIter` array temps (released on `return`)
    for_iter_arrs: Vec<String>,
    /// Active fused map lookups: `(map_local, key_expr_desc) -> cached_val_cname`
    active_fusions: Vec<ActiveFusion>,
    /// String literals emitted as static globals
    str_lits: HashMap<String, String>,
    str_lit_order: Vec<(String, String)>,
    /// Module id used as the namespace prefix for string literals.
    str_lit_scope: u32,
    /// Split output captured by `emit_program` for incremental builds.
    split: Option<CSplit>,
    /// Current `return` target (used for `SingleEpilogue` ensures)
    ret_var: Option<String>,
    epilogue_label: Option<String>,
    /// Set to `true` when `SingleEpilogue` has already returned/jumped
    in_epilogue_fn: bool,
    /// Map of `StructId` / `MonoAdtId` -> hash/eq helper needed
    generated_types: bool,
    /// Emit `#line` directives back to the `.quill` sources (DWARF support).
    debug: bool,
    /// Last emitted debug line within the current function (dedup).
    dbg_line: u32,
}

#[derive(Clone, Debug)]
struct ActiveFusion {
    map_local: LocalId,
    key_expr: ExprId,
    val_cname: String,
    val_ty: TyId,
}

// `x.kind() == "int"` is emitted as a direct enum comparison. The method
// still returns a string everywhere else; a literal comparison is pure and
// avoids allocating/releasing an immortal kind-name temp in hot JSON loops.
fn json_kind_literal(body: &HirBody, kind_eid: ExprId, lit_eid: ExprId) -> Option<(ExprId, &'static str)> {
    let HirExprKind::MethodCall { recv, op: MethodOp::JsonKind, args, .. } =
        &body.exprs[kind_eid].kind
    else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    let HirExprKind::Str(s) = &body.exprs[lit_eid].kind else {
        return None;
    };
    let qj = match s.as_str() {
        "null" => "QJ_NULL",
        "bool" => "QJ_BOOL",
        "int" => "QJ_INT",
        "float" => "QJ_FLOAT",
        "str" => "QJ_STR",
        "array" => "QJ_ARR",
        "object" => "QJ_OBJ",
        _ => return None,
    };
    Some((*recv, qj))
}

fn json_kind_comparison(body: &HirBody, lhs: ExprId, rhs: ExprId) -> Option<(ExprId, &'static str)> {
    json_kind_literal(body, lhs, rhs).or_else(|| json_kind_literal(body, rhs, lhs))
}

impl<'a> HirGen<'a> {
    fn new(prog: &'a HirProgram, debug: bool) -> Self {
        HirGen {
            prog,
            out: String::with_capacity(16 * 1024),
            indent: 0,
            tmp_counter: 0,
            errs: Vec::new(),
            cur_fn: None,
            cur_body: None,
            cur_file: String::new(),
            cur_ret: prog.types.unit,
            cur_is_extern: false,
            cur_strategy: EnsuresStrategy::None,
            scopes: Vec::new(),
            hoisted_locals: HashSet::new(),
            moved_locals: HashSet::new(),
            temps: Vec::new(),
            loops: Vec::new(),
            for_iter_arrs: Vec::new(),
            active_fusions: Vec::new(),
            str_lits: HashMap::new(),
            str_lit_order: Vec::new(),
            str_lit_scope: 0,
            split: None,
            ret_var: None,
            epilogue_label: None,
            in_epilogue_fn: false,
            generated_types: false,
            debug,
            dbg_line: 0,
        }
    }

    /// Emit a C `#line` directive for `span` when debug info is enabled.
    /// Deduplicated per line so hot loops do not accumulate redundant markers.
    fn emit_debug_line(&mut self, span: Span) {
        if !self.debug || span.line == 0 || span.line == self.dbg_line {
            return;
        }
        self.dbg_line = span.line;
        let mut f = String::with_capacity(self.cur_file.len());
        for c in self.cur_file.chars() {
            match c {
                '\\' => f.push_str("\\\\"),
                '"' => f.push_str("\\\""),
                '?' => f.push_str("\\?"),
                '\n' => f.push_str("\\n"),
                '\r' => f.push_str("\\r"),
                '\t' => f.push_str("\\t"),
                c if c.is_control() || !c.is_ascii() => {
                    let mut buf = [0u8; 4];
                    for b in c.encode_utf8(&mut buf).as_bytes() {
                        f.push_str(&format!("\\{:03o}", b));
                    }
                }
                c => f.push(c),
            }
        }
        self.out.push_str(&format!("#line {} \"{}\"\n", span.line, f));
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.tmp_counter += 1;
        format!("_{}_{}", prefix, self.tmp_counter)
    }

    fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn push_err(&mut self, msg: impl Into<String>, span: Span) {
        self.errs.push(Diagnostic {
            code: "E999",
            msg: msg.into(),
            span,
            hint: None,
            file: self.cur_file.clone(),
        });
    }

    fn body(&self) -> &'a HirBody {
        self.cur_body.expect("active HirBody")
    }

    fn local_cname(&self, lid: LocalId) -> String {
        let info = &self.body().locals[lid];
        let san: String = info
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        format!("v_{}_{}", san, lid.0)
    }

    /* ---------- Type helpers ---------- */

    fn ctype(&self, tid: TyId) -> String {
        match self.prog.types.get(tid) {
            TyKind::Int => "int64_t".to_string(),
            TyKind::Float => "double".to_string(),
            TyKind::Bool => "bool".to_string(),
            TyKind::Str => "QStr".to_string(),
            TyKind::Unit | TyKind::Never => "QUnit".to_string(),
            TyKind::Json => "QJson*".to_string(),
            TyKind::Array(_) => "QArr*".to_string(),
            TyKind::Map(_, _) => "QMap*".to_string(),
            TyKind::Struct(sid) => self.prog.structs[*sid].c_name.clone(),
            TyKind::Enum(eid) => {
                let mid = self.prog.mono_adt_by_kind[&MonoAdtKind::UserEnum(*eid)];
                self.prog.mono_adts[mid].c_name.clone()
            }
            TyKind::Option(inner) => {
                let mid = self.prog.mono_adt_by_kind[&MonoAdtKind::Option(*inner)];
                self.prog.mono_adts[mid].c_name.clone()
            }
            TyKind::Result(ok, err) => {
                let mid = self.prog.mono_adt_by_kind[&MonoAdtKind::Result(*ok, *err)];
                self.prog.mono_adts[mid].c_name.clone()
            }
            other => format!("/* unexpected {:?} */ QUnit", other),
        }
    }

    fn type_kind(&self, tid: TyId) -> i32 {
        match self.prog.types.get(tid) {
            TyKind::Str => 1,
            TyKind::Array(_) => 2,
            TyKind::Map(_, _) => 3,
            TyKind::Json => 4,
            _ => 0,
        }
    }

    fn is_owned(&self, tid: TyId) -> bool {
        match self.prog.types.get(tid) {
            TyKind::Str
            | TyKind::Array(_)
            | TyKind::Map(_, _)
            | TyKind::Json
            | TyKind::Struct(_)
            | TyKind::Enum(_)
            | TyKind::Option(_)
            | TyKind::Result(_, _) => true,
            _ => false,
        }
    }

    fn is_nominal(&self, tid: TyId) -> bool {
        matches!(
            self.prog.types.get(tid),
            TyKind::Struct(_) | TyKind::Enum(_) | TyKind::Option(_) | TyKind::Result(_, _)
        )
    }

    fn nominal_cname(&self, tid: TyId) -> Option<String> {
        match self.prog.types.get(tid) {
            TyKind::Struct(sid) => Some(self.prog.structs[*sid].c_name.clone()),
            TyKind::Enum(eid) => self
                .prog
                .mono_adt_by_kind
                .get(&MonoAdtKind::UserEnum(*eid))
                .map(|m| self.prog.mono_adts[*m].c_name.clone()),
            TyKind::Option(inner) => self
                .prog
                .mono_adt_by_kind
                .get(&MonoAdtKind::Option(*inner))
                .map(|m| self.prog.mono_adts[*m].c_name.clone()),
            TyKind::Result(ok, err) => self
                .prog
                .mono_adt_by_kind
                .get(&MonoAdtKind::Result(*ok, *err))
                .map(|m| self.prog.mono_adts[*m].c_name.clone()),
            _ => None,
        }
    }

    fn retain_call(&self, tid: TyId, code: &str) -> Option<String> {
        match self.prog.types.get(tid) {
            TyKind::Str => Some(format!("q_str_retain({})", code)),
            TyKind::Array(_) => Some(format!("q_arr_retain({})", code)),
            TyKind::Map(_, _) => Some(format!("q_map_retain({})", code)),
            TyKind::Json => Some(format!("q_json_retain({})", code)),
            _ => self.nominal_cname(tid).map(|n| format!("q_ret_{}({})", n, code)),
        }
    }

    fn retain_expr(&self, tid: TyId, code: &str) -> String {
        self.retain_call(tid, code).unwrap_or_else(|| code.to_string())
    }

    /// A complete C statement releasing `code`, or None for plain values.
    fn release_call(&self, tid: TyId, code: &str) -> Option<String> {
        match self.prog.types.get(tid) {
            TyKind::Str => Some(format!("q_str_release({});", code)),
            TyKind::Array(_) => Some(format!("q_arr_release({});", code)),
            TyKind::Map(_, _) => Some(format!("q_map_release({});", code)),
            TyKind::Json => Some(format!("q_json_release({});", code)),
            _ => self.nominal_cname(tid).map(|n| format!("q_drop_{}(&({}));", n, code)),
        }
    }

    fn hash_fn_name(&self, tid: TyId) -> String {
        match self.prog.types.get(tid) {
            TyKind::Int => "q_hash_elem_i64".to_string(),
            TyKind::Float => "q_hash_elem_f64".to_string(),
            TyKind::Bool => "q_hash_elem_bool".to_string(),
            TyKind::Unit => "q_hash_elem_unit".to_string(),
            TyKind::Str => "q_hash_elem_str".to_string(),
            _ => match self.nominal_cname(tid) {
                Some(n) => format!("q_hash_box_{}", n),
                None => "q_hash_elem_unhashable".to_string(),
            },
        }
    }

    fn eq_fn_name(&self, tid: TyId) -> String {
        match self.prog.types.get(tid) {
            TyKind::Int => "q_eq_elem_i64".to_string(),
            TyKind::Float => "q_eq_elem_f64".to_string(),
            TyKind::Bool => "q_eq_elem_bool".to_string(),
            TyKind::Unit => "q_eq_elem_unit".to_string(),
            TyKind::Str => "q_eq_elem_str".to_string(),
            _ => match self.nominal_cname(tid) {
                Some(n) => format!("q_eq_box_{}", n),
                None => "q_eq_elem_false".to_string(),
            },
        }
    }

    fn emit_set_arr_hooks(&mut self, arr: &str, elem_ty: TyId) {
        if let Some(n) = self.nominal_cname(elem_ty) {
            self.line(&format!("q_arr_set_hooks({}, q_drop_box_{}, q_ret_box_{});", arr, n, n));
        }
    }

    fn emit_set_map_hooks(&mut self, map: &str, key_ty: TyId, val_ty: TyId) {
        if let Some(n) = self.nominal_cname(key_ty) {
            self.line(&format!(
                "q_map_set_key_hooks({}, q_hash_box_{}, q_eq_box_{}, q_drop_box_{}, q_ret_box_{});",
                map, n, n, n, n
            ));
        } else if matches!(self.prog.types.get(key_ty), TyKind::Bool | TyKind::Unit) {
            let hf = self.hash_fn_name(key_ty);
            let ef = self.eq_fn_name(key_ty);
            self.line(&format!("q_map_set_key_hooks({}, {}, {}, NULL, NULL);", map, hf, ef));
        }
        if let Some(n) = self.nominal_cname(val_ty) {
            self.line(&format!("q_map_set_hooks({}, q_drop_box_{}, q_ret_box_{});", map, n, n));
        }
    }

    fn emit_hash_expr(&self, tid: TyId, expr: &str) -> String {
        match self.prog.types.get(tid) {
            TyKind::Int => format!("q_hash_i64({})", expr),
            TyKind::Float => format!("q_hash_f64({})", expr),
            TyKind::Bool => format!("q_hash_bool({})", expr),
            TyKind::Unit => "((uint64_t)0x9e3779b97f4a7c15ULL)".to_string(),
            TyKind::Str => format!("q_hash_str({})", expr),
            _ => match self.nominal_cname(tid) {
                Some(n) => format!("q_hash_{}({})", n, expr),
                None => "q_hash_unhashable()".to_string(),
            },
        }
    }

    fn emit_eq_expr(&self, tid: TyId, a: &str, b: &str) -> String {
        match self.prog.types.get(tid) {
            TyKind::Int => format!("(({}) == ({}))", a, b),
            TyKind::Float => format!("q_eq_f64({}, {})", a, b),
            TyKind::Bool => format!("(({}) == ({}))", a, b),
            TyKind::Unit => "true".to_string(),
            TyKind::Str => format!("q_str_eq({}, {})", a, b),
            TyKind::Json => format!("(({}) == ({}))", a, b),
            TyKind::Array(_) | TyKind::Map(_, _) => format!("(({}) == ({}))", a, b),
            _ => match self.nominal_cname(tid) {
                Some(n) => format!("q_eq_{}({}, {})", n, a, b),
                None => "false".to_string(),
            },
        }
    }

    /// Inert storage zero for scratch and tag-disciplined slots whose value is
    /// never observed before assignment: the tag bit and active variant are
    /// assigned first, or the slot is overwritten before any read/release.
    /// This is NOT a valid value for contract-visible locals (round-tripped
    /// through `ensures`) or fallthrough return slots; those must use
    /// `valid_zero_expr` so drop/retain hooks and tag invariants hold.
    fn zero_expr(&self, tid: TyId) -> String {
        match self.prog.types.get(tid) {
            TyKind::Int => "0".to_string(),
            TyKind::Float => "0.0".to_string(),
            TyKind::Bool => "false".to_string(),
            TyKind::Unit | TyKind::Never => "Q_UNIT".to_string(),
            TyKind::Str => "q_empty_str".to_string(),
            TyKind::Array(_) | TyKind::Map(_, _) | TyKind::Json => "NULL".to_string(),
            _ => format!("({}){{0}}", self.ctype(tid)),
        }
    }

    /// Canonical valid zero value for `tid`, satisfying the runtime's
    /// ownership and tag invariants. May emit fresh C locals/hook setup at the
    /// current position; returns the C expression for the value. Used for
    /// hoisted contract-visible locals and no-tail fallthrough returns, which
    /// `ensures` may observe or which cleanup may release.
    fn valid_zero_expr(&mut self, tid: TyId) -> String {
        match self.prog.types.get(tid).clone() {
            TyKind::Int | TyKind::Float | TyKind::Bool | TyKind::Unit | TyKind::Never => {
                self.zero_expr(tid)
            }
            TyKind::Str => "q_empty_str".to_string(),
            TyKind::Array(elem) => {
                let z = self.fresh("z");
                self.line(&format!(
                    "QArr *{} = q_arr_new(sizeof({}), {});",
                    z,
                    self.ctype(elem),
                    self.type_kind(elem)
                ));
                self.emit_set_arr_hooks(&z, elem);
                z
            }
            TyKind::Map(k, v) => {
                let z = self.fresh("z");
                self.line(&format!(
                    "QMap *{} = q_map_new2(sizeof({}), sizeof({}), {}, {});",
                    z,
                    self.ctype(k),
                    self.ctype(v),
                    self.type_kind(k),
                    self.type_kind(v)
                ));
                self.emit_set_map_hooks(&z, k, v);
                z
            }
            TyKind::Json => {
                let z = self.fresh("z");
                self.line(&format!("QJson *{} = q_json_nullv();", z));
                z
            }
            TyKind::Struct(sid) => {
                let ct = self.ctype(tid);
                let z = self.fresh("z");
                self.line(&format!("{} {} = ({}){{0}};", ct, z, ct));
                let fields: Vec<HirField> = self.prog.structs[sid].fields.clone();
                for f in &fields {
                    let lv = format!("{}.f_{}", z, f.name);
                    self.emit_valid_zero_into(&lv, f.ty);
                }
                z
            }
            TyKind::Enum(_) | TyKind::Option(_) | TyKind::Result(_, _) => {
                let mid = match self.prog.types.get(tid).clone() {
                    TyKind::Enum(eid) => {
                        self.prog.mono_adt_by_kind.get(&MonoAdtKind::UserEnum(eid)).copied()
                    }
                    TyKind::Option(inner) => {
                        self.prog.mono_adt_by_kind.get(&MonoAdtKind::Option(inner)).copied()
                    }
                    TyKind::Result(ok, err) => {
                        self.prog.mono_adt_by_kind.get(&MonoAdtKind::Result(ok, err)).copied()
                    }
                    _ => None,
                };
                let ct = self.ctype(tid);
                let z = self.fresh("z");
                self.line(&format!("{} {} = ({}){{0}};", ct, z, ct));
                if let Some(mid) = mid {
                    let variant =
                        self.prog.mono_adts[mid].variants.iter().find(|v| v.tag == 0).cloned();
                    if let Some(v) = variant {
                        self.line(&format!("{}.tag = 0LL;", z));
                        match v.fields {
                            HirVariantFields::Unit => {}
                            HirVariantFields::Tuple(ts) => {
                                for (i, t) in ts.iter().enumerate() {
                                    let lv = format!("{}.data.v{}._{}", z, v.tag, i);
                                    self.emit_valid_zero_into(&lv, *t);
                                }
                            }
                            HirVariantFields::Named(fs) => {
                                for f in &fs {
                                    let lv = format!("{}.data.v{}.f_{}", z, v.tag, f.name);
                                    self.emit_valid_zero_into(&lv, f.ty);
                                }
                            }
                        }
                    }
                }
                z
            }
            _ => self.zero_expr(tid),
        }
    }

    /// Fill an already-declared, zero-initialized lvalue `lv` of type `tid`
    /// with the canonical valid zero recursively (structs and monomorphized
    /// ADTs walk their active variant's fields; heap-backed/scalar values are
    /// produced by `valid_zero_expr` and assigned).
    fn emit_valid_zero_into(&mut self, lv: &str, tid: TyId) {
        match self.prog.types.get(tid).clone() {
            TyKind::Struct(sid) => {
                let fields: Vec<HirField> = self.prog.structs[sid].fields.clone();
                for f in &fields {
                    let sub = format!("{}.f_{}", lv, f.name);
                    self.emit_valid_zero_into(&sub, f.ty);
                }
            }
            TyKind::Enum(_) | TyKind::Option(_) | TyKind::Result(_, _) => {
                let mid = match self.prog.types.get(tid).clone() {
                    TyKind::Enum(eid) => {
                        self.prog.mono_adt_by_kind.get(&MonoAdtKind::UserEnum(eid)).copied()
                    }
                    TyKind::Option(inner) => {
                        self.prog.mono_adt_by_kind.get(&MonoAdtKind::Option(inner)).copied()
                    }
                    TyKind::Result(ok, err) => {
                        self.prog.mono_adt_by_kind.get(&MonoAdtKind::Result(ok, err)).copied()
                    }
                    _ => None,
                };
                if let Some(mid) = mid {
                    let variant =
                        self.prog.mono_adts[mid].variants.iter().find(|v| v.tag == 0).cloned();
                    if let Some(v) = variant {
                        self.line(&format!("{}.tag = 0LL;", lv));
                        match v.fields {
                            HirVariantFields::Unit => {}
                            HirVariantFields::Tuple(ts) => {
                                for (i, t) in ts.iter().enumerate() {
                                    let sub = format!("{}.data.v{}._{}", lv, v.tag, i);
                                    self.emit_valid_zero_into(&sub, *t);
                                }
                            }
                            HirVariantFields::Named(fs) => {
                                for f in &fs {
                                    let sub = format!("{}.data.v{}.f_{}", lv, v.tag, f.name);
                                    self.emit_valid_zero_into(&sub, f.ty);
                                }
                            }
                        }
                    }
                }
            }
            _ => {
                let z = self.valid_zero_expr(tid);
                self.line(&format!("{} = {};", lv, z));
            }
        }
    }

    /* ---------- Scope & temporary management ---------- */

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn register_local(&mut self, lid: LocalId) {
        if let Some(s) = self.scopes.last_mut() {
            s.push(lid);
        }
    }

    fn release_scope_vars(&mut self, scope_idx: usize) {
        let vars: Vec<LocalId> = self.scopes[scope_idx].iter().rev().copied().collect();
        for lid in vars {
            if self.moved_locals.contains(&lid) {
                continue;
            }
            let info = &self.body().locals[lid];
            if info.borrowed {
                continue;
            }
            let ty = info.ty;
            let cname = self.local_cname(lid);
            if let Some(rel) = self.release_call(ty, &cname) {
                self.line(&rel);
            }
        }
    }

    fn pop_scope(&mut self) {
        let idx = self.scopes.len() - 1;
        self.release_scope_vars(idx);
        self.scopes.pop();
    }

    fn emit_release_scopes_from(&mut self, min_depth: usize) {
        let top = self.scopes.len();
        for idx in (min_depth..top).rev() {
            self.release_scope_vars(idx);
        }
    }

    fn new_temp(&mut self, ty: TyId, init: &str) -> usize {
        let cname = self.fresh("t");
        let cty = self.ctype(ty);
        self.line(&format!("{} {} = {};", cty, cname, init));
        let idx = self.temps.len();
        self.temps.push(Temp { cname, ty, moved: false });
        idx
    }

    fn emit_temp_releases_since(&mut self, mark: usize) {
        let end = self.temps.len();
        for idx in (mark..end).rev() {
            let t = self.temps[idx].clone();
            if !t.moved {
                if let Some(rel) = self.release_call(t.ty, &t.cname) {
                    self.line(&rel);
                }
            }
        }
    }

    fn flush_temps_since(&mut self, mark: usize) {
        self.emit_temp_releases_since(mark);
        self.temps.truncate(mark);
    }

    fn take_owned(&mut self, v: ExprVal) -> String {
        if let Some(tidx) = v.temp {
            if tidx < self.temps.len() && !self.temps[tidx].moved {
                self.temps[tidx].moved = true;
                return v.code;
            }
        }
        self.retain_expr(v.ty, &v.code)
    }

    fn take_owned_or_move(&mut self, v: ExprVal, move_list: &[LocalId]) -> String {
        if let Some(lid) = v.is_local {
            if move_list.contains(&lid) && !self.moved_locals.contains(&lid) {
                self.moved_locals.insert(lid);
                return v.code;
            }
        }
        self.take_owned(v)
    }

    /// True if expression `eid` references local `lid` anywhere in its
    /// subexpressions or nested blocks.
    fn expr_mentions_local(&self, eid: ExprId, lid: LocalId) -> bool {
        crate::hir::analysis::collect_expr_locals(self.body(), &[eid]).contains(&lid)
    }

    /// True if any argument at or after `from` references local `lid`.
    fn args_mention_local_after(&self, args: &[ExprId], from: usize, lid: LocalId) -> bool {
        args[from..].iter().any(|&a| self.expr_mentions_local(a, lid))
    }

    /// Extract an owned payload field from an Option/Result receiver value.
    /// Moves out of an owned temporary when possible; otherwise retains.
    fn extract_payload(&mut self, rv: &ExprVal, payload_ty: TyId, acc: &str) -> ExprVal {
        if self.is_owned(payload_ty) {
            let mut moved = false;
            if let Some(tidx) = rv.temp {
                if tidx < self.temps.len() && !self.temps[tidx].moved {
                    self.temps[tidx].moved = true;
                    moved = true;
                }
            }
            let val = if moved {
                acc.to_string()
            } else {
                self.retain_expr(payload_ty, acc)
            };
            let tidx = self.new_temp(payload_ty, &val);
            ExprVal {
                code: self.temps[tidx].cname.clone(),
                ty: payload_ty,
                temp: Some(tidx),
                is_local: None,
            }
        } else {
            let out_c = self.fresh("p");
            self.line(&format!("{} {} = {};", self.ctype(payload_ty), out_c, acc));
            ExprVal { code: out_c, ty: payload_ty, temp: None, is_local: None }
        }
    }

    fn intern_str_lit(&mut self, s: &str) -> String {
        if let Some(name) = self.str_lits.get(s) {
            return name.clone();
        }
        let name = format!("_qs_{}_{}", self.str_lit_scope, self.str_lit_order.len());
        self.str_lits.insert(s.to_string(), name.clone());
        self.str_lit_order.push((name.clone(), s.to_string()));
        name
    }

    fn value_ptr(&mut self, ty: TyId, code: &str) -> String {
        let p = self.fresh("vp");
        self.line(&format!("{} {} = {};", self.ctype(ty), p, code));
        format!("&{}", p)
    }

    /* ---------- Top-level emission ---------- */

    fn emit_program(&mut self) {
        let mut header = String::new();
        header.push_str("#include \"quill_rt.h\"\n");
        header.push_str(PROLOGUE);
        header.push_str(
            r#"
static uint64_t q_hash_elem_i64(const void *p) { return q_hash_i64(*(const int64_t *)p); }
static bool q_eq_elem_i64(const void *a, const void *b) { return q_eq_i64(*(const int64_t *)a, *(const int64_t *)b); }
static uint64_t q_hash_elem_f64(const void *p) { return q_hash_f64(*(const double *)p); }
static bool q_eq_elem_f64(const void *a, const void *b) { return q_eq_f64(*(const double *)a, *(const double *)b); }
static uint64_t q_hash_elem_bool(const void *p) { return q_hash_bool(*(const bool *)p); }
static bool q_eq_elem_bool(const void *a, const void *b) { return q_eq_bool(*(const bool *)a, *(const bool *)b); }
static uint64_t q_hash_elem_unit(const void *p) { (void)p; return (uint64_t)0x9e3779b97f4a7c15ULL; }
static bool q_eq_elem_unit(const void *a, const void *b) { (void)a; (void)b; return true; }
static uint64_t q_hash_elem_str(const void *p) { return q_hash_str(*(const QStr *)p); }
static bool q_eq_elem_str(const void *a, const void *b) { return q_eq_str(*(const QStr *)a, *(const QStr *)b); }
static uint64_t q_hash_elem_unhashable(const void *p) { (void)p; return q_hash_unhashable(); }
static bool q_eq_elem_false(const void *a, const void *b) { (void)a; (void)b; return false; }
"#,
        );
        self.out.push_str(&header);
        self.out.push('\n');

        // 1. Struct / MonoAdt typedefs in strict topological by-value order.
        for &et in &self.prog.type_emit_order {
            match et {
                EmitType::Struct(sid) => self.emit_struct_typedef(sid),
                EmitType::MonoAdt(mid) => self.emit_mono_adt_typedef(mid),
            }
        }
        self.out.push('\n');

        // 2. Forward declarations for retain/drop/eq/hash helpers.
        for &et in &self.prog.type_emit_order {
            let cname = match et {
                EmitType::Struct(sid) => self.prog.structs[sid].c_name.clone(),
                EmitType::MonoAdt(mid) => self.prog.mono_adts[mid].c_name.clone(),
            };
            self.line(&format!("static {0} q_ret_{0}({0} v);", cname));
            self.line(&format!("static void q_drop_{0}({0} *v);", cname));
            self.line(&format!("static void *q_ret_box_{0}(void *p);", cname));
            self.line(&format!("static void q_drop_box_{0}(void *p);", cname));
            self.line(&format!("static uint64_t q_hash_{0}({0} v);", cname));
            self.line(&format!("static bool q_eq_{0}({0} a, {0} b);", cname));
            self.line(&format!("static uint64_t q_hash_box_{0}(const void *p);", cname));
            self.line(&format!("static bool q_eq_box_{0}(const void *a, const void *b);", cname));
        }
        self.out.push('\n');

        // 3. Function prototypes.
        // Body-less `extern fn` declarations must still get an `extern`
        // prototype so generated calls have the right ABI without requiring
        // the user to include a C header; `--link` supplies the definition.
        for (_, hf) in self.prog.fns.iter() {
            let sig = self.fn_c_signature(hf.id);
            if hf.export && !hf.has_body {
                self.line(&format!("extern {};", sig));
                continue;
            }
            self.line(&format!("{};", sig));
        }
        self.out.push('\n');

        // 4. Definitions of retain/drop/eq/hash helpers.
        for &et in &self.prog.type_emit_order {
            match et {
                EmitType::Struct(sid) => self.emit_struct_helpers(sid),
                EmitType::MonoAdt(mid) => self.emit_mono_adt_helpers(mid),
            }
        }
        self.out.push('\n');
        self.generated_types = true;

        // 5. Function bodies, grouped by module so unchanged modules can be
        // cached as separate objects. String literals are namespaced per module
        // and emitted before that module's functions, keeping the shared header
        // free of whole-program literal changes.
        let header = std::mem::take(&mut self.out);
        let mut module_order: Vec<u32> = Vec::new();
        let mut grouped: HashMap<u32, Vec<FnId>> = HashMap::new();
        for (fid, hf) in self.prog.fns.iter() {
            if hf.body.is_some() {
                let mid = hf.module.0;
                if !grouped.contains_key(&mid) {
                    module_order.push(mid);
                }
                grouped.entry(mid).or_default().push(fid);
            }
        }
        let mut combined = header.clone();
        let mut modules = Vec::new();
        for mid in module_order {
            self.str_lit_scope = mid;
            self.str_lits.clear();
            self.str_lit_order.clear();
            let mut body = String::new();
            for fid in &grouped[&mid] {
                let before = self.out.len();
                self.emit_fn(*fid);
                if self.debug {
                    // Do not let generated glue inherit the last .quill line.
                    self.out.push_str("#line 1 \"quill_generated.c\"\n");
                }
                body.push_str(&self.out[before..]);
                self.out.truncate(before);
            }
            let lits = self.str_lits_code();
            let code = format!("{}{}", lits, body);
            combined.push_str(&code);
            modules.push((mid, code));
        }
        self.str_lit_scope = 0;
        self.str_lits.clear();
        self.str_lit_order.clear();

        // 6. C entry point wrapper.
        let entry_start = self.out.len();
        self.emit_c_main();
        let entry_body = self.out[entry_start..].to_string();
        self.out.truncate(entry_start);
        let entry = format!("{}{}", self.str_lits_code(), entry_body);
        combined.push_str(&entry);
        self.out = combined;
        self.split = Some(CSplit { shared: header, modules, entry, combined: String::new() });
    }

    fn str_lits_code(&self) -> String {
        let mut code = String::new();
        for (name, s) in &self.str_lit_order {
            let _ = writeln!(
                code,
                "static struct {{ int64_t rc, len, cap; char data[{}]; }} {}_buf = {{ Q_RC_IMMORTAL, {}, {}, \"{}\" }};",
                s.len() + 1,
                name,
                s.len(),
                s.len(),
                c_escape(s.as_bytes())
            );
            let _ = writeln!(code, "static QStr {} = (QStr)&{}_buf;", name, name);
        }
        if !code.is_empty() {
            code.push('\n');
        }
        code
    }

    fn emit_struct_typedef(&mut self, sid: StructId) {
        let s = &self.prog.structs[sid];
        self.line(&format!("typedef struct {} {{", s.c_name));
        self.indent += 1;
        if s.fields.is_empty() {
            self.line("uint8_t _empty;");
        } else {
            for f in &s.fields {
                self.line(&format!("{} f_{};", self.ctype(f.ty), f.name));
            }
        }
        self.indent -= 1;
        self.line(&format!("}} {};", s.c_name));
    }

    fn emit_mono_adt_typedef(&mut self, mid: MonoAdtId) {
        let m = &self.prog.mono_adts[mid];
        self.line(&format!("typedef struct {} {{", m.c_name));
        self.indent += 1;
        self.line("int64_t tag;");
        let has_payload = m.variants.iter().any(|v| !matches!(v.fields, HirVariantFields::Unit));
        if has_payload {
            self.line("union {");
            self.indent += 1;
            for v in &m.variants {
                match &v.fields {
                    HirVariantFields::Unit => {}
                    HirVariantFields::Tuple(ts) => {
                        self.line("struct {");
                        self.indent += 1;
                        for (i, &t) in ts.iter().enumerate() {
                            self.line(&format!("{} _{};", self.ctype(t), i));
                        }
                        self.indent -= 1;
                        self.line(&format!("}} v{};", v.tag));
                    }
                    HirVariantFields::Named(fs) => {
                        self.line("struct {");
                        self.indent += 1;
                        for f in fs {
                            self.line(&format!("{} f_{};", self.ctype(f.ty), f.name));
                        }
                        self.indent -= 1;
                        self.line(&format!("}} v{};", v.tag));
                    }
                }
            }
            self.indent -= 1;
            self.line("} data;");
        }
        self.indent -= 1;
        self.line(&format!("}} {};", m.c_name));
    }

    fn emit_struct_helpers(&mut self, sid: StructId) {
        let s = &self.prog.structs[sid];
        let cn = s.c_name.clone();
        // retain
        self.line(&format!("static {0} q_ret_{0}({0} v) {{", cn));
        self.indent += 1;
        for f in &s.fields {
            let acc = format!("v.f_{}", f.name);
            if let Some(rc) = self.retain_call(f.ty, &acc) {
                self.line(&format!("{} = {};", acc, rc));
            }
        }
        self.line("return v;");
        self.indent -= 1;
        self.line("}");
        // drop
        self.line(&format!("static void q_drop_{0}({0} *v) {{", cn));
        self.indent += 1;
        if s.fields.is_empty() {
            self.line("(void)v;");
        }
        for f in &s.fields {
            let acc = format!("v->f_{}", f.name);
            if let Some(dc) = self.release_call(f.ty, &acc) {
                self.line(&dc);
            }
        }
        self.indent -= 1;
        self.line("}");
        // boxed
        self.line(&format!("static void *q_ret_box_{0}(void *p) {{ *({0} *)p = q_ret_{0}(*({0} *)p); return p; }}", cn));
        self.line(&format!("static void q_drop_box_{0}(void *p) {{ q_drop_{0}(({0} *)p); }}", cn));
        // hash
        self.line(&format!("static uint64_t q_hash_{0}({0} v) {{", cn));
        self.indent += 1;
        self.line("uint64_t h = (uint64_t)0x9e3779b97f4a7c15ULL;");
        if s.fields.is_empty() {
            self.line("(void)v;");
        }
        for f in &s.fields {
            let he = self.emit_hash_expr(f.ty, &format!("v.f_{}", f.name));
            self.line(&format!("h = q_hash_mix(h, {});", he));
        }
        self.line("return h;");
        self.indent -= 1;
        self.line("}");
        // eq
        self.line(&format!("static bool q_eq_{0}({0} a, {0} b) {{", cn));
        self.indent += 1;
        if s.fields.is_empty() {
            self.line("(void)a; (void)b;");
            self.line("return true;");
        } else {
            let mut conds = Vec::new();
            for f in &s.fields {
                conds.push(self.emit_eq_expr(f.ty, &format!("a.f_{}", f.name), &format!("b.f_{}", f.name)));
            }
            self.line(&format!("return {};", conds.join(" && ")));
        }
        self.indent -= 1;
        self.line("}");
        self.line(&format!("static uint64_t q_hash_box_{0}(const void *p) {{ return q_hash_{0}(*(const {0} *)p); }}", cn));
        self.line(&format!("static bool q_eq_box_{0}(const void *a, const void *b) {{ return q_eq_{0}(*(const {0} *)a, *(const {0} *)b); }}", cn));
    }

    fn emit_mono_adt_helpers(&mut self, mid: MonoAdtId) {
        let m = &self.prog.mono_adts[mid];
        let cn = m.c_name.clone();
        // retain
        self.line(&format!("static {0} q_ret_{0}({0} v) {{", cn));
        self.indent += 1;
        self.line("switch (v.tag) {");
        self.indent += 1;
        for v in &m.variants {
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    self.line(&format!("case {}:", v.tag));
                    self.indent += 1;
                    for (i, &t) in ts.iter().enumerate() {
                        let acc = format!("v.data.v{}._{}", v.tag, i);
                        if let Some(rc) = self.retain_call(t, &acc) {
                            self.line(&format!("{} = {};", acc, rc));
                        }
                    }
                    self.line("break;");
                    self.indent -= 1;
                }
                HirVariantFields::Named(fs) => {
                    self.line(&format!("case {}:", v.tag));
                    self.indent += 1;
                    for f in fs {
                        let acc = format!("v.data.v{}.f_{}", v.tag, f.name);
                        if let Some(rc) = self.retain_call(f.ty, &acc) {
                            self.line(&format!("{} = {};", acc, rc));
                        }
                    }
                    self.line("break;");
                    self.indent -= 1;
                }
            }
        }
        self.line("default: break;");
        self.indent -= 1;
        self.line("}");
        self.line("return v;");
        self.indent -= 1;
        self.line("}");
        // drop
        self.line(&format!("static void q_drop_{0}({0} *v) {{", cn));
        self.indent += 1;
        self.line("switch (v->tag) {");
        self.indent += 1;
        for v in &m.variants {
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    self.line(&format!("case {}:", v.tag));
                    self.indent += 1;
                    for (i, &t) in ts.iter().enumerate() {
                        let acc = format!("v->data.v{}._{}", v.tag, i);
                        if let Some(dc) = self.release_call(t, &acc) {
                            self.line(&dc);
                        }
                    }
                    self.line("break;");
                    self.indent -= 1;
                }
                HirVariantFields::Named(fs) => {
                    self.line(&format!("case {}:", v.tag));
                    self.indent += 1;
                    for f in fs {
                        let acc = format!("v->data.v{}.f_{}", v.tag, f.name);
                        if let Some(dc) = self.release_call(f.ty, &acc) {
                            self.line(&dc);
                        }
                    }
                    self.line("break;");
                    self.indent -= 1;
                }
            }
        }
        self.line("default: break;");
        self.indent -= 1;
        self.line("}");
        self.indent -= 1;
        self.line("}");
        // boxed
        self.line(&format!("static void *q_ret_box_{0}(void *p) {{ *({0} *)p = q_ret_{0}(*({0} *)p); return p; }}", cn));
        self.line(&format!("static void q_drop_box_{0}(void *p) {{ q_drop_{0}(({0} *)p); }}", cn));
        // hash
        self.line(&format!("static uint64_t q_hash_{0}({0} v) {{", cn));
        self.indent += 1;
        self.line("uint64_t h = q_hash_i64(v.tag);");
        self.line("switch (v.tag) {");
        self.indent += 1;
        for v in &m.variants {
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    self.line(&format!("case {}:", v.tag));
                    self.indent += 1;
                    for (i, &t) in ts.iter().enumerate() {
                        let he = self.emit_hash_expr(t, &format!("v.data.v{}._{}", v.tag, i));
                        self.line(&format!("h = q_hash_mix(h, {});", he));
                    }
                    self.line("break;");
                    self.indent -= 1;
                }
                HirVariantFields::Named(fs) => {
                    self.line(&format!("case {}:", v.tag));
                    self.indent += 1;
                    for f in fs {
                        let he = self.emit_hash_expr(f.ty, &format!("v.data.v{}.f_{}", v.tag, f.name));
                        self.line(&format!("h = q_hash_mix(h, {});", he));
                    }
                    self.line("break;");
                    self.indent -= 1;
                }
            }
        }
        self.line("default: break;");
        self.indent -= 1;
        self.line("}");
        self.line("return h;");
        self.indent -= 1;
        self.line("}");
        // eq
        self.line(&format!("static bool q_eq_{0}({0} a, {0} b) {{", cn));
        self.indent += 1;
        self.line("if (a.tag != b.tag) return false;");
        self.line("switch (a.tag) {");
        self.indent += 1;
        for v in &m.variants {
            match &v.fields {
                HirVariantFields::Unit => {
                    self.line(&format!("case {}: return true;", v.tag));
                }
                HirVariantFields::Tuple(ts) => {
                    let conds: Vec<String> = ts
                        .iter()
                        .enumerate()
                        .map(|(i, &t)| {
                            self.emit_eq_expr(
                                t,
                                &format!("a.data.v{}._{}", v.tag, i),
                                &format!("b.data.v{}._{}", v.tag, i),
                            )
                        })
                        .collect();
                    self.line(&format!("case {}: return {};", v.tag, conds.join(" && ")));
                }
                HirVariantFields::Named(fs) => {
                    let conds: Vec<String> = fs
                        .iter()
                        .map(|f| {
                            self.emit_eq_expr(
                                f.ty,
                                &format!("a.data.v{}.f_{}", v.tag, f.name),
                                &format!("b.data.v{}.f_{}", v.tag, f.name),
                            )
                        })
                        .collect();
                    let body = if conds.is_empty() { "true".to_string() } else { conds.join(" && ") };
                    self.line(&format!("case {}: return {};", v.tag, body));
                }
            }
        }
        self.line("default: return false;");
        self.indent -= 1;
        self.line("}");
        self.indent -= 1;
        self.line("}");
        self.line(&format!("static uint64_t q_hash_box_{0}(const void *p) {{ return q_hash_{0}(*(const {0} *)p); }}", cn));
        self.line(&format!("static bool q_eq_box_{0}(const void *a, const void *b) {{ return q_eq_{0}(*(const {0} *)a, *(const {0} *)b); }}", cn));
    }

    fn fn_c_signature(&self, fid: FnId) -> String {
        let hf = &self.prog.fns[fid];
        let ret_cty = if hf.export && hf.ret == self.prog.types.unit {
            "void".to_string()
        } else {
            self.ctype(hf.ret)
        };
        let params: Vec<String> = if hf.param_sigs.is_empty() {
            vec!["void".to_string()]
        } else {
            hf.param_sigs
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    if let Some(body) = &hf.body {
                        if let Some(&lid) = hf.params.get(i) {
                            let san: String = body.locals[lid]
                                .name
                                .chars()
                                .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
                                .collect();
                            return format!("{} v_{}_{}", self.ctype(p.ty), san, lid.0);
                        }
                    }
                    format!("{} p_{}", self.ctype(p.ty), i)
                })
                .collect()
        };
        // Split builds compile each module as its own TU and link them
        // together, so even internal functions need external linkage. Names
        // are globally unique (`qf_<module>_<name>`).
        let qual = "";
        format!("{}{} {}({})", qual, ret_cty, hf.c_name, params.join(", "))
    }

    fn emit_fn(&mut self, fid: FnId) {
        let hf = &self.prog.fns[fid];
        let body = hf.body.as_ref().unwrap();
        // Fresh temp/label names are function-local; resetting keeps each
        // function's C output independent of earlier functions and modules.
        self.tmp_counter = 0;
        self.cur_fn = Some(fid);
        self.cur_body = Some(body);
        self.cur_file = self.prog.modules.get(hf.module).map(|m| m.file.clone()).unwrap_or_default();
        self.dbg_line = 0;
        let fn_span = hf.span;
        self.emit_debug_line(fn_span);
        self.cur_ret = hf.ret;
        self.cur_is_extern = hf.export;
        self.cur_strategy = hf.ensures_strategy;
        self.scopes.clear();
        self.hoisted_locals.clear();
        self.moved_locals.clear();
        self.temps.clear();
        self.loops.clear();
        self.for_iter_arrs.clear();
        self.active_fusions.clear();
        self.ret_var = None;
        self.epilogue_label = None;
        self.in_epilogue_fn = false;

        let sig = self.fn_c_signature(fid);
        self.line(&format!("{} {{", sig));
        self.indent += 1;

        self.push_scope();
        for &lp in &hf.params {
            self.register_local(lp);
        }

        // Preconditions (`requires`).
        for &req in &hf.requires {
            let mark = self.temps.len();
            let v = self.gen_expr(req);
            let line = body.exprs[req].span.line;
            if v.ty != self.prog.types.never {
                self.line(&format!(
                    "if (QUILL_UNLIKELY(!({}))) q_panic_c(\"precondition failed\", {});",
                    v.code, line
                ));
            }
            self.flush_temps_since(mark);
        }

        // Hoist and zero-initialize root-scope locals so an early `?` return
        // (or explicit return) can never release an uninitialized root local,
        // and inline/epilogue `ensures` always see a declared variable.
        let ensures_locals = crate::hir::analysis::collect_expr_locals(body, &hf.ensures);
        let hoisted: Vec<LocalId> = body
            .root_stmts
            .iter()
            .filter_map(|&sid| match &body.stmts[sid].kind {
                HirStmtKind::Let { local, .. } => Some(*local),
                _ => None,
            })
            .collect();
        for lid in hoisted {
            let lty = body.locals[lid].ty;
            let cname = self.local_cname(lid);
            if ensures_locals.contains(&lid) {
                // Contract-visible locals are observed by `ensures` (and may
                // be released) even when an early exit skips their `let`, so
                // initialize them to the canonical valid zero for their type.
                let z = self.valid_zero_expr(lty);
                self.line(&format!("{} {} = {};", self.ctype(lty), cname, z));
            } else {
                // Not visible to `ensures`; never observed before its `let`
                // overwrites it, so the inert storage zero is safe.
                self.line(&format!("{} {} = {};", self.ctype(lty), cname, self.zero_expr(lty)));
            }
            self.register_local(lid);
            self.hoisted_locals.insert(lid);
        }

        // Postcondition epilogue setup.
        if self.cur_strategy == EnsuresStrategy::SingleEpilogue {
            let rv = self.fresh("ret");
            let ep = self.fresh("ep");
            self.line(&format!("{} {} = {};", self.ctype(hf.ret), rv, self.zero_expr(hf.ret)));
            self.ret_var = Some(rv);
            self.epilogue_label = Some(ep);
            self.in_epilogue_fn = true;
        }

        let mut terminated = false;
        for &sid in &body.root_stmts {
            if self.gen_stmt(sid) {
                terminated = true;
                break;
            }
        }

        if !terminated {
            if let Some(tail) = body.tail {
                let tail_move = body.tail_move_plan.clone();
                let mark = self.temps.len();
                let v = self.gen_expr(tail);
                if v.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                } else {
                    let owned = self.take_owned_or_move(v, &tail_move);
                    if self.cur_strategy == EnsuresStrategy::SingleEpilogue {
                        let rv = self.ret_var.clone().unwrap();
                        self.line(&format!("{} = {};", rv, owned));
                        self.flush_temps_since(mark);
                    } else if self.cur_strategy == EnsuresStrategy::Inline {
                        let rv = self.fresh("ret");
                        self.line(&format!("{} {} = {};", self.ctype(hf.ret), rv, owned));
                        self.flush_temps_since(mark);
                        self.emit_inline_ensures(&rv);
                        self.emit_release_scopes_from(0);
                        if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                            self.line("return;");
                        } else {
                            self.line(&format!("return {};", rv));
                        }
                    } else {
                        let rv = self.fresh("ret");
                        let cty = self.ctype(hf.ret);
                        self.line(&format!("{} {} = {};", cty, rv, owned));
                        self.flush_temps_since(mark);
                        self.emit_release_scopes_from(0);
                        if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                            self.line("return;");
                        } else {
                            self.line(&format!("return {};", rv));
                        }
                    }
                }
            } else if self.cur_strategy == EnsuresStrategy::SingleEpilogue {
                // No-tail fallthrough: `ensures` observes `rv`, so replace
                // the inert entry zero with the canonical valid zero.
                let rv = self.ret_var.clone().unwrap();
                let z = self.valid_zero_expr(hf.ret);
                self.line(&format!("{} = {};", rv, z));
            } else if self.cur_strategy == EnsuresStrategy::Inline {
                let rv = self.fresh("ret");
                let z = self.valid_zero_expr(hf.ret);
                self.line(&format!("{} {} = {};", self.ctype(hf.ret), rv, z));
                self.emit_inline_ensures(&rv);
                self.emit_release_scopes_from(0);
                if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                    self.line("return;");
                } else {
                    self.line(&format!("return {};", rv));
                }
            } else {
                self.emit_release_scopes_from(0);
                if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                    self.line("return;");
                } else {
                    let z = self.valid_zero_expr(hf.ret);
                    self.line(&format!("return {};", z));
                }
            }
        }

        if self.cur_strategy == EnsuresStrategy::SingleEpilogue {
            let rv = self.ret_var.clone().unwrap();
            let ep = self.epilogue_label.clone().unwrap();
            self.line(&format!("{}: ;", ep));
            if let Some(rlid) = body.ensures_result {
                let rc = self.local_cname(rlid);
                self.line(&format!("{} {} = {};", self.ctype(hf.ret), rc, rv));
            }
            for &ens in &hf.ensures {
                let mark = self.temps.len();
                let v = self.gen_expr(ens);
                let line = body.exprs[ens].span.line;
                if v.ty != self.prog.types.never {
                    self.line(&format!(
                        "if (QUILL_UNLIKELY(!({}))) q_panic_c(\"postcondition failed\", {});",
                        v.code, line
                    ));
                }
                self.flush_temps_since(mark);
            }
            self.emit_release_scopes_from(0);
            if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                self.line("return;");
            } else {
                self.line(&format!("return {};", rv));
            }
        }

        self.scopes.clear();
        self.indent -= 1;
        self.line("}");
        self.out.push('\n');
    }

    fn emit_inline_ensures(&mut self, ret_cname: &str) {
        let hf = &self.prog.fns[self.cur_fn.unwrap()];
        let body = self.body();
        if hf.ensures.is_empty() {
            return;
        }
        self.line("{");
        self.indent += 1;
        if let Some(rlid) = body.ensures_result {
            let rc = self.local_cname(rlid);
            self.line(&format!("{} {} = {};", self.ctype(hf.ret), rc, ret_cname));
        }
        for &ens in &hf.ensures {
            let mark = self.temps.len();
            let v = self.gen_expr(ens);
            let line = body.exprs[ens].span.line;
            if v.ty != self.prog.types.never {
                self.line(&format!(
                    "if (QUILL_UNLIKELY(!({}))) q_panic_c(\"postcondition failed\", {});",
                    v.code, line
                ));
            }
            self.flush_temps_since(mark);
        }
        self.indent -= 1;
        self.line("}");
    }

    fn emit_for_iter_releases(&mut self) {
        let iter_arrs = self.for_iter_arrs.clone();
        for a in iter_arrs.iter().rev() {
            self.line(&format!("q_arr_release({});", a));
        }
    }

    /// Emit the cleanup and exit for a `?` failure branch. `tf` is an
    /// unregistered C local that owns the retained propagated `Err`/`None`.
    fn emit_try_failure_exit(&mut self, tf: &str) {
        self.emit_temp_releases_since(0); // @m6-try-temp-release
        match self.cur_strategy {
            EnsuresStrategy::Inline => {
                self.emit_inline_ensures(tf);
                self.emit_for_iter_releases();
                self.emit_release_scopes_from(0);
                self.line(&format!("return {};", tf));
            }
            EnsuresStrategy::SingleEpilogue => {
                let rv = self.ret_var.clone().expect("SingleEpilogue ret_var");
                let ep = self.epilogue_label.clone().expect("SingleEpilogue label");
                self.line(&format!("{} = {};", rv, tf));
                self.emit_for_iter_releases();
                self.emit_release_scopes_from(1);
                self.line(&format!("goto {};", ep));
            }
            EnsuresStrategy::None => {
                self.emit_for_iter_releases();
                self.emit_release_scopes_from(0);
                self.line(&format!("return {};", tf));
            }
        }
    }

    fn gen_try(&mut self, inner: ExprId, kind: TryKind, ty: TyId) -> ExprVal {
        let v = self.gen_expr(inner);
        if v.ty == self.prog.types.never {
            return v;
        }
        let operand_ty = v.ty;
        let success_tag = match kind {
            TryKind::Option => 1i64,
            TryKind::Result => 0i64,
        };
        let rc = v.code.clone();
        let ret_cty = self.ctype(self.cur_ret);
        let tf = self.fresh("tryret");
        self.line(&format!(
            "if (QUILL_UNLIKELY(({}).tag != {}LL)) {{",
            rc, success_tag
        ));
        self.indent += 1;
        self.line(&format!("{} {} = {};", ret_cty, tf, self.zero_expr(self.cur_ret)));
        if kind == TryKind::Result {
            self.line(&format!("{}.tag = 1LL;", tf));
            let err_ty = match self.prog.types.get(operand_ty).clone() {
                TyKind::Result(_, e) => e,
                _ => self.prog.types.unit,
            };
            let acc = format!("({}).data.v1._0", rc);
            let val = self.retain_expr(err_ty, &acc);
            self.line(&format!("{}.data.v1._0 = {};", tf, val));
        }
        self.emit_try_failure_exit(&tf);
        self.indent -= 1;
        self.line("}");
        let payload_code = match kind {
            TryKind::Option => format!("({}).data.v1._0", rc),
            TryKind::Result => format!("({}).data.v0._0", rc),
        };
        if self.is_owned(ty) {
            let val = self.retain_expr(ty, &payload_code);
            let tidx = self.new_temp(ty, &val);
            ExprVal {
                code: self.temps[tidx].cname.clone(),
                ty,
                temp: Some(tidx),
                is_local: None,
            }
        } else {
            let out = self.fresh("tryv");
            self.line(&format!("{} {} = {};", self.ctype(ty), out, payload_code));
            ExprVal { code: out, ty, temp: None, is_local: None }
        }
    }

    fn emit_c_main(&mut self) {
        let Some(mfid) = self.prog.main_fn else {
            return;
        };
        self.tmp_counter = 0;
        let mcname = self.prog.fns[mfid].c_name.clone();
        self.line("int main(int argc, char **argv) {");
        self.indent += 1;
        self.line("q_args_init(argc, argv);");
        match self.prog.main_kind {
            MainKind::Unit => {
                self.line(&format!("(void){}();", mcname));
                self.line("return 0;");
            }
            MainKind::Int => {
                self.line(&format!("return (int){}();", mcname));
            }
            MainKind::ResultUnitStr | MainKind::ResultIntStr => {
                let ret_ty = self.prog.fns[mfid].ret;
                let cn = self.ctype(ret_ty);
                let r = self.fresh("mainret");
                self.line(&format!("{} {} = {}();", cn, r, mcname));
                self.line(&format!("if ({}.tag == 1LL) {{", r));
                self.indent += 1;
                let m = self.fresh("mainerr");
                self.line(&format!("QStr {} = {}.data.v1._0;", m, r));
                self.line("fputs(\"error: \", stderr);");
                self.line(&format!("fwrite({}->data, 1, (size_t){}->len, stderr);", m, m));
                self.line("fputc('\\n', stderr);");
                if let Some(rel) = self.release_call(ret_ty, &r) {
                    self.line(&rel);
                }
                self.line("return 1;");
                self.indent -= 1;
                self.line("}");
                if self.prog.main_kind == MainKind::ResultIntStr {
                    let code = self.fresh("mainok");
                    self.line(&format!("int64_t {} = {}.data.v0._0;", code, r));
                    if let Some(rel) = self.release_call(ret_ty, &r) {
                        self.line(&rel);
                    }
                    self.line(&format!("return (int){};", code));
                } else {
                    if let Some(rel) = self.release_call(ret_ty, &r) {
                        self.line(&rel);
                    }
                    self.line("return 0;");
                }
            }
            _ => {
                self.line(&format!("(void){}();", mcname));
                self.line("return 0;");
            }
        }
        self.indent -= 1;
        self.line("}");
    }

    /* ---------- Statements ---------- */

    /// Emit a statement. Returns `true` if control unconditionally exits the current block.
    fn gen_stmt(&mut self, sid: StmtId) -> bool {
        let body = self.body();
        let stmt = &body.stmts[sid];
        let stmt_span = stmt.span;
        self.emit_debug_line(stmt_span);
        let move_list = body.move_plan.get(&sid).cloned().unwrap_or_default();
        let fusion = body.fusion_plan.get(&sid).cloned();

        match &stmt.kind {
            HirStmtKind::Let { local, init } => {
                let linfo = &body.locals[*local];
                let lty = linfo.ty;
                let cname = self.local_cname(*local);
                let mark = self.temps.len();
                let v = self.gen_expr(*init);
                if v.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                let val_code = self.coerce_owned(v, lty, &move_list);
                if self.hoisted_locals.contains(local) {
                    // Release the hoisted entry zero (inert or valid) before
                    // overwriting it so owned slots never leak their zero.
                    if let Some(rel) = self.release_call(lty, &cname) {
                        self.line(&rel);
                    }
                    self.line(&format!("{} = {};", cname, val_code));
                } else {
                    self.line(&format!("{} {} = {};", self.ctype(lty), cname, val_code));
                    self.register_local(*local);
                }
                self.flush_temps_since(mark);
                false
            }
            HirStmtKind::Assign { target, op, value, op_span } => {
                self.gen_assign(*target, *op, *value, *op_span)
            }
            HirStmtKind::Expr(e) => {
                let mark = self.temps.len();
                let v = self.gen_expr(*e);
                let div = v.ty == self.prog.types.never;
                if !div && v.temp.is_none() && v.is_local.is_none() && v.code != "Q_UNIT" {
                    self.line(&format!("(void)({});", v.code));
                }
                self.flush_temps_since(mark);
                div
            }
            HirStmtKind::Return(opt_e) => {
                let mark = self.temps.len();
                if let Some(e) = opt_e {
                    let v = self.gen_expr(*e);
                    if v.ty == self.prog.types.never {
                        self.flush_temps_since(mark);
                        return true;
                    }
                    let owned = self.take_owned_or_move(v, &move_list);
                    let rv = self.fresh("ret");
                    self.line(&format!("{} {} = {};", self.ctype(self.cur_ret), rv, owned));
                    self.emit_temp_releases_since(0);
                    if self.cur_strategy == EnsuresStrategy::Inline {
                        self.emit_inline_ensures(&rv);
                    }
                    let iter_arrs = self.for_iter_arrs.clone();
                    for a in iter_arrs.iter().rev() {
                        self.line(&format!("q_arr_release({});", a));
                    }
                    self.emit_release_scopes_from(0);
                    if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                        self.line("return;");
                    } else {
                        self.line(&format!("return {};", rv));
                    }
                } else {
                    if self.cur_strategy == EnsuresStrategy::Inline {
                        let rv = self.fresh("ret");
                        self.line(&format!("QUnit {} = Q_UNIT;", rv));
                        self.emit_inline_ensures(&rv);
                    }
                    self.emit_temp_releases_since(0);
                    let iter_arrs = self.for_iter_arrs.clone();
                    for a in iter_arrs.iter().rev() {
                        self.line(&format!("q_arr_release({});", a));
                    }
                    self.emit_release_scopes_from(0);
                    if self.cur_is_extern && self.cur_ret == self.prog.types.unit {
                        self.line("return;");
                    } else {
                        self.line("return Q_UNIT;");
                    }
                }
                self.temps.truncate(mark);
                true
            }
            HirStmtKind::Break => {
                let lf = self.loops.last().cloned().expect("break outside loop");
                self.emit_temp_releases_since(lf.temp_mark);
                self.emit_release_scopes_from(lf.scope_depth);
                self.line(&format!("goto {};", lf.break_label));
                true
            }
            HirStmtKind::Continue => {
                let lf = self.loops.last().cloned().expect("continue outside loop");
                self.emit_temp_releases_since(lf.temp_mark);
                self.emit_release_scopes_from(lf.scope_depth);
                self.line(&format!("goto {};", lf.continue_label));
                true
            }
            HirStmtKind::Block(stmts) => {
                self.push_scope();
                let mut div = false;
                for &s in stmts {
                    if self.gen_stmt(s) {
                        div = true;
                        break;
                    }
                }
                if !div {
                    self.pop_scope();
                } else {
                    self.scopes.pop();
                }
                div
            }
            HirStmtKind::If { cond, then_body, else_body } => {
                if let Some(fi) = fusion {
                    if crate::hir::analysis::is_pure_key_expr(self.body(), fi.key_expr) {
                        return self.gen_fused_if_stmt(&fi, then_body, else_body.as_deref());
                    }
                    self.push_err("unsupported fusion key expression", stmt.span);
                }
                let mark = self.temps.len();
                let cv = self.gen_expr(*cond);
                if cv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                let cond_c = self.fresh("cond");
                self.line(&format!("bool {} = {};", cond_c, cv.code));
                self.flush_temps_since(mark);
                self.line(&format!("if ({}) {{", cond_c));
                self.indent += 1;
                self.push_scope();
                let mut then_div = false;
                for &s in then_body {
                    if self.gen_stmt(s) {
                        then_div = true;
                        break;
                    }
                }
                if !then_div {
                    self.pop_scope();
                } else {
                    self.scopes.pop();
                }
                self.indent -= 1;
                let mut else_div = false;
                if let Some(eb) = else_body {
                    self.line("} else {");
                    self.indent += 1;
                    self.push_scope();
                    for &s in eb {
                        if self.gen_stmt(s) {
                            else_div = true;
                            break;
                        }
                    }
                    if !else_div {
                        self.pop_scope();
                    } else {
                        self.scopes.pop();
                    }
                    self.indent -= 1;
                }
                self.line("}");
                else_body.is_some() && then_div && else_div
            }
            HirStmtKind::While { cond, body: wbody } => {
                let bl = self.fresh("brk");
                let cl = self.fresh("cnt");
                self.line(&format!("while (1) {{"));
                self.indent += 1;
                let mark = self.temps.len();
                let cv = self.gen_expr(*cond);
                if cv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    self.indent -= 1;
                    self.line("}");
                    return true;
                }
                self.line(&format!("if (!({})) {{", cv.code));
                self.indent += 1;
                self.emit_temp_releases_since(mark);
                self.line("break;");
                self.indent -= 1;
                self.line("}");
                self.flush_temps_since(mark);
                let lf = LoopFrame {
                    scope_depth: self.scopes.len(),
                    temp_mark: self.temps.len(),
                    break_label: bl.clone(),
                    continue_label: cl.clone(),
                };
                self.loops.push(lf);
                self.push_scope();
                let mut div = false;
                for &s in wbody {
                    if self.gen_stmt(s) {
                        div = true;
                        break;
                    }
                }
                if !div {
                    self.pop_scope();
                } else {
                    self.scopes.pop();
                }
                self.loops.pop();
                self.line(&format!("{}: ;", cl));
                self.indent -= 1;
                self.line("}");
                self.line(&format!("{}: ;", bl));
                false
            }
            HirStmtKind::Loop { body: lbody } => {
                let bl = self.fresh("brk");
                let cl = self.fresh("cnt");
                self.line("while (1) {");
                self.indent += 1;
                let lf = LoopFrame {
                    scope_depth: self.scopes.len(),
                    temp_mark: self.temps.len(),
                    break_label: bl.clone(),
                    continue_label: cl.clone(),
                };
                self.loops.push(lf);
                self.push_scope();
                let mut div = false;
                for &s in lbody {
                    if self.gen_stmt(s) {
                        div = true;
                        break;
                    }
                }
                if !div {
                    self.pop_scope();
                } else {
                    self.scopes.pop();
                }
                self.loops.pop();
                self.line(&format!("{}: ;", cl));
                self.indent -= 1;
                self.line("}");
                self.line(&format!("{}: ;", bl));
                false
            }
            HirStmtKind::ForRange { local, from, to, inclusive, body: fbody } => {
                if let Some(p) = prove_unchecked_reduction(
                    body,
                    self.prog.types.int,
                    *local,
                    *from,
                    *to,
                    *inclusive,
                    fbody,
                ) {
                    let i_var = self.local_cname(*local);
                    let s_var = self.local_cname(p.target);
                    self.line(&format!("int64_t {} = {};", i_var, c_i64_lit(p.from)));
                    self.line(&format!(
                        "if ({} >= {} && {} <= {}) {{",
                        s_var,
                        c_i64_lit(p.guard_lo),
                        s_var,
                        c_i64_lit(p.guard_hi)
                    ));
                    self.indent += 1;
                    if let Some((nlo, nhi)) = p.u32_guard {
                        let qi = self.fresh("qi");
                        let qs = self.fresh("qs");
                        self.line(&format!(
                            "if ({} >= {} && {} <= {}) {{",
                            s_var,
                            c_i64_lit(nlo),
                            s_var,
                            c_i64_lit(nhi)
                        ));
                        self.indent += 1;
                        self.line(&format!("uint32_t {} = {}U;", qi, p.from));
                        self.line(&format!("uint32_t {} = (uint32_t){};", qs, s_var));
                        self.line("_Pragma(\"GCC unroll 8\")");
                        self.line(&format!("while ({} < {}U) {{", qi, p.to));
                        self.indent += 1;
                        let rhs = reduction_rhs_u32_c(body, p.rhs, *local, &qi);
                        self.line(&format!("{} = {} + {};", qs, qs, rhs));
                        self.line(&format!("{} += 1U;", qi));
                        self.indent -= 1;
                        self.line("}");
                        self.line(&format!("{} = (int64_t){};", s_var, qs));
                        self.line(&format!("{} = {};", i_var, c_i64_lit(p.to)));
                        self.indent -= 1;
                        self.line("} else {");
                        self.indent += 1;
                    }
                    self.line(&format!("while ({} < {}) {{", i_var, c_i64_lit(p.to)));
                    self.indent += 1;
                    let rhs = reduction_rhs_c(body, p.rhs, *local, &i_var, false);
                    self.line(&format!("{} = {} + {};", s_var, s_var, rhs));
                    self.line(&format!("{} += 1;", i_var));
                    self.indent -= 1;
                    self.line("}");
                    if p.u32_guard.is_some() {
                        self.indent -= 1;
                        self.line("}");
                    }
                    self.indent -= 1;
                    self.line("} else {");
                    self.indent += 1;
                    self.line(&format!("while ({} < {}) {{", i_var, c_i64_lit(p.to)));
                    self.indent += 1;
                    let rhs_chk = reduction_rhs_c(body, p.rhs, *local, &i_var, true);
                    if p.wrapping_accum {
                        self.line(&format!(
                            "{} = q_wrapping_add_i({}, {});",
                            s_var, s_var, rhs_chk
                        ));
                    } else {
                        self.line(&format!(
                            "{} = q_add_i({}, {}, {});",
                            s_var, s_var, rhs_chk, p.panic_line
                        ));
                    }
                    self.line(&format!("{} += 1;", i_var));
                    self.indent -= 1;
                    self.line("}");
                    self.indent -= 1;
                    self.line("}");
                    return false;
                }
                let mark = self.temps.len();
                let fv = self.gen_expr(*from);
                if fv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                // @h4-eval-materialize
                let fv = self.materialize_value(fv);
                let tv = self.gen_expr(*to);
                if tv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                let i_var = self.local_cname(*local);
                let end_var = self.fresh("end");
                let bl = self.fresh("brk");
                let cl = self.fresh("cnt");
                let first_var = self.fresh("first");
                self.line(&format!("int64_t {} = {};", i_var, fv.code));
                self.line(&format!("int64_t {} = {};", end_var, tv.code));
                self.flush_temps_since(mark);
                if *inclusive {
                    self.line(&format!("bool {} = true;", first_var));
                }
                let cond_str = if *inclusive {
                    format!("{} <= {}", i_var, end_var)
                } else {
                    format!("{} < {}", i_var, end_var)
                };
                self.line(&format!("while ({}) {{", cond_str));
                self.indent += 1;
                if *inclusive {
                    // Guard against i64::MAX overflow on inclusive range increment.
                    self.line(&format!("if (!{}) {{ if ({} == INT64_MAX) break; {} += 1; if ({} > {}) break; }}", first_var, i_var, i_var, i_var, end_var));
                    self.line(&format!("{} = false;", first_var));
                }
                let lf = LoopFrame {
                    scope_depth: self.scopes.len(),
                    temp_mark: self.temps.len(),
                    break_label: bl.clone(),
                    continue_label: cl.clone(),
                };
                self.loops.push(lf);
                self.push_scope();
                let mut div = false;
                for &s in fbody {
                    if self.gen_stmt(s) {
                        div = true;
                        break;
                    }
                }
                if !div {
                    self.pop_scope();
                } else {
                    self.scopes.pop();
                }
                self.loops.pop();
                self.line(&format!("{}: ;", cl));
                if !*inclusive {
                    self.line(&format!("{} += 1;", i_var));
                }
                self.indent -= 1;
                self.line("}");
                self.line(&format!("{}: ;", bl));
                false
            }
            HirStmtKind::ForIter { local, iter, body: fbody } => {
                let mark = self.temps.len();
                let iv = self.gen_expr(*iter);
                if iv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                let arr_c = self.fresh("it");
                let iter_val = self.take_owned(iv);
                self.line(&format!("QArr *{} = {};", arr_c, iter_val));
                self.flush_temps_since(mark);
                let idx_c = self.fresh("idx");
                let bl = self.fresh("brk");
                let cl = self.fresh("cnt");
                let elem_ty = self.body().locals[*local].ty;
                let elem_c = self.local_cname(*local);
                self.line(&format!("for (int64_t {} = 0; {} < {}->len; {}++) {{", idx_c, idx_c, arr_c, idx_c));
                self.indent += 1;
                self.line(&format!(
                    "{} {} = *({} *)((char *){}->data + {} * {}->esz);",
                    self.ctype(elem_ty),
                    elem_c,
                    self.ctype(elem_ty),
                    arr_c,
                    idx_c,
                    arr_c
                ));
                if let Some(rc) = self.retain_call(elem_ty, &elem_c) {
                    self.line(&format!("{} = {};", elem_c, rc));
                }
                // Release `arr_c` on break/return by keeping it in a local scope? Keep manual release below.
                let outer_scope = self.scopes.len();
                let lf = LoopFrame {
                    scope_depth: outer_scope,
                    temp_mark: self.temps.len(),
                    break_label: bl.clone(),
                    continue_label: cl.clone(),
                };
                self.for_iter_arrs.push(arr_c.clone());
                self.loops.push(lf);
                self.push_scope();
                self.register_local(*local);
                let mut div = false;
                for &s in fbody {
                    if self.gen_stmt(s) {
                        div = true;
                        break;
                    }
                }
                if !div {
                    self.pop_scope();
                } else {
                    self.scopes.pop();
                }
                self.loops.pop();
                self.for_iter_arrs.pop();
                self.line(&format!("{}: ;", cl));
                self.indent -= 1;
                self.line("}");
                self.line(&format!("{}: ;", bl));
                self.line(&format!("q_arr_release({});", arr_c));
                false
            }
        }
    }

    fn is_int_int_map(&self, ty: TyId) -> bool {
        matches!(
            self.prog.types.get(ty),
            TyKind::Map(k, v) if *k == self.prog.types.int && *v == self.prog.types.int
        )
    }

    fn gen_fused_if_stmt(
        &mut self,
        fi: &FusionInfo,
        then_body: &[StmtId],
        else_body: Option<&[StmtId]>,
    ) -> bool {
        let map_ty = self.body().locals[fi.map_local].ty;
        let is_ii = self.is_int_int_map(map_ty);
        let mark = self.temps.len();
        let kv = self.gen_expr(fi.key_expr);
        if kv.ty == self.prog.types.never {
            self.flush_temps_since(mark);
            return true;
        }
        let kty = kv.ty;
        let map_c = self.local_cname(fi.map_local);
        let val_c = self.fresh("fv");
        let val_cty = self.ctype(fi.val_ty);
        let hit_c = self.fresh("fhit");
        self.line(&format!("{} {} = {};", val_cty, val_c, self.zero_expr(fi.val_ty)));
        if is_ii {
            self.line(&format!(
                "bool {} = q_map_get_ii({}, {}, &{});",
                hit_c, map_c, kv.code, val_c
            ));
        } else {
            let kptr = self.value_ptr(kty, &kv.code);
            self.line(&format!("bool {} = q_map_get_raw({}, {}, &{});", hit_c, map_c, kptr, val_c));
        }
        self.flush_temps_since(mark);
        self.line(&format!("if ({}) {{", hit_c));
        self.indent += 1;
        self.active_fusions.push(ActiveFusion {
            map_local: fi.map_local,
            key_expr: fi.key_expr,
            val_cname: val_c.clone(),
            val_ty: fi.val_ty,
        });
        self.push_scope();
        let mut then_div = false;
        for &s in then_body {
            if self.gen_stmt(s) {
                then_div = true;
                break;
            }
        }
        if !then_div {
            self.pop_scope();
        } else {
            self.scopes.pop();
        }
        self.active_fusions.pop();
        self.indent -= 1;
        let mut else_div = false;
        if let Some(eb) = else_body {
            self.line("} else {");
            self.indent += 1;
            self.push_scope();
            for &s in eb {
                if self.gen_stmt(s) {
                    else_div = true;
                    break;
                }
            }
            if !else_div {
                self.pop_scope();
            } else {
                self.scopes.pop();
            }
            self.indent -= 1;
        }
        self.line("}");
        else_body.is_some() && then_div && else_div
    }

    fn gen_assign(&mut self, target: ExprId, op: Option<BinOp>, value: ExprId, op_span: Span) -> bool {
        let body = self.body();
        let mark = self.temps.len();
        let target_kind = body.exprs[target].kind.clone();
        let target_ty = body.exprs[target].ty;
        let line = op_span.line;

        match target_kind {
            HirExprKind::Local(lid) => {
                let cname = self.local_cname(lid);
                // s = s + rhs for strings: amortized append fast path when the
                // RHS cannot observe or reassign the target local.
                let append_rhs = if op.is_none() && target_ty == self.prog.types.str_ {
                    let body = self.body();
                    match &body.exprs[value].kind {
                        HirExprKind::Binary { op: BinOp::Add, lhs, rhs, .. } => {
                            if matches!(&body.exprs[*lhs].kind, HirExprKind::Local(l2) if *l2 == lid)
                                && body.exprs[*rhs].ty == self.prog.types.str_
                                && !crate::hir::analysis::collect_expr_locals(body, &[*rhs]).contains(&lid)
                            {
                                Some(*rhs)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(rhs) = append_rhs {
                    let rv = self.gen_expr(rhs);
                    if rv.ty == self.prog.types.never {
                        self.flush_temps_since(mark);
                        return true;
                    }
                    let nr = self.fresh("ns");
                    self.line(&format!("QStr {} = q_str_append_move({}, {});", nr, cname, rv.code));
                    self.line(&format!("{} = {};", cname, nr));
                    self.flush_temps_since(mark);
                    return false;
                }
                if let Some(bop) = op {
                    if bop == BinOp::Add && target_ty == self.prog.types.str_ {
                        // Fast path: amortized string append. If the RHS cannot
                        // mention the target local, the old string can be
                        // appended in place (rc stays 1); otherwise snapshot and
                        // retain it before evaluating the RHS.
                        if !self.expr_mentions_local(value, lid) {
                            let rv = self.gen_expr(value);
                            if rv.ty == self.prog.types.never {
                                self.flush_temps_since(mark);
                                return true;
                            }
                            let nr = self.fresh("ns");
                            self.line(&format!("QStr {} = q_str_append_move({}, {});", nr, cname, rv.code));
                            self.line(&format!("{} = {};", cname, nr));
                            self.flush_temps_since(mark);
                            return false;
                        }
                        let retained_old = self.retain_expr(target_ty, &cname);
                        let old_tidx = self.new_temp(target_ty, &retained_old);
                        let old = self.temps[old_tidx].cname.clone();
                        let rv = self.gen_expr(value);
                        if rv.ty == self.prog.types.never {
                            self.flush_temps_since(mark);
                            return true;
                        }
                        let nr = self.fresh("ns");
                        self.line(&format!("QStr {} = q_str_append({}, {});", nr, old, rv.code));
                        self.line(&format!("if ({} == {}) {{", nr, old));
                        self.indent += 1;
                        self.line(&format!(
                            "if ({} == {}) {{ q_str_release({}); }} else {{ q_str_release({}); {} = {}; }}",
                            cname, old, old, cname, cname, old
                        ));
                        self.indent -= 1;
                        self.line("} else {");
                        self.indent += 1;
                        self.line(&format!(
                            "q_str_release({}); q_str_release({}); {} = {};",
                            old, cname, cname, nr
                        ));
                        self.indent -= 1;
                        self.line("}");
                        self.temps[old_tidx].moved = true;
                        self.flush_temps_since(mark);
                        return false;
                    }
                    // Capture the old target value before the RHS: retained
                    // registered temp if owned, plain C copy if scalar.
                    let old_code = if self.is_owned(target_ty) {
                        let retained = self.retain_expr(target_ty, &cname);
                        let tidx = self.new_temp(target_ty, &retained);
                        self.temps[tidx].cname.clone()
                    } else {
                        let old = self.fresh("oldv");
                        self.line(&format!("{} {} = {};", self.ctype(target_ty), old, cname));
                        old
                    };
                    let rv = self.gen_expr(value);
                    if rv.ty == self.prog.types.never {
                        self.flush_temps_since(mark);
                        return true;
                    }
                    let res = self.emit_binop_code(bop, target_ty, &old_code, rv.ty, &rv.code, line);
                    if self.is_owned(target_ty) {
                        let tmp = self.fresh("nv");
                        self.line(&format!("{} {} = {};", self.ctype(target_ty), tmp, res));
                        if let Some(rel) = self.release_call(target_ty, &cname) {
                            self.line(&rel);
                        }
                        self.line(&format!("{} = {};", cname, tmp));
                    } else {
                        self.line(&format!("{} = {};", cname, res));
                    }
                    self.flush_temps_since(mark);
                } else {
                    let rv = self.gen_expr(value);
                    if rv.ty == self.prog.types.never {
                        self.flush_temps_since(mark);
                        return true;
                    }
                    let nv = self.coerce_owned(rv, target_ty, &[]);
                    let tmp = self.fresh("nv");
                    self.line(&format!("{} {} = {};", self.ctype(target_ty), tmp, nv));
                    if let Some(rel) = self.release_call(target_ty, &cname) {
                        self.line(&rel);
                    }
                    self.line(&format!("{} = {};", cname, tmp));
                    self.flush_temps_since(mark);
                }
                false
            }
            HirExprKind::Index { base, index } => {
                let bv = self.gen_expr(base);
                if bv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                // Snapshot the base container before evaluating the index or
                // the RHS, unless the base is a local that neither of them can
                // mention (then it cannot be reassigned or moved meanwhile).
                let base_is_stable = match bv.is_local {
                    Some(lid) => {
                        !self.expr_mentions_local(index, lid)
                            && !self.expr_mentions_local(value, lid)
                    }
                    None => false,
                };
                let bv = if base_is_stable { bv } else { self.materialize_value(bv) };
                let bty = bv.ty;
                let base_c = bv.code;
                let iv = self.gen_expr(index);
                if iv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                // Map keys use the map's declared key type; array indexes keep
                // the index expression type.
                let key_ty = match self.prog.types.get(bty).clone() {
                    TyKind::Map(kty, _) => kty,
                    _ => iv.ty,
                };
                let iv = if key_ty != iv.ty {
                    ExprVal { code: iv.code, ty: key_ty, temp: iv.temp, is_local: iv.is_local }
                } else {
                    iv
                };
                // Snapshot the index/key before the RHS. Map keys need an
                // addressable C lvalue for `&idx_c`.
                let iv = self.materialize_value(iv);
                let is_map = matches!(self.prog.types.get(bty), TyKind::Map(_, _));
                let idx_c = if is_map && iv.temp.is_none() && !Self::is_addressable_code(&iv.code) {
                    let tmp = self.fresh("i");
                    self.line(&format!("{} {} = {};", self.ctype(key_ty), tmp, iv.code));
                    tmp
                } else {
                    iv.code
                };
                match self.prog.types.get(bty).clone() {
                    TyKind::Array(elem_ty) => {
                        if let Some(bop) = op {
                            let cur = self.fresh("cur");
                            self.line(&format!(
                                "{} {} = *({} *)q_arr_at_raw({}, {});",
                                self.ctype(elem_ty),
                                cur,
                                self.ctype(elem_ty),
                                base_c,
                                idx_c
                            ));
                            if let Some(rc_expr) = self.retain_call(elem_ty, &cur) {
                                self.line(&format!("{} = {};", cur, rc_expr));
                            }
                            let cur_tidx = if self.is_owned(elem_ty) {
                                let idx = self.temps.len();
                                self.temps.push(Temp { cname: cur.clone(), ty: elem_ty, moved: false });
                                Some(idx)
                            } else {
                                None
                            };
                            let rv = self.gen_expr(value);
                            if let Some(idx) = cur_tidx {
                                self.temps[idx].moved = true;
                            }
                            if rv.ty == self.prog.types.never {
                                if let Some(rel) = self.release_call(elem_ty, &cur) {
                                    self.line(&rel);
                                }
                                self.flush_temps_since(mark);
                                return true;
                            }
                            let res = if bop == BinOp::Add && elem_ty == self.prog.types.str_ {
                                let old = self.fresh("old");
                                let nr = self.fresh("ns");
                                self.line(&format!("QStr {} = {};", old, cur));
                                self.line(&format!("QStr {} = q_str_append({}, {});", nr, old, rv.code));
                                self.line(&format!("if ({} != {}) {{ q_str_release({}); }}", nr, old, old));
                                nr
                            } else {
                                let code = self.emit_binop_code(bop, elem_ty, &cur, rv.ty, &rv.code, line);
                                let tmp = self.fresh("nv");
                                self.line(&format!("{} {} = {};", self.ctype(elem_ty), tmp, code));
                                if let Some(rel) = self.release_call(elem_ty, &cur) {
                                    self.line(&rel);
                                }
                                tmp
                            };
                            let ptr = self.fresh("ep");
                            self.line(&format!("{} *{} = ({} *)q_arr_at_raw({}, {});", self.ctype(elem_ty), ptr, self.ctype(elem_ty), base_c, idx_c));
                            if let Some(rel) = self.release_call(elem_ty, &format!("(*{})", ptr)) {
                                self.line(&rel);
                            }
                            self.line(&format!("*{} = {};", ptr, res));
                        } else {
                            let rv = self.gen_expr(value);
                            if rv.ty == self.prog.types.never {
                                self.flush_temps_since(mark);
                                return true;
                            }
                            let new_val = self.coerce_owned(rv, elem_ty, &[]);
                            let tmp = self.fresh("nv");
                            self.line(&format!("{} {} = {};", self.ctype(elem_ty), tmp, new_val));
                            let ptr = self.fresh("ep");
                            self.line(&format!("{} *{} = ({} *)q_arr_at_raw({}, {});", self.ctype(elem_ty), ptr, self.ctype(elem_ty), base_c, idx_c));
                            if let Some(rel) = self.release_call(elem_ty, &format!("(*{})", ptr)) {
                                self.line(&rel);
                            }
                            self.line(&format!("*{} = {};", ptr, tmp));
                        }
                    }
                    TyKind::Map(kty, vty) => {
                        let is_ii = self.is_int_int_map(bty);
                        let kptr = format!("&{}", idx_c);
                        if let Some(bop) = op {
                            let cur = self.fresh("cv");
                            self.line(&format!("{} {} = {};", self.ctype(vty), cur, self.zero_expr(vty)));
                            if is_ii {
                                self.line(&format!("if (QUILL_UNLIKELY(!q_map_get_ii({}, {}, &{}))) q_panic_c(\"key not found\", {});", base_c, idx_c, cur, line));
                            } else {
                                self.line(&format!("if (QUILL_UNLIKELY(!q_map_get_raw({}, {}, &{}))) q_panic_c(\"key not found\", {});", base_c, kptr, cur, line));
                            }
                            if let Some(rc_expr) = self.retain_call(vty, &cur) {
                                self.line(&format!("{} = {};", cur, rc_expr));
                            }
                            let cur_tidx = if self.is_owned(vty) {
                                let idx = self.temps.len();
                                self.temps.push(Temp { cname: cur.clone(), ty: vty, moved: false });
                                Some(idx)
                            } else {
                                None
                            };
                            let rv = self.gen_expr(value);
                            if let Some(idx) = cur_tidx {
                                self.temps[idx].moved = true;
                            }
                            if rv.ty == self.prog.types.never {
                                if let Some(rel) = self.release_call(vty, &cur) {
                                    self.line(&rel);
                                }
                                self.flush_temps_since(mark);
                                return true;
                            }
                            let res = self.emit_binop_code(bop, vty, &cur, rv.ty, &rv.code, line);
                            let tmp = self.fresh("nv");
                            self.line(&format!("{} {} = {};", self.ctype(vty), tmp, res));
                            if is_ii {
                                self.line(&format!("q_map_set_ii({}, {}, {});", base_c, idx_c, tmp));
                            } else {
                                let vptr = format!("&{}", tmp);
                                self.line(&format!("q_map_set_raw({}, {}, {});", base_c, kptr, vptr));
                            }
                            if let Some(rel) = self.release_call(vty, &tmp) {
                                self.line(&rel);
                            }
                            if let Some(rel) = self.release_call(vty, &cur) {
                                self.line(&rel);
                            }
                        } else {
                            let rv = self.gen_expr(value);
                            if rv.ty == self.prog.types.never {
                                self.flush_temps_since(mark);
                                return true;
                            }
                            let vcode = if rv.ty == self.prog.types.int && vty == self.prog.types.float {
                                format!("(double)({})", rv.code)
                            } else {
                                rv.code
                            };
                            if is_ii {
                                self.line(&format!("q_map_set_ii({}, {}, {});", base_c, idx_c, vcode));
                            } else {
                                let vptr = self.value_ptr(vty, &vcode);
                                self.line(&format!("q_map_set_raw({}, {}, {});", base_c, kptr, vptr));
                            }
                        }
                        let _ = kty;
                    }
                    _ => {
                        self.push_err("invalid index assignment target", op_span);
                    }
                }
                self.flush_temps_since(mark);
                false
            }
            HirExprKind::FieldAccess { base, field_idx } => {
                let lval = self.gen_field_lvalue(base, field_idx);
                if let Some(bop) = op {
                    if bop == BinOp::Add && target_ty == self.prog.types.str_ {
                        // Snapshot the old field value (retained) before RHS.
                        let retained_old = self.retain_expr(target_ty, &lval);
                        let old_tidx = self.new_temp(target_ty, &retained_old);
                        let old = self.temps[old_tidx].cname.clone();
                        let rv = self.gen_expr(value);
                        if rv.ty == self.prog.types.never {
                            self.flush_temps_since(mark);
                            return true;
                        }
                        let nr = self.fresh("ns");
                        self.line(&format!("QStr {} = q_str_append({}, {});", nr, old, rv.code));
                        self.line(&format!("if ({} == {}) {{", nr, old));
                        self.indent += 1;
                        self.line(&format!(
                            "if ({} == {}) {{ q_str_release({}); }} else {{ q_str_release({}); {} = {}; }}",
                            lval, old, old, lval, lval, old
                        ));
                        self.indent -= 1;
                        self.line("} else {");
                        self.indent += 1;
                        self.line(&format!(
                            "q_str_release({}); q_str_release({}); {} = {};",
                            old, lval, lval, nr
                        ));
                        self.indent -= 1;
                        self.line("}");
                        self.temps[old_tidx].moved = true;
                        self.flush_temps_since(mark);
                        return false;
                    }
                    // Capture the old field value before the RHS: retained temp
                    // if owned, plain C copy if scalar.
                    let old_code = if self.is_owned(target_ty) {
                        let retained = self.retain_expr(target_ty, &lval);
                        let tidx = self.new_temp(target_ty, &retained);
                        self.temps[tidx].cname.clone()
                    } else {
                        let old = self.fresh("oldv");
                        self.line(&format!("{} {} = {};", self.ctype(target_ty), old, lval));
                        old
                    };
                    let rv = self.gen_expr(value);
                    if rv.ty == self.prog.types.never {
                        self.flush_temps_since(mark);
                        return true;
                    }
                    let new_val =
                        self.emit_binop_code(bop, target_ty, &old_code, rv.ty, &rv.code, line);
                    let tmp = self.fresh("nv");
                    self.line(&format!("{} {} = {};", self.ctype(target_ty), tmp, new_val));
                    if let Some(rel) = self.release_call(target_ty, &lval) {
                        self.line(&rel);
                    }
                    self.line(&format!("{} = {};", lval, tmp));
                    self.flush_temps_since(mark);
                    return false;
                }
                // Simple field assignment: write the current struct's field
                // after the RHS (root local address is stable).
                let rv = self.gen_expr(value);
                if rv.ty == self.prog.types.never {
                    self.flush_temps_since(mark);
                    return true;
                }
                let new_val = self.coerce_owned(rv, target_ty, &[]);
                let tmp = self.fresh("nv");
                self.line(&format!("{} {} = {};", self.ctype(target_ty), tmp, new_val));
                if let Some(rel) = self.release_call(target_ty, &lval) {
                    self.line(&rel);
                }
                self.line(&format!("{} = {};", lval, tmp));
                self.flush_temps_since(mark);
                false
            }
            _ => {
                self.push_err("invalid assignment target", op_span);
                self.flush_temps_since(mark);
                false
            }
        }
    }

    fn gen_field_lvalue(&mut self, base: ExprId, field_idx: u32) -> String {
        let body = self.body();
        let bty = body.exprs[base].ty;
        let TyKind::Struct(sid) = *self.prog.types.get(bty) else {
            return "/* bad field base */".to_string();
        };
        let fname = self.prog.structs[sid].fields[field_idx as usize].name.clone();
        let kind = self.body().exprs[base].kind.clone();
        match kind {
            HirExprKind::Local(lid) => format!("{}.f_{}", self.local_cname(lid), fname),
            HirExprKind::FieldAccess { base: inner, field_idx: f2 } => {
                format!("{}.f_{}", self.gen_field_lvalue(inner, f2), fname)
            }
            HirExprKind::Index { base: inner_base, index } => {
                // Evaluate the container and index once, snapshotting both so
                // the RHS cannot change them; the element address is recomputed
                // from the stable snapshots on each lvalue use.
                let bv = self.gen_expr(inner_base);
                let bv = self.materialize_value(bv);
                let iv = self.gen_expr(index);
                let iv = self.materialize_value(iv);
                format!(
                    "(({} *)q_arr_at_raw({}, {}))->f_{}",
                    self.ctype(bty),
                    bv.code,
                    iv.code,
                    fname
                )
            }
            _ => {
                let bv = self.gen_expr(base);
                format!("({}).f_{}", bv.code, fname)
            }
        }
    }

    /* ---------- Expressions ---------- */

    fn coerce_owned(&mut self, v: ExprVal, target_ty: TyId, move_list: &[LocalId]) -> String {
        if v.ty == self.prog.types.int && target_ty == self.prog.types.float {
            return format!("(double)({})", v.code);
        }
        if self.is_owned(target_ty) {
            self.take_owned_or_move(v, move_list)
        } else {
            v.code
        }
    }

    fn gen_expr(&mut self, eid: ExprId) -> ExprVal {
        let body = self.body();
        let expr = &body.exprs[eid];
        let ty = expr.ty;
        let span = expr.span;
        let line = span.line;

        match &expr.kind {
            HirExprKind::Int(n) => {
                let code = if *n == i64::MIN {
                    "(-9223372036854775807LL - 1)".to_string()
                } else {
                    format!("{}LL", n)
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            HirExprKind::Float(f) => {
                let code = if f.is_nan() {
                    "NAN".to_string()
                } else if f.is_infinite() {
                    if *f > 0.0 { "INFINITY".to_string() } else { "(-INFINITY)".to_string() }
                } else {
                    let s = format!("{:?}", f);
                    if s.contains('.') || s.contains('e') || s.contains('E') {
                        s
                    } else {
                        format!("{}.0", s)
                    }
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            HirExprKind::Bool(b) => {
                ExprVal { code: if *b { "true" } else { "false" }.to_string(), ty, temp: None, is_local: None }
            }
            HirExprKind::Unit => {
                ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None }
            }
            HirExprKind::Str(s) => {
                let g = self.intern_str_lit(s);
                ExprVal { code: g, ty, temp: None, is_local: None }
            }
            HirExprKind::Local(lid) => {
                ExprVal { code: self.local_cname(*lid), ty, temp: None, is_local: Some(*lid) }
            }
            HirExprKind::IntToFloat(inner) => {
                let v = self.gen_expr(*inner);
                if v.ty == self.prog.types.never {
                    return v;
                }
                ExprVal { code: format!("(double)({})", v.code), ty, temp: None, is_local: None }
            }
            HirExprKind::Unary { op, expr: inner } => {
                let v = self.gen_expr(*inner);
                if v.ty == self.prog.types.never {
                    return v;
                }
                let code = match op {
                    UnOp::Neg => {
                        if v.ty == self.prog.types.float {
                            format!("(-({}))", v.code)
                        } else {
                            format!("q_neg_i({}, {})", v.code, line)
                        }
                    }
                    UnOp::Not => format!("(!({}))", v.code),
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            HirExprKind::Binary { op, lhs, rhs, op_span } => {
                let op_line = op_span.line;
                if matches!(op, BinOp::Eq | BinOp::NotEq) {
                    if let Some((recv, qj)) = json_kind_comparison(self.body(), *lhs, *rhs) {
                        let rv = self.gen_expr(recv);
                        if rv.ty == self.prog.types.never {
                            return rv;
                        }
                        // No arguments: a local receiver cannot be mutated here.
                        let rv = if rv.is_local.is_some() { rv } else { self.snapshot_receiver(rv) };
                        let cmp = format!("(q_json_kind({}) == {})", rv.code, qj);
                        let code = if *op == BinOp::Eq { cmp } else { format!("(!{})", cmp) };
                        return ExprVal { code, ty, temp: None, is_local: None };
                    }
                }
                if matches!(op, BinOp::And | BinOp::Or) {
                    let lv = self.gen_expr(*lhs);
                    if lv.ty == self.prog.types.never {
                        return lv;
                    }
                    let res = self.fresh("sc");
                    self.line(&format!("bool {} = {};", res, lv.code));
                    let cond = if *op == BinOp::And { res.clone() } else { format!("!{}", res) };
                    self.line(&format!("if ({}) {{", cond));
                    self.indent += 1;
                    let rmark = self.temps.len();
                    let rv = self.gen_expr(*rhs);
                    if rv.ty != self.prog.types.never {
                        self.line(&format!("{} = {};", res, rv.code));
                    }
                    self.flush_temps_since(rmark);
                    self.indent -= 1;
                    self.line("}");
                    return ExprVal { code: res, ty, temp: None, is_local: None };
                }
                let lv = self.gen_expr(*lhs);
                if lv.ty == self.prog.types.never {
                    return lv;
                }
                // @h4-eval-materialize
                let lv = self.materialize_value(lv);
                let rv = self.gen_expr(*rhs);
                if rv.ty == self.prog.types.never {
                    return rv;
                }
                // @h4-eval-materialize
                let rv = self.materialize_value(rv);
                let code = self.emit_binop_code(*op, lv.ty, &lv.code, rv.ty, &rv.code, op_line);
                if self.is_owned(ty) {
                    let tidx = self.new_temp(ty, &code);
                    ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code, ty, temp: None, is_local: None }
                }
            }
            HirExprKind::Cast { expr: inner, target, op_span } => {
                let v = self.gen_expr(*inner);
                if v.ty == self.prog.types.never {
                    return v;
                }
                let src = v.ty;
                let dst = *target;
                let cl = op_span.line;
                if src == dst {
                    return v;
                }
                if src == self.prog.types.int && dst == self.prog.types.float {
                    return ExprVal { code: format!("(double)({})", v.code), ty: dst, temp: None, is_local: None };
                }
                if src == self.prog.types.float && dst == self.prog.types.int {
                    return ExprVal { code: format!("q_f2i({}, {})", v.code, cl), ty: dst, temp: None, is_local: None };
                }
                if src == self.prog.types.bool_ && dst == self.prog.types.int {
                    return ExprVal { code: format!("(int64_t)({})", v.code), ty: dst, temp: None, is_local: None };
                }
                if dst == self.prog.types.str_ {
                    let code = if src == self.prog.types.int {
                        format!("q_int_to_str({})", v.code)
                    } else if src == self.prog.types.float {
                        format!("q_float_to_str({})", v.code)
                    } else if src == self.prog.types.bool_ {
                        format!("q_bool_to_str({})", v.code)
                    } else {
                        "q_str_new(\"()\", 2)".to_string()
                    };
                    let tidx = self.new_temp(dst, &code);
                    return ExprVal { code: self.temps[tidx].cname.clone(), ty: dst, temp: Some(tidx), is_local: None };
                }
                v
            }
            HirExprKind::FnCall { callee, args } => {
                let hf = &self.prog.fns[*callee];
                let cname = hf.c_name.clone();
                // Two-phase: evaluate every argument before consuming any owned
                // temporary, so a later `?` failure releases all pending args.
                let mut vals = Vec::with_capacity(args.len());
                for (i, &a) in args.iter().enumerate() {
                    let av = self.gen_expr(a);
                    if av.ty == self.prog.types.never {
                        return av;
                    }
                    // @h4-eval-materialize: skip the snapshot for a local
                    // that no later argument can mention or change.
                    let av = match av.is_local {
                        Some(lid) if !self.args_mention_local_after(args, i + 1, lid) => av,
                        _ => self.materialize_value(av),
                    };
                    vals.push(av);
                }
                let mut cargs = Vec::with_capacity(vals.len());
                for (i, av) in vals.into_iter().enumerate() {
                    let borrowed = hf.borrow.get(i).copied().unwrap_or(false);
                    let code = if borrowed || !self.is_owned(av.ty) {
                        av.code
                    } else {
                        self.take_owned(av)
                    };
                    cargs.push(code);
                }
                let call = format!("{}({})", cname, cargs.join(", "));
                if hf.export && hf.ret == self.prog.types.unit {
                    self.line(&format!("{};", call));
                    ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None }
                } else if self.is_owned(ty) {
                    let tidx = self.new_temp(ty, &call);
                    ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: call, ty, temp: None, is_local: None }
                }
            }
            HirExprKind::ThreadSpawn { callee } => {
                let cname = self.prog.fns[*callee].c_name.clone();
                ExprVal {
                    code: format!("q_thread_spawn((QUnit (*)(void)){})", cname),
                    ty,
                    temp: None,
                    is_local: None,
                }
            }
            HirExprKind::BuiltinCall { op, args } => self.gen_builtin(*op, args, ty, line),
            HirExprKind::StdlibCall { op, args } => self.gen_stdlib(*op, args, ty, line),
            HirExprKind::MethodCall { recv, op, args, name_span } => self.gen_method(*recv, *op, args, ty, name_span.line),
            HirExprKind::StructConstruct { struct_id, fields } => {
                let s = &self.prog.structs[*struct_id];
                let cn = s.c_name.clone();
                let tmp = self.fresh("st");
                self.line(&format!("{} {} = ({}){{0}};", cn, tmp, cn));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: tmp.clone(), ty, moved: false });
                for &(fidx, fe) in fields {
                    let fname = self.prog.structs[*struct_id].fields[fidx as usize].name.clone();
                    let fty = self.prog.structs[*struct_id].fields[fidx as usize].ty;
                    let fv = self.gen_expr(fe);
                    if fv.ty == self.prog.types.never {
                        return fv;
                    }
                    let val = self.coerce_owned(fv, fty, &[]);
                    self.line(&format!("{}.f_{} = {};", tmp, fname, val));
                }
                ExprVal { code: tmp, ty, temp: Some(tidx), is_local: None }
            }
            HirExprKind::EnumConstruct { adt, variant_idx, fields } => {
                let HirAdt::Mono(mid) = *adt else {
                    self.push_err("un-monomorphized ADT in hir_gen", span);
                    return ExprVal { code: self.zero_expr(ty), ty, temp: None, is_local: None };
                };
                let mono = &self.prog.mono_adts[mid];
                let cn = mono.c_name.clone();
                let v = &mono.variants[*variant_idx as usize];
                let vfields = v.fields.clone();
                let tmp = self.fresh("en");
                self.line(&format!("{} {} = ({}){{0}};", cn, tmp, cn));
                self.line(&format!("{}.tag = {}LL;", tmp, variant_idx));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: tmp.clone(), ty, moved: false });
                for &(fidx, fe) in fields {
                    let fv = self.gen_expr(fe);
                    if fv.ty == self.prog.types.never {
                        return fv;
                    }
                    match &vfields {
                        HirVariantFields::Tuple(ts) => {
                            let fty = ts[fidx as usize];
                            let val = self.coerce_owned(fv, fty, &[]);
                            self.line(&format!("{}.data.v{}._{} = {};", tmp, variant_idx, fidx, val));
                        }
                        HirVariantFields::Named(fs) => {
                            let f = &fs[fidx as usize];
                            let val = self.coerce_owned(fv, f.ty, &[]);
                            self.line(&format!("{}.data.v{}.f_{} = {};", tmp, variant_idx, f.name, val));
                        }
                        HirVariantFields::Unit => {}
                    }
                }
                ExprVal { code: tmp, ty, temp: Some(tidx), is_local: None }
            }
            HirExprKind::ArrayLit { elems, elem_ty } => {
                let arr_c = self.fresh("arr");
                let ety = *elem_ty;
                self.line(&format!("QArr *{} = q_arr_new(sizeof({}), {});", arr_c, self.ctype(ety), self.type_kind(ety)));
                self.emit_set_arr_hooks(&arr_c, ety);
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: arr_c.clone(), ty, moved: false });
                for &el in elems {
                    let ev = self.gen_expr(el);
                    if ev.ty == self.prog.types.never {
                        return ev;
                    }
                    let val = self.coerce_owned(ev, ety, &[]);
                    let ptr = self.value_ptr(ety, &val);
                    self.line(&format!("q_arr_push_raw({}, {});", arr_c, ptr));
                }
                ExprVal { code: arr_c, ty, temp: Some(tidx), is_local: None }
            }
            HirExprKind::ArrayRepeat { value, count, elem_ty } => {
                let vv = self.gen_expr(*value);
                if vv.ty == self.prog.types.never {
                    return vv;
                }
                // @h4-array-repeat
                let vv = self.materialize_value(vv);
                let cv = self.gen_expr(*count);
                if cv.ty == self.prog.types.never {
                    return cv;
                }
                // @h4-array-repeat
                let cv = self.materialize_value(cv);
                let ety = *elem_ty;
                let arr_c = self.fresh("arr");
                let n_c = self.fresh("n");
                self.line(&format!("int64_t {} = {};", n_c, cv.code));
                self.line(&format!("if (QUILL_UNLIKELY({} < 0)) q_panic_c(\"negative array repeat count\", {});", n_c, line));
                self.line(&format!("QArr *{} = q_arr_new(sizeof({}), {});", arr_c, self.ctype(ety), self.type_kind(ety)));
                self.emit_set_arr_hooks(&arr_c, ety);
                self.line(&format!("if ({} > 0) q_arr_reserve({}, {});", n_c, arr_c, n_c));
                let idx = self.fresh("ri");
                self.line(&format!("for (int64_t {} = 0; {} < {}; {}++) {{", idx, idx, n_c, idx));
                self.indent += 1;
                let val = self.retain_expr(ety, &vv.code);
                let ptr = self.value_ptr(ety, &val);
                self.line(&format!("q_arr_push_raw({}, {});", arr_c, ptr));
                self.indent -= 1;
                self.line("}");
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: arr_c.clone(), ty, moved: false });
                ExprVal { code: arr_c, ty, temp: Some(tidx), is_local: None }
            }
            HirExprKind::MapNew { key_ty, val_ty } => {
                let m_c = self.fresh("map");
                self.line(&format!(
                    "QMap *{} = q_map_new2(sizeof({}), sizeof({}), {}, {});",
                    m_c,
                    self.ctype(*key_ty),
                    self.ctype(*val_ty),
                    self.type_kind(*key_ty),
                    self.type_kind(*val_ty)
                ));
                self.emit_set_map_hooks(&m_c, *key_ty, *val_ty);
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: m_c.clone(), ty, moved: false });
                ExprVal { code: m_c, ty, temp: Some(tidx), is_local: None }
            }
            HirExprKind::FieldAccess { base, field_idx } => {
                let bv = self.gen_expr(*base);
                if bv.ty == self.prog.types.never {
                    return bv;
                }
                let TyKind::Struct(sid) = *self.prog.types.get(bv.ty) else {
                    self.push_err("field access on non-struct", span);
                    return ExprVal { code: self.zero_expr(ty), ty, temp: None, is_local: None };
                };
                let fname = self.prog.structs[sid].fields[*field_idx as usize].name.clone();
                let acc = format!("({}).f_{}", bv.code, fname);
                if self.is_owned(ty) {
                    let tidx = self.new_temp(ty, &self.retain_expr(ty, &acc));
                    ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: acc, ty, temp: None, is_local: None }
                }
            }
            HirExprKind::Index { base, index } => {
                // Check active fusion table for `m[k]` inside `if m.has(k) { ... }`.
                if let HirExprKind::Local(ml) = self.body().exprs[*base].kind {
                    let body = self.body();
                    if let Some(af) = self
                        .active_fusions
                        .iter()
                        .rev()
                        .find(|af| {
                            af.map_local == ml
                                && crate::hir::analysis::expr_matches_key(body, *index, af.key_expr)
                        })
                        .cloned()
                    {
                        return ExprVal {
                            code: af.val_cname,
                            ty: af.val_ty,
                            temp: None,
                            is_local: None,
                        };
                    }
                }
                let bv = self.gen_expr(*base);
                if bv.ty == self.prog.types.never {
                    return bv;
                }
                // @h2-index-materialize: snapshot the base before evaluating the
                // index so base-then-index order is explicit and later effects in
                // the index cannot change what the read observes (owned bases are
                // retained into a temp released by the enclosing statement flush).
                // A local base not mentioned by the index cannot change meanwhile.
                let base_is_stable = match bv.is_local {
                    Some(lid) => !self.expr_mentions_local(*index, lid),
                    None => false,
                };
                let bv = if base_is_stable { bv } else { self.materialize_value(bv) };
                let iv = self.gen_expr(*index);
                if iv.ty == self.prog.types.never {
                    return iv;
                }
                // @h2-index-materialize
                let iv = self.materialize_value(iv);
                match self.prog.types.get(bv.ty).clone() {
                    TyKind::Array(elem_ty) => {
                        let acc = format!("(*({} *)q_arr_at_raw({}, {}))", self.ctype(elem_ty), bv.code, iv.code);
                        if self.is_owned(elem_ty) {
                            let tidx = self.new_temp(elem_ty, &self.retain_expr(elem_ty, &acc));
                            ExprVal { code: self.temps[tidx].cname.clone(), ty: elem_ty, temp: Some(tidx), is_local: None }
                        } else {
                            ExprVal { code: acc, ty: elem_ty, temp: None, is_local: None }
                        }
                    }
                    TyKind::Map(kty, vty) => {
                        let res = self.fresh("mv");
                        self.line(&format!("{} {} = {};", self.ctype(vty), res, self.zero_expr(vty)));
                        if self.is_int_int_map(bv.ty) {
                            self.line(&format!(
                                "if (QUILL_UNLIKELY(!q_map_get_ii({}, {}, &{}))) q_panic_c(\"key not found\", {});",
                                bv.code, iv.code, res, line
                            ));
                        } else {
                            let kptr = self.value_ptr(kty, &iv.code);
                            self.line(&format!(
                                "if (QUILL_UNLIKELY(!q_map_get_raw({}, {}, &{}))) q_panic_c(\"key not found\", {});",
                                bv.code, kptr, res, line
                            ));
                        }
                        if self.is_owned(vty) {
                            let retained = self.retain_expr(vty, &res);
                            let tidx = self.new_temp(vty, &retained);
                            ExprVal { code: self.temps[tidx].cname.clone(), ty: vty, temp: Some(tidx), is_local: None }
                        } else {
                            ExprVal { code: res, ty: vty, temp: None, is_local: None }
                        }
                    }
                    TyKind::Str => {
                        let code = format!("q_str_char({}, {})", bv.code, iv.code);
                        let tidx = self.new_temp(ty, &code);
                        ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                    }
                    _ => {
                        self.push_err("invalid index expression", span);
                        ExprVal { code: self.zero_expr(ty), ty, temp: None, is_local: None }
                    }
                }
            }
            HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                self.gen_if_expr(*cond, then_stmts, *then_tail, *else_expr, ty)
            }
            HirExprKind::Block { stmts, tail } => {
                self.push_scope();
                let mut div = false;
                for &s in stmts {
                    if self.gen_stmt(s) {
                        div = true;
                        break;
                    }
                }
                let out_v = if div {
                    self.scopes.pop();
                    ExprVal { code: self.zero_expr(ty), ty: self.prog.types.never, temp: None, is_local: None }
                } else if let Some(t) = tail {
                    let tmark = self.temps.len();
                    let tv = self.gen_expr(*t);
                    if tv.ty == self.prog.types.never {
                        self.flush_temps_since(tmark);
                        self.scopes.pop();
                        tv
                    } else if self.is_owned(ty) {
                        let owned = self.take_owned(tv);
                        let res = self.fresh("blk");
                        self.line(&format!("{} {} = {};", self.ctype(ty), res, owned));
                        self.flush_temps_since(tmark);
                        self.pop_scope();
                        let tidx = self.temps.len();
                        self.temps.push(Temp { cname: res.clone(), ty, moved: false });
                        ExprVal { code: res, ty, temp: Some(tidx), is_local: None }
                    } else {
                        let res = self.fresh("blk");
                        self.line(&format!("{} {} = {};", self.ctype(ty), res, tv.code));
                        self.flush_temps_since(tmark);
                        self.pop_scope();
                        ExprVal { code: res, ty, temp: None, is_local: None }
                    }
                } else {
                    self.pop_scope();
                    ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None }
                };
                out_v
            }
            HirExprKind::Match { scrutinee, arms } => self.gen_match(*scrutinee, arms, ty),
            HirExprKind::Try { expr, kind, .. } => self.gen_try(*expr, *kind, ty),
        }
    }

    fn gen_if_expr(
        &mut self,
        cond: ExprId,
        then_stmts: &[StmtId],
        then_tail: Option<ExprId>,
        else_expr: Option<ExprId>,
        ty: TyId,
    ) -> ExprVal {
        let mark = self.temps.len();
        let cv = self.gen_expr(cond);
        if cv.ty == self.prog.types.never {
            self.flush_temps_since(mark);
            return cv;
        }
        let is_never = ty == self.prog.types.never;
        let dest = if !is_never {
            let d = self.fresh("if");
            self.line(&format!("{} {} = {};", self.ctype(ty), d, self.zero_expr(ty)));
            Some(d)
        } else {
            None
        };
        let cond_c = self.fresh("cond");
        self.line(&format!("bool {} = {};", cond_c, cv.code));
        self.flush_temps_since(mark);
        self.line(&format!("if ({}) {{", cond_c));
        self.indent += 1;
        self.push_scope();
        let mut then_div = false;
        for &s in then_stmts {
            if self.gen_stmt(s) {
                then_div = true;
                break;
            }
        }
        if !then_div {
            if let Some(t) = then_tail {
                let tmark = self.temps.len();
                let tv = self.gen_expr(t);
                if tv.ty != self.prog.types.never {
                    if let Some(d) = &dest {
                        let val = self.coerce_owned(tv, ty, &[]);
                        self.line(&format!("{} = {};", d, val));
                    }
                } else {
                    then_div = true;
                }
                self.flush_temps_since(tmark);
            } else if let Some(d) = &dest {
                self.line(&format!("{} = Q_UNIT;", d));
            }
        }
        if !then_div {
            self.pop_scope();
        } else {
            self.scopes.pop();
        }
        self.indent -= 1;
        if let Some(ee) = else_expr {
            self.line("} else {");
            self.indent += 1;
            let emark = self.temps.len();
            let ev = self.gen_expr(ee);
            if ev.ty != self.prog.types.never {
                if let Some(d) = &dest {
                    let val = self.coerce_owned(ev, ty, &[]);
                    self.line(&format!("{} = {};", d, val));
                }
            }
            self.flush_temps_since(emark);
            self.indent -= 1;
        }
        self.line("}");
        if let Some(d) = dest {
            if self.is_owned(ty) {
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: d.clone(), ty, moved: false });
                ExprVal { code: d, ty, temp: Some(tidx), is_local: None }
            } else {
                ExprVal { code: d, ty, temp: None, is_local: None }
            }
        } else {
            ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None }
        }
    }

    fn gen_match(&mut self, scrutinee: ExprId, arms: &[crate::hir::HirArm], ty: TyId) -> ExprVal {
        let mark = self.temps.len();
        let sv = self.gen_expr(scrutinee);
        if sv.ty == self.prog.types.never {
            // D7-4: diverging scrutinee skips arms cleanly.
            self.flush_temps_since(mark);
            return sv;
        }
        let sty = sv.ty;
        let sc_c = self.fresh("sc");
        let sc_val = self.take_owned(sv);
        self.line(&format!("{} {} = {};", self.ctype(sty), sc_c, sc_val));
        self.flush_temps_since(mark);

        let sc_mark = self.temps.len();
        if self.is_owned(sty) {
            self.temps.push(Temp { cname: sc_c.clone(), ty: sty, moved: false });
        }

        let is_never = ty == self.prog.types.never;
        let dest = if !is_never {
            let d = self.fresh("m");
            self.line(&format!("{} {} = {};", self.ctype(ty), d, self.zero_expr(ty)));
            Some(d)
        } else {
            None
        };
        let end_lbl = self.fresh("mend");

        for arm in arms {
            let next_lbl = self.fresh("mnext");
            let mut conds: Vec<String> = Vec::new();
            let mut binds: Vec<(LocalId, TyId, String)> = Vec::new();
            self.collect_pat_match(arm.pat, &sc_c, sty, &mut conds, &mut binds);
            if !conds.is_empty() {
                self.line(&format!("if (!({})) goto {};", conds.join(" && "), next_lbl));
            }
            self.push_scope();
            for (lid, bty, expr_c) in binds {
                let lc = self.local_cname(lid);
                let val = if self.is_owned(bty) {
                    self.retain_expr(bty, &expr_c)
                } else {
                    expr_c
                };
                self.line(&format!("{} {} = {};", self.ctype(bty), lc, val));
                self.register_local(lid);
            }
            if let Some(guard) = arm.guard {
                let gm = self.temps.len();
                let gv = self.gen_expr(guard);
                if gv.ty == self.prog.types.never {
                    self.flush_temps_since(gm);
                    self.scopes.pop();
                    self.line(&format!("{}: ;", next_lbl));
                    continue;
                }
                let g_c = self.fresh("mg");
                self.line(&format!("bool {} = {};", g_c, gv.code));
                self.flush_temps_since(gm);
                self.line(&format!("if (!({})) {{", g_c));
                self.indent += 1;
                self.emit_release_scopes_from(self.scopes.len() - 1);
                self.line(&format!("goto {};", next_lbl));
                self.indent -= 1;
                self.line("}");
            }
            let bm = self.temps.len();
            let bv = self.gen_expr(arm.body);
            if bv.ty != self.prog.types.never {
                if let Some(d) = &dest {
                    let val = self.coerce_owned(bv, ty, &[]);
                    self.line(&format!("{} = {};", d, val));
                }
            }
            self.flush_temps_since(bm);
            self.pop_scope();
            self.line(&format!("goto {};", end_lbl));
            self.line(&format!("{}: ;", next_lbl));
        }
        self.line("q_panic_c(\"non-exhaustive match at runtime\", 0);");
        self.line(&format!("{}: ;", end_lbl));
        self.flush_temps_since(sc_mark);

        if let Some(d) = dest {
            if self.is_owned(ty) {
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: d.clone(), ty, moved: false });
                ExprVal { code: d, ty, temp: Some(tidx), is_local: None }
            } else {
                ExprVal { code: d, ty, temp: None, is_local: None }
            }
        } else {
            ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None }
        }
    }

    fn collect_pat_match(
        &mut self,
        root_pid: PatId,
        root_expr: &str,
        root_ty: TyId,
        conds: &mut Vec<String>,
        binds: &mut Vec<(LocalId, TyId, String)>,
    ) {
        let mut stack = vec![(root_pid, root_expr.to_string(), root_ty)];
        while let Some((pid, expr, ty)) = stack.pop() {
            let pat = &self.body().pats[pid];
            match &pat.kind {
                HirPatKind::Wildcard | HirPatKind::Unit => {}
                HirPatKind::Bind(lid) => {
                    binds.push((*lid, ty, expr));
                }
                HirPatKind::Int(n) => {
                    let lit = if *n == i64::MIN {
                        "(-9223372036854775807LL - 1)".to_string()
                    } else {
                        format!("{}LL", n)
                    };
                    conds.push(format!("(({}) == {})", expr, lit));
                }
                HirPatKind::Bool(b) => {
                    conds.push(format!("(({}) == {})", expr, if *b { "true" } else { "false" }));
                }
                HirPatKind::Str(s) => {
                    let g = self.intern_str_lit(s);
                    conds.push(format!("q_str_eq(({}), {})", expr, g));
                }
                HirPatKind::Variant { adt, variant_idx, fields } => {
                    conds.push(format!("(({}).tag == {}LL)", expr, variant_idx));
                    let HirAdt::Mono(mid) = *adt else {
                        continue;
                    };
                    let v = &self.prog.mono_adts[mid].variants[*variant_idx as usize];
                    for &(fidx, fp) in fields.iter().rev() {
                        let (sub_expr, sub_ty) = match &v.fields {
                            HirVariantFields::Tuple(ts) => {
                                (format!("({}).data.v{}._{}", expr, variant_idx, fidx), ts[fidx as usize])
                            }
                            HirVariantFields::Named(fs) => {
                                let f = &fs[fidx as usize];
                                (format!("({}).data.v{}.f_{}", expr, variant_idx, f.name), f.ty)
                            }
                            HirVariantFields::Unit => continue,
                        };
                        stack.push((fp, sub_expr, sub_ty));
                    }
                }
            }
        }
    }

    fn emit_binop_code(
        &self,
        op: BinOp,
        lty: TyId,
        lcode: &str,
        rty: TyId,
        rcode: &str,
        line: u32,
    ) -> String {
        let is_float = lty == self.prog.types.float || rty == self.prog.types.float;
        let is_str = lty == self.prog.types.str_ || rty == self.prog.types.str_;
        if is_str {
            return match op {
                BinOp::Add => format!("q_str_concat({}, {})", lcode, rcode),
                BinOp::Eq => format!("q_str_eq({}, {})", lcode, rcode),
                BinOp::NotEq => format!("(!q_str_eq({}, {}))", lcode, rcode),
                BinOp::Lt => format!("(q_str_cmp({}, {}) < 0)", lcode, rcode),
                BinOp::Le => format!("(q_str_cmp({}, {}) <= 0)", lcode, rcode),
                BinOp::Gt => format!("(q_str_cmp({}, {}) > 0)", lcode, rcode),
                BinOp::Ge => format!("(q_str_cmp({}, {}) >= 0)", lcode, rcode),
                _ => "0".to_string(),
            };
        }
        if is_float {
            let l = if lty == self.prog.types.int { format!("(double)({})", lcode) } else { lcode.to_string() };
            let r = if rty == self.prog.types.int { format!("(double)({})", rcode) } else { rcode.to_string() };
            return match op {
                BinOp::Add => format!("(({}) + ({}))", l, r),
                BinOp::Sub => format!("(({}) - ({}))", l, r),
                BinOp::Mul => format!("(({}) * ({}))", l, r),
                BinOp::Div => format!("(({}) / ({}))", l, r),
                BinOp::Rem => format!("fmod({}, {})", l, r),
                BinOp::Eq => format!("(({}) == ({}))", l, r),
                BinOp::NotEq => format!("(({}) != ({}))", l, r),
                BinOp::Lt => format!("(({}) < ({}))", l, r),
                BinOp::Le => format!("(({}) <= ({}))", l, r),
                BinOp::Gt => format!("(({}) > ({}))", l, r),
                BinOp::Ge => format!("(({}) >= ({}))", l, r),
                _ => "0.0".to_string(),
            };
        }
        if op == BinOp::Eq && (self.is_nominal(lty) || lty == self.prog.types.unit || lty == self.prog.types.json || matches!(self.prog.types.get(lty), TyKind::Array(_) | TyKind::Map(_, _))) {
            return self.emit_eq_expr(lty, lcode, rcode);
        }
        if op == BinOp::NotEq && (self.is_nominal(lty) || lty == self.prog.types.unit || lty == self.prog.types.json || matches!(self.prog.types.get(lty), TyKind::Array(_) | TyKind::Map(_, _))) {
            return format!("(!{})", self.emit_eq_expr(lty, lcode, rcode));
        }
        match op {
            BinOp::Add => format!("q_add_i({}, {}, {})", lcode, rcode, line),
            BinOp::Sub => format!("q_sub_i({}, {}, {})", lcode, rcode, line),
            BinOp::Mul => format!("q_mul_i({}, {}, {})", lcode, rcode, line),
            BinOp::Div => format!("q_div_i({}, {}, {})", lcode, rcode, line),
            BinOp::Rem => format!("q_rem_i({}, {}, {})", lcode, rcode, line),
            BinOp::Eq => format!("(({}) == ({}))", lcode, rcode),
            BinOp::NotEq => format!("(({}) != ({}))", lcode, rcode),
            BinOp::Lt => format!("(({}) < ({}))", lcode, rcode),
            BinOp::Le => format!("(({}) <= ({}))", lcode, rcode),
            BinOp::Gt => format!("(({}) > ({}))", lcode, rcode),
            BinOp::Ge => format!("(({}) >= ({}))", lcode, rcode),
            BinOp::And => format!("(({}) && ({}))", lcode, rcode),
            BinOp::Or => format!("(({}) || ({}))", lcode, rcode),
        }
    }

    fn emit_print_val(&mut self, v: &ExprVal) {
        match self.prog.types.get(v.ty) {
            TyKind::Str => self.line(&format!("q_print_str({});", v.code)),
            TyKind::Int => self.line(&format!("q_print_int({});", v.code)),
            TyKind::Float => self.line(&format!("q_print_float({});", v.code)),
            TyKind::Bool => self.line(&format!("q_print_bool({});", v.code)),
            TyKind::Unit => {
                let g = self.intern_str_lit("()");
                self.line(&format!("q_print_str({});", g));
            }
            TyKind::Json => {
                let s = self.fresh("js");
                self.line(&format!("QStr {} = q_json_stringify({}, false);", s, v.code));
                self.line(&format!("q_print_str({});", s));
                self.line(&format!("q_str_release({});", s));
            }
            _ => {
                let s = self.format_to_str(v);
                self.line(&format!("q_print_str({});", s));
                self.line(&format!("q_str_release({});", s));
            }
        }
    }

    fn format_to_str(&self, v: &ExprVal) -> String {
        match self.prog.types.get(v.ty) {
            TyKind::Str => self.retain_expr(v.ty, &v.code),
            TyKind::Int => format!("q_int_to_str({})", v.code),
            TyKind::Float => format!("q_float_to_str({})", v.code),
            TyKind::Bool => format!("q_bool_to_str({})", v.code),
            TyKind::Unit => "q_str_new(\"()\", 2)".to_string(),
            TyKind::Json => format!("q_json_stringify({}, false)", v.code),
            _ => "q_str_new(\"<value>\", 7)".to_string(),
        }
    }

    fn eval_args(&mut self, args: &[ExprId]) -> Option<Vec<ExprVal>> {
        let mut out = Vec::with_capacity(args.len());
        for (i, &a) in args.iter().enumerate() {
            let v = self.gen_expr(a);
            if v.ty == self.prog.types.never {
                return None;
            }
            // @h4-eval-materialize: a local's value cannot change if no
            // later argument mentions it (there are no globals/aliasing
            // writes), so only materialize when a later argument can touch it.
            let v = match v.is_local {
                Some(lid) if !self.args_mention_local_after(args, i + 1, lid) => v,
                _ => self.materialize_value(v),
            };
            out.push(v);
        }
        Some(out)
    }

    fn gen_builtin(&mut self, op: BuiltinOp, args: &[ExprId], ty: TyId, line: u32) -> ExprVal {
        let Some(vals) = self.eval_args(args) else {
            return ExprVal { code: "Q_UNIT".to_string(), ty: self.prog.types.never, temp: None, is_local: None };
        };
        let unit = ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None };
        match op {
            BuiltinOp::Print => {
                for v in &vals {
                    self.emit_print_val(v);
                }
                unit
            }
            BuiltinOp::Println => {
                for v in &vals {
                    self.emit_print_val(v);
                }
                self.line("q_println();");
                unit
            }
            BuiltinOp::Eprint => {
                for v in &vals {
                    match self.prog.types.get(v.ty) {
                        TyKind::Str => self.line(&format!("q_eprint_str({});", v.code)),
                        TyKind::Int => self.line(&format!("q_eprint_int({});", v.code)),
                        TyKind::Float => self.line(&format!("q_eprint_float({});", v.code)),
                        TyKind::Bool => self.line(&format!("q_eprint_bool({});", v.code)),
                        _ => {
                            let s = self.fresh("es");
                            self.line(&format!("QStr {} = {};", s, self.format_to_str(v)));
                            self.line(&format!("q_eprint_str({});", s));
                            self.line(&format!("q_str_release({});", s));
                        }
                    }
                }
                self.line("q_eprintln();");
                unit
            }
            BuiltinOp::Assert => {
                let cond = &vals[0];
                if vals.len() >= 2 {
                    self.line(&format!("if (QUILL_UNLIKELY(!({}))) q_panic({}, {});", cond.code, vals[1].code, line));
                } else {
                    self.line(&format!("if (QUILL_UNLIKELY(!({}))) q_panic_c(\"assertion failed\", {});", cond.code, line));
                }
                unit
            }
            BuiltinOp::Panic => {
                if let Some(v) = vals.first() {
                    self.line(&format!("q_panic({}, {});", v.code, line));
                } else {
                    self.line(&format!("q_panic_c(\"panic\", {});", line));
                }
                ExprVal { code: "Q_UNIT".to_string(), ty: self.prog.types.never, temp: None, is_local: None }
            }
            BuiltinOp::Exit => {
                self.line(&format!("q_exit({});", vals[0].code));
                ExprVal { code: "Q_UNIT".to_string(), ty: self.prog.types.never, temp: None, is_local: None }
            }
            BuiltinOp::ReadLine => {
                let tidx = self.new_temp(ty, "q_read_line()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            BuiltinOp::Args => {
                let tidx = self.new_temp(ty, "q_args_arr()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            BuiltinOp::ClockMs => ExprVal { code: "q_clock_ms()".to_string(), ty, temp: None, is_local: None },
            BuiltinOp::Int => {
                let v = &vals[0];
                let code = match self.prog.types.get(v.ty) {
                    TyKind::Int => v.code.clone(),
                    TyKind::Float => format!("q_f2i({}, {})", v.code, line),
                    TyKind::Bool => format!("(int64_t)({})", v.code),
                    TyKind::Str => format!("q_parse_int({})", v.code),
                    _ => "0".to_string(),
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            BuiltinOp::Float => {
                let v = &vals[0];
                let code = match self.prog.types.get(v.ty) {
                    TyKind::Float => v.code.clone(),
                    TyKind::Int => format!("(double)({})", v.code),
                    TyKind::Str => format!("q_parse_float({})", v.code),
                    _ => "0.0".to_string(),
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            BuiltinOp::Str => {
                let code = self.format_to_str(&vals[0]);
                let tidx = self.new_temp(ty, &code);
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            BuiltinOp::Len => {
                let v = &vals[0];
                let code = match self.prog.types.get(v.ty) {
                    TyKind::Str => format!("({})->len", v.code),
                    TyKind::Array(_) => format!("({})->len", v.code),
                    TyKind::Map(_, _) => format!("q_map_len({})", v.code),
                    TyKind::Json => format!("q_json_len({})", v.code),
                    _ => "0".to_string(),
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            BuiltinOp::Abs => {
                let v = &vals[0];
                let code = if v.ty == self.prog.types.float {
                    format!("q_abs_f({})", v.code)
                } else {
                    format!("q_abs_i({}, {})", v.code, line)
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            BuiltinOp::Min => {
                let code = if ty == self.prog.types.float {
                    format!("q_min_f({}, {})", vals[0].code, vals[1].code)
                } else {
                    format!("q_min_i({}, {})", vals[0].code, vals[1].code)
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            BuiltinOp::Max => {
                let code = if ty == self.prog.types.float {
                    format!("q_max_f({}, {})", vals[0].code, vals[1].code)
                } else {
                    format!("q_max_i({}, {})", vals[0].code, vals[1].code)
                };
                ExprVal { code, ty, temp: None, is_local: None }
            }
            BuiltinOp::Sqrt => ExprVal { code: format!("sqrt((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Pow => ExprVal { code: format!("pow((double)({}), (double)({}))", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            BuiltinOp::Floor => ExprVal { code: format!("floor((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Ceil => ExprVal { code: format!("ceil((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Round => ExprVal { code: format!("round((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Sin => ExprVal { code: format!("sin((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Cos => ExprVal { code: format!("cos((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Tan => ExprVal { code: format!("tan((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Log => ExprVal { code: format!("log((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::Exp => ExprVal { code: format!("exp((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            BuiltinOp::ReadFile => {
                let ok_c = self.fresh("ok");
                let s_c = self.fresh("rf");
                self.line(&format!("bool {} = false;", ok_c));
                self.line(&format!("QStr {} = q_read_file({}, &{});", s_c, vals[0].code, ok_c));
                self.line(&format!("if (!{}) {{ q_str_release({}); {} = q_empty_str; }}", ok_c, s_c, s_c));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: s_c.clone(), ty, moved: false });
                ExprVal { code: s_c, ty, temp: Some(tidx), is_local: None }
            }
            BuiltinOp::WriteFile => ExprVal { code: format!("q_write_file({}, {})", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            BuiltinOp::Random => ExprVal { code: format!("q_random_i64({}, {})", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
        }
    }

    fn gen_stdlib(&mut self, op: StdlibOp, args: &[ExprId], ty: TyId, line: u32) -> ExprVal {
        let Some(vals) = self.eval_args(args) else {
            return ExprVal { code: "Q_UNIT".to_string(), ty: self.prog.types.never, temp: None, is_local: None };
        };
        let unit = ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None };
        match op {
            StdlibOp::MathPi => ExprVal { code: "3.14159265358979323846".to_string(), ty, temp: None, is_local: None },
            StdlibOp::MathE => ExprVal { code: "2.71828182845904523536".to_string(), ty, temp: None, is_local: None },
            StdlibOp::MathAbs => ExprVal {
                code: if ty == self.prog.types.float { format!("q_abs_f({})", vals[0].code) } else { format!("q_abs_i({}, {})", vals[0].code, line) },
                ty, temp: None, is_local: None,
            },
            StdlibOp::MathMin => ExprVal {
                code: if ty == self.prog.types.float { format!("q_min_f({}, {})", vals[0].code, vals[1].code) } else { format!("q_min_i({}, {})", vals[0].code, vals[1].code) },
                ty, temp: None, is_local: None,
            },
            StdlibOp::MathMax => ExprVal {
                code: if ty == self.prog.types.float { format!("q_max_f({}, {})", vals[0].code, vals[1].code) } else { format!("q_max_i({}, {})", vals[0].code, vals[1].code) },
                ty, temp: None, is_local: None,
            },
            StdlibOp::MathSqrt => ExprVal { code: format!("sqrt((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathPow => ExprVal { code: format!("pow((double)({}), (double)({}))", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            StdlibOp::MathFloor => ExprVal { code: format!("floor((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathCeil => ExprVal { code: format!("ceil((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathRound => ExprVal { code: format!("round((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathSin => ExprVal { code: format!("sin((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathCos => ExprVal { code: format!("cos((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathTan => ExprVal { code: format!("tan((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathLog => ExprVal { code: format!("log((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathLog2 => ExprVal { code: format!("log2((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathLog10 => ExprVal { code: format!("log10((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathExp => ExprVal { code: format!("exp((double)({}))", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::MathAtan2 => ExprVal { code: format!("atan2((double)({}), (double)({}))", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            StdlibOp::JsonParse => {
                let tidx = self.new_temp(ty, &format!("q_json_parse({})", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonTryParse => {
                let out_c = self.fresh("jtr");
                let err_c = self.fresh("je");
                let val_c = self.fresh("jv");
                self.line(&format!("QStr {} = NULL;", err_c));
                self.line(&format!("QJson *{} = q_json_try_parse({}, &{});", val_c, vals[0].code, err_c));
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!(
                    "if ({}) {{ {}.tag = 1LL; {}.data.v1._0 = {}; }} else {{ {}.tag = 0LL; {}.data.v0._0 = {}; }}",
                    err_c, out_c, out_c, err_c, out_c, out_c, val_c
                ));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonIsValid => ExprVal {
                code: format!("q_json_is_valid({})", vals[0].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::JsonStringify => {
                let tidx = self.new_temp(ty, &format!("q_json_stringify({}, false)", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonNull => {
                let tidx = self.new_temp(ty, "q_json_nullv()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonBool => {
                let tidx = self.new_temp(ty, &format!("q_json_boolv({})", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonInt => {
                let tidx = self.new_temp(ty, &format!("q_json_intv({})", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonFloat => {
                let tidx = self.new_temp(ty, &format!("q_json_floatv((double)({}))", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonStr => {
                let owned = self.take_owned(vals[0].clone());
                let tidx = self.new_temp(ty, &format!("q_json_strv({})", owned));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonArray => {
                let tidx = self.new_temp(ty, "q_json_arrv()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::JsonObject => {
                let tidx = self.new_temp(ty, "q_json_objv()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::FsTryRead => {
                let out_c = self.fresh("rtr");
                let err_c = self.fresh("re");
                let val_c = self.fresh("rv");
                self.line(&format!("QStr {} = NULL;", err_c));
                self.line(&format!("QStr {} = q_try_read_file({}, &{});", val_c, vals[0].code, err_c));
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!(
                    "if ({}) {{ {}.tag = 1LL; {}.data.v1._0 = {}; }} else {{ {}.tag = 0LL; {}.data.v0._0 = {}; }}",
                    err_c, out_c, out_c, err_c, out_c, out_c, val_c
                ));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::FsRead => {
                let ok_c = self.fresh("ok");
                let s_c = self.fresh("rf");
                self.line(&format!("bool {} = false;", ok_c));
                self.line(&format!("QStr {} = q_read_file({}, &{});", s_c, vals[0].code, ok_c));
                self.line(&format!("if (!{}) {{ q_str_release({}); {} = q_empty_str; }}", ok_c, s_c, s_c));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: s_c.clone(), ty, moved: false });
                ExprVal { code: s_c, ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::FsWrite => ExprVal { code: format!("q_write_file({}, {})", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            StdlibOp::FsWriteAtomic => ExprVal { code: format!("q_write_file_atomic({}, {})", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            StdlibOp::FsAppend => ExprVal { code: format!("q_fs_append({}, {})", vals[0].code, vals[1].code), ty, temp: None, is_local: None },
            StdlibOp::FsExists => ExprVal { code: format!("q_fs_exists({})", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::FsIsDir => ExprVal { code: format!("q_fs_is_dir({})", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::FsIsSymlink => ExprVal { code: format!("q_fs_is_symlink({})", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::FsRemove => ExprVal { code: format!("q_fs_remove({})", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::FsMkdir => ExprVal { code: format!("q_fs_mkdir({})", vals[0].code), ty, temp: None, is_local: None },
            StdlibOp::FsListDir => {
                let tidx = self.new_temp(ty, &format!("q_fs_list_dir({})", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::OsArgs => {
                let tidx = self.new_temp(ty, "q_args_arr()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::OsEnv => {
                let tidx = self.new_temp(ty, &format!("q_getenv({})", vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::OsCwd => {
                let tidx = self.new_temp(ty, "q_os_cwd()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::OsPlatform => {
                let tidx = self.new_temp(ty, "q_os_platform()");
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::OsExit => {
                self.line(&format!("q_exit({});", vals[0].code));
                ExprVal { code: "Q_UNIT".to_string(), ty: self.prog.types.never, temp: None, is_local: None }
            }
            StdlibOp::OsSleepMs | StdlibOp::TimeSleepMs => {
                self.line(&format!("q_sleep_ms({});", vals[0].code));
                unit
            }
            StdlibOp::TimeClockMs => ExprVal { code: "q_clock_ms()".to_string(), ty, temp: None, is_local: None },
            StdlibOp::TimeUnix => ExprVal { code: "q_now_unix()".to_string(), ty, temp: None, is_local: None },
            StdlibOp::ThreadJoin => ExprVal {
                code: format!("q_thread_join({})", vals[0].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetTcpConnect => ExprVal {
                code: format!("q_tcp_connect({}, {})", vals[0].code, vals[1].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetTcpConnectTimeout => ExprVal {
                code: format!("q_tcp_connect_timeout({}, {}, {})", vals[0].code, vals[1].code, vals[2].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetTcpListen => ExprVal {
                code: format!("q_tcp_listen({})", vals[0].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetTcpListenShared => ExprVal {
                code: format!("q_tcp_listen_shared({})", vals[0].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetAccept => ExprVal {
                code: format!("q_net_accept({})", vals[0].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetSend => ExprVal {
                code: format!("q_net_send({}, {})", vals[0].code, vals[1].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetRecv => {
                let tidx = self.new_temp(ty, &format!("q_net_recv({}, {})", vals[0].code, vals[1].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::NetTryRecv => {
                let out_c = self.fresh("ntr");
                let err_c = self.fresh("ne");
                let val_c = self.fresh("nv");
                self.line(&format!("QStr {} = NULL;", err_c));
                self.line(&format!("QStr {} = q_net_try_recv({}, {}, &{});", val_c, vals[0].code, vals[1].code, err_c));
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!(
                    "if ({}) {{ {}.tag = 1LL; {}.data.v1._0 = {}; }} else {{ {}.tag = 0LL; {}.data.v0._0 = {}; }}",
                    err_c, out_c, out_c, err_c, out_c, out_c, val_c
                ));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::NetSetNonblocking => ExprVal {
                code: format!("q_net_set_nonblocking({}, {})", vals[0].code, vals[1].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetTrySend => {
                let out_c = self.fresh("nts");
                let err_c = self.fresh("nse");
                let val_c = self.fresh("nsv");
                self.line(&format!("QStr {} = NULL;", err_c));
                self.line(&format!("int64_t {} = q_net_try_send({}, {}, &{});", val_c, vals[0].code, vals[1].code, err_c));
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!(
                    "if ({}) {{ {}.tag = 1LL; {}.data.v1._0 = {}; }} else {{ {}.tag = 0LL; {}.data.v0._0 = {}; }}",
                    err_c, out_c, out_c, err_c, out_c, out_c, val_c
                ));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::NetPollRead | StdlibOp::NetPollWrite => {
                let fn_name = if op == StdlibOp::NetPollRead { "q_net_poll_read" } else { "q_net_poll_write" };
                let tidx = self.new_temp(ty, &format!("{}({}, {})", fn_name, vals[0].code, vals[1].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            StdlibOp::NetSetTimeout => ExprVal {
                code: format!("q_net_set_timeout({}, {})", vals[0].code, vals[1].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetShutdown => ExprVal {
                code: format!("q_net_shutdown({}, {})", vals[0].code, vals[1].code),
                ty,
                temp: None,
                is_local: None,
            },
            StdlibOp::NetClose => {
                self.line(&format!("q_net_close({});", vals[0].code));
                unit
            }
        }
    }

    /// Whether `v` is a trivial non-owned atom that needs no snapshot copy:
    /// constants and compiler-generated locals (`_t_N`, `_blk_*`, `_qs_*`, ...).
    /// Conservative: unknown shapes return `false`, so callers materialize them.
    fn is_material_atom(&self, v: &ExprVal) -> bool {
        if v.temp.is_some() || v.is_local.is_some() {
            return false;
        }
        let c = v.code.trim();
        if c.is_empty() {
            return false;
        }
        if c.starts_with('_') {
            return true;
        }
        matches!(
            c,
            "true"
                | "false"
                | "Q_UNIT"
                | "NULL"
                | "q_empty_str"
                | "NAN"
                | "INFINITY"
                | "(-INFINITY)"
        ) || looks_like_int_literal(c)
            || looks_like_float_literal(c)
    }

    /// Snapshot a value so later evaluation (e.g. an assignment RHS that
    /// reassigns the source) cannot change what is observed. Owned values are
    /// retained into a registered temp (released by the normal statement
    /// flush); interned string literals are skipped. Non-owned atoms are
    /// returned unchanged, anything else is copied into a fresh C local.
    fn materialize_value(&mut self, v: ExprVal) -> ExprVal {
        if v.temp.is_some() {
            return v;
        }
        if self.is_owned(v.ty) {
            let c = v.code.trim();
            if c == "q_empty_str" || c.starts_with("_qs_") {
                return v;
            }
            let retained = self.retain_expr(v.ty, &v.code);
            let tidx = self.new_temp(v.ty, &retained);
            ExprVal {
                code: self.temps[tidx].cname.clone(),
                ty: v.ty,
                temp: Some(tidx),
                is_local: None,
            }
        } else if self.is_material_atom(&v) {
            v
        } else {
            let snap = self.fresh("mv");
            self.line(&format!("{} {} = {};", self.ctype(v.ty), snap, v.code));
            ExprVal { code: snap, ty: v.ty, temp: None, is_local: None }
        }
    }

    /// Whether `code` is itself an addressable C lvalue (local/temp/literal).
    fn is_addressable_code(code: &str) -> bool {
        let c = code.trim();
        c.starts_with('_') || c.starts_with("v_") || c == "q_empty_str"
    }

    /// Capture a method receiver's value before argument evaluation so that
    /// arguments which mutate the receiver's source local/field/index cannot
    /// change what the method body observes.
    ///
    /// Receivers already materialized in a compiler temporary (owned field /
    /// index access, block, calls, etc.) are stable snapshots and are returned
    /// unchanged, preserving move-out of owned temporary receivers. Raw
    /// receivers are snapshotted: owned types are retained into a new owned
    /// temp (keeping the value alive while arguments run, and released on the
    /// normal temp-flush path), while non-owned scalars are copied into a
    /// plain C local. `is_local` is cleared because the snapshot is no longer
    /// an alias of the source local.
    fn snapshot_receiver(&mut self, rv: ExprVal) -> ExprVal {
        if rv.temp.is_some() {
            return rv;
        }
        if self.is_owned(rv.ty) {
            let retained = self.retain_expr(rv.ty, &rv.code);
            let tidx = self.new_temp(rv.ty, &retained);
            ExprVal {
                code: self.temps[tidx].cname.clone(),
                ty: rv.ty,
                temp: Some(tidx),
                is_local: None,
            }
        } else {
            let snap = self.fresh("snap");
            self.line(&format!("{} {} = {};", self.ctype(rv.ty), snap, rv.code));
            ExprVal { code: snap, ty: rv.ty, temp: None, is_local: None }
        }
    }

    fn gen_method(&mut self, recv: ExprId, op: MethodOp, args: &[ExprId], ty: TyId, line: u32) -> ExprVal {
        let rv = self.gen_expr(recv);
        if rv.ty == self.prog.types.never {
            return rv;
        }
        // Only snapshot the receiver when a later argument could observe or
        // change it. Quill has no globals, so if no argument mentions the
        // receiver's local, its value cannot change while arguments run.
        let receiver_is_stable = match rv.is_local {
            Some(lid) => !args.iter().any(|&a| self.expr_mentions_local(a, lid)),
            None => false,
        };
        let rv = if receiver_is_stable { rv } else { self.snapshot_receiver(rv) };
        let Some(vals) = self.eval_args(args) else {
            return ExprVal { code: "Q_UNIT".to_string(), ty: self.prog.types.never, temp: None, is_local: None };
        };
        let unit = ExprVal { code: "Q_UNIT".to_string(), ty, temp: None, is_local: None };
        let rc = &rv.code;
        match op {
            // str
            MethodOp::StrLen => ExprVal { code: format!("({})->len", rc), ty, temp: None, is_local: None },
            MethodOp::StrIsEmpty => ExprVal { code: format!("(({})->len == 0)", rc), ty, temp: None, is_local: None },
            MethodOp::StrTrim => {
                let tidx = self.new_temp(ty, &format!("q_str_trim({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrTrimStart => {
                let tidx = self.new_temp(ty, &format!("q_str_trim_start({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrTrimEnd => {
                let tidx = self.new_temp(ty, &format!("q_str_trim_end({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrUpper => {
                let tidx = self.new_temp(ty, &format!("q_str_upper({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrLower => {
                let tidx = self.new_temp(ty, &format!("q_str_lower({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrFind => ExprVal { code: format!("q_str_find({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::StrContains => ExprVal { code: format!("(q_str_find({}, {}) >= 0)", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::StrStartsWith => ExprVal { code: format!("q_str_starts({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::StrEndsWith => ExprVal { code: format!("q_str_ends({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::StrReplace => {
                let tidx = self.new_temp(ty, &format!("q_str_replace({}, {}, {})", rc, vals[0].code, vals[1].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrRepeat => {
                let tidx = self.new_temp(ty, &format!("q_str_repeat({}, {})", rc, vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrSlice => {
                let tidx = self.new_temp(ty, &format!("q_str_slice({}, {}, {})", rc, vals[0].code, vals[1].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrCharAt => {
                let tidx = self.new_temp(ty, &format!("q_str_char({}, {})", rc, vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrSplit => {
                let tidx = self.new_temp(ty, &format!("q_str_split({}, {})", rc, vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrChars => {
                let tidx = self.new_temp(ty, &format!("q_str_chars({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrCharLen => ExprVal { code: format!("q_str_char_len({})", rc), ty, temp: None, is_local: None },
            MethodOp::StrLines => {
                let nl = self.intern_str_lit("\n");
                let tidx = self.new_temp(ty, &format!("q_str_split({}, {})", rc, nl));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::StrToInt => ExprVal { code: format!("q_parse_int({})", rc), ty, temp: None, is_local: None },
            MethodOp::StrToFloat => ExprVal { code: format!("q_parse_float({})", rc), ty, temp: None, is_local: None },
            MethodOp::StrToStr => {
                let tidx = self.new_temp(ty, &self.retain_expr(ty, rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            // Array
            // Hoisted root locals are zero-initialized to NULL so early exits
            // can release/skip them safely; an `ensures` may observe them
            // before their declaration runs, so length checks must be
            // NULL-safe (an uninitialized array reads as empty).
            MethodOp::ArrLen => {
                let av = self.fresh("arr");
                self.line(&format!("{} {} = {};", self.ctype(rv.ty), av, rc));
                ExprVal { code: format!("({} ? {}->len : 0)", av, av), ty, temp: None, is_local: None }
            }
            MethodOp::ArrIsEmpty => {
                let av = self.fresh("arr");
                self.line(&format!("{} {} = {};", self.ctype(rv.ty), av, rc));
                ExprVal { code: format!("(!{} || {}->len == 0)", av, av), ty, temp: None, is_local: None }
            }
            MethodOp::ArrPush => {
                let TyKind::Array(ety) = *self.prog.types.get(rv.ty) else { return unit };
                let val = self.coerce_owned(vals[0].clone(), ety, &[]);
                let ptr = self.value_ptr(ety, &val);
                self.line(&format!("q_arr_push_raw({}, {});", rc, ptr));
                unit
            }
            MethodOp::ArrPop => {
                let out_c = self.fresh("pop");
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!("q_arr_pop_raw({}, &{});", rc, out_c));
                if self.is_owned(ty) {
                    let tidx = self.temps.len();
                    self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                    ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: out_c, ty, temp: None, is_local: None }
                }
            }
            MethodOp::ArrGet => {
                let acc = format!("(*({} *)q_arr_at_raw({}, {}))", self.ctype(ty), rc, vals[0].code);
                if self.is_owned(ty) {
                    let tidx = self.new_temp(ty, &self.retain_expr(ty, &acc));
                    ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: acc, ty, temp: None, is_local: None }
                }
            }
            MethodOp::ArrFirst => {
                let acc = format!("(*({} *)q_arr_at_raw({}, 0))", self.ctype(ty), rc);
                if self.is_owned(ty) {
                    let tidx = self.new_temp(ty, &self.retain_expr(ty, &acc));
                    ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: acc, ty, temp: None, is_local: None }
                }
            }
            MethodOp::ArrLast => {
                let acc = format!("(*({} *)q_arr_at_raw({}, ({})->len - 1))", self.ctype(ty), rc, rc);
                if self.is_owned(ty) {
                    let tidx = self.new_temp(ty, &self.retain_expr(ty, &acc));
                    ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: acc, ty, temp: None, is_local: None }
                }
            }
            MethodOp::ArrClear => {
                self.line(&format!("q_arr_clear({});", rc));
                unit
            }
            MethodOp::ArrReserve => {
                self.line(&format!("q_arr_reserve({}, {});", rc, vals[0].code));
                unit
            }
            MethodOp::ArrCopy => {
                let tidx = self.new_temp(ty, &format!("q_arr_copy({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::ArrSlice => {
                let tidx = self.new_temp(ty, &format!("q_arr_slice({}, {}, {})", rc, vals[0].code, vals[1].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::ArrJoin => {
                let tidx = self.new_temp(ty, &format!("q_str_join_arr({}, {})", vals[0].code, rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::ArrSort => {
                let TyKind::Array(ety) = *self.prog.types.get(rv.ty) else { return unit };
                let cmp = if ety == self.prog.types.int {
                    "qcmp_i64"
                } else if ety == self.prog.types.float {
                    "qcmp_f64"
                } else {
                    "qcmp_str"
                };
                self.line(&format!("q_arr_sort_raw({}, {});", rc, cmp));
                unit
            }
            MethodOp::ArrReverse => {
                let a = self.fresh("ra");
                let b = self.fresh("rb");
                let tmp = self.fresh("rtmp");
                let TyKind::Array(ety) = *self.prog.types.get(rv.ty) else { return unit };
                let cty = self.ctype(ety);
                self.line(&format!("for (int64_t {} = 0, {} = ({})->len - 1; {} < {}; {}++, {}--) {{", a, b, rc, a, b, a, b));
                self.indent += 1;
                self.line(&format!("{} {} = (({} *)({})->data)[{}];", cty, tmp, cty, rc, a));
                self.line(&format!("(({} *)({})->data)[{}] = (({} *)({})->data)[{}];", cty, rc, a, cty, rc, b));
                self.line(&format!("(({} *)({})->data)[{}] = {};", cty, rc, b, tmp));
                self.indent -= 1;
                self.line("}");
                unit
            }
            MethodOp::ArrIndexOf | MethodOp::ArrContains => {
                let TyKind::Array(ety) = *self.prog.types.get(rv.ty) else {
                    return ExprVal { code: "false".to_string(), ty, temp: None, is_local: None };
                };
                let is_contains = op == MethodOp::ArrContains;
                let res = self.fresh("idx");
                let i = self.fresh("i");
                self.line(&format!("{} {} = {};", self.ctype(ty), res, if is_contains { "false" } else { "-1" }));
                let target_c = self.fresh("tgt");
                self.line(&format!("{} {} = {};", self.ctype(ety), target_c, vals[0].code));
                self.line(&format!("for (int64_t {} = 0; {} < ({})->len; {}++) {{", i, i, rc, i));
                self.indent += 1;
                let elem = format!("(({} *)({})->data)[{}]", self.ctype(ety), rc, i);
                let eq = self.emit_eq_expr(ety, &elem, &target_c);
                self.line(&format!("if ({}) {{ {} = {}; break; }}", eq, res, if is_contains { "true".to_string() } else { i.clone() }));
                self.indent -= 1;
                self.line("}");
                ExprVal { code: res, ty, temp: None, is_local: None }
            }
            MethodOp::ArrRemove => {
                let out_c = self.fresh("rm");
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!("q_arr_remove_raw({}, {}, &{});", rc, vals[0].code, out_c));
                if self.is_owned(ty) {
                    let tidx = self.temps.len();
                    self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                    ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: out_c, ty, temp: None, is_local: None }
                }
            }
            MethodOp::ArrInsert => {
                let TyKind::Array(ety) = *self.prog.types.get(rv.ty) else { return unit };
                let val = self.coerce_owned(vals[1].clone(), ety, &[]);
                let ptr = self.value_ptr(ety, &val);
                self.line(&format!("q_arr_insert_raw({}, {}, {});", rc, vals[0].code, ptr));
                unit
            }
            // Map
            MethodOp::MapLen => ExprVal { code: format!("q_map_len({})", rc), ty, temp: None, is_local: None },
            MethodOp::MapIsEmpty => ExprVal { code: format!("(q_map_len({}) == 0)", rc), ty, temp: None, is_local: None },
            MethodOp::MapHas => {
                let TyKind::Map(kty, _) = *self.prog.types.get(rv.ty) else {
                    return ExprVal { code: "false".to_string(), ty, temp: None, is_local: None };
                };
                if self.is_int_int_map(rv.ty) {
                    return ExprVal {
                        code: format!("q_map_has_ii({}, {})", rc, vals[0].code),
                        ty,
                        temp: None,
                        is_local: None,
                    };
                }
                let kptr = self.value_ptr(kty, &vals[0].code);
                ExprVal { code: format!("q_map_has_raw({}, {})", rc, kptr), ty, temp: None, is_local: None }
            }
            MethodOp::MapGet => {
                let TyKind::Map(kty, vty) = *self.prog.types.get(rv.ty) else {
                    return ExprVal { code: self.zero_expr(ty), ty, temp: None, is_local: None };
                };
                let out_c = self.fresh("mg");
                self.line(&format!("{} {} = {};", self.ctype(vty), out_c, self.zero_expr(vty)));
                if self.is_int_int_map(rv.ty) {
                    self.line(&format!(
                        "if (QUILL_UNLIKELY(!q_map_get_ii({}, {}, &{}))) q_panic_c(\"key not found\", {});",
                        rc, vals[0].code, out_c, line
                    ));
                } else {
                    let kptr = self.value_ptr(kty, &vals[0].code);
                    self.line(&format!("if (QUILL_UNLIKELY(!q_map_get_raw({}, {}, &{}))) q_panic_c(\"key not found\", {});", rc, kptr, out_c, line));
                }
                if self.is_owned(vty) {
                    let retained = self.retain_expr(vty, &out_c);
                    let tidx = self.new_temp(vty, &retained);
                    ExprVal { code: self.temps[tidx].cname.clone(), ty: vty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: out_c, ty: vty, temp: None, is_local: None }
                }
            }
            MethodOp::MapGetOr => {
                let TyKind::Map(kty, vty) = *self.prog.types.get(rv.ty) else {
                    return ExprVal { code: self.zero_expr(ty), ty, temp: None, is_local: None };
                };
                let out_c = self.fresh("mgo");
                self.line(&format!("{} {} = {};", self.ctype(vty), out_c, self.zero_expr(vty)));
                if self.is_int_int_map(rv.ty) {
                    self.line(&format!("if (q_map_get_ii({}, {}, &{})) {{", rc, vals[0].code, out_c));
                } else {
                    let kptr = self.value_ptr(kty, &vals[0].code);
                    self.line(&format!("if (q_map_get_raw({}, {}, &{})) {{", rc, kptr, out_c));
                }
                self.indent += 1;
                if let Some(rc_expr) = self.retain_call(vty, &out_c) {
                    self.line(&format!("{} = {};", out_c, rc_expr));
                }
                self.indent -= 1;
                self.line("} else {");
                self.indent += 1;
                let dv = if vals[1].ty == self.prog.types.int && vty == self.prog.types.float {
                    format!("(double)({})", vals[1].code)
                } else {
                    self.retain_expr(vty, &vals[1].code)
                };
                self.line(&format!("{} = {};", out_c, dv));
                self.indent -= 1;
                self.line("}");
                if self.is_owned(vty) {
                    let tidx = self.temps.len();
                    self.temps.push(Temp { cname: out_c.clone(), ty: vty, moved: false });
                    ExprVal { code: out_c, ty: vty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: out_c, ty: vty, temp: None, is_local: None }
                }
            }
            MethodOp::MapSet => {
                let TyKind::Map(kty, vty) = *self.prog.types.get(rv.ty) else { return unit };
                if self.is_int_int_map(rv.ty) {
                    self.line(&format!("q_map_set_ii({}, {}, {});", rc, vals[0].code, vals[1].code));
                    return unit;
                }
                let kptr = self.value_ptr(kty, &vals[0].code);
                let vcode = if vals[1].ty == self.prog.types.int && vty == self.prog.types.float {
                    format!("(double)({})", vals[1].code)
                } else {
                    vals[1].code.clone()
                };
                let vptr = self.value_ptr(vty, &vcode);
                self.line(&format!("q_map_set_raw({}, {}, {});", rc, kptr, vptr));
                unit
            }
            MethodOp::MapRemove => {
                let TyKind::Map(kty, _) = *self.prog.types.get(rv.ty) else { return ExprVal { code: "false".to_string(), ty, temp: None, is_local: None } };
                if self.is_int_int_map(rv.ty) {
                    return ExprVal {
                        code: format!("q_map_del_ii({}, {})", rc, vals[0].code),
                        ty,
                        temp: None,
                        is_local: None,
                    };
                }
                let kptr = self.value_ptr(kty, &vals[0].code);
                ExprVal { code: format!("q_map_del_raw({}, {})", rc, kptr), ty, temp: None, is_local: None }
            }
            MethodOp::MapClear => {
                self.line(&format!("q_map_clear({});", rc));
                unit
            }
            MethodOp::MapReserve => {
                self.line(&format!("q_map_reserve({}, {});", rc, vals[0].code));
                unit
            }
            MethodOp::MapKeys => {
                let TyKind::Array(kty) = *self.prog.types.get(ty) else {
                    return ExprVal { code: "NULL".to_string(), ty, temp: None, is_local: None };
                };
                let arr_c = self.fresh("mk");
                self.line(&format!("QArr *{} = q_arr_new(sizeof({}), {});", arr_c, self.ctype(kty), self.type_kind(kty)));
                self.emit_set_arr_hooks(&arr_c, kty);
                self.line(&format!("q_map_keys_into({}, {});", rc, arr_c));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: arr_c.clone(), ty, moved: false });
                ExprVal { code: arr_c, ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::MapValues => {
                let TyKind::Array(vty) = *self.prog.types.get(ty) else {
                    return ExprVal { code: "NULL".to_string(), ty, temp: None, is_local: None };
                };
                let arr_c = self.fresh("mv");
                self.line(&format!("QArr *{} = q_arr_new(sizeof({}), {});", arr_c, self.ctype(vty), self.type_kind(vty)));
                self.emit_set_arr_hooks(&arr_c, vty);
                self.line(&format!("q_map_vals_into({}, {});", rc, arr_c));
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: arr_c.clone(), ty, moved: false });
                ExprVal { code: arr_c, ty, temp: Some(tidx), is_local: None }
            }
            // Json
            MethodOp::JsonKind => {
                let tidx = self.new_temp(ty, &format!("q_json_kind_name({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::JsonIsNull => ExprVal { code: format!("q_json_is_null({})", rc), ty, temp: None, is_local: None },
            MethodOp::JsonLen => ExprVal { code: format!("q_json_len({})", rc), ty, temp: None, is_local: None },
            MethodOp::JsonAsInt => ExprVal { code: format!("q_json_as_int({})", rc), ty, temp: None, is_local: None },
            MethodOp::JsonAsFloat => ExprVal { code: format!("q_json_as_float({})", rc), ty, temp: None, is_local: None },
            MethodOp::JsonAsBool => ExprVal { code: format!("q_json_as_bool({})", rc), ty, temp: None, is_local: None },
            MethodOp::JsonAsStr => {
                let tidx = self.new_temp(ty, &format!("q_json_as_str({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::JsonGet => {
                let tidx = self.new_temp(ty, &format!("q_json_get({}, {})", rc, vals[0].code));
                self.line(&format!(
                    "if (!{}) q_panic_c(\"json key not found\", {});",
                    self.temps[tidx].cname, line
                ));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::JsonGetOr => {
                let g = self.fresh("jg");
                self.line(&format!("QJson *{} = q_json_get({}, {});", g, rc, vals[0].code));
                self.line(&format!("if (!{}) {{", g));
                self.indent += 1;
                let fallback = self.retain_expr(ty, &vals[1].code);
                self.line(&format!("{} = {};", g, fallback));
                self.indent -= 1;
                self.line("}");
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: g.clone(), ty, moved: false });
                ExprVal { code: g, ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::JsonHas => ExprVal { code: format!("q_json_has({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::JsonAt => {
                let tidx = self.new_temp(ty, &format!("q_json_at({}, {})", rc, vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::JsonSet => {
                let val = self.take_owned(vals[1].clone());
                self.line(&format!("q_json_obj_set({}, {}, {});", rc, vals[0].code, val));
                unit
            }
            MethodOp::JsonPush => {
                let val = self.take_owned(vals[0].clone());
                self.line(&format!("q_json_arr_push({}, {});", rc, val));
                unit
            }
            MethodOp::JsonStringify => {
                let tidx = self.new_temp(ty, &format!("q_json_stringify({}, false)", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::JsonPretty => {
                let tidx = self.new_temp(ty, &format!("q_json_stringify({}, true)", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            // int
            MethodOp::IntAbs => ExprVal { code: format!("q_abs_i({}, {})", rc, line), ty, temp: None, is_local: None },
            MethodOp::IntToStr => {
                let tidx = self.new_temp(ty, &format!("q_int_to_str({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::IntToFloat => ExprVal { code: format!("(double)({})", rc), ty, temp: None, is_local: None },
            MethodOp::IntMin => ExprVal { code: format!("q_min_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntMax => ExprVal { code: format!("q_max_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntWrappingAdd => ExprVal { code: format!("q_wrapping_add_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntWrappingSub => ExprVal { code: format!("q_wrapping_sub_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntWrappingMul => ExprVal { code: format!("q_wrapping_mul_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntSaturatingAdd => ExprVal { code: format!("q_saturating_add_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntSaturatingSub => ExprVal { code: format!("q_saturating_sub_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            MethodOp::IntSaturatingMul => ExprVal { code: format!("q_saturating_mul_i({}, {})", rc, vals[0].code), ty, temp: None, is_local: None },
            // float
            MethodOp::FloatAbs => ExprVal { code: format!("q_abs_f({})", rc), ty, temp: None, is_local: None },
            MethodOp::FloatToInt => ExprVal { code: format!("q_f2i({}, {})", rc, line), ty, temp: None, is_local: None },
            MethodOp::FloatToStr => {
                let tidx = self.new_temp(ty, &format!("q_float_to_str({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            MethodOp::FloatRound => ExprVal { code: format!("round({})", rc), ty, temp: None, is_local: None },
            MethodOp::FloatFloor => ExprVal { code: format!("floor({})", rc), ty, temp: None, is_local: None },
            MethodOp::FloatCeil => ExprVal { code: format!("ceil({})", rc), ty, temp: None, is_local: None },
            MethodOp::FloatFmt => {
                let tidx = self.new_temp(ty, &format!("q_float_fmt({}, {})", rc, vals[0].code));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            // bool
            MethodOp::BoolToStr => {
                let tidx = self.new_temp(ty, &format!("q_bool_to_str({})", rc));
                ExprVal { code: self.temps[tidx].cname.clone(), ty, temp: Some(tidx), is_local: None }
            }
            // Option
            MethodOp::OptIsSome => ExprVal { code: format!("(({}).tag == 1LL)", rc), ty, temp: None, is_local: None },
            MethodOp::OptIsNone => ExprVal { code: format!("(({}).tag == 0LL)", rc), ty, temp: None, is_local: None },
            MethodOp::OptUnwrap | MethodOp::OptExpect => {
                if op == MethodOp::OptUnwrap {
                    self.line(&format!(
                        "if (QUILL_UNLIKELY(({}).tag != 1LL)) q_panic_c(\"called unwrap on None\", {});",
                        rc, line
                    ));
                } else {
                    self.line(&format!(
                        "if (QUILL_UNLIKELY(({}).tag != 1LL)) q_panic({}, {});",
                        rc, vals[0].code, line
                    ));
                }
                let acc = format!("({}).data.v1._0", rc);
                self.extract_payload(&rv, ty, &acc)
            }
            MethodOp::OptUnwrapOr => {
                let out_c = self.fresh("uo");
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!("if (({}).tag == 1LL) {{", rc));
                self.indent += 1;
                let pay = if self.is_owned(ty) {
                    let acc = format!("({}).data.v1._0", rc);
                    self.retain_expr(ty, &acc)
                } else {
                    format!("({}).data.v1._0", rc)
                };
                self.line(&format!("{} = {};", out_c, pay));
                self.indent -= 1;
                self.line("} else {");
                self.indent += 1;
                let dflt = if self.is_owned(ty) {
                    self.retain_expr(ty, &vals[0].code)
                } else {
                    vals[0].code.clone()
                };
                self.line(&format!("{} = {};", out_c, dflt));
                self.indent -= 1;
                self.line("}");
                if self.is_owned(ty) {
                    let tidx = self.temps.len();
                    self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                    ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: out_c, ty, temp: None, is_local: None }
                }
            }
            MethodOp::OptOkOr => {
                let (ok_t, err_t) = match self.prog.types.get(ty).clone() {
                    TyKind::Result(o, e) => (o, e),
                    _ => return unit,
                };
                let out_c = self.fresh("oko");
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!("if (({}).tag == 1LL) {{", rc));
                self.indent += 1;
                let pay = if self.is_owned(ok_t) {
                    let acc = format!("({}).data.v1._0", rc);
                    self.retain_expr(ok_t, &acc)
                } else {
                    format!("({}).data.v1._0", rc)
                };
                self.line(&format!("{}.data.v0._0 = {};", out_c, pay));
                self.indent -= 1;
                self.line("} else {");
                self.indent += 1;
                self.line(&format!("{}.tag = 1LL;", out_c));
                let ev = if self.is_owned(err_t) {
                    self.retain_expr(err_t, &vals[0].code)
                } else {
                    vals[0].code.clone()
                };
                self.line(&format!("{}.data.v1._0 = {};", out_c, ev));
                self.indent -= 1;
                self.line("}");
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
            }
            // Result
            MethodOp::ResIsOk => ExprVal { code: format!("(({}).tag == 0LL)", rc), ty, temp: None, is_local: None },
            MethodOp::ResIsErr => ExprVal { code: format!("(({}).tag == 1LL)", rc), ty, temp: None, is_local: None },
            MethodOp::ResUnwrap | MethodOp::ResExpect => {
                if op == MethodOp::ResUnwrap {
                    self.line(&format!(
                        "if (QUILL_UNLIKELY(({}).tag != 0LL)) q_panic_c(\"called unwrap on Err\", {});",
                        rc, line
                    ));
                } else {
                    self.line(&format!(
                        "if (QUILL_UNLIKELY(({}).tag != 0LL)) q_panic({}, {});",
                        rc, vals[0].code, line
                    ));
                }
                let acc = format!("({}).data.v0._0", rc);
                self.extract_payload(&rv, ty, &acc)
            }
            MethodOp::ResUnwrapErr => {
                self.line(&format!(
                    "if (QUILL_UNLIKELY(({}).tag != 1LL)) q_panic_c(\"called unwrap_err on Ok\", {});",
                    rc, line
                ));
                let acc = format!("({}).data.v1._0", rc);
                self.extract_payload(&rv, ty, &acc)
            }
            MethodOp::ResUnwrapOr => {
                let out_c = self.fresh("ruo");
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!("if (({}).tag == 0LL) {{", rc));
                self.indent += 1;
                let pay = if self.is_owned(ty) {
                    let acc = format!("({}).data.v0._0", rc);
                    self.retain_expr(ty, &acc)
                } else {
                    format!("({}).data.v0._0", rc)
                };
                self.line(&format!("{} = {};", out_c, pay));
                self.indent -= 1;
                self.line("} else {");
                self.indent += 1;
                let dflt = if self.is_owned(ty) {
                    self.retain_expr(ty, &vals[0].code)
                } else {
                    vals[0].code.clone()
                };
                self.line(&format!("{} = {};", out_c, dflt));
                self.indent -= 1;
                self.line("}");
                if self.is_owned(ty) {
                    let tidx = self.temps.len();
                    self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                    ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
                } else {
                    ExprVal { code: out_c, ty, temp: None, is_local: None }
                }
            }
            MethodOp::ResOk | MethodOp::ResErr => {
                let want_tag: i32 = if op == MethodOp::ResOk { 0 } else { 1 };
                let out_c = self.fresh("ro");
                self.line(&format!("{} {} = {};", self.ctype(ty), out_c, self.zero_expr(ty)));
                self.line(&format!("if (({}).tag == {}LL) {{", rc, want_tag));
                self.indent += 1;
                self.line(&format!("{}.tag = 1LL;", out_c));
                let acc = format!("({}).data.v{}._0", rc, want_tag);
                let TyKind::Option(opt_el) = self.prog.types.get(ty).clone() else {
                    return unit;
                };
                let pay = if self.is_owned(opt_el) {
                    self.retain_expr(opt_el, &acc)
                } else {
                    acc.clone()
                };
                self.line(&format!("{}.data.v1._0 = {};", out_c, pay));
                self.indent -= 1;
                self.line("}");
                let tidx = self.temps.len();
                self.temps.push(Temp { cname: out_c.clone(), ty, moved: false });
                ExprVal { code: out_c, ty, temp: Some(tidx), is_local: None }
            }
        }
    }
}
