//! Comprehensive unit, integration, verifier, and performance tests for
//! Phase 10B M3: Pass 3 bidirectional type checking, local unification,
//! typed HIR lowering, and independent `verify_hir`.

use super::check::{InferOriginKind, Unifier, UnifyError};
use super::verify::verify_hir;
use super::*;
use crate::ast::Program;
use crate::lexer::Span;
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

fn parse_src(src: &str, file: &str) -> Program {
    crate::lex_and_parse(src, file).unwrap_or_else(|errs| {
        panic!("parse failed for {}: {:?}", file, errs);
    })
}

fn check_single(src: &str) -> (HirProgram, Vec<Diagnostic>) {
    let p = parse_src(src, "test.quill");
    let inputs = [ModuleInput { name: "", file: "test.quill", program: &p }];
    lower_and_check(&inputs)
}

fn check_multi(mods: &[(&str, &str, &str)]) -> (HirProgram, Vec<Diagnostic>) {
    let parsed: Vec<(&str, &str, Program)> = mods
        .iter()
        .map(|(name, file, src)| (*name, *file, parse_src(src, file)))
        .collect();
    let inputs: Vec<ModuleInput<'_>> = parsed
        .iter()
        .map(|(name, file, program)| ModuleInput { name, file, program })
        .collect();
    lower_and_check(&inputs)
}

fn check_ok(src: &str) -> HirProgram {
    let (prog, diags) = check_single(src);
    assert!(diags.is_empty(), "expected no errors for:\n{}\ngot: {:?}", src, diags);
    verify_hir(&prog).unwrap_or_else(|e| panic!("verify_hir failed for:\n{}\ngot: {:?}", src, e));
    prog
}

fn codes(diags: &[Diagnostic]) -> Vec<&'static str> {
    diags.iter().map(|d| d.code).collect()
}

fn dummy_span() -> Span {
    Span { start: 0, end: 0, line: 1, col: 1 }
}

/* ---------- 1. Unification unit tests ---------- */

#[test]
fn unifier_basic_and_nested_composite() {
    let mut t = TyInterner::new();
    let mut u = Unifier::new();

    // Primitive strict equality.
    assert_eq!(u.unify(&t, t.int, t.int), Ok(t.int));
    assert!(matches!(
        u.unify(&t, t.int, t.float),
        Err(UnifyError::Mismatch { .. })
    ));

    // Fresh variable bound to concrete type.
    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    assert_eq!(u.unify(&t, v0, t.str_), Ok(t.str_));
    assert_eq!(u.shallow_resolve(&t, v0), t.str_);
    // Subsequent conflicting constraint fails.
    assert!(matches!(
        u.unify(&t, v0, t.int),
        Err(UnifyError::Mismatch { .. })
    ));

    // Nested composite unification: Map[str, [Option[?1]]] == Map[str, [Option[int]]].
    let v1 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let o1 = t.intern_option(v1);
    let a1 = t.intern_array(o1);
    let m1 = t.intern_map(t.str_, a1);
    let o2 = t.intern_option(t.int);
    let a2 = t.intern_array(o2);
    let m2 = t.intern_map(t.str_, a2);
    assert!(u.unify(&t, m1, m2).is_ok());
    let mut memo = HashMap::new();
    assert_eq!(u.deep_resolve(&mut t, m1, &mut memo), m2);
    assert_eq!(u.shallow_resolve(&t, v1), t.int);
}

#[test]
fn unifier_occurs_check_and_infinite_types() {
    let mut t = TyInterner::new();
    let mut u = Unifier::new();

    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let arr_v0 = t.intern_array(v0);
    assert!(matches!(
        u.unify(&t, v0, arr_v0),
        Err(UnifyError::InfiniteType { .. })
    ));

    let v1 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let map_v1 = t.intern_map(t.str_, v1);
    assert!(matches!(
        u.unify(&t, v1, map_v1),
        Err(UnifyError::InfiniteType { .. })
    ));

    let v2 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let opt_v2 = t.intern_option(v2);
    assert!(matches!(
        u.unify(&t, opt_v2, v2),
        Err(UnifyError::InfiniteType { .. })
    ));
}

#[test]
fn unifier_nominal_and_generic_arg_mismatch() {
    let mut t = TyInterner::new();
    let mut u = Unifier::new();

    let s0 = t.intern_struct(StructId(0));
    let s1 = t.intern_struct(StructId(1));
    assert!(matches!(u.unify(&t, s0, s1), Err(UnifyError::Mismatch { .. })));

    let e0 = t.intern_enum(EnumId(0));
    let e1 = t.intern_enum(EnumId(1));
    assert!(matches!(u.unify(&t, e0, e1), Err(UnifyError::Mismatch { .. })));

    let oi = t.intern_option(t.int);
    let of = t.intern_option(t.float);
    assert!(matches!(u.unify(&t, oi, of), Err(UnifyError::Mismatch { .. })));

    let ris = t.intern_result(t.int, t.str_);
    let rii = t.intern_result(t.int, t.int);
    assert!(matches!(u.unify(&t, ris, rii), Err(UnifyError::Mismatch { .. })));
}

#[test]
fn unifier_error_suppression_and_never_behavior() {
    let mut t = TyInterner::new();
    let mut u = Unifier::new();

    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    // Pairing Infer with Error binds it to Error (suppresses cascading unresolved error).
    assert_eq!(u.unify(&t, v0, t.error), Ok(t.error));
    assert_eq!(u.shallow_resolve(&t, v0), t.error);

    // Pairing Never with Infer does NOT bind Infer to Never.
    let v1 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    assert_eq!(u.unify(&t, t.never, v1), Ok(v1));
    assert_eq!(u.shallow_resolve(&t, v1), v1);
}

/* ---------- 2. Type checking & bidirectional inference tests ---------- */

#[test]
fn check_expected_type_propagation_and_coercions() {
    check_ok(
        "struct P { x: float, y: float }
         enum E { F(float) }
         fn takes_float(v: float) -> float { return v; }
         fn main() {
             let x: float = 1;
             let xs: [float] = [1, 2, 3];
             let y = takes_float(42);
             let p = P { x: 1, y: 2 };
             let e = E.F(3);
             assert(x + xs[0] + y + p.x == 47.0);
             let _ = e;
         }",
    );
}

