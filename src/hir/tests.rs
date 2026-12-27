//! Focused unit, integration, and performance tests for Phase 10B M2:
//! Arenas, `TyInterner`, Pass 1 (`collect`), Pass 2 (`resolve`),
//! `verify_hir_headers`, and the `(void)` `extern fn` prototype fix.

use super::*;
use crate::ast::Program;
use crate::lexer::Span;
use std::path::Path;
use std::time::Instant;

fn parse_src(src: &str, file: &str) -> Program {
    crate::lex_and_parse(src, file).unwrap_or_else(|errs| {
        panic!("parse failed for {}: {:?}", file, errs);
    })
}

fn lower_single(src: &str) -> (HirProgram, CollectIndex, Vec<Diagnostic>) {
    let p = parse_src(src, "test.quill");
    let inputs = [ModuleInput { name: "", file: "test.quill", program: &p }];
    lower_headers(&inputs)
}

fn lower_multi(mods: &[(&str, &str, &str)]) -> (HirProgram, CollectIndex, Vec<Diagnostic>) {
    let parsed: Vec<(&str, &str, Program)> = mods
        .iter()
        .map(|(name, file, src)| (*name, *file, parse_src(src, file)))
        .collect();
    let inputs: Vec<ModuleInput<'_>> = parsed
        .iter()
        .map(|(name, file, program)| ModuleInput { name, file, program })
        .collect();
    lower_headers(&inputs)
}

fn codes(diags: &[Diagnostic]) -> Vec<&'static str> {
    diags.iter().map(|d| d.code).collect()
}

fn dummy_span() -> Span {
    Span { start: 0, end: 0, line: 1, col: 1 }
}

/* ---------- Arena tests ---------- */

#[test]
fn arena_alloc_identity_and_stability() {
    let mut arena: Arena<ExprId, i64> = Arena::new();
    assert!(arena.is_empty());
    assert_eq!(arena.len(), 0);

    let first = arena.alloc(10);
    let second = arena.alloc(20);
    assert_eq!(first, ExprId(0));
    assert_eq!(second, ExprId(1));
    assert_eq!(arena[first], 10);
    assert_eq!(arena.get(second), Some(&20));
    assert!(arena.contains(first));
    assert!(!arena.contains(ExprId(2)));

    // Mutate in place via IndexMut.
    arena[first] = 42;
    assert_eq!(arena[first], 42);

    // Force many Vec reallocations and verify all IDs remain stable.
    let n = 10_000usize;
    let ids: Vec<ExprId> = (0..n).map(|i| arena.alloc(i as i64 * 3)).collect();
    assert_eq!(arena.len(), n + 2);
    assert!(arena.approx_heap_bytes() >= arena.len() * std::mem::size_of::<i64>());
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(id.0 as usize, i + 2);
        assert_eq!(arena[*id], i as i64 * 3);
    }
    assert_eq!(arena[first], 42);
    assert_eq!(arena[second], 20);
}

#[test]
fn arena_deeply_nested_body_drops_without_stack_overflow() {
    let mut body = HirBody::new();
    let ty_int = TyId(0);
    let mut cur = body.exprs.alloc(HirExpr {
        kind: HirExprKind::Int(1),
        ty: ty_int,
        span: dummy_span(),
    });
    // Build a 2,500-deep chain of Unary nodes. Flat Vec arena drops in O(1) stack.
    for _ in 0..2_500 {
        cur = body.exprs.alloc(HirExpr {
            kind: HirExprKind::Unary { op: UnOp::Neg, expr: cur },
            ty: ty_int,
            span: dummy_span(),
        });
    }
    body.tail = Some(cur);
    assert_eq!(body.exprs.len(), 2_501);
    assert!(body.approx_heap_bytes() > 0);

    // Verify bounds against a fresh HirProgram containing one fn with this body.
    let (mut prog, _, diags) = lower_single("fn main() {}");
    assert!(diags.is_empty());
    let mf = prog.main_fn.unwrap();
    prog.fns[mf].body = Some(body);
    assert!(verify_hir_headers(&prog).is_ok());
    // Dropping `prog` here releases the entire 2,501-node arena in O(1) stack.
}

