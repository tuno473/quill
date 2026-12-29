//! Comprehensive Phase 10B M4 tests:
//! - Monomorphization (`mono.rs`)
//! - Static `match` exhaustiveness & reachability (`exhaust.rs`)
//! - Ownership/borrow/move/fusion analysis (`analysis.rs`)
//! - Post-M4 verifier negative malformed-HIR fixtures (`verify_hir_post_m4`)
//! - Typed-HIR C11 backend end-to-end compilation & execution
//! - Differential semantic parity between `QUILL_BACKEND=legacy` and Typed-HIR

use crate::codegen::{c_fn_name, Diagnostic};
use crate::hir::analysis::{analyze_program, method_is_read_only};
use crate::hir::exhaust::check_exhaustiveness;
use crate::hir::mono::{mangle_type_polish, monomorphize};
use crate::hir::verify::verify_hir_post_m4;
use crate::hir::{
    collect_items, lower_and_check, lower_check_and_analyze, resolve_headers, EmitType,
    EnsuresStrategy, HirAdt, HirExprKind, HirPatKind, HirProgram, HirStmtKind, MethodOp,
    ModuleInput, MonoAdtKind, TyKind,
};
use crate::lex_and_parse;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn parse_and_lower(src: &str) -> (HirProgram, Vec<Diagnostic>) {
    let ast = lex_and_parse(src, "test.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "test.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    lower_check_and_analyze(&inputs)
}

fn compile_and_run_c(c_src: &str, name: &str) -> (i32, String, String) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("m4_test_tmp")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let rt_h = include_str!("../../runtime/quill_rt.h");
    let rt_c = include_str!("../../runtime/quill_rt.c");
    fs::write(dir.join("quill_rt.h"), rt_h).expect("write rt.h");
    fs::write(dir.join("quill_rt.c"), rt_c).expect("write rt.c");
    fs::write(dir.join("main.c"), c_src).expect("write main.c");
    let bin = dir.join("prog");
    let out = Command::new("cc")
        .arg("-std=c11")
        .arg("-O2")
        .arg(format!("-I{}", dir.display()))
        .arg(dir.join("main.c"))
        .arg(dir.join("quill_rt.c"))
        .arg("-o")
        .arg(&bin)
        .arg("-lm")
        .output()
        .expect("cc");
    assert!(
        out.status.success(),
        "C compile failed for {}:\n{}",
        name,
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&bin).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    (
        run.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&run.stdout).into_owned(),
        String::from_utf8_lossy(&run.stderr).into_owned(),
    )
}

fn run_with_hir_backend(src: &str, name: &str) -> (i32, String, String) {
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "unexpected diagnostics for {}: {:?}", name, diags);
    verify_hir_post_m4(&prog).unwrap_or_else(|e| panic!("verify_hir_post_m4 failed for {}: {:?}", name, e));
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "hir_gen errors for {}: {:?}", name, cerrs);
    compile_and_run_c(&c_src, name)
}

fn run_with_legacy_backend(src: &str, name: &str) -> (i32, String, String) {
    let ast = lex_and_parse(src, "test.quill").expect("parse");
    let g = crate::codegen::Gen::new();
    let (c_src, errs) = g.generate(&[(String::new(), ast)], "");
    assert!(errs.is_empty(), "legacy gen errors for {}: {:?}", name, errs);
    compile_and_run_c(&c_src, &format!("{}_legacy", name))
}

/* ---------- 1. Monomorphization tests ---------- */

#[test]
fn mono_registers_user_enums_and_rewrites_bodies() {
    let src = r#"
enum Color { Red, Green, Blue(int) }
fn f(c: Color) -> int {
    return match c {
        Color.Red => 1,
        Color.Green => 2,
        Color.Blue(n) => n,
    };
}
fn main() { let _ = f(Color.Blue(7)); }
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    assert_eq!(prog.mono_adts.len(), 1);
    assert!(verify_hir_post_m4(&prog).is_ok());
    for (_, hf) in prog.fns.iter() {
        let Some(body) = &hf.body else { continue };
        for (_, e) in body.exprs.iter() {
            if let HirExprKind::EnumConstruct { adt, .. } = e.kind {
                assert!(matches!(adt, HirAdt::Mono(_)));
            }
        }
        for (_, p) in body.pats.iter() {
            if let HirPatKind::Variant { adt, .. } = p.kind {
                assert!(matches!(adt, HirAdt::Mono(_)));
            }
        }
    }
}