#[test]
fn check_unannotated_map_new_and_empty_array_inference() {
    let prog = check_ok(
        "fn main() {
             var m = Map.new();
             m.set(\"alpha\", 1);
             let v: int = m[\"alpha\"];
             var xs = [];
             xs.push(\"hello\");
             let first: str = xs[0];
             assert(v == 1 && first == \"hello\");
         }",
    );
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_ref().unwrap();
    let m_loc = body.locals.values().find(|l| l.name == "m").unwrap();
    assert_eq!(prog.format_ty(m_loc.ty), "Map[str, int]");
    let xs_loc = body.locals.values().find(|l| l.name == "xs").unwrap();
    assert_eq!(prog.format_ty(xs_loc.ty), "[str]");
}

#[test]
fn check_unresolved_infer_diagnostics_deduplicated() {
    let (_, d1) = check_single("fn main() { let xs = []; }");
    assert_eq!(codes(&d1), vec!["E129"]);

    let (_, d2) = check_single("fn main() { let m = Map.new(); }");
    assert_eq!(codes(&d2), vec!["E320"]);
}

#[test]
fn check_two_pass_lub_symmetry() {
    let p1 = check_ok("fn main() { let a = [1, 2.5]; let b = [2.5, 1]; assert(a[0] == b[1]); }");
    let mf = p1.main_fn.unwrap();
    let body = p1.fns[mf].body.as_ref().unwrap();
    let a_loc = body.locals.values().find(|l| l.name == "a").unwrap();
    let b_loc = body.locals.values().find(|l| l.name == "b").unwrap();
    assert_eq!(a_loc.ty, b_loc.ty);
    assert_eq!(p1.format_ty(a_loc.ty), "[float]");

    // Confirm IntToFloat was inserted on the int element in BOTH orders.
    let int_to_floats = body
        .exprs
        .values()
        .filter(|e| matches!(e.kind, HirExprKind::IntToFloat(_)))
        .count();
    assert!(int_to_floats >= 2, "expected IntToFloat on both [1, 2.5] and [2.5, 1]");

    // If / match / Never branch LUB.
    check_ok(
        "fn choose(c: bool) -> float {
             let x = if c { 1 } else { 2.5 };
             let y = if c { 2.5 } else { 1 };
             let z = if c { panic(\"boom\") } else { 3.5 };
             let m = match c {
                 true => 1,
                 false => 2.5,
             };
             return x + y + z + m;
         }
         fn main() { let _ = choose(false); }",
    );
}

#[test]
fn check_general_if_match_block_expressions_and_unit_if() {
    check_ok(
        "fn add(a: int, b: int) -> int { return a + b; }
         fn main() {
             let c = true;
             let n = add(1, if c { 2 } else { 3 });
             let m = add(1, match c { true => 4, false => 5 });
             let b = add(1, { let t = 6; t });
             if c { println(n + m + b); }
         }",
    );
    // Non-unit expected type on `if` without `else` -> E306.
    let (_, diags) = check_single("fn main() { let x: int = if true { 1 }; }");
    assert!(codes(&diags).contains(&"E306"), "{:?}", diags);
}

#[test]
fn check_module_before_builtin_lookup() {
    let (prog, diags) = check_multi(&[
        ("my_mod", "my_mod.quill", "fn len(s: str) -> int { return 999; }"),
        (
            "",
            "main.quill",
            "import my_mod; fn main() { assert(my_mod.len(\"hi\") == 999); }",
        ),
    ]);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir(&prog).unwrap();
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_ref().unwrap();
    assert!(
        body.exprs.values().any(|e| matches!(e.kind, HirExprKind::FnCall { .. })),
        "expected my_mod.len() to lower to FnCall, not BuiltinCall"
    );
}

#[test]
fn check_formerly_unchecked_backend_errors() {
    let cases = [
        ("fn main() { let x = sqrt(\"hi\"); }", "E135"),
        ("fn main() { let x = pow(1.0, 2.0, 3); }", "E113"),
        ("fn main() { let x = write_file(1, 2); }", "E135"),
        ("fn f() ensures { 42 } {} fn main() {}", "E120"),
        ("fn f() -> int ensures { 42 } { return 1; } fn main() {}", "E120"),
        ("fn main() { let a = [1; \"bad\"]; }", "E135"),
        ("import json; fn main() { let j = json.int(\"bad\"); }", "E135"),
        ("import os; fn main() { os.exit(\"bad\"); }", "E135"),
        ("fn main() { let a = [1, 2]; let _ = a.slice(\"a\", \"b\"); }", "E135"),
        ("fn main() { var a = [1, 2]; a.insert(\"a\", 1); }", "E135"),
        ("fn main() { let x = 1.wrapping_add(\"x\"); }", "E135"),
        ("fn main() { let x = (1.5).fmt(\"x\"); }", "E135"),
        ("fn main() { var m: Map[float, int] = Map.new(); m.set(1.0, 2); }", "E103"),
        ("fn main() { let x = random(\"a\", \"b\"); }", "E135"),
        ("fn main() { exit(\"bad\"); }", "E135"),
    ];
    for (src, want) in cases {
        let (_, diags) = check_single(src);
        assert!(
            codes(&diags).contains(&want),
            "expected {} for `{}`: {:?}",
            want,
            src,
            diags
        );
    }
}

#[test]
fn check_nested_patterns_dup_bindings_and_deferred_m5_m6() {
    check_ok(
        "enum Inner { B(int), Z }
         enum Outer { A(Inner), C(int) }
         fn f(e: Outer) -> int {
             return match e {
                 Outer.A(Inner.B(x)) => x,
                 Outer.A(Inner.Z) => 0,
                 Outer.C(y) => y,
             };
         }
         fn main() { assert(f(Outer.A(Inner.B(7))) == 7); }",
    );

    // Duplicate binding in single pattern -> E317.
    let (_, d) = check_single(
        "enum P { Pair(int, int) }
         fn main() { let p = P.Pair(1, 2); match p { P.Pair(x, x) => x }; }",
    );
    assert!(codes(&d).contains(&"E317"), "{:?}", d);

    // Unit expr & pattern accepted.
    check_ok(
        "fn main() {
             let u: () = ();
             let n = match u { () => 1 };
             assert(n == 1);
         }",
    );

    // Postfix `?` on a non-Option/Result operand reports E186 (M6).
    let (_, d_try) = check_single("fn f() -> int { return 1; } fn main() { let x = f()?; }");
    assert!(codes(&d_try).contains(&"E186"), "{:?}", d_try);

    // Missing return -> E145.
    let (_, d_ret) = check_single("fn bad(c: bool) -> int { if c { return 1; } } fn main() {}");
    assert!(codes(&d_ret).contains(&"E145"), "{:?}", d_ret);

    // `x as Foo` cast works (regression for legacy unqualified resolve_ty_quiet bug).
    check_ok(
        "struct Foo { x: int }
         fn main() { let a = Foo { x: 1 }; let b = a as Foo; assert(b.x == 1); }",
    );
}

/* ---------- 3. HIR lowering structural tests ---------- */

#[test]
fn lowering_shadowing_spans_and_struct_field_order() {
    let prog = check_ok(
        "struct Point { x: int, y: int }
         fn demo(a: int) -> int
             ensures { result >= 0 }
         {
             let x = a;
             let x = x + 1;
             let p = Point { y: 4, x: 3 };
             return p.x + p.y + x;
         }
         fn main() {}",
    );
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["demo"];
    let body = prog.fns[fid].body.as_ref().unwrap();

    // Shadowed `x` bindings have distinct LocalIds.
    let xs: Vec<LocalId> = body.locals.values().filter(|l| l.name == "x").map(|l| l.id).collect();
    assert_eq!(xs.len(), 2);
    assert_ne!(xs[0], xs[1]);

    // `ensures_result` is populated and distinct from params.
    let er = body.ensures_result.expect("expected ensures_result");
    assert!(!body.locals[er].is_param);
    assert_eq!(body.locals[er].ty, prog.types.int);

    // StructConstruct preserves source evaluation order (`y` index 1 before `x` index 0).
    let sc = body
        .exprs
        .values()
        .find_map(|e| match &e.kind {
            HirExprKind::StructConstruct { fields, .. } => Some(fields.clone()),
            _ => None,
        })
        .expect("expected StructConstruct");
    assert_eq!(sc.iter().map(|(i, _)| *i).collect::<Vec<_>>(), vec![1, 0]);
}

#[test]
fn lowering_deep_expr_500_never_overflows_stack() {
    let h = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let depth = 500;
            let expr = format!("{}{}{}", "(".repeat(depth), "1", " + 1)".repeat(depth));
            let src = format!("fn main() {{ let x = {}; assert(x == {}); }}", expr, depth + 1);
            check_ok(&src);
        })
        .unwrap();
    h.join().unwrap();
}

/* ---------- 4. Independent verifier negative tests ---------- */

#[test]
fn verify_hir_catches_malformed_bodies() {
    // 1. Nested Infer inside Array.
    let mut prog = check_ok("fn main() { let x = 1; }");
    let mf = prog.main_fn.unwrap();
    let infer_ty = prog.types.intern_infer(InferVarId(0));
    let arr_infer = prog.types.intern_array(infer_ty);
    prog.fns[mf].body.as_mut().unwrap().locals[LocalId(0)].ty = arr_infer;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("Infer")), "{:?}", errs);

    // 2. Out-of-bounds ExprId in stmt.
    let mut prog = check_ok("fn main() { let x = 1; }");
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].body.as_mut().unwrap().stmts[StmtId(0)].kind = HirStmtKind::Expr(ExprId(999));
    assert!(verify_hir(&prog).is_err());

    // 3. Cyclic ExprId graph.
    let mut prog = check_ok("fn main() { let x = -1; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let neg_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::Unary { .. }))
        .unwrap()
        .0;
    body.exprs[neg_id].kind = HirExprKind::Unary { op: UnOp::Neg, expr: neg_id };
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("cyclic ExprId")), "{:?}", errs);

    // 4. Missing ensures_result when ensures is non-empty.
    let mut prog = check_ok("fn f(x: int) -> int ensures { result >= 0 } { return x; } fn main() {}");
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    prog.fns[fid].body.as_mut().unwrap().ensures_result = None;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("ensures_result")), "{:?}", errs);

    // 5. Invalid IntToFloat operand type.
    let mut prog = check_ok("fn main() { let x: float = 1; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let itf_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::IntToFloat(_)))
        .unwrap()
        .0;
    body.exprs[itf_id].ty = prog.types.int;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("IntToFloat")), "{:?}", errs);

    // 6. Unhashable MapNew key (float).
    let mut prog = check_ok("fn main() { var m: Map[int, int] = Map.new(); }");
    let mf = prog.main_fn.unwrap();
    let t_float = prog.types.float;
    let t_int = prog.types.int;
    let t_mf = prog.types.intern_map(t_float, t_int);
    let body = prog.fns[mf].body.as_mut().unwrap();
    let mn_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::MapNew { .. }))
        .unwrap()
        .0;
    body.exprs[mn_id].kind = HirExprKind::MapNew { key_ty: t_float, val_ty: t_int };
    body.exprs[mn_id].ty = t_mf;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not hashable")), "{:?}", errs);

    // 7. Non-unit If without else.
    let mut prog = check_ok("fn main() { if true { let a = 1; } }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let cond = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Bool(true),
        ty: prog.types.bool_,
        span: dummy_span(),
    });
    let _bad_if = body.exprs.alloc(HirExpr {
        kind: HirExprKind::If { cond, then_stmts: vec![], then_tail: None, else_expr: None },
        ty: prog.types.int,
        span: dummy_span(),
    });
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("without else")), "{:?}", errs);

    // 8. has_body mismatch.
    let mut prog = check_ok("fn main() {}");
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].has_body = false;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("has_body")), "{:?}", errs);

    // 9. Cyclic StmtId graph.
    let mut prog = check_ok("fn main() { { let a = 1; } }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let blk_sid = body
        .stmts
        .iter()
        .find(|(_, s)| matches!(s.kind, HirStmtKind::Block(_)))
        .unwrap()
        .0;
    body.stmts[blk_sid].kind = HirStmtKind::Block(vec![blk_sid]);
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("cyclic StmtId")), "{:?}", errs);

    // 10. Wrong receiver type on MethodOp::StrLen.
    let mut prog = check_ok("fn main() { let n = \"hi\".len(); }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let int_expr = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Int(42),
        ty: prog.types.int,
        span: dummy_span(),
    });
    let mc_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::MethodCall { op: MethodOp::StrLen, .. }))
        .unwrap()
        .0;
    if let HirExprKind::MethodCall { recv, .. } = &mut body.exprs[mc_id].kind {
        *recv = int_expr;
    }
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("receiver must be str")), "{:?}", errs);

    // 11. BuiltinOp::Len with int arg.
    let mut prog = check_ok("fn main() { let n = len(\"hi\"); }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let int_expr = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Int(1),
        ty: prog.types.int,
        span: dummy_span(),
    });
    let bc_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::BuiltinCall { op: BuiltinOp::Len, .. }))
        .unwrap()
        .0;
    if let HirExprKind::BuiltinCall { args, .. } = &mut body.exprs[bc_id].kind {
        args[0] = int_expr;
    }
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("len() expects")), "{:?}", errs);

    // 12. Return inside nested block in requires contract.
    let mut prog = check_ok("fn f(x: int) requires { { x > 0 } } {} fn main() {}");
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    let req_id = prog.fns[fid].requires[0];
    let body = prog.fns[fid].body.as_mut().unwrap();
    let ret_s = body.stmts.alloc(HirStmt { kind: HirStmtKind::Return(None), span: dummy_span() });
    if let HirExprKind::Block { stmts, .. } = &mut body.exprs[req_id].kind {
        stmts.push(ret_s);
    }
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("`return` is forbidden")), "{:?}", errs);

    // 13. Break outside any loop.
    let mut prog = check_ok("fn main() { let x = 1; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let brk = body.stmts.alloc(HirStmt { kind: HirStmtKind::Break, span: dummy_span() });
    body.root_stmts.push(brk);
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("outside of any loop")), "{:?}", errs);
}