#[test]
fn arena_partial_lowering_and_drop_leave_no_shared_state() {
    // Repeated failed lowerings must stay completely isolated.
    for _ in 0..5 {
        let (_prog, _idx, diags) = lower_single(
            "struct A { x: UnknownType } enum Empty {} fn main(bad: int) -> str { return \"\"; }",
        );
        let cs = codes(&diags);
        assert!(cs.contains(&"E101"));
        assert!(cs.contains(&"E030"));
        assert!(cs.contains(&"E031"));
    }
    let (ok_prog, _idx, ok_diags) = lower_single("fn main() -> int { return 0; }");
    assert!(ok_diags.is_empty());
    assert!(verify_hir_headers(&ok_prog).is_ok());
}

/* ---------- TyInterner tests ---------- */

#[test]
fn ty_interner_primitives_and_structural_dedup() {
    let mut interner = TyInterner::new();
    assert_eq!(interner.len(), 8);
    assert_eq!(interner.debug_ty(interner.int), "int");
    assert_eq!(interner.debug_ty(interner.float), "float");
    assert_eq!(interner.debug_ty(interner.bool_), "bool");
    assert_eq!(interner.debug_ty(interner.str_), "str");
    assert_eq!(interner.debug_ty(interner.unit), "()");
    assert_eq!(interner.debug_ty(interner.json), "Json");
    assert_eq!(interner.debug_ty(interner.never), "!");
    assert_eq!(interner.debug_ty(interner.error), "<error>");

    let a1 = interner.intern_array(interner.int);
    let a2 = interner.intern_array(interner.int);
    assert_eq!(a1, a2);
    assert_ne!(a1, interner.intern_array(interner.float));

    let m1 = interner.intern_map(interner.str_, interner.int);
    let m2 = interner.intern_map(interner.str_, interner.int);
    assert_eq!(m1, m2);
    assert_ne!(m1, interner.intern_map(interner.int, interner.str_));

    let o1 = interner.intern_option(interner.int);
    let o2 = interner.intern_option(interner.int);
    assert_eq!(o1, o2);
    assert_ne!(o1, interner.intern_option(interner.str_));

    let r1 = interner.intern_result(interner.int, interner.str_);
    let r2 = interner.intern_result(interner.int, interner.str_);
    assert_eq!(r1, r2);
    assert_ne!(r1, interner.intern_result(interner.str_, interner.int));

    let fn1 = interner.intern_fn(vec![interner.int, interner.str_], interner.bool_);
    let fn2 = interner.intern_fn(vec![interner.int, interner.str_], interner.bool_);
    assert_eq!(fn1, fn2);
    assert_eq!(interner.debug_ty(fn1), "fn(int, str) -> bool");

    // Empty-arg generic normalization.
    let s0 = interner.intern_struct(StructId(0));
    assert_eq!(s0, interner.intern_generic_struct(StructId(0), vec![]));
    let e0 = interner.intern_enum(EnumId(0));
    assert_eq!(e0, interner.intern_generic_enum(EnumId(0), vec![]));
    let gs = interner.intern_generic_struct(StructId(0), vec![interner.int]);
    assert_ne!(s0, gs);
    assert_eq!(gs, interner.intern_generic_struct(StructId(0), vec![interner.int]));

    // Type parameters and inference vars stay distinct.
    assert_ne!(interner.intern_param(0), interner.intern_param(1));
    assert_ne!(interner.intern_infer(InferVarId(0)), interner.intern_infer(InferVarId(1)));
    // Direct `intern` canonicalizes empty-arg generic types and tracks transitive flags.
    let s0_direct = interner.intern(TyKind::GenericStruct { id: StructId(0), args: vec![] });
    let e0_direct = interner.intern(TyKind::GenericEnum { id: EnumId(0), args: vec![] });
    assert_eq!(s0_direct, s0);
    assert_eq!(e0_direct, e0);

    let p0 = interner.intern_param(0);
    let i3 = interner.intern_infer(InferVarId(3));
    let opt_infer = interner.intern_option(i3);
    let arr_err = interner.intern_array(interner.error);
    let opt_param = interner.intern_option(p0);
    assert!(interner.has_infer(opt_infer));
    assert!(!interner.has_error(opt_infer));
    assert!(interner.has_error(arr_err));
    assert!(interner.has_param(opt_param));
    assert!(!interner.has_infer(o1));
    assert!(!interner.has_error(o1));
    assert!(!interner.has_param(o1));
    assert_eq!(interner.debug_ty(p0), "T0");
    assert_eq!(interner.debug_ty(i3), "?3");

    // Ownership predicates.
    assert!(interner.is_ref(interner.str_));
    assert!(interner.is_ref(a1));
    assert!(interner.is_ref(m1));
    assert!(interner.is_ref(interner.json));
    assert!(!interner.is_ref(interner.int));
    assert!(!interner.is_ref(interner.unit));
    assert!(interner.is_owned(o1));
    assert!(interner.is_owned(r1));
    assert!(interner.is_owned(s0));
    assert!(interner.is_owned(e0));
    assert!(!interner.is_owned(interner.bool_));

    let st = interner.stats();
    assert_eq!(st.lookups, st.hits + st.misses);
    assert!(st.hits >= 6);
    assert!(interner.verify_invariants(1, 1).is_ok());
}