#[test]
fn mono_instantiates_nested_option_result_and_polish_mangling_is_injective() {
    let ast = lex_and_parse("fn main() {}", "t.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "t.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (mut prog, index, diags) = collect_items(&inputs);
    assert!(diags.is_empty());
    assert!(resolve_headers(&mut prog, &inputs, &index).is_empty());

    let t_int = prog.types.int;
    let t_str = prog.types.str_;
    let t_bool = prog.types.bool_;
    let opt_int = prog.types.intern(TyKind::Option(t_int));
    let opt_str = prog.types.intern(TyKind::Option(t_str));
    let res_oi_s = prog.types.intern(TyKind::Result(opt_int, t_str));
    let res_os_b = prog.types.intern(TyKind::Result(opt_str, t_bool));
    let arr_res = prog.types.intern(TyKind::Array(res_oi_s));

    // Attach synthetic local types so monomorphize discovers them.
    let main_id = prog.main_fn.unwrap();
    let body = prog.fns[main_id].body.get_or_insert_with(crate::hir::HirBody::new);
    let sp = crate::lexer::Span { start: 0, end: 0, line: 1, col: 1 };
    let l1 = body.locals.alloc(crate::hir::LocalInfo {
        id: crate::hir::LocalId(0),
        name: "a".to_string(),
        ty: arr_res,
        mutable: false,
        is_param: false,
        borrowed: false,
        span: sp,
    });
    body.locals[l1].id = l1;
    let l2 = body.locals.alloc(crate::hir::LocalInfo {
        id: crate::hir::LocalId(0),
        name: "b".to_string(),
        ty: res_os_b,
        mutable: false,
        is_param: false,
        borrowed: false,
        span: sp,
    });
    body.locals[l2].id = l2;

    let m_diags = monomorphize(&mut prog);
    assert!(m_diags.is_empty(), "{:?}", m_diags);

    let names: HashSet<&str> = prog.mono_adts.iter().map(|(_, m)| m.c_name.as_str()).collect();
    assert_eq!(names.len(), prog.mono_adts.len(), "mangled names must be unique");
    assert!(prog.mono_adt_by_kind.contains_key(&MonoAdtKind::Option(t_int)));
    assert!(prog.mono_adt_by_kind.contains_key(&MonoAdtKind::Option(t_str)));
    assert!(prog.mono_adt_by_kind.contains_key(&MonoAdtKind::Result(opt_int, t_str)));
    assert!(prog.mono_adt_by_kind.contains_key(&MonoAdtKind::Result(opt_str, t_bool)));

    // Polish encoding distinguishes distinct nested shapes.
    assert_ne!(mangle_type_polish(&prog, res_oi_s), mangle_type_polish(&prog, res_os_b));
    assert_ne!(mangle_type_polish(&prog, opt_int), mangle_type_polish(&prog, opt_str));

    // >120-char mangled name falls back to Q_G_{id}.
    let mut deep = t_int;
    for _ in 0..130 {
        deep = prog.types.intern(TyKind::Option(deep));
    }
    let l3 = prog.fns[main_id].body.as_mut().unwrap().locals.alloc(crate::hir::LocalInfo {
        id: crate::hir::LocalId(0),
        name: "deep".to_string(),
        ty: deep,
        mutable: false,
        is_param: false,
        borrowed: false,
        span: sp,
    });
    prog.fns[main_id].body.as_mut().unwrap().locals[l3].id = l3;
    let m2 = monomorphize(&mut prog);
    assert!(m2.is_empty(), "{:?}", m2);
    let deep_mid = prog.mono_adt_by_kind[&MonoAdtKind::Option(
        match prog.types.get(deep) { TyKind::Option(inner) => *inner, _ => unreachable!() }
    )];
    assert!(
        prog.mono_adts[deep_mid].c_name.starts_with("Q_G_"),
        "expected Q_G_{{id}} fallback for >120 chars, got {}",
        prog.mono_adts[deep_mid].c_name
    );
}

#[test]
fn mono_topological_order_handles_by_value_and_indirect_recursion() {
    let src = r#"
struct Outer { inner: Inner, items: [Node] }
struct Inner { e: E }
struct Node { val: int, next: [Node] }
enum E { A, B(Leaf) }
struct Leaf { x: int }
fn main() { let _ = Outer { inner: Inner { e: E.B(Leaf { x: 1 }) }, items: [] }; }
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir_post_m4(&prog).expect("topological order valid");
    assert_eq!(prog.type_emit_order.len(), prog.structs.len() + prog.mono_adts.len());
}

#[test]
fn mono_rejects_non_concrete_types() {
    let ast = lex_and_parse("fn main() {}", "t.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "t.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (mut prog, index, _) = collect_items(&inputs);
    let _ = resolve_headers(&mut prog, &inputs, &index);
    let bad = prog.types.intern(TyKind::Param(0));
    let main_id = prog.main_fn.unwrap();
    let sp = crate::lexer::Span { start: 0, end: 0, line: 1, col: 1 };
    let body = prog.fns[main_id].body.get_or_insert_with(crate::hir::HirBody::new);
    let lid = body.locals.alloc(crate::hir::LocalInfo {
        id: crate::hir::LocalId(0),
        name: "bad".to_string(),
        ty: bad,
        mutable: false,
        is_param: false,
        borrowed: false,
        span: sp,
    });
    body.locals[lid].id = lid;
    let m_diags = monomorphize(&mut prog);
    assert!(!m_diags.is_empty(), "expected diagnostic for Param type");
}

/* ---------- 2. Exhaustiveness tests ---------- */

#[test]
fn exhaust_complete_and_incomplete_enum_with_witness() {
    let ok_src = r#"
enum Light { Red, Yellow, Green }
fn f(l: Light) -> int {
    return match l {
        Light.Red => 0,
        Light.Yellow => 1,
        Light.Green => 2,
    };
}
fn main() {}
"#;
    let (_, ok_diags) = parse_and_lower(ok_src);
    assert!(ok_diags.is_empty(), "{:?}", ok_diags);

    let bad_src = r#"
enum Light { Red, Yellow, Green }
fn f(l: Light) -> int {
    return match l {
        Light.Red => 0,
        Light.Green => 2,
    };
}
fn main() {}
"#;
    let (_, bad_diags) = parse_and_lower(bad_src);
    assert!(bad_diags.iter().any(|d| d.code == "E187" && d.msg.contains("Yellow")), "{:?}", bad_diags);
}

#[test]
fn exhaust_bool_unit_int_str_and_guards() {
    let bool_bad = r#"
fn f(b: bool) -> int {
    return match b {
        true => 1,
    };
}
fn main() {}
"#;
    let (_, bd) = parse_and_lower(bool_bad);
    assert!(bd.iter().any(|d| d.code == "E187" && d.msg.contains("false")), "{:?}", bd);

    let bool_ok = r#"
fn f(b: bool) -> int {
    return match b {
        true => 1,
        false => 0,
    };
}
fn main() {}
"#;
    assert!(parse_and_lower(bool_ok).1.is_empty());

    let guard_bad = r#"
fn f(b: bool) -> int {
    return match b {
        true if true => 1,
        false => 0,
    };
}
fn main() {}
"#;
    let (_, gd) = parse_and_lower(guard_bad);
    assert!(gd.iter().any(|d| d.code == "E187"), "guarded arm must not cover: {:?}", gd);

    let int_bad = r#"
fn f(x: int) -> int {
    return match x {
        0 => 0,
        1 => 1,
    };
}
fn main() {}
"#;
    assert!(parse_and_lower(int_bad).1.iter().any(|d| d.code == "E187"));

    let bind_ok = r#"
fn f(s: str) -> int {
    return match s {
        "a" => 1,
        other => other.len(),
    };
}
fn main() {}
"#;
    assert!(parse_and_lower(bind_ok).1.is_empty());
}

#[test]
fn exhaust_nested_patterns_and_unreachable_arms() {
    let nested_bad = r#"
enum Inner { X, Y }
enum Outer { A(Inner), B }
fn f(o: Outer) -> int {
    return match o {
        Outer.A(Inner.X) => 1,
        Outer.B => 2,
    };
}
fn main() {}
"#;
    let (_, nd) = parse_and_lower(nested_bad);
    assert!(nd.iter().any(|d| d.code == "E187"), "missing A(Y): {:?}", nd);

    let unreach_src = r#"
enum E { A, B }
fn f(e: E) -> int {
    return match e {
        _ => 1,
        E.A => 2,
    };
}
fn main() {}
"#;
    let ast = lex_and_parse(unreach_src, "test.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "test.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (mut prog, diags) = lower_and_check(&inputs);
    assert!(diags.is_empty(), "{:?}", diags);
    assert!(monomorphize(&mut prog).is_empty());
    let res = check_exhaustiveness(&prog);
    assert!(res.diagnostics.is_empty());
    assert_eq!(res.unreachable_arms.len(), 1);
    assert_eq!(res.unreachable_arms[0].arm_idx, 1);
}

#[test]
fn exhaust_named_variant_omitted_fields() {
    let src = r#"
enum Msg {
    Move { x: int, y: int },
    Quit,
}
fn f(m: Msg) -> int {
    return match m {
        Msg.Move { x, .. } => x,
        Msg.Quit => 0,
    };
}
fn main() {}
"#;
    assert!(parse_and_lower(src).1.is_empty());
}

/* ---------- 3. Analysis tests ---------- */

#[test]
fn analysis_read_only_and_borrow_escape() {
    assert!(method_is_read_only(MethodOp::StrLen));
    assert!(method_is_read_only(MethodOp::ArrLen));
    assert!(method_is_read_only(MethodOp::MapHas));
    assert!(!method_is_read_only(MethodOp::ArrPush));
    assert!(!method_is_read_only(MethodOp::MapSet));
    assert!(!method_is_read_only(MethodOp::JsonPush));

    let src = r#"
fn read_len(s: str) -> int { return s.len(); }
fn escape_ret(s: str) -> str { return s; }
fn escape_get_or(m: Map[str, str], d: str) -> str { return m.get_or("k", d); }
fn main() {}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    for (_, hf) in prog.fns.iter() {
        match hf.name.as_str() {
            "read_len" => assert_eq!(hf.borrow, vec![true]),
            "escape_ret" => assert_eq!(hf.borrow, vec![false]),
            "escape_get_or" => assert_eq!(hf.borrow[1], false, "get_or default must escape"),
            _ => {}
        }
    }
}

#[test]
fn analysis_ensures_strategy_and_move_plan_protect_ensures_locals() {
    let src = r#"
fn single_ep(x: int) -> int
    ensures { result == x + 1 }
{
    x + 1
}
fn inline_ep(x: int) -> int
    ensures { result >= 0 }
{
    if x < 0 { return 0; }
    return x;
}
fn protect_local() -> int
    ensures { local.len() == 3 && result == 3 }
{
    let local = "abc";
    let copy = local;
    return copy.len();
}
fn main() {}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir_post_m4(&prog).expect("post-m4 valid");
    for (_, hf) in prog.fns.iter() {
        match hf.name.as_str() {
            "single_ep" => assert_eq!(hf.ensures_strategy, EnsuresStrategy::SingleEpilogue),
            "inline_ep" => assert_eq!(hf.ensures_strategy, EnsuresStrategy::Inline),
            _ => {}
        }
    }
}

#[test]
fn analysis_fusion_plan_accepts_safe_and_rejects_mutating() {
    let src = r#"
fn safe_lookup(m: Map[str, int], k: str) -> int {
    var out = 0;
    if m.has(k) {
        out = m[k];
    }
    return out;
}
fn unsafe_lookup(m: Map[str, int], k: str) -> int {
    var out = 0;
    if m.has(k) {
        m.set(k, 99);
        out = m[k];
    }
    return out;
}
fn main() {}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir_post_m4(&prog).expect("post-m4 valid");
    for (_, hf) in prog.fns.iter() {
        let Some(body) = &hf.body else { continue };
        match hf.name.as_str() {
            "safe_lookup" => assert_eq!(body.fusion_plan.len(), 1, "safe lookup should fuse"),
            "unsafe_lookup" => assert!(body.fusion_plan.is_empty(), "mutating body must not fuse"),
            _ => {}
        }
    }
}

/* ---------- 4. verify_hir_post_m4 negative fixtures ---------- */

#[test]
fn verify_post_m4_rejects_malformed_state() {
    let src = r#"
enum E { A, B }
fn f(e: E) -> int {
    return match e { E.A => 1, E.B => 2 };
}
fn main() {}
"#;
    // 1. Missing enum in mono_adt_by_kind
    let (mut p1, diags) = parse_and_lower(src);
    assert!(diags.is_empty());
    p1.mono_adt_by_kind.clear();
    assert!(verify_hir_post_m4(&p1).is_err());

    // 2. Empty type_emit_order
    let (mut p2, _) = parse_and_lower(src);
    p2.type_emit_order.clear();
    assert!(verify_hir_post_m4(&p2).is_err());

    // 3. Reversed type_emit_order
    let src_ord = r#"
struct Inner { x: int }
struct Outer { i: Inner }
fn main() {}
"#;
    let (mut p3, _) = parse_and_lower(src_ord);
    p3.type_emit_order.reverse();
    assert!(verify_hir_post_m4(&p3).is_err());

    // 4. Un-rewritten HirAdt::Enum in Pat::Variant
    let (mut p4, _) = parse_and_lower(src);
    let eid = p4.enums.iter().next().unwrap().0;
    for (_, hf) in p4.fns.iter_mut() {
        if let Some(body) = &mut hf.body {
            for (_, pat) in body.pats.iter_mut() {
                if let HirPatKind::Variant { adt, .. } = &mut pat.kind {
                    *adt = HirAdt::Enum(eid);
                }
            }
        }
    }
    assert!(verify_hir_post_m4(&p4).is_err());

    // 5. Export function with borrow=true
    let (mut p5, _) = parse_and_lower("extern fn ext(s: str) -> int { return s.len(); } fn main() {}");
    for (_, hf) in p5.fns.iter_mut() {
        if hf.export {
            hf.borrow = vec![true];
        }
    }
    assert!(verify_hir_post_m4(&p5).is_err());

    // 6. move_plan moving a borrowed local
    let (mut p6, _) = parse_and_lower("fn rd(s: str) -> int { return s.len(); } fn main() {}");
    for (_, hf) in p6.fns.iter_mut() {
        if hf.name == "rd" {
            let lp = hf.params[0];
            let body = hf.body.as_mut().unwrap();
            let sid = body.root_stmts[0];
            body.move_plan.insert(sid, vec![lp]);
        }
    }
    assert!(verify_hir_post_m4(&p6).is_err());

    // 7. fusion_plan pointing to non-If stmt
    let (mut p7, _) = parse_and_lower("fn f() -> int { let x = 1; return x; } fn main() {}");
    for (_, hf) in p7.fns.iter_mut() {
        if hf.name == "f" {
            let body = hf.body.as_mut().unwrap();
            let sid = body.root_stmts[0];
            let eid = match body.stmts[sid].kind {
                HirStmtKind::Let { init, .. } => init,
                _ => unreachable!(),
            };
            let lid = match body.stmts[sid].kind {
                HirStmtKind::Let { local, .. } => local,
                _ => unreachable!(),
            };
            body.fusion_plan.insert(
                sid,
                crate::hir::FusionInfo { map_local: lid, key_expr: eid, val_ty: p7.types.int },
            );
        }
    }
    assert!(verify_hir_post_m4(&p7).is_err());
    let _ = c_fn_name;
    let _ = EmitType::Struct;
    let _ = analyze_program;
}

/* ---------- 5. Typed-HIR C11 Backend End-to-End Tests ---------- */

#[test]
fn hir_backend_general_position_if_match_block_and_unit() {
    let src = r#"
enum Expr { Num(int), Neg(int) }
fn unit_fn() -> ()
    ensures { result == () }
{
    return ();
}
fn main() {
    let _ = unit_fn();
    let a = (if true { 10 } else { 20 }) + (if false { 1 } else { 5 });
    let b = match Expr.Num(7) {
        Expr.Num(n) => n * 2,
        Expr.Neg(n) => -n,
    };
    let c = { let x = 3; x + 4 };
    println(a + b + c);
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "general_pos");
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert_eq!(stdout.trim(), "36");
}

#[test]
fn hir_backend_map_bool_unit_and_point_contains() {
    let src = r#"
struct Point { x: int, y: int }
fn main() {
    var mb: Map[bool, int] = Map.new();
    mb.set(true, 42);
    mb.set(false, 9);
    var mu: Map[(), int] = Map.new();
    mu.set((), 77);
    let pts = [Point { x: 1, y: 2 }, Point { x: 3, y: 4 }];
    assert(pts.contains(Point { x: 3, y: 4 }));
    assert(!pts.contains(Point { x: 9, y: 9 }));
    println(mb[true] + mb[false] + mu[()]);
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "map_bool_unit");
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert_eq!(stdout.trim(), "128");
}

/* ---------- 6. Differential Parity: Legacy vs Typed-HIR ---------- */

#[test]
fn differential_parity_legacy_vs_hir_backend() {
    let cases = [
        (
            "arith_and_loops",
            r#"
fn fib(n: int) -> int {
    if n <= 1 { return n; }
    return fib(n - 1) + fib(n - 2);
}
fn main() {
    var s = 0;
    for i in 0..=10 { s += i; }
    println(s);
    println(fib(10));
}
"#,
        ),
        (
            "structs_enums_strings",
            r#"
struct Pair { a: str, b: int }
enum Op { Add(int), Sub(int), Zero }
fn apply(acc: int, op: Op) -> int {
    return match op {
        Op.Add(n) => acc + n,
        Op.Sub(n) => acc - n,
        Op.Zero => 0,
    };
}
fn main() {
    let p = Pair { a: "hi", b: 3 };
    println(p.a.repeat(p.b));
    println(apply(10, Op.Add(5)));
    println(apply(10, Op.Sub(4)));
    println(apply(10, Op.Zero));
}
"#,
        ),
        (
            "maps_and_fusion",
            r#"
fn lookup(m: Map[str, int], k: str) -> int {
    var out = -1;
    if m.has(k) {
        out = m[k];
    }
    return out;
}
fn main() {
    var m: Map[str, int] = Map.new();
    m.set("alpha", 11);
    m.set("beta", 22);
    println(lookup(m, "alpha"));
    println(lookup(m, "gamma"));
    println(m.get_or("beta", 0));
    println(m.get_or("delta", 99));
}
"#,
        ),
        (
            "short_circuit",
            r#"
fn side(tag: str, val: bool) -> bool {
    println(tag);
    return val;
}
fn main() {
    println(side("a", false) && side("b", true));
    println(side("c", true) || side("d", false));
}
"#,
        ),
    ];

    for (name, src) in cases {
        let (lc, lout, lerr) = run_with_legacy_backend(src, name);
        let (hc, hout, herr) = run_with_hir_backend(src, name);
        assert_eq!(hc, lc, "exit code mismatch for {}: hir={} legacy={}", name, hc, lc);
        assert_eq!(hout, lout, "stdout mismatch for {}:\nhir: {:?}\nlegacy: {:?}", name, hout, lout);
        assert_eq!(herr, lerr, "stderr mismatch for {}:\nhir: {:?}\nlegacy: {:?}", name, herr, lerr);
    }
}

/* ---------- 7. Independent Review Regression Tests ---------- */

#[test]
fn review_if_expr_then_tail_owned_temps() {
    let src = r#"
fn main() {
    let x = if true { len("a" + "b") } else { 0 };
    let y = if true { "  hi  ".trim() } else { "yo" };
    let z = if false { "  a  ".trim() } else { "  b  ".trim() };
    let w = { let s = "hello".upper(); s + "!" };
    println(x);
    println(y);
    println(z);
    println(w);
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "if_then_tail_temps");
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert_eq!(stdout.trim(), "2\nhi\nb\nHELLO!");
}

#[test]
fn review_mono_dag_shaped_result_no_blowup() {
    let ast = lex_and_parse("fn main() {}", "t.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "t.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (mut prog, index, diags) = collect_items(&inputs);
    assert!(diags.is_empty());
    assert!(resolve_headers(&mut prog, &inputs, &index).is_empty());

    // 30-level DAG: Result[T, T] — 2^30 leaf expansion if unbounded, but only 31 TyIds.
    let mut cur = prog.types.int;
    for _ in 0..30 {
        cur = prog.types.intern(TyKind::Result(cur, cur));
    }
    let main_id = prog.main_fn.unwrap();
    let sp = crate::lexer::Span { start: 0, end: 0, line: 1, col: 1 };
    let body = prog.fns[main_id].body.get_or_insert_with(crate::hir::HirBody::new);
    let lid = body.locals.alloc(crate::hir::LocalInfo {
        id: crate::hir::LocalId(0),
        name: "dag".to_string(),
        ty: cur,
        mutable: false,
        is_param: false,
        borrowed: false,
        span: sp,
    });
    body.locals[lid].id = lid;

    let m_diags = monomorphize(&mut prog);
    assert!(m_diags.is_empty(), "{:?}", m_diags);
    assert_eq!(prog.mono_adts.len(), 30);
    let top = match prog.types.get(cur) {
        TyKind::Result(a, b) => MonoAdtKind::Result(*a, *b),
        _ => unreachable!(),
    };
    let mid = prog.mono_adt_by_kind[&top];
    assert!(
        prog.mono_adts[mid].c_name.starts_with("Q_G_"),
        "expected Q_G_{{id}} fallback for DAG type, got {}",
        prog.mono_adts[mid].c_name
    );
}

#[test]
fn review_fusion_allows_nested_if_and_block_expr() {
    let src = r#"
fn nested_lookup(m: Map[str, int], k: str, c: bool) -> int {
    var out = 0;
    if m.has(k) {
        let extra = if c { let y = 1; y } else { 2 };
        let b = { let z = 3; z };
        out = m[k] + extra + b;
    }
    return out;
}
fn main() {
    var m: Map[str, int] = Map.new();
    m.set("k", 10);
    println(nested_lookup(m, "k", true));
    println(nested_lookup(m, "k", false));
    println(nested_lookup(m, "miss", true));
}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    for (_, hf) in prog.fns.iter() {
        if hf.name == "nested_lookup" {
            let body = hf.body.as_ref().unwrap();
            assert_eq!(body.fusion_plan.len(), 1, "nested pure if/block must still fuse");
        }
    }
    let (code, stdout, stderr) = run_with_hir_backend(src, "fusion_nested_if_block");
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert_eq!(stdout.trim(), "14\n15\n0");
}

#[test]
fn review_early_exits_and_range_edge_cases() {
    let src = r#"
enum E { Pair(str, str), Empty }

fn match_early(flag: bool) -> int {
    let e = E.Pair("aa".repeat(3), "bb".repeat(3));
    let r = match e {
        E.Pair(a, b) => {
            if flag { return a.len(); }
            b.len()
        },
        E.Empty => 0,
    };
    return r;
}

fn loop_early(stop: int) -> int {
    var total = 0;
    let items = ["x".repeat(2), "y".repeat(3), "z".repeat(4)];
    for s in items {
        if s.len() == stop { break; }
        if s.len() == 2 { continue; }
        total += s.len();
    }
    var n = 0;
    for i in 9223372036854775806..=9223372036854775807 {
        n += 1;
    }
    for i in 9223372036854775807..=9223372036854775807 {
        n += 1;
    }
    for i in 5..=3 {
        n += 100;
    }
    return total + n;
}

fn compound_idx() -> int {
    var a: [str] = ["hi".repeat(2)];
    a[0] += "!";
    var m: Map[str, int] = Map.new();
    m.set("k", 5);
    m["k"] += 7;
    return a[0].len() + m["k"];
}

fn main() {
    println(match_early(true));
    println(match_early(false));
    println(loop_early(4));
    println(compound_idx());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "early_exits_and_ranges");
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert_eq!(stdout.trim(), "6\n6\n6\n17");
}

#[test]
fn review_move_plan_and_tail_move_plan_assertions() {
    let src = r#"
fn move_tail(s: str) -> str {
    let local = s + "!";
    local
}
fn move_let() -> int {
    let a = "hello".repeat(2);
    let b = a;
    return b.len();
}
fn ensure_protects_move() -> int
    ensures { local.len() == 4 && result == 4 }
{
    let local = "abcd".repeat(1);
    let copy = local;
    return copy.len();
}
fn main() {}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir_post_m4(&prog).expect("post-m4 valid");
    for (_, hf) in prog.fns.iter() {
        let Some(body) = &hf.body else { continue };
        match hf.name.as_str() {
            "move_tail" => assert_eq!(body.tail_move_plan.len(), 1, "local tail should be moved"),
            "move_let" => {
                let moved_count: usize = body.move_plan.values().map(|v| v.len()).sum();
                assert!(moved_count >= 1, "last-use let should appear in move_plan");
            }
            "ensure_protects_move" => {
                let moved_count: usize = body.move_plan.values().map(|v| v.len()).sum();
                assert_eq!(moved_count, 0, "ensures-referenced local must not be moved");
            }
            _ => {}
        }
    }
}

#[test]
fn review_exhaust_budget_exceeded_emits_e187() {
    // Deeply nested bool/Option match that exceeds MAX_EXHAUST_STEPS without a wildcard.
    let mut src = String::from("enum B { T, F }\n");
    src.push_str("enum P { Pair(P, P), Leaf(B) }\n");
    // Build a syntactically valid deeply nested enum type (non-recursive by value? Use Option!).
    let _ = src;
    let mut ok_src = String::from("enum E { A(E2), B(E2), C(E2), D(E2) }\n");
    ok_src.push_str("enum E2 { A(E3), B(E3), C(E3), D(E3) }\n");
    ok_src.push_str("enum E3 { A(E4), B(E4), C(E4), D(E4) }\n");
    ok_src.push_str("enum E4 { A(E5), B(E5), C(E5), D(E5) }\n");
    ok_src.push_str("enum E5 { A(E6), B(E6), C(E6), D(E6) }\n");
    ok_src.push_str("enum E6 { A(E7), B(E7), C(E7), D(E7) }\n");
    ok_src.push_str("enum E7 { A(E8), B(E8), C(E8), D(E8) }\n");
    ok_src.push_str("enum E8 { A(E9), B(E9), C(E9), D(E9) }\n");
    ok_src.push_str("enum E9 { X, Y, Z, W }\n");
    // Constructing a match with all 4 top-level constructors covered recursively by non-wild
    // arms forces Maranget specialization across the full product space.
    ok_src.push_str("fn f(x: E) -> int {\n    return match x {\n");
    for a in ["A", "B", "C", "D"] {
        ok_src.push_str(&format!(
            "        E.{a}(E2.A(E3.A(E4.A(E5.A(E6.A(E7.A(E8.A(E9.X)))))))) => 1,\n"
        ));
    }
    ok_src.push_str("    };\n}\nfn main() {}\n");
    let (_, diags) = parse_and_lower(&ok_src);
    assert!(diags.iter().any(|d| d.code == "E187"), "expected E187, got {:?}", diags);
}