#[test]
fn review_fixes_regressions() {
    // ArrayLit non-array expected type must fail cleanly (not E999 ICE).
    let (_, d) = check_single("fn main() { let x: int = [1, 2]; }");
    assert_eq!(codes(&d), vec!["E135"]);
    let (_, d) = check_single("fn main() { let x: int = []; }");
    assert_eq!(codes(&d), vec!["E135"]);

    // Tail-less `if` branch with non-unit expected type must fail cleanly (not E999 ICE).
    let (_, d) = check_single("fn main() { let x: int = if true { let a = 1; } else { 2 }; }");
    assert_eq!(codes(&d), vec!["E135"]);

    // `for x in panic("boom")` must verify cleanly (no TyKind::Error leak).
    check_ok("fn main() { for x in panic(\"boom\") { let _ = x; } }");

    // `break` inside expression inside loop must trigger E145.
    let (_, d) = check_single("fn bad() -> int { loop { let x = if true { break; } else { 1 }; } } fn main() {}");
    assert!(codes(&d).contains(&"E145"), "{:?}", d);

    // `continue` inside `if` branch in loop diverges cleanly.
    check_ok("fn main() { for i in 0..5 { let x = if i == 0 { continue; } else { i }; let _ = x; } }");

    // Trailing `if`/`else` and `{ ... }` act as tail expressions.
    check_ok("fn f(c: bool) -> int { if c { 1 } else { 2 } } fn main() { assert(f(true) == 1); }");
    check_ok("fn main() { let x: int = if true { if false { 1 } else { 2 } } else { 3 }; assert(x == 2); }");

    // ArrayRepeat propagates expected element type (`[float] = [1; 3]`).
    check_ok("fn main() { let xs: [float] = [1; 3]; assert(xs[0] == 1.0); }");

    // LUB symmetry when expected type is an unbound InferVarId.
    check_ok("fn main() { var xs = []; xs.push(if true { 1 } else { 2.5 }); let _ = xs[0]; }");
    check_ok("fn main() { var xs = []; xs.push(if true { 2.5 } else { 1 }); let _ = xs[0]; }");

    // `Some` in type position emits E101 (no silent Error leak).
    let (_, d) = check_single("fn bad(x: Some) {} fn main() {}");
    assert!(codes(&d).contains(&"E101"), "{:?}", d);

    // Unhashable Map key in struct/fn header emits E103.
    let (_, d) = check_single("struct S { m: Map[float, int] } fn main() {}");
    assert!(codes(&d).contains(&"E103"), "{:?}", d);

    // Recursive by-value struct emits E102.
    let (_, d) = check_single("struct Node { next: Node } fn main() {}");
    assert!(codes(&d).contains(&"E102"), "{:?}", d);

    // Uppercase import alias works.
    let (prog, diags) = check_multi(&[
        ("my_mod", "my_mod.quill", "fn foo() -> int { return 7; }"),
        ("", "main.quill", "import my_mod as M; fn main() { assert(M.foo() == 7); }"),
    ]);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir(&prog).unwrap();

    // Unifier rollback on composite mismatch leaves no partial bindings.
    let mut t = TyInterner::new();
    let mut u = Unifier::new();
    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let m1 = t.intern_map(v0, t.int);
    let m2 = t.intern_map(t.str_, t.float);
    assert!(matches!(u.unify(&t, m1, m2), Err(UnifyError::Mismatch { .. })));
    assert_eq!(u.shallow_resolve(&t, v0), v0);
}