#[test]
fn ty_interner_does_not_collapse_distinct_nominal_types() {
    let (prog, _, diags) = lower_multi(&[
        ("a", "a.quill", "struct Pair { x: int, y: int } enum Flag { On, Off }"),
        ("b", "b.quill", "struct Pair { x: int, y: int } enum Flag { On, Off }"),
        (
            "",
            "main.quill",
            "import a; import b; struct LocalPair { x: int, y: int } fn main() {}",
        ),
    ]);
    assert!(diags.is_empty(), "{:?}", diags);
    assert_eq!(prog.structs.len(), 3);
    assert_eq!(prog.enums.len(), 2);

    let mut t = prog.types;
    let s0 = t.intern_struct(StructId(0));
    let s1 = t.intern_struct(StructId(1));
    let s2 = t.intern_struct(StructId(2));
    assert_ne!(s0, s1);
    assert_ne!(s1, s2);
    assert_ne!(s0, s2);
    assert_ne!(t.intern_enum(EnumId(0)), t.intern_enum(EnumId(1)));
}

#[test]
fn ty_interner_span_independent_and_deep_nesting_linear() {
    let (prog, _, diags) = lower_single(
        "fn f(a: Option[Result[int, str]], b: Option[Result[int, str]]) -> Result[(), str] { return Ok(()); } fn main() {}",
    );
    assert!(diags.is_empty(), "{:?}", diags);
    let fid = prog.modules[prog.root_module.unwrap()].fn_by_name["f"];
    let ps = &prog.fns[fid].param_sigs;
    assert_ne!(ps[0].span, ps[1].span, "params must have distinct source spans");
    assert_eq!(ps[0].ty, ps[1].ty, "equal types at different spans share one TyId");
    assert_eq!(prog.format_ty(ps[0].ty), "Option[Result[int, str]]");
    assert_eq!(prog.types.debug_ty(ps[0].ty), "Option[Result[int, str]]");

    // Deep nesting stress (depth 2,000) — must stay fast and never overflow stack.
    let mut interner = TyInterner::new();
    let t0 = Instant::now();
    let mut cur = interner.int;
    for _ in 0..2_000 {
        cur = interner.intern_option(cur);
    }
    let elapsed = t0.elapsed();
    let formatted = interner.debug_ty(cur);
    assert!(formatted.starts_with("Option[Option["));
    assert!(formatted.contains("int]]"));
    assert!(formatted.ends_with(&"]".repeat(2_000)));
    assert_eq!(interner.len(), 8 + 2_000);
    assert!(elapsed.as_secs_f64() < 1.0, "deep interning took too long: {:?}", elapsed);
    // Re-interning the exact same chain should produce 100% cache hits.
    let hits_before = interner.stats().hits;
    let mut cur2 = interner.int;
    for _ in 0..2_000 {
        cur2 = interner.intern_option(cur2);
    }
    assert_eq!(cur, cur2);
    assert_eq!(interner.stats().hits - hits_before, 2_000);
    assert!(interner.verify_invariants(0, 0).is_ok());
}

/* ---------- Pass 1 tests (independent of Pass 2) ---------- */

#[test]
fn pass1_collects_modules_cycles_and_leaves_headers_unresolved() {
    let a = parse_src(
        "import b; import math; struct SA { x: int } enum EA { A, B } fn fa(s: SA) -> int { return s.x; }",
        "a.quill",
    );
    let b = parse_src(
        "import a; struct SB { y: str } fn fb(s: SB) -> int { return 0; }",
        "b.quill",
    );
    let main = parse_src("import a; import b as bee; fn main() {}", "main.quill");
    let inputs = [
        ModuleInput { name: "a", file: "a.quill", program: &a },
        ModuleInput { name: "b", file: "b.quill", program: &b },
        ModuleInput { name: "", file: "main.quill", program: &main },
    ];
    let (prog, idx, diags) = collect_items(&inputs);
    assert!(diags.is_empty(), "{:?}", diags);
    assert_eq!(prog.modules.len(), 3);
    assert_eq!(prog.structs.len(), 2);
    assert_eq!(prog.enums.len(), 1);
    assert_eq!(prog.fns.len(), 3);
    assert_eq!(idx.struct_ast.len(), 2);
    assert_eq!(idx.enum_ast.len(), 1);
    assert_eq!(idx.fn_ast.len(), 3);

    // Strictly Pass 1: fields, variants, and param_sigs are NOT resolved yet.
    assert!(prog.structs[StructId(0)].fields.is_empty());
    assert!(prog.enums[EnumId(0)].variants.is_empty());
    assert!(prog.fns[FnId(0)].param_sigs.is_empty());

    // Mutual imports and builtin import alias resolved.
    let ma = prog.module_by_name["a"];
    let mb = prog.module_by_name["b"];
    let mm = prog.root_module.unwrap();
    assert_eq!(prog.modules[ma].import_aliases["b"], ImportTarget::User(mb));
    assert_eq!(prog.modules[ma].import_aliases["math"], ImportTarget::Builtin(BuiltinModule::Math));
    assert_eq!(prog.modules[mb].import_aliases["a"], ImportTarget::User(ma));
    assert_eq!(prog.modules[mm].import_aliases["bee"], ImportTarget::User(mb));
}

#[test]
fn pass1_errors_e020_e021_e022_e023_e024_e028() {
    let p_missing = parse_src("import nope;", "m.quill");
    let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "m.quill", program: &p_missing }]);
    assert_eq!(codes(&d), vec!["E020"]);
    assert_eq!(d[0].file, "m.quill");
    assert_eq!(d[0].span.line, 1);

    let p_dup = parse_src("fn f() {} fn f() {} struct S {} struct S {} enum S { A } fn S() {}", "d.quill");
    let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "d.quill", program: &p_dup }]);
    let cs = codes(&d);
    assert!(cs.contains(&"E022"), "{:?}", d);
    assert!(cs.contains(&"E023"), "{:?}", d);
    assert!(cs.contains(&"E024"), "{:?}", d);

    // E021 duplicate module name.
    let p1 = parse_src("fn a() {}", "first.quill");
    let p2 = parse_src("fn b() {}", "second.quill");
    let (_, _, d) = collect_items(&[
        ModuleInput { name: "dup", file: "first.quill", program: &p1 },
        ModuleInput { name: "dup", file: "second.quill", program: &p2 },
    ]);
    assert_eq!(codes(&d), vec!["E021"]);
    assert_eq!(d[0].file, "second.quill");

    // E028 cross-module duplicate extern fn export.
    let pe1 = parse_src("extern fn c_api();", "e1.quill");
    let pe2 = parse_src("extern fn c_api();", "e2.quill");
    let (prog, _, d) = collect_items(&[
        ModuleInput { name: "e1", file: "e1.quill", program: &pe1 },
        ModuleInput { name: "e2", file: "e2.quill", program: &pe2 },
    ]);
    assert_eq!(codes(&d), vec!["E028"]);
    assert_eq!(d[0].file, "e2.quill");
    // Duplicate remains registered as non-exported so local calls do not cascade E110.
    assert_eq!(prog.fns.len(), 2);
    assert!(prog.fns[FnId(0)].export);
    assert!(!prog.fns[FnId(1)].export);
}