/* ---------- 5. M3 hardening regression tests (D1–D7, P1–P5) ---------- */

#[test]
fn d1_short_circuit_divergence_regression() {
    // RHS of && / || must NOT make the expression diverge.
    let non_diverging = [
        "fn f() -> int { let _ = false && panic(\"x\"); } fn main() {}",
        "fn f() -> int { let _ = true && panic(\"x\"); } fn main() {}",
        "fn f(c: bool) -> int { let _ = c && panic(\"x\"); } fn main() {}",
        "fn f() -> int { let _ = true || panic(\"x\"); } fn main() {}",
        "fn f() -> int { let _ = false || panic(\"x\"); } fn main() {}",
        "fn f(c: bool) -> int { let _ = c || panic(\"x\"); } fn main() {}",
    ];
    for src in non_diverging {
        let (_, diags) = check_single(src);
        assert!(codes(&diags).contains(&"E145"), "expected E145 for `{}`: {:?}", src, diags);
    }

    // Tail-less block ending in short-circuit expression with diverging RHS is (), not Never.
    let (_, d1) = check_single("fn main() { let x: int = { false && panic(\"x\"); }; }");
    assert!(codes(&d1).contains(&"E135"), "{:?}", d1);
    let (_, d2) = check_single("fn main() { let x: int = { true || panic(\"x\"); }; }");
    assert!(codes(&d2).contains(&"E135"), "{:?}", d2);

    // Nested block with short-circuit RHS does not diverge.
    let (_, d3) = check_single(
        "fn f(c: bool) -> int { { if c { let _ = false && panic(\"x\"); } else { let _ = true || panic(\"y\"); } } let _ = 0; } fn main() {}",
    );
    assert!(codes(&d3).contains(&"E145"), "{:?}", d3);

    // LHS diverging in && / || MUST still diverge; ordinary binary ops still diverge on either side.
    check_ok("fn f(c: bool) -> int { let _ = panic(\"x\") && c; } fn main() {}");
    check_ok("fn f(c: bool) -> int { let _ = panic(\"x\") || c; } fn main() {}");
    check_ok("fn f() -> int { let _ = 1 + panic(\"x\"); } fn main() {}");
    check_ok("fn f() -> int { let _ = panic(\"x\") + 1; } fn main() {}");

    // Verifier independently rejects Never-typed tail-less block containing `false && panic("x")` / `true || panic("x")`.
    for expr_src in ["false && panic(\"x\")", "true || panic(\"x\")"] {
        let mut prog = check_ok(&format!("fn main() {{ let _ = {{ {}; }}; }}", expr_src));
        let mf = prog.main_fn.unwrap();
        let body = prog.fns[mf].body.as_mut().unwrap();
        let blk_id = body
            .exprs
            .iter()
            .find(|(_, e)| matches!(e.kind, HirExprKind::Block { tail: None, .. }))
            .unwrap()
            .0;
        body.exprs[blk_id].ty = prog.types.never;
        let errs = verify_hir(&prog).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("Tail-less Block")),
            "expected Tail-less Block error for `{}`: {:?}",
            expr_src,
            errs
        );
    }
}

#[test]
fn d2_loop_header_break_detection() {
    // All four loop header break cases execute at enclosing loop depth -> E145.
    let outer_breaks = [
        "fn f() -> int { loop { while { break; false } {} } } fn main() {}",
        "fn f() -> int { loop { for i in { break; 0 }..10 {} } } fn main() {}",
        "fn f() -> int { loop { for i in 0..{ break; 10 } {} } } fn main() {}",
        "fn f() -> int { loop { for x in { break; [1, 2] } {} } } fn main() {}",
    ];
    for src in outer_breaks {
        let (_, diags) = check_single(src);
        assert!(codes(&diags).contains(&"E145"), "expected E145 for `{}`: {:?}", src, diags);
    }

    // Breaks strictly inside inner loop bodies belong to the inner loop, NOT the outer loop.
    check_ok("fn f() -> int { loop { while true { break; } } } fn main() {}");
    check_ok("fn f() -> int { loop { for i in 0..5 { break; } } } fn main() {}");
    check_ok("fn f() -> int { loop { for x in [1, 2] { break; } } } fn main() {}");
    check_ok("fn f() -> int { loop { while { loop { break; } false } {} } } fn main() {}");

    // Verifier independently rejects Never-typed block wrapping `loop { while { break; false } {} }`.
    let mut prog = check_ok("fn main() { let _ = { loop { while { break; false } {} }; }; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let blk_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::Block { tail: None, .. }))
        .unwrap()
        .0;
    body.exprs[blk_id].ty = prog.types.never;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(
        errs.iter().any(|e| e.message.contains("Tail-less Block")),
        "{:?}",
        errs
    );
}

#[test]
fn d3_local_map_annotations_and_nested_hashability() {
    let invalid_cases = [
        "fn main() { let m: Map[float, int] = panic(\"x\"); }",
        "fn main() { let xs: [Map[float, int]] = []; }",
        "fn main() { let m: Map[str, Map[float, int]] = Map.new(); }",
        "struct F { x: float } fn main() { let xs: [Map[F, int]] = []; }",
        "fn main() { let x = panic(\"x\") as [Map[float, int]]; }",
        "fn main() { var m = Map.new(); var i = Map.new(); m.set(\"a\", i); i.set(1.0, 2); }",
    ];
    for src in invalid_cases {
        let (_, diags) = check_single(src);
        assert!(codes(&diags).contains(&"E103"), "expected E103 for `{}`: {:?}", src, diags);
    }

    // Valid: float in value position inside nested array is allowed.
    check_ok("fn main() { let xs: [Map[str, [float]]] = []; let _ = xs; }");

    // Deduplicated single E103 on single-line annotated Map.new().
    let (_, d_dup) = check_single("fn main() { var m: Map[float, int] = Map.new(); }");
    let e103_count = d_dup.iter().filter(|d| d.code == "E103").count();
    assert_eq!(e103_count, 1, "expected 1 E103, got {:?}", d_dup);
}

#[test]
fn d4_verifier_cyclic_field_access_assign_target_terminates() {
    // Self-cyclic FieldAccess assign target.
    let mut prog = check_ok("struct S { x: int } fn main() { var s = S { x: 1 }; s.x = 2; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let fa_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::FieldAccess { .. }))
        .unwrap()
        .0;
    body.exprs[fa_id].kind = HirExprKind::FieldAccess { base: fa_id, field_idx: 0 };
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("cyclic")), "{:?}", errs);

    // 2-node cyclic FieldAccess assign target.
    let mut prog = check_ok("struct S { x: int } fn main() { var s = S { x: 1 }; s.x = 2; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let fa1 = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::FieldAccess { .. }))
        .unwrap()
        .0;
    let sty = body.exprs[fa1].ty;
    let fa2 = body.exprs.alloc(HirExpr {
        kind: HirExprKind::FieldAccess { base: fa1, field_idx: 0 },
        ty: sty,
        span: dummy_span(),
    });
    body.exprs[fa1].kind = HirExprKind::FieldAccess { base: fa2, field_idx: 0 };
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("cyclic")), "{:?}", errs);
}