#[test]
fn pass1_and_pass2_reject_all_reserved_prelude_names_with_e029() {
    for name in RESERVED_PRELUDE_NAMES {
        let p_s = parse_src(&format!("struct {} {{}}", name), "s.quill");
        let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "s.quill", program: &p_s }]);
        assert_eq!(codes(&d), vec!["E029"], "struct {}", name);

        let p_e = parse_src(&format!("enum {} {{ A }}", name), "e.quill");
        let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "e.quill", program: &p_e }]);
        assert_eq!(codes(&d), vec!["E029"], "enum {}", name);

        let p_f = parse_src(&format!("fn {}() {{}}", name), "f.quill");
        let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "f.quill", program: &p_f }]);
        assert_eq!(codes(&d), vec!["E029"], "fn {}", name);

        let p_i = parse_src(&format!("import math as {};", name), "i.quill");
        let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "i.quill", program: &p_i }]);
        assert_eq!(codes(&d), vec!["E029"], "alias {}", name);

        let (_, _, d2) = lower_single(&format!("fn helper({}: int) {{}} fn main() {{}}", name));
        assert_eq!(codes(&d2), vec!["E029"], "param {}", name);
    }
}

/* ---------- Pass 2 tests ---------- */

#[test]
fn pass2_resolves_cross_module_types_and_ambiguity() {
    let (prog, _, diags) = lower_multi(&[
        ("a", "a.quill", "struct Shared { x: int } struct Node { next: [Node] }"),
        ("b", "b.quill", "struct Shared { y: str }"),
        (
            "",
            "main.quill",
            "import a; import a as a2; import b; fn bad(x: Shared) {} fn ok(n: Node) -> () { return (); } fn main() {}",
        ),
    ]);
    assert_eq!(codes(&diags), vec!["E104"]);
    assert_eq!(diags[0].file, "main.quill");
    assert!(prog.structs.len() == 3);

    // Repeated import of the same module must NOT cause spurious E104.
    let (prog2, _, diags2) = lower_multi(&[
        ("a", "a.quill", "struct Only { x: int }"),
        ("", "main.quill", "import a; import a as a2; fn ok(x: Only) {} fn main() {}"),
    ]);
    assert!(diags2.is_empty(), "{:?}", diags2);
    assert!(verify_hir_headers(&prog2).is_ok());

    // Mutual module type references resolve cleanly.
    let (prog3, _, diags3) = lower_multi(&[
        ("a", "a.quill", "import b; struct SA { b_ref: [SB] }"),
        ("b", "b.quill", "import a; struct SB { a_ref: [SA] }"),
        ("", "main.quill", "import a; import b; fn main() {}"),
    ]);
    assert!(diags3.is_empty(), "{:?}", diags3);
    assert!(verify_hir_headers(&prog3).is_ok());
}

#[test]
fn pass2_unit_allowed_everywhere_and_enum_errors() {
    let (prog, _, diags) = lower_single(
        "struct U { u: (), arr: [()], m: Map[str, ()], o: Option[()], r: Result[(), str] }
         enum EU { A, B(()), C { x: () } }
         fn take(u: ()) -> () { return u; }
         fn main() {}",
    );
    assert!(diags.is_empty(), "{:?}", diags);
    assert!(verify_hir_headers(&prog).is_ok());

    // 0-variant enum rejected with E030.
    let (_, _, d) = lower_single("enum Empty {} fn main() {}");
    assert_eq!(codes(&d), vec!["E030"]);

    // Duplicate fields (E025), duplicate variants (E026), duplicate params (E027).
    let (_, _, d) = lower_single(
        "struct S { a: int, a: str }
         enum E { X, X, Y { f: int, f: int } }
         fn p(a: int, a: int) {}
         fn main() {}",
    );
    let cs = codes(&d);
    assert_eq!(cs.iter().filter(|&&c| c == "E025").count(), 2, "{:?}", d);
    assert!(cs.contains(&"E026"), "{:?}", d);
    assert!(cs.contains(&"E027"), "{:?}", d);

    // E101 unknown, E106 unimplemented fixed-width / [T; N], E107 wrong generic arity.
    let (_, _, d) = lower_single(
        "struct B { u: NoSuch, i: i32, f: [int; 4], m: Map[int], o: Option[int, str], r: Result[int], j: Json[int] }
         fn main() {}",
    );
    let cs = codes(&d);
    assert!(cs.contains(&"E101"), "{:?}", d);
    assert!(cs.contains(&"E106"), "{:?}", d);
    assert!(cs.contains(&"E107"), "{:?}", d);
}