#[test]
fn d5_independent_verifier_completeness() {
    // D5.1: If with else_expr: None, ty = Unit, then_tail = Some(Int(42)) -> Err.
    let mut prog = check_ok("fn main() { if true { let _ = 1; } }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let int42 = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Int(42),
        ty: prog.types.int,
        span: dummy_span(),
    });
    let cond = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Bool(true),
        ty: prog.types.bool_,
        span: dummy_span(),
    });
    let _if_id = body.exprs.alloc(HirExpr {
        kind: HirExprKind::If {
            cond,
            then_stmts: vec![],
            then_tail: Some(int42),
            else_expr: None,
        },
        ty: prog.types.unit,
        span: dummy_span(),
    });
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("then_tail")), "{:?}", errs);

    // D5.1 positive: then_tail = Some(panic("x")) -> Ok.
    check_ok("fn main() { if true { panic(\"x\") }; }");

    // D5.2: Break inside requires block and Continue inside ensures block -> Err.
    let mut prog = check_ok("fn f(x: int) requires { { x > 0 } } {} fn main() {}");
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    let req_id = prog.fns[fid].requires[0];
    let body = prog.fns[fid].body.as_mut().unwrap();
    let brk = body.stmts.alloc(HirStmt { kind: HirStmtKind::Break, span: dummy_span() });
    if let HirExprKind::Block { stmts, .. } = &mut body.exprs[req_id].kind {
        stmts.push(brk);
    }
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("outside of any loop")), "{:?}", errs);

    let mut prog = check_ok("fn f(x: int) ensures { { x > 0 } } {} fn main() {}");
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    let ens_id = prog.fns[fid].ensures[0];
    let body = prog.fns[fid].body.as_mut().unwrap();
    let cont = body.stmts.alloc(HirStmt { kind: HirStmtKind::Continue, span: dummy_span() });
    if let HirExprKind::Block { stmts, .. } = &mut body.exprs[ens_id].kind {
        stmts.push(cont);
    }
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("outside of any loop")), "{:?}", errs);

    // D5.2 positive: loop { break; } inside requires block -> Ok.
    check_ok("fn f(x: int) requires { { loop { break; } x > 0 } } {} fn main() {}");

    // D5.3: Assign to Index { base: Local(immutable) } -> Err.
    let mut prog = check_ok("fn main() { var a = [1, 2]; a[0] = 3; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let a_loc = body.locals.values().find(|l| l.name == "a").unwrap().id;
    body.locals[a_loc].mutable = false;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not a mutable lvalue")), "{:?}", errs);

    // D5.3: Assign to FieldAccess { base: Index { .. } } over an immutable
    // array local -> Err (a mutable array base is a valid lvalue, see M-3).
    let mut prog = check_ok("struct P { x: int } fn main() { let ps = [P { x: 1 }]; let idx = ps[0]; let _ = idx; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let idx_id = body
        .exprs
        .iter()
        .find(|(_, e)| matches!(e.kind, HirExprKind::Index { .. }))
        .unwrap()
        .0;
    let fa = body.exprs.alloc(HirExpr {
        kind: HirExprKind::FieldAccess { base: idx_id, field_idx: 0 },
        ty: prog.types.int,
        span: dummy_span(),
    });
    let val = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Int(9),
        ty: prog.types.int,
        span: dummy_span(),
    });
    let st = body.stmts.alloc(HirStmt {
        kind: HirStmtKind::Assign { target: fa, op: None, value: val, op_span: dummy_span() },
        span: dummy_span(),
    });
    body.root_stmts.push(st);
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not a mutable lvalue")), "{:?}", errs);

    // D5.4: TyKind::Param rejected in headers and bodies.
    let mut prog = check_ok("struct S { x: int } enum E { A(int) } fn f(p: int) -> int { return p; } fn main() {}");
    let pt = prog.types.intern_param(0);
    prog.structs[StructId(0)].fields[0].ty = pt;
    assert!(verify_hir_headers(&prog).unwrap_err().iter().any(|e| e.contains("Param")));
    assert!(verify_hir(&prog).unwrap_err().iter().any(|e| e.message.contains("Param")));

    let mut prog = check_ok("enum E { A(int) } fn main() {}");
    let pt = prog.types.intern_param(0);
    prog.enums[EnumId(0)].variants[0].fields = HirVariantFields::Tuple(vec![pt]);
    assert!(verify_hir_headers(&prog).unwrap_err().iter().any(|e| e.contains("Param")));

    let mut prog = check_ok("fn f(p: int) {} fn main() {}");
    let pt = prog.types.intern_param(0);
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    prog.fns[fid].param_sigs[0].ty = pt;
    assert!(verify_hir_headers(&prog).unwrap_err().iter().any(|e| e.contains("Param")));

    let mut prog = check_ok("fn f() -> int { return 0; } fn main() {}");
    let pt = prog.types.intern_param(0);
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    prog.fns[fid].ret = pt;
    assert!(verify_hir_headers(&prog).unwrap_err().iter().any(|e| e.contains("Param")));

    // D5.5: By-value recursive types rejected independently by verify_hir.
    let mut prog = check_ok("struct Node { x: int } fn main() {}");
    let node_ty = prog.types.intern_struct(StructId(0));
    prog.structs[StructId(0)].fields[0].ty = node_ty;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("recursive")), "{:?}", errs);

    let mut prog = check_ok("struct Node { x: int } fn main() {}");
    let node_ty = prog.types.intern_struct(StructId(0));
    let opt_node = prog.types.intern_option(node_ty);
    prog.structs[StructId(0)].fields[0].ty = opt_node;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("recursive")), "{:?}", errs);

    // Positive: indirection via [Node] is allowed.
    check_ok("struct Node { next: [Node] } fn main() {}");

    // D5.6: Unhashable Map keys rejected independently in headers and locals (without MapNew).
    let mut prog = check_ok("fn main() { let x = 1; }");
    let t_mf = prog.types.intern_map(prog.types.float, prog.types.int);
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].body.as_mut().unwrap().locals[LocalId(0)].ty = t_mf;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not hashable")), "{:?}", errs);

    let mut prog = check_ok("fn main() { let x = 1; }");
    let t_mf = prog.types.intern_map(prog.types.float, prog.types.int);
    let t_amf = prog.types.intern_array(t_mf);
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].body.as_mut().unwrap().locals[LocalId(0)].ty = t_amf;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not hashable")), "{:?}", errs);

    let mut prog = check_ok("fn main() { let x = 1; }");
    let t_mf = prog.types.intern_map(prog.types.float, prog.types.int);
    let t_mm = prog.types.intern_map(prog.types.str_, t_mf);
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].body.as_mut().unwrap().locals[LocalId(0)].ty = t_mm;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not hashable")), "{:?}", errs);

    let mut prog = check_ok("struct S { x: int } fn main() {}");
    let t_mf = prog.types.intern_map(prog.types.float, prog.types.int);
    prog.structs[StructId(0)].fields[0].ty = t_mf;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("not hashable")), "{:?}", errs);
}