#[test]
fn pass2_transitive_extern_fn_ban_e188() {
    // Direct param / return.
    for src in [
        "extern fn f(x: Option[int]);",
        "extern fn f() -> Result[int, str];",
        "struct W { o: Option[str] } extern fn f(w: W);",
        "enum E { None_, Has(Result[int, str]) } struct W { e: E } extern fn f() -> W;",
        "extern fn f(xs: [Option[int]]);",
        "extern fn f(m: Map[str, Result[int, str]]);",
        "struct BadNode { next: [BadNode], o: Option[int] } extern fn f(n: BadNode);",
    ] {
        let (_, _, d) = lower_single(src);
        assert!(codes(&d).contains(&"E188"), "expected E188 for `{}`: {:?}", src, d);
    }

    // Recursive struct WITHOUT Option/Result must terminate and be accepted.
    let (prog, _, diags) = lower_single(
        "struct GoodNode { val: int, next: [GoodNode] } extern fn f(n: GoodNode) -> GoodNode; fn main() {}",
    );
    assert!(diags.is_empty(), "{:?}", diags);
    assert!(verify_hir_headers(&prog).is_ok());
}

#[test]
fn pass2_main_signature_validation() {
    for (src, expected) in [
        ("fn main() {}", MainKind::Unit),
        ("fn main() -> int { return 0; }", MainKind::Int),
        ("fn main() -> Result[(), str] { return Ok(()); }", MainKind::ResultUnitStr),
        ("fn main() -> Result[int, str] { return Ok(0); }", MainKind::ResultIntStr),
    ] {
        let (prog, _, diags) = lower_single(src);
        assert!(diags.is_empty(), "{}: {:?}", src, diags);
        assert_eq!(prog.main_kind, expected, "{}", src);
        assert!(prog.main_fn.is_some());
        assert!(verify_hir_headers(&prog).is_ok());
    }

    for bad in [
        "fn main(x: int) {}",
        "fn main() -> str { return \"\"; }",
        "fn main() -> Result[str, str] { return Ok(\"\"); }",
        "fn main() -> Result[int, int] { return Ok(0); }",
        "fn main() -> Option[int] { return None; }",
        "extern fn main();",
        "extern fn main() {}",
    ] {
        let (prog, _, diags) = lower_single(bad);
        assert!(codes(&diags).contains(&"E031"), "expected E031 for `{}`: {:?}", bad, diags);
        assert_eq!(prog.main_kind, MainKind::None, "invalid main must not leave valid main_kind for `{}`", bad);
    }

    // Non-root module `extern fn main();` collides with C entry point -> E031.
    let (_, _, ext_main_diags) = lower_multi(&[
        ("helper", "helper.quill", "extern fn main();"),
        ("", "main.quill", "import helper; fn main() {}"),
    ]);
    assert!(codes(&ext_main_diags).contains(&"E031"), "{:?}", ext_main_diags);

    // Non-root module `fn main(x: int) -> str` is just a regular function.
    let (prog, _, diags) = lower_multi(&[
        ("helper", "helper.quill", "fn main(x: int) -> str { return \"ok\"; }"),
        ("", "main.quill", "import helper; fn main() {}"),
    ]);
    assert!(diags.is_empty(), "{:?}", diags);
    assert_eq!(prog.main_kind, MainKind::Unit);
    assert!(verify_hir_headers(&prog).is_ok());
}