#[test]
fn d6_unifier_transactional_rollback_with_poison_infers() {
    let mut t = TyInterner::new();
    let mut u = Unifier::new();

    // Mismatch after poison_infers: Map[?0, int] vs Map[Error, float] -> ?0 restored unbound.
    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let m1 = t.intern_map(v0, t.int);
    let m2 = t.intern_map(t.error, t.float);
    assert!(matches!(u.unify(&t, m1, m2), Err(UnifyError::Mismatch { .. })));
    assert_eq!(u.shallow_resolve(&t, v0), v0);

    // InfiniteType after poison_infers: Result[?0, ?1] vs Result[Error, [?1]] -> both unbound.
    let a = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let b = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let arr_b = t.intern_array(b);
    let r1 = t.intern_result(a, b);
    let r2 = t.intern_result(t.error, arr_b);
    assert!(matches!(u.unify(&t, r1, r2), Err(UnifyError::InfiniteType { .. })));
    assert_eq!(u.shallow_resolve(&t, a), a);
    assert_eq!(u.shallow_resolve(&t, b), b);

    // Chained ?x -> ?y with path compression rolled back on mismatch.
    let x = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let y = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    assert!(u.unify(&t, x, y).is_ok());
    let f1 = t.intern_fn(vec![y, x, t.int], t.int);
    let f2 = t.intern_fn(vec![t.str_, t.str_, t.float], t.int);
    assert!(matches!(u.unify(&t, f1, f2), Err(UnifyError::Mismatch { .. })));
    assert_eq!(u.shallow_resolve(&t, x), y);
    assert_eq!(u.shallow_resolve(&t, y), y);

    // Successful composite unification with Error DOES keep poison_infers binding.
    let p = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let pm1 = t.intern_map(p, t.int);
    let pm2 = t.intern_map(t.error, t.int);
    assert_eq!(u.unify(&t, pm1, pm2), Ok(t.error));
    assert_eq!(u.shallow_resolve(&t, p), t.error);
}