#[test]
fn verify_hir_headers_catches_injected_violations() {
    let (mut prog, _, diags) = lower_single("enum E { A } fn main() {}");
    assert!(diags.is_empty());
    assert!(verify_hir_headers(&prog).is_ok());

    prog.enums[EnumId(0)].variants.clear();
    let errs = verify_hir_headers(&prog).expect_err("expected empty-enum invariant error");
    assert!(errs.iter().any(|e| e.contains("zero variants")), "{:?}", errs);

    // Nested Option[<error>] in struct field must be caught in O(1) via flags.
    let (mut prog2, _, diags2) = lower_single("struct S { x: int } fn main() {}");
    assert!(diags2.is_empty());
    let opt_err = prog2.types.intern_option(prog2.types.error);
    prog2.structs[StructId(0)].fields[0].ty = opt_err;
    let errs2 = verify_hir_headers(&prog2).expect_err("expected nested Error invariant failure");
    assert!(errs2.iter().any(|e| e.contains("transitive TyKind::Error")), "{:?}", errs2);

    // Invalid owner module ID caught.
    let (mut prog3, _, _) = lower_single("struct S { x: int } fn main() {}");
    prog3.structs[StructId(0)].module = ModuleId(99);
    let errs3 = verify_hir_headers(&prog3).expect_err("expected invalid module failure");
    assert!(errs3.iter().any(|e| e.contains("invalid module")), "{:?}", errs3);
}

#[test]
fn pass1_import_edge_cases_and_dag_format_cap() {
    // `import Option as opt;` must NOT leak `Option` into import_aliases.
    let p_opt = parse_src("import Option as opt; fn main() {}", "main.quill");
    let p_mod = parse_src("fn f() {}", "Option.quill");
    let (prog, _, diags) = collect_items(&[
        ModuleInput { name: "Option", file: "Option.quill", program: &p_mod },
        ModuleInput { name: "", file: "main.quill", program: &p_opt },
    ]);
    assert!(codes(&diags).contains(&"E029"), "{:?}", diags);
    assert!(!prog.modules[prog.root_module.unwrap()].import_aliases.contains_key("Option"));

    // Empty stem (`import "";`, `import ".quill";`, `import "dir/";`) must emit E020, not hijack root.
    for bad_imp in ["import \"\";", "import \".quill\";", "import \"dir/\";"] {
        let p = parse_src(bad_imp, "m.quill");
        let (_, _, d) = collect_items(&[ModuleInput { name: "", file: "m.quill", program: &p }]);
        assert_eq!(codes(&d), vec!["E020"], "{}", bad_imp);
    }

    // Duplicate explicit alias rejected with E021.
    let pa = parse_src("fn f() {}", "a.quill");
    let pb = parse_src("fn g() {}", "b.quill");
    let pm = parse_src("import a as u; import b as u; fn main() {}", "main.quill");
    let (_, _, d) = collect_items(&[
        ModuleInput { name: "a", file: "a.quill", program: &pa },
        ModuleInput { name: "b", file: "b.quill", program: &pb },
        ModuleInput { name: "", file: "main.quill", program: &pm },
    ]);
    assert_eq!(codes(&d), vec!["E021"], "{:?}", d);

    // Chained DAG formatting is capped at FORMAT_MAX_CHARS (no exponential OOM).
    let mut interner = TyInterner::new();
    let mut cur = interner.int;
    for _ in 0..25 {
        cur = interner.intern_result(cur, cur);
    }
    let formatted = interner.debug_ty(cur);
    assert!(formatted.ends_with("..."));
    assert!(formatted.len() <= ty::FORMAT_MAX_CHARS + 16);
}

#[test]
fn codegen_extern_fn_zero_params_emits_void_prototype() {
    let p = parse_src("extern fn c_ping(); fn main() {}", "t.quill");
    let (c_src, errs) = crate::codegen::Gen::new().generate(&[(String::new(), p)], "");
    assert!(errs.is_empty(), "{:?}", errs);
    assert!(
        c_src.contains("extern void c_ping(void);"),
        "missing C11 (void) prototype:\n{}",
        c_src
    );
}

/* ---------- Integration test over real repo programs ---------- */

#[test]
fn integration_lower_headers_on_existing_quill_suite() {
    let entries = [
        "tests/basics_test.quill",
        "tests/types_test.quill",
        "tests/stdlib_test.quill",
        "tests/regression_test.quill",
        "tests/map_edge_test.quill",
        "tests/arith_edge_test.quill",
        "tests/modules/main.quill",
        "tests/memory/lifetime_m0.quill",
        "tests/memory/ownership.quill",
        "tests/memory/move_opt.quill",
        "examples/hello.quill",
        "examples/fibonacci.quill",
        "examples/wordcount.quill",
        "examples/json_config.quill",
        "bench/bench.quill",
        "bench/containers.quill",
    ];
    let root = Path::new(".");
    for rel in entries {
        let entry = root.join(rel);
        let dir = entry.parent().unwrap_or(root);
        let loaded = crate::load_programs(&entry, dir)
            .unwrap_or_else(|e| panic!("load_programs failed for {}: {:?}", rel, e));
        let inputs = ModuleInput::from_loaded(&loaded);
        let (prog, _, diags) = lower_headers(&inputs);
        assert!(diags.is_empty(), "{}: {:?}", rel, diags);
        verify_hir_headers(&prog).unwrap_or_else(|e| panic!("{}: {:?}", rel, e));
        // Dump must be deterministic across identical runs.
        let d1 = prog.dump_headers();
        let (prog2, _, diags2) = lower_headers(&inputs);
        assert!(diags2.is_empty());
        assert_eq!(d1, prog2.dump_headers(), "non-deterministic dump for {}", rel);
    }
}

#[test]
fn perf_and_memory_measurements() {
    // 1. Deep nesting scaling: 500, 1000, 2000, 4000 Option wrappers.
    for depth in [500usize, 1_000, 2_000, 4_000] {
        let mut interner = TyInterner::new();
        let t0 = Instant::now();
        let mut cur = interner.int;
        for _ in 0..depth {
            cur = interner.intern_option(cur);
        }
        let dt_intern = t0.elapsed();
        let t1 = Instant::now();
        let s = interner.debug_ty(cur);
        let dt_fmt = t1.elapsed();
        assert!(s.contains("int]") && s.ends_with(&"]".repeat(depth)));
        eprintln!(
            "[perf] nested_option depth={} intern={:?} fmt={:?} types={} bytes={} hits={}/{}",
            depth,
            dt_intern,
            dt_fmt,
            interner.len(),
            interner.approx_heap_bytes(),
            interner.stats().hits,
            interner.stats().lookups,
        );
    }

    // 2. Synthetic 5,000-fn program (mirrors stress_test large_30k scale).
    let mut src = String::with_capacity(500_000);
    src.push_str("struct Pair { a: int, b: str }\nenum E { A, B(int) }\n");
    for i in 0..5_000 {
        src.push_str(&format!(
            "fn f_{}(x: int, p: Pair, e: E) -> Option[Result[int, str]] {{ return None; }}\n",
            i
        ));
    }
    src.push_str("fn main() {}\n");
    let prog_ast = parse_src(&src, "large_synth.quill");
    let inputs = [ModuleInput { name: "", file: "large_synth.quill", program: &prog_ast }];
    let t0 = Instant::now();
    let (mut prog, index, diags1) = collect_items(&inputs);
    let t_pass1 = t0.elapsed();
    let t1 = Instant::now();
    let diags2 = resolve_headers(&mut prog, &inputs, &index);
    let t_pass2 = t1.elapsed();
    assert!(diags1.is_empty() && diags2.is_empty());
    verify_hir_headers(&prog).unwrap();
    let st = prog.types.stats();
    eprintln!(
        "[perf] 5000_fns pass1={:?} pass2={:?} fns={} types={} hits={}/{} ({:.1}%) heap_bytes={}",
        t_pass1,
        t_pass2,
        prog.fns.len(),
        prog.types.len(),
        st.hits,
        st.lookups,
        if st.lookups > 0 { (st.hits as f64 / st.lookups as f64) * 100.0 } else { 0.0 },
        prog.approx_heap_bytes(),
    );
}