#[test]
fn d7_local_inference_pattern_bindings_and_error_poisoning() {
    // D7.1: Array.join unifies Infer elem type with str.
    check_ok("fn main() { var xs = []; let s = xs.join(\",\"); assert(s == \"\"); }");
    let (_, d) = check_single("fn main() { let _ = [1].join(\",\"); }");
    assert!(codes(&d).contains(&"E161"), "{:?}", d);

    // D7.2: Unary `!` constrains Infer to bool.
    check_ok("fn main() { var xs = []; xs.push(false); let b = !xs[0]; assert(b); }");
    let (_, d) = check_single("fn main() { let _ = !1; }");
    assert!(codes(&d).contains(&"E123"), "{:?}", d);

    // D7.3: `str +=` unifies Infer RHS with str.
    check_ok("fn main() { var xs = []; var s = \"a\"; s += xs[0]; assert(s == \"a\"); }");
    let (_, d) = check_single("fn main() { var s = \"a\"; s += 1; }");
    assert!(codes(&d).contains(&"E310"), "{:?}", d);

    // D7.4: Variant patterns on Never bind subpattern variables.
    check_ok(
        "enum E { Pair(int, str), Named { x: int }, Unqual(int) }
         fn main() {
             let _ = match panic(\"x\") {
                 E.Pair(a, b) => a + b.len(),
                 E.Named { x: v } => v,
                 Unqual(u) => { let _ = u; 0 },
             };
         }",
    );
    let (_, d) = check_single(
        "enum E { Pair(int, int) }
         fn main() { let _ = match panic(\"x\") { E.Pair(a, a) => a }; }",
    );
    assert!(codes(&d).contains(&"E317"), "{:?}", d);

    // D7.5: Error operands poison Infer vars to prevent cascading E129.
    let error_cases = [
        ("fn main() { var xs = []; let _ = xs[0] + unknown; }", "E100"),
        ("fn main() { var xs = []; let _ = unknown + xs[0]; }", "E100"),
        ("fn main() { var xs = []; let _ = xs[0] == unknown; }", "E100"),
        ("fn main() { var xs = []; let _ = xs[0] < unknown; }", "E100"),
        ("fn main() { var xs = []; let _ = min(xs[0], unknown); }", "E100"),
        ("fn main() { var xs = []; xs[0] += unknown; }", "E100"),
        ("fn main() { var xs = []; let _ = xs[0] as BadType; }", "E101"),
    ];
    for (src, primary) in error_cases {
        let (_, diags) = check_single(src);
        let cs = codes(&diags);
        assert!(cs.contains(&primary), "expected {} for `{}`: {:?}", primary, src, diags);
        assert!(!cs.contains(&"E129"), "unexpected cascading E129 for `{}`: {:?}", src, diags);
    }
}

#[test]
fn p1_order_independent_compute_lub() {
    let perms = [
        "[xs[0], 1, 2.5]",
        "[xs[0], 2.5, 1]",
        "[1, xs[0], 2.5]",
        "[1, 2.5, xs[0]]",
        "[2.5, xs[0], 1]",
        "[2.5, 1, xs[0]]",
    ];
    for arr_expr in perms {
        let src = format!(
            "fn main() {{ var xs = []; let ys = {}; xs.push(3.5); assert(ys.len() == 3); }}",
            arr_expr
        );
        let prog = check_ok(&src);
        let mf = prog.main_fn.unwrap();
        let body = prog.fns[mf].body.as_ref().unwrap();
        let xs_loc = body.locals.values().find(|l| l.name == "xs").unwrap();
        assert_eq!(prog.format_ty(xs_loc.ty), "[float]", "failed for {}", arr_expr);
    }
}

#[test]
fn p2_indexed_assignment_mutability_rules() {
    // Allowed: non-Identifier indexed writes (field, fn call, block).
    check_ok(
        "struct S { arr: [int] }
         fn get_arr() -> [int] { return [1, 2]; }
         fn main() {
             let s = S { arr: [1, 2] };
             s.arr[0] = 9;
             get_arr()[0] = 8;
             var a = [1, 2];
             ({ a })[0] = 7;
         }",
    );
    // Forbidden: direct indexed write through immutable `let` variable -> E307.
    let (_, d1) = check_single("fn main() { let a = [1, 2]; a[0] = 3; }");
    assert!(codes(&d1).contains(&"E307"), "{:?}", d1);
    // Forbidden: rebinding a field of an immutable `let` struct -> E307.
    let (_, d2) = check_single("struct S { arr: [int] } fn main() { let s = S { arr: [1] }; s.arr = [2]; }");
    assert!(codes(&d2).contains(&"E307"), "{:?}", d2);
    // Field assignment through an array element with a mutable/array base.
    check_ok(
        "struct S { x: int }
         struct W { items: [S] }
         fn get_arr() -> [S] { return [S { x: 0 }]; }
         fn main() {
             var arr: [S] = [S { x: 1 }];
             arr[0].x = 5;
             arr[0].x += 2;
             var w = W { items: [S { x: 3 }] };
             w.items[0].x = 4;
             get_arr()[0].x = 9;
         }",
    );
    // Forbidden: field through an immutable local array -> E307.
    let (_, d3) = check_single(
        "struct S { x: int } fn main() { let arr: [S] = [S { x: 1 }]; arr[0].x = 5; }",
    );
    assert!(codes(&d3).contains(&"E307"), "{:?}", d3);
    // Forbidden: field of a Map element (not an addressable array lvalue) -> E307.
    let (_, d4) = check_single(
        "struct S { x: int }
         fn main() {
             var m: Map[str, S] = Map.new();
             m.set(\"k\", S { x: 1 });
             m[\"k\"].x = 5;
         }",
    );
    assert!(codes(&d4).contains(&"E307"), "{:?}", d4);
}

#[test]
fn p3_unreachable_trailing_if_not_promoted_to_return_tail() {
    check_ok(
        "fn f(c: bool) -> int {
             return 1;
             if c { println(\"a\"); } else { println(\"b\"); }
         }
         fn g() -> int {
             return 2;
             { println(\"dead\"); }
         }
         fn main() { assert(f(true) + g() == 3); }",
    );
    // Bad condition inside unreachable trailing `if` is still diagnosed.
    let (_, d) = check_single("fn f() -> int { return 1; if 123 { println(\"a\"); } else { println(\"b\"); } } fn main() {}");
    assert!(codes(&d).contains(&"E120"), "{:?}", d);
}

#[test]
fn p4_qualified_variant_pattern_infers_scrutinee() {
    let prog = check_ok(
        "enum Color { Red, Blue }
         enum E { Val(int), Empty }
         fn main() {
             var cs = [];
             let n = match cs[0] {
                 Color.Red => 1,
                 Blue => 2,
             };
             var es = [];
             let v = match es[0] {
                 E.Val(x) => x,
                 Empty => 0,
             };
             assert(n + v >= 0);
         }",
    );
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_ref().unwrap();
    assert_eq!(prog.format_ty(body.locals.values().find(|l| l.name == "cs").unwrap().ty), "[Color]");
    assert_eq!(prog.format_ty(body.locals.values().find(|l| l.name == "es").unwrap().ty), "[E]");

    // Unqualified variant pattern on Infer emits E312 without cascading E129.
    let (_, d) = check_single("fn main() { var xs = []; let _ = match xs[0] { Red => 1 }; }");
    assert!(codes(&d).contains(&"E312"), "{:?}", d);
    assert!(!codes(&d).contains(&"E129"), "{:?}", d);
}

#[test]
fn p5_unifier_forbids_nested_never_binding() {
    let mut t = TyInterner::new();
    let mut u = Unifier::new();

    // Top-level Never still succeeds without binding Infer.
    let v_top = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    assert_eq!(u.unify(&t, t.never, v_top), Ok(v_top));
    assert_eq!(u.unify(&t, v_top, t.never), Ok(v_top));
    assert_eq!(u.shallow_resolve(&t, v_top), v_top);

    // Nested Never inside composite types must NOT bind Infer.
    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let arr_v0 = t.intern_array(v0);
    let arr_never = t.intern_array(t.never);
    assert!(matches!(u.unify(&t, arr_v0, arr_never), Err(UnifyError::Mismatch { .. })));
    assert_eq!(u.shallow_resolve(&t, v0), v0);

    let v1 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    assert!(matches!(u.unify(&t, v1, arr_never), Err(UnifyError::Mismatch { .. })));
    assert_eq!(u.shallow_resolve(&t, v1), v1);

    let k = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let val = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let m1 = t.intern_map(k, val);
    let m2 = t.intern_map(t.str_, t.never);
    assert!(matches!(u.unify(&t, m1, m2), Err(UnifyError::Mismatch { .. })));
    assert_eq!(u.shallow_resolve(&t, k), k);
    assert_eq!(u.shallow_resolve(&t, val), val);
}

#[test]
fn review_hardening_regressions() {
    // Reviewer A #1: top-level path-compression write rolled back on Err.
    let mut t = TyInterner::new();
    let mut u = Unifier::new();
    let v0 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    let v1 = u.fresh(&mut t, dummy_span(), InferOriginKind::General);
    assert!(u.unify(&t, v0, v1).is_ok());
    assert!(u.unify(&t, v1, t.int).is_ok());
    assert!(u.unify(&t, v0, t.str_).is_err());
    assert_eq!(u.shallow_resolve(&t, v0), t.int);
    assert_eq!(u.shallow_resolve(&t, v1), t.int);

    // Reviewer A #2: D3 span-containment deduplication.
    let (_, d_same_line) = check_single(
        "fn main() { let a: Map[float, int] = Map.new(); let b: Map[float, str] = Map.new(); }",
    );
    assert_eq!(d_same_line.iter().filter(|d| d.code == "E103").count(), 2, "{:?}", d_same_line);

    let (_, d_multiline) = check_single(
        "fn main() {\n    let x: Map[float, int] =\n        Map.new();\n}",
    );
    assert_eq!(d_multiline.iter().filter(|d| d.code == "E103").count(), 1, "{:?}", d_multiline);

    // Reviewers A #3 / B #5: missed poison_infers sites + E313/E314/E315/E108 pattern bindings.
    let no_cascade_cases = [
        ("fn main() { var m = Map.new(); m.foo = 1; }", "E308"),
        ("fn main() { var xs = []; 1 = xs[0]; }", "E309"),
        ("fn main() { var xs = []; let _ = xs[0]?; }", "E186"),
        ("enum E { A { x: int } } fn main() { var xs = []; let _ = E.A(xs[0]); }", "E112"),
        ("enum E { A(int) } fn main() { let _ = match E.A(1) { E.Nope(x) => x }; }", "E313"),
    ];
    for (src, primary) in no_cascade_cases {
        let (_, diags) = check_single(src);
        let cs = codes(&diags);
        assert!(cs.contains(&primary), "expected {} for `{}`: {:?}", primary, src, diags);
        assert!(
            !cs.contains(&"E129") && !cs.contains(&"E320") && !cs.contains(&"E100"),
            "unexpected cascade for `{}`: {:?}",
            src,
            diags
        );
    }

    // M5: Option/Result constructors and patterns are now supported; array
    // element errors must still surface without cascading E129.
    for src in [
        "fn main() { var xs = []; let _ = Some(xs[0]); }",
        "fn main() { var xs = []; let _ = match xs[0] { Some(x) => x }; }",
    ] {
        let (_, diags) = check_single(src);
        let cs = codes(&diags);
        assert!(!cs.contains(&"E108"), "unexpected E108 for `{}`: {:?}", src, diags);
        assert!(!cs.contains(&"E100"), "unexpected E100 for `{}`: {:?}", src, diags);
    }

    // Reviewer B #1: concrete_exp returns resolved TyId, not raw Infer TyId.
    check_ok(
        "fn main() {
             var xs = [];
             xs.push(());
             xs.push(if true { println(\"hi\"); } else { () });
         }",
    );
    let (_, d_err_exp) = check_single(
        "fn main() {
             var xs = [];
             xs.push(unknown);
             xs.push(if true { println(\"hi\"); } else { () });
         }",
    );
    assert!(codes(&d_err_exp).contains(&"E100"), "{:?}", d_err_exp);
    assert!(!codes(&d_err_exp).contains(&"E135"), "unexpected E135: {:?}", d_err_exp);

    // Reviewer B #2a: `if / else if` without final `else` emits E145, not E121.
    let (_, d_elseif) = check_single(
        "fn f(a: bool, b: bool) -> int { if a { return 1; } else if b { return 2; } } fn main() {}",
    );
    assert!(codes(&d_elseif).contains(&"E145"), "{:?}", d_elseif);
    assert!(!codes(&d_elseif).contains(&"E121"), "{:?}", d_elseif);

    // Reviewer B #2b: unreachable trailing `match` after `return` is not promoted to tail.
    check_ok(
        "fn g(c: bool) -> int {
             return 1;
             match c {
                 true => println(\"a\"),
                 false => println(\"b\"),
             }
         }
         fn main() { assert(g(true) == 1); }",
    );

    // Reviewer B #3: verifier handles diamond DAG in linear time without stack overflow.
    let mut prog = check_ok("fn main() { let _ = { panic(\"x\"); }; }");
    let mf = prog.main_fn.unwrap();
    let body = prog.fns[mf].body.as_mut().unwrap();
    let b_true = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Bool(true),
        ty: prog.types.bool_,
        span: dummy_span(),
    });
    let msg_id = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Str("boom".to_string()),
        ty: prog.types.str_,
        span: dummy_span(),
    });
    let mut cur = body.exprs.alloc(HirExpr {
        kind: HirExprKind::BuiltinCall {
            op: BuiltinOp::Panic,
            args: vec![msg_id],
        },
        ty: prog.types.never,
        span: dummy_span(),
    });
    for _ in 0..40 {
        cur = body.exprs.alloc(HirExpr {
            kind: HirExprKind::If {
                cond: b_true,
                then_stmts: vec![],
                then_tail: Some(cur),
                else_expr: Some(cur),
            },
            ty: prog.types.never,
            span: dummy_span(),
        });
    }
    let st = body.stmts.alloc(HirStmt { kind: HirStmtKind::Expr(cur), span: dummy_span() });
    let _blk = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Block { stmts: vec![st], tail: None },
        ty: prog.types.never,
        span: dummy_span(),
    });
    verify_hir(&prog).unwrap();

    // Reviewer B #4: independent verifier rejects TyKind::Never in headers and nested types.
    let mut prog = check_ok("struct S { x: int } fn main() {}");
    prog.structs[StructId(0)].fields[0].ty = prog.types.never;
    assert!(verify_hir_headers(&prog).unwrap_err().iter().any(|e| e.contains("Never")));
    assert!(verify_hir(&prog).unwrap_err().iter().any(|e| e.message.contains("Never")));

    let mut prog = check_ok("fn main() { let x = 1; }");
    let arr_never = prog.types.intern_array(prog.types.never);
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].body.as_mut().unwrap().locals[LocalId(0)].ty = arr_never;
    let errs = verify_hir(&prog).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("Never")), "{:?}", errs);
}

/* ---------- 6. Integration over all existing repo .quill files ---------- */

#[test]
fn integration_check_and_verify_existing_quill_suite() {
    let entries = [
        "tests/basics_test.quill",
        "tests/types_test.quill",
        "tests/stdlib_test.quill",
        "tests/regression_test.quill",
        "tests/map_edge_test.quill",
        "tests/arith_edge_test.quill",
        "tests/modules/main.quill",
        "tests/memory/arith_sanitized.quill",
        "tests/memory/borrowing.quill",
        "tests/memory/borrow_params.quill",
        "tests/memory/control_flow.quill",
        "tests/memory/lifetime_m0.quill",
        "tests/memory/move_opt.quill",
        "tests/memory/ownership.quill",
        "tests/memory/short_circuit.quill",
        "tests/memory/string_identity.quill",
        "tests/memory/remediation_h1_place_lifetime.quill",
        "tests/memory/remediation_h2_key_lifetime.quill",
        "tests/memory/remediation_h3_contract_zero.quill",
        "tests/memory/remediation_h4_eval_order.quill",
        "tests/memory/remediation_h4_try_effects.quill",
        "tests/memory/remediation_m2_array_repeat.quill",
        "tests/memory/remediation_combined.quill",
        "tests/remediation_eval_order_test.quill",
        "examples/hello.quill",
        "examples/fibonacci.quill",
        "examples/wordcount.quill",
        "examples/json_config.quill",
        "bench/bench.quill",
        "bench/containers.quill",
        "bench/map_ops.quill",
        "bench/mem.quill",
    ];
    let root = Path::new(".");
    for rel in entries {
        let entry = root.join(rel);
        let dir = entry.parent().unwrap_or(root);
        let loaded = crate::load_programs(&entry, dir)
            .unwrap_or_else(|e| panic!("load_programs failed for {}: {:?}", rel, e));
        let inputs = ModuleInput::from_loaded(&loaded);
        let (prog, diags) = lower_and_check(&inputs);
        assert!(diags.is_empty(), "{}: {:?}", rel, diags);
        verify_hir(&prog).unwrap_or_else(|e| panic!("{}: {:?}", rel, e));
    }
}

/* ---------- 6. Performance & memory measurements ---------- */

#[test]
fn m3_perf_and_memory_measurements() {
    let mut src = String::with_capacity(600_000);
    for i in 0..5_000 {
        src.push_str(&format!(
            "fn f_{}(x: int) -> int {{\n    let a = x + {};\n    let b = a * 2 - {};\n    if b > 100 {{ return b; }}\n    return a + b;\n}}\n",
            i, i % 97, i % 13
        ));
    }
    src.push_str("fn main() {}\n");
    let ast = parse_src(&src, "large_30k_synth.quill");
    let inputs = [ModuleInput { name: "", file: "large_30k_synth.quill", program: &ast }];

    let t0 = Instant::now();
    let (mut prog, idx, d1) = collect_items(&inputs);
    let dt1 = t0.elapsed();

    let t1 = Instant::now();
    let d2 = resolve_headers(&mut prog, &inputs, &idx);
    let dt2 = t1.elapsed();

    let t2 = Instant::now();
    let (d3, cstats) = check_bodies(&mut prog, &inputs, &idx);
    let dt3 = t2.elapsed();

    let t3 = Instant::now();
    verify_hir(&prog).unwrap();
    let dt4 = t3.elapsed();

    assert!(d1.is_empty() && d2.is_empty() && d3.is_empty());
    let istats = prog.types.stats();
    eprintln!(
        "[m3-perf] 5000_fns pass1={:?} pass2={:?} pass3={:?} verify={:?} total={:?} heap_bytes={} types={} hits={}/{} ({:.1}%) infer_vars={} unify_calls={}",
        dt1,
        dt2,
        dt3,
        dt4,
        dt1 + dt2 + dt3 + dt4,
        prog.approx_heap_bytes(),
        prog.types.len(),
        istats.hits,
        istats.lookups,
        if istats.lookups > 0 { (istats.hits as f64 / istats.lookups as f64) * 100.0 } else { 0.0 },
        cstats.infer_vars_created,
        cstats.unify_calls,
    );
}
