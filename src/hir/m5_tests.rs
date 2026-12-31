//! Phase 10B M5 tests: Option[T] / Result[T, E] runtime semantics, diagnostics,
//! method codegen/RC rules, `main`/`test_*` integration, and backend parity.

use crate::codegen::Diagnostic;
use crate::hir::verify::{verify_hir, verify_hir_post_m4};
use crate::hir::{lower_check_and_analyze, HirProgram, ModuleInput};
use crate::lex_and_parse;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn parse_and_lower(src: &str) -> (HirProgram, Vec<Diagnostic>) {
    let ast = lex_and_parse(src, "test.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "test.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    lower_check_and_analyze(&inputs)
}

fn codes(diags: &[Diagnostic]) -> Vec<&str> {
    diags.iter().map(|d| &d.code[..]).collect()
}

fn cc_cmd() -> String {
    std::env::var("CC").unwrap_or_else(|_| "cc".to_string())
}

fn compile_and_run_c(c_src: &str, name: &str) -> (i32, String, String) {
    compile_and_run_c_opts(c_src, name, &[], &[])
}

fn compile_and_run_c_opts(
    c_src: &str,
    name: &str,
    extra_flags: &[&str],
    envs: &[(&str, &str)],
) -> (i32, String, String) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("m5_test_tmp")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let rt_h = include_str!("../../runtime/quill_rt.h");
    let rt_c = include_str!("../../runtime/quill_rt.c");
    fs::write(dir.join("quill_rt.h"), rt_h).expect("write rt.h");
    fs::write(dir.join("quill_rt.c"), rt_c).expect("write rt.c");
    fs::write(dir.join("main.c"), c_src).expect("write main.c");
    let bin = dir.join("prog");
    let out = Command::new(cc_cmd())
        .arg("-std=c11")
        .arg("-O2")
        .args(extra_flags)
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
    let mut run_cmd = Command::new(&bin);
    for (k, v) in envs {
        run_cmd.env(k, v);
    }
    let run = run_cmd.output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    (
        run.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&run.stdout).into_owned(),
        String::from_utf8_lossy(&run.stderr).into_owned(),
    )
}

fn sanitizers_supported() -> bool {
    // Cache the probe so parallel tests do not race on a shared directory.
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("m5_test_tmp")
            .join(format!("sanitizer_probe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        if fs::create_dir_all(&dir).is_err() {
            return false;
        }
        let src = dir.join("probe.c");
        let bin = dir.join("probe");
        if fs::write(&src, "int main(void) { return 0; }\n").is_err() {
            return false;
        }
        let compiled = match Command::new(cc_cmd())
            .arg("-std=c11")
            .arg("-fsanitize=address,undefined")
            .arg(&src)
            .arg("-o")
            .arg(&bin)
            .output()
        {
            Ok(o) => o.status.success(),
            Err(_) => false,
        };
        // Compilation alone is not enough: the instrumented binary must run
        // cleanly with ASan/UBSan/LSan enabled.
        let ok = compiled
            && Command::new(&bin)
                .env("ASAN_OPTIONS", "detect_leaks=1")
                .env("UBSAN_OPTIONS", "halt_on_error=1")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
        let _ = fs::remove_dir_all(&dir);
        if !ok && std::env::var("QUILL_REQUIRE_SANITIZERS").as_deref() == Ok("1") {
            panic!(
                "QUILL_REQUIRE_SANITIZERS=1 but ASan/UBSan/LSan support probe failed for {}",
                cc_cmd()
            );
        }
        ok
    })
}

fn has_sanitizer_report(stderr: &str) -> bool {
    [
        "AddressSanitizer",
        "LeakSanitizer",
        "UndefinedBehaviorSanitizer",
        "runtime error:",
        "SUMMARY: ",
    ]
    .iter()
    .any(|needle| stderr.contains(needle))
}

fn generate_c_for(src: &str, name: &str) -> String {
    let (prog, diags) = parse_and_lower(src);
    assert!(
        diags.is_empty(),
        "unexpected diagnostics for {}: {:?}",
        name,
        diags
    );
    verify_hir(&prog).unwrap_or_else(|e| panic!("verify_hir failed for {}: {:?}", name, e));
    verify_hir_post_m4(&prog)
        .unwrap_or_else(|e| panic!("verify_hir_post_m4 failed for {}: {:?}", name, e));
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "hir_gen errors for {}: {:?}", name, cerrs);
    c_src
}

fn run_with_hir_backend(src: &str, name: &str) -> (i32, String, String) {
    let c_src = generate_c_for(src, name);
    compile_and_run_c(&c_src, name)
}

/* ---------- Negative diagnostics ---------- */

#[test]
fn m5_diagnostics_e180_e181_inference() {
    let unbound_none = [
        "fn main() { let x = None; }",
        "fn main() { let xs: [Option[int]] = [None, None]; let y = None; }",
        "fn main() { let x: Option[int] = Some(1); let y = match x { Some(v) => Some(v), None => None }; let z: Option[Option[int]] = Some(None); let w = None; }",
    ];
    for src in unbound_none {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E180"), "expected E180 for `{}`: {:?}", src, d);
    }

    let unbound_result = [
        "fn main() { let r = Ok(1); }",
        "fn main() { let r = Err(\"e\"); }",
        "fn main() { let r: Result[int, str] = Ok(1); let q = Ok(2); }",
        "fn main() { let r: Result[int, str] = Err(\"e\"); let q = Err(\"f\"); }",
    ];
    for src in unbound_result {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E181"), "expected E181 for `{}`: {:?}", src, d);
    }

    // Context resolves both parameters.
    for src in [
        "fn main() { let x: Option[int] = None; }",
        "fn main() { let r: Result[int, str] = Ok(1); }",
        "fn main() { let r: Result[int, str] = Err(\"e\"); }",
        "fn main() { let xs: [Option[int]] = [None, Some(1)]; }",
        "fn main() { var x = None; x = Some(1); }",
        "fn main() { let x: Option[float] = Some(1); }",
        "fn f() -> Result[int, str] { return Ok(1); } fn main() {}",
        "fn f() -> Result[int, str] { return Err(\"e\"); } fn main() {}",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(d.is_empty(), "unexpected diagnostics for `{}`: {:?}", src, d);
    }
}

#[test]
fn m5_diagnostics_e180_e181_dedupe() {
    // The same unresolved inference variable referenced several times must be
    // reported once, not once per use.
    for (src, expected) in [
        ("fn main() { let x = None; let y = x; let z = x; }", "E180"),
        ("fn main() { let r = Ok(1); let s = r; }", "E181"),
        ("fn main() { let r = Err(\"e\"); let s = r; }", "E181"),
        ("fn main() { let xs: [Option[int]] = [None, None]; let y = None; }", "E180"),
        ("fn main() { let r: Result[int, str] = Ok(1); let q = Ok(2); }", "E181"),
    ] {
        let (_, d) = parse_and_lower(src);
        let cs = codes(&d);
        assert_eq!(
            cs.iter().filter(|c| **c == expected).count(),
            1,
            "expected exactly one {} for `{}`: {:?}",
            expected,
            src,
            d
        );
        assert_eq!(cs, vec![expected], "unexpected extra diagnostics for `{}`: {:?}", src, d);
    }

    // Distinct unresolved variables each get their own diagnostic (no
    // over-eager global dedupe).
    let (_, d) = parse_and_lower("fn main() { let r = Ok(1); let e = Err(\"e\"); }");
    assert_eq!(codes(&d), vec!["E181", "E181"], "expected two E181: {:?}", d);
    let (_, d) = parse_and_lower("fn main() { let x = None; let r = Ok(1); }");
    let mut cs = codes(&d);
    cs.sort();
    assert_eq!(cs, vec!["E180", "E181"], "expected E180 + E181: {:?}", d);
}

#[test]
fn m5_diagnostics_exhaustiveness_e187() {
    for src in [
        "fn main() { let x: Option[int] = Some(1); let _ = match x { Some(v) => v }; }",
        "fn main() { let x: Option[int] = None; let _ = match x { None => 0 }; }",
        "fn main() { let x: Result[int, str] = Ok(1); let _ = match x { Ok(v) => v }; }",
        "fn main() { let x: Result[int, str] = Ok(1); let _ = match x { Err(e) => 0 }; }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E187"), "expected E187 for `{}`: {:?}", src, d);
    }
    for src in [
        "fn main() { let x: Option[int] = Some(1); let _ = match x { Some(v) => v, None => 0 }; }",
        "fn main() { let x: Option[int] = Some(1); let _ = match x { Option.Some(v) => v, Option.None => 0 }; }",
        "fn main() { let x: Result[int, str] = Ok(1); let _ = match x { Ok(v) => v, Err(_) => 0 }; }",
        "fn main() { let x: Result[int, str] = Ok(1); let _ = match x { Result.Ok(v) => v, Result.Err(_) => 0 }; }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(d.is_empty(), "unexpected diagnostics for `{}`: {:?}", src, d);
    }
}

#[test]
fn m5_diagnostics_extern_e188_and_reserved_e029() {
    for src in [
        "extern fn f(x: Option[int]) -> int; fn main() {}",
        "extern fn f() -> Option[str]; fn main() {}",
        "extern fn f(x: Result[int, str]) -> int; fn main() {}",
        "struct W { r: Result[int, str] } extern fn f(w: W) -> int; fn main() {}",
        "enum E { A(Option[int]) } extern fn f(e: E) -> int; fn main() {}",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E188"), "expected E188 for `{}`: {:?}", src, d);
    }

    for src in [
        "struct Option { x: int } fn main() {}",
        "enum Result { A } fn main() {}",
        "fn Some() {} fn main() {}",
        "fn main() { let Ok = 1; }",
        "fn main() { var Err = 1; }",
        "fn f(None: int) {} fn main() {}",
        "struct Result { x: int } fn main() {}",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E029"), "expected E029 for `{}`: {:?}", src, d);
    }
}

#[test]
fn m5_diagnostics_duplicate_binding_e317() {
    for src in [
        "enum E { P(int, int) } fn main() { match E.P(1, 2) { E.P(x, x) => {}, } }",
        "enum E { P(int, int) } fn main() { match E.P(1, 2) { E.P(a, b) => {}, } }",
    ] {
        let (_, d) = parse_and_lower(src);
        if src.contains("(x, x)") {
            assert!(codes(&d).contains(&"E317"), "expected E317 for `{}`: {:?}", src, d);
        } else {
            assert!(d.is_empty(), "unexpected diagnostics for `{}`: {:?}", src, d);
        }
    }
}

#[test]
fn m5_diagnostics_unknown_method_and_invalid_constructors() {
    for src in [
        "fn main() { let x: Option[int] = None; let _ = x.foo(); }",
        "fn main() { let x: Option[int] = Some(1); let _ = x.is_ok(); }",
        "fn main() { let x: Option[int] = Some(1); let _ = x.unwrap_err(); }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E171"), "expected E171 for `{}`: {:?}", src, d);
    }
    for src in [
        "fn main() { let x: Result[int, str] = Ok(1); let _ = x.bar(); }",
        "fn main() { let x: Result[int, str] = Ok(1); let _ = x.is_some(); }",
        "fn main() { let x: Result[int, str] = Ok(1); let _ = x.ok_or(1); }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E172"), "expected E172 for `{}`: {:?}", src, d);
    }
    let (_, d) = parse_and_lower(
        "fn main() { let x: Result[int, str] = Err(\"ab\"); let _ = x.unwrap_err().len(); }",
    );
    assert!(!codes(&d).contains(&"E172"), "unexpected E172: {:?}", d);
    for src in [
        "fn main() { let x: Option[int] = Option.Foo; }",
        "fn main() { let x: Result[int, str] = Result.Nope(1); }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E111"), "expected E111 for `{}`: {:?}", src, d);
    }
    let constructor_cases = [
        ("fn main() { let x = Some; }", "E112"),
        ("fn main() { let x: Option[int] = Some(1, 2); }", "E113"),
        ("fn main() { let x = None(1); }", "E113"),
        ("fn main() { let x: Option[int] = Option.Some; }", "E112"),
        ("fn main() { let x: Option[int] = Option.None { a: 1 }; }", "E112"),
        ("fn main() { let x = Some.Foo { a: 1 }; }", "E112"),
        ("fn main() { let x = None.Foo {}; }", "E112"),
        ("fn main() { let x = Ok.Foo { a: 1 }; }", "E112"),
        ("fn main() { let x = Err.Foo {}; }", "E112"),
        ("fn main() { let x = Some { a: 1 }; }", "E112"),
        ("fn main() { let x = Ok { a: 1 }; }", "E112"),
    ];
    for (src, expected) in constructor_cases {
        let (_, d) = parse_and_lower(src);
        let cs = codes(&d);
        assert_eq!(
            cs,
            vec![expected],
            "expected exactly {} for `{}`: {:?}",
            expected,
            src,
            d
        );
    }
    // Pattern on the wrong type: exactly E312 (variant pattern on non-enum value).
    let (_, d) = parse_and_lower("fn main() { let x = 1; match x { Some(v) => {}, _ => {} } }");
    assert_eq!(codes(&d), vec!["E312"], "expected exactly E312: {:?}", d);
    let (_, d) =
        parse_and_lower("fn main() { let x = 1; match x { Result.Ok(v) => {}, _ => {} } }");
    assert_eq!(codes(&d), vec!["E312"], "expected exactly E312: {:?}", d);
    // None() with extra fields and Some without payload.
    for src in [
        "fn main() { let x: Option[int] = None; match x { None(a) => {}, } }",
        "fn main() { let x: Option[int] = None; match x { Some => {}, } }",
        "fn main() { let x: Option[int] = None; match x { Some(a, b) => {}, } }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(codes(&d).contains(&"E314"), "expected E314 for `{}`: {:?}", src, d);
    }
    // Malformed Option/Result patterns must not cascade into E180/E181 on an
    // inferred scrutinee.
    for src in [
        "fn main() { let x = None; match x { Some => {} } }",
        "fn main() { let x = None; match x { Some(a, b) => {} } }",
        "fn main() { let x = Ok(1); match x { Err => {} } }",
        "fn main() { let x = Err(\"e\"); match x { Ok => {} } }",
    ] {
        let (_, d) = parse_and_lower(src);
        let cs = codes(&d);
        assert!(cs.contains(&"E314"), "expected E314 for `{}`: {:?}", src, d);
        assert!(
            !cs.contains(&"E180") && !cs.contains(&"E181"),
            "unexpected cascade for `{}`: {:?}",
            src,
            d
        );
    }
}

/* ---------- End-to-end runtime semantics ---------- */

#[test]
fn m5_complete_runtime_semantics() {
    let src = r#"
fn mk_opt(n: int) -> Option[str] {
    if n > 0 { return Some("n=" + n.to_str()); }
    return None;
}
fn mk_opt_qual(n: int) -> Option[str] {
    if n > 0 { return Option.Some("q=" + n.to_str()); }
    return Option.None { };
}
fn mk_res(ok: bool) -> Result[str, str] {
    if ok { return Result.Ok("good"); }
    return Result.Err("bad");
}
fn main() -> Result[(), str] {
    // Predicates and payload methods.
    let a: Option[str] = mk_opt(3);
    assert(a.is_some() && !a.is_none());
    assert(a.unwrap() == "n=3");
    assert(a.expect("x") == "n=3");
    assert(a.unwrap_or("d") == "n=3");
    let aq = a.ok_or("missing");
    assert(aq.is_ok() && aq.unwrap() == "n=3");

    let b: Option[str] = mk_opt(0);
    assert(b.is_none() && !b.is_some());
    assert(b.unwrap_or("fallback") == "fallback");
    let bq = b.ok_or("missing");
    assert(bq.is_err() && bq.unwrap_err() == "missing");

    let c = mk_opt_qual(4);
    assert(c.unwrap() == "q=4");
    let d = mk_opt_qual(-1);
    assert(d.is_none());

    let r: Result[str, str] = mk_res(true);
    assert(r.is_ok() && !r.is_err());
    assert(r.unwrap() == "good");
    assert(r.expect("m") == "good");
    assert(r.unwrap_or("d") == "good");
    assert(r.ok().unwrap() == "good");
    assert(r.err().is_none());
    let r2: Result[str, str] = mk_res(false);
    assert(r2.is_err() && !r2.is_ok());
    assert(r2.unwrap_or("d") == "d");
    assert(r2.ok().is_none());
    assert(r2.err().unwrap() == "bad");
    assert(r2.unwrap_err() == "bad");

    // Unit payloads.
    let u: Option[()] = Some(());
    assert(u.is_some() && u.unwrap() == ());
    let un: Option[()] = None;
    assert(un.unwrap_or(()) == ());
    let ru: Result[(), str] = Ok(());
    assert(ru.is_ok() && ru.unwrap() == ());
    let re: Result[(), str] = Err("er");
    assert(re.is_err() && re.unwrap_err() == "er");
    let rv: Result[int, ()] = Ok(5);
    assert(rv.unwrap_or(0) == 5);
    let rve: Result[int, ()] = Err(());
    assert(rve.unwrap_or(7) == 7 && rve.unwrap_err() == ());

    // Qualified and bare patterns.
    match a { Option.Some(v) => { assert(v == "n=3"); } Option.None => { assert(false); } }
    match b { Some(_) => { assert(false); } None => {} }
    match r { Result.Ok(v) => { assert(v == "good"); } Result.Err(_) => { assert(false); } }
    match r2 { Ok(_) => { assert(false); } Err(e) => { assert(e == "bad"); } }

    // Equality and maps.
    let o1: Option[int] = Some(1);
    let o2: Option[int] = Some(1);
    let o3: Option[int] = None;
    assert(o1 == o2 && o1 != o3 && o3 == None);
    let e1: Result[int, str] = Ok(1);
    let e2: Result[int, str] = Err("z");
    assert(e1 == Ok(1) && e1 != e2 && e2 == Err("z"));

    var m: Map[Option[str], Result[int, str]] = Map.new();
    m[None] = Err("none");
    m[Some("k")] = Ok(2);
    assert(m[None].unwrap_err() == "none");
    assert(m[Some("k")].unwrap() == 2);
    assert(m.has(Some("k")) && !m.has(Some("nope")));

    // Nested and arrays.
    let nested: Option[Option[str]] = Some(Some("deep"));
    assert(nested.unwrap().unwrap() == "deep");
    let nested2: Option[Option[str]] = Some(None);
    assert(nested2.is_some() && nested2.unwrap().is_none());
    var arr: [Option[str]] = [Some("x"), None];
    arr[1] = Some("y");
    assert(arr[0].unwrap() == "x" && arr[1].unwrap() == "y");

    // Widening.
    let f: Option[float] = Some(1);
    assert(f.unwrap() == 1.0);

    return Ok(());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "m5_complete");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}

#[test]
fn m5_receiver_snapshot_before_argument_evaluation() {
    // unwrap_or: argument mutates the receiver's local; the method must still
    // observe the pre-argument value, and the mutation must persist afterwards.
    let opt_unwrap_or = r#"
fn main() {
    var o: Option[str] = Some("a");
    let x = o.unwrap_or({ o = None; "d" });
    assert(x == "a");
    assert(o.is_none());
}
"#;
    let (code, stdout, stderr) =
        run_with_hir_backend(opt_unwrap_or, "m5_snapshot_opt_unwrap_or");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);

    let opt_ok_or = r#"
fn main() {
    var o: Option[str] = Some("a");
    let r = o.ok_or({ o = None; "e" });
    assert(r.is_ok());
    assert(r.unwrap() == "a");
    assert(o.is_none());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(opt_ok_or, "m5_snapshot_opt_ok_or");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);

    let opt_expect = r#"
fn main() {
    var o: Option[str] = Some("a");
    let v = o.expect({ o = None; "msg" });
    assert(v == "a");
    assert(o.is_none());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(opt_expect, "m5_snapshot_opt_expect");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);

    let res_unwrap_or = r#"
fn main() {
    var r: Result[str, str] = Ok("a");
    let y = r.unwrap_or({ r = Err("e"); "d" });
    assert(y == "a");
    assert(r.is_err());
    assert(r.unwrap_err() == "e");
}
"#;
    let (code, stdout, stderr) =
        run_with_hir_backend(res_unwrap_or, "m5_snapshot_res_unwrap_or");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);

    let res_expect = r#"
fn main() {
    var r: Result[str, str] = Ok("a");
    let v = r.expect({ r = Err("e"); "boom" });
    assert(v == "a");
    assert(r.is_err());
    assert(r.unwrap_err() == "e");
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(res_expect, "m5_snapshot_res_expect");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}

#[test]
fn m5_panic_paths_messages_and_exit() {
    let cases = [
        (
            "m5_panic_opt_unwrap",
            "fn main() { let x: Option[int] = None; let _ = x.unwrap(); }",
            "called unwrap on None",
        ),
        (
            "m5_panic_res_unwrap",
            "fn main() { let r: Result[int, str] = Err(\"e\"); let _ = r.unwrap(); }",
            "called unwrap on Err",
        ),
        (
            "m5_panic_res_unwrap_err",
            "fn main() { let r: Result[int, str] = Ok(1); let _ = r.unwrap_err(); }",
            "called unwrap_err on Ok",
        ),
        (
            "m5_panic_opt_expect",
            "fn main() { let x: Option[int] = None; let _ = x.expect(\"custom-message\"); }",
            "custom-message",
        ),
        (
            "m5_panic_res_expect",
            "fn main() { let r: Result[int, str] = Err(\"e\"); let _ = r.expect(\"custom-result\"); }",
            "custom-result",
        ),
    ];
    for (name, src, needle) in cases {
        let c_src = generate_c_for(src, name);
        let (code, stdout, stderr) = compile_and_run_c(&c_src, &format!("{}_plain", name));
        assert_ne!(code, 0, "{}: expected nonzero exit; stdout={} stderr={}", name, stdout, stderr);
        assert!(
            stderr.contains("quill panic"),
            "{}: expected panic prefix in stderr, got: {}",
            name,
            stderr
        );
        assert!(
            stderr.contains(needle),
            "{}: expected `{}` in stderr, got: {}",
            name,
            needle,
            stderr
        );
    }
}

#[test]
fn m5_panic_paths_sanitized_clean_before_abort() {
    // Panic paths call abort(). LSan does not run on abort (and leak reports
    // from a mid-abort heap snapshot are not meaningful), so leak detection is
    // disabled here: ASan memory-error checks and UBSan remain active and must
    // not fire before the panic message is printed and the process aborts.
    if !sanitizers_supported() {
        eprintln!("skip m5_panic_paths_sanitized_clean_before_abort: ASan/UBSan not supported by {}", cc_cmd());
        return;
    }
    let san_flags = [
        "-g",
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=all",
        "-fno-omit-frame-pointer",
    ];
    let envs = [
        ("ASAN_OPTIONS", "detect_leaks=0"),
        ("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1"),
    ];
    let cases = [
        (
            "m5_san_panic_opt_unwrap",
            "fn main() { let x: Option[int] = None; let _ = x.unwrap(); }",
            "called unwrap on None",
        ),
        (
            "m5_san_panic_res_unwrap",
            "fn main() { let r: Result[int, str] = Err(\"e\"); let _ = r.unwrap(); }",
            "called unwrap on Err",
        ),
        (
            "m5_san_panic_res_unwrap_err",
            "fn main() { let r: Result[int, str] = Ok(1); let _ = r.unwrap_err(); }",
            "called unwrap_err on Ok",
        ),
        (
            "m5_san_panic_opt_expect",
            "fn main() { let x: Option[int] = None; let _ = x.expect(\"custom-message\"); }",
            "custom-message",
        ),
        (
            "m5_san_panic_res_expect",
            "fn main() { let r: Result[int, str] = Err(\"e\"); let _ = r.expect(\"custom-result\"); }",
            "custom-result",
        ),
    ];
    for (name, src, needle) in cases {
        let c_src = generate_c_for(src, name);
        let (code, stdout, stderr) =
            compile_and_run_c_opts(&c_src, name, &san_flags, &envs);
        assert_ne!(code, 0, "{}: expected nonzero exit; stdout={} stderr={}", name, stdout, stderr);
        assert!(
            !has_sanitizer_report(&stderr),
            "{}: sanitizer report before abort:\n{}",
            name,
            stderr
        );
        assert!(
            stderr.contains(needle),
            "{}: expected `{}` in stderr, got: {}",
            name,
            needle,
            stderr
        );
    }
}

#[test]
fn m5_main_result_exit_codes_and_stderr() {
    let ok_unit = r#"
fn main() -> Result[(), str] {
    let x: Option[int] = Some(1);
    assert(x.unwrap() == 1);
    return Ok(());
}
"#;
    let (code, _, stderr) = run_with_hir_backend(ok_unit, "m5_main_ok_unit");
    assert_eq!(code, 0, "stderr={}", stderr);
    assert!(stderr.is_empty(), "stderr={}", stderr);

    let err_unit = r#"
fn main() -> Result[(), str] {
    return Err("boom happens");
}
"#;
    let (code, _, stderr) = run_with_hir_backend(err_unit, "m5_main_err_unit");
    assert_eq!(code, 1);
    assert_eq!(stderr, "error: boom happens\n");

    let ok_int = r#"
fn main() -> Result[int, str] {
    return Ok(7);
}
"#;
    let (code, _, stderr) = run_with_hir_backend(ok_int, "m5_main_ok_int");
    assert_eq!(code, 7);
    assert!(stderr.is_empty(), "stderr={}", stderr);

    let err_int = r#"
fn main() -> Result[int, str] {
    return Err("int failure");
}
"#;
    let (code, _, stderr) = run_with_hir_backend(err_int, "m5_main_err_int");
    assert_eq!(code, 1);
    assert_eq!(stderr, "error: int failure\n");

    // Result-returning main under ASan + UBSan + LSan: both Ok and Err paths
    // must run with no sanitizer report (Err returns 1 normally, so LSan runs
    // and must see no leak).
    if !sanitizers_supported() {
        eprintln!(
            "skip m5_main_result_exit_codes_and_stderr sanitized sub-check: ASan/UBSan not supported by {}",
            cc_cmd()
        );
        return;
    }
    let san_flags = [
        "-g",
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=all",
        "-fno-omit-frame-pointer",
    ];
    let envs = [
        ("ASAN_OPTIONS", "detect_leaks=1"),
        ("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1"),
    ];
    let sanitized_cases = [
        (
            "m5_san_main_ok_unit",
            ok_unit,
            0,
            "",
        ),
        (
            "m5_san_main_err_unit",
            err_unit,
            1,
            "error: boom happens\n",
        ),
        (
            "m5_san_main_ok_int",
            ok_int,
            7,
            "",
        ),
        (
            "m5_san_main_err_int",
            err_int,
            1,
            "error: int failure\n",
        ),
        // Heap-owned Err payloads: a literal is an immortal RC value, so only
        // these cases can catch a missing release of the error payload under
        // LSan on the main() -> Result Err path.
        (
            "m5_san_main_err_unit_owned",
            r#"
fn main() -> Result[(), str] {
    return Err("boom happens".upper());
}
"#,
            1,
            "error: BOOM HAPPENS\n",
        ),
        (
            "m5_san_main_err_int_owned",
            r#"
fn main() -> Result[int, str] {
    return Err("int failure".upper());
}
"#,
            1,
            "error: INT FAILURE\n",
        ),
    ];
    for (name, src, expected_code, expected_stderr) in sanitized_cases {
        let c_src = generate_c_for(src, name);
        let (code, stdout, stderr) =
            compile_and_run_c_opts(&c_src, name, &san_flags, &envs);
        assert!(
            !has_sanitizer_report(&stderr),
            "{}: sanitizer report:\n{}",
            name,
            stderr
        );
        assert_eq!(code, expected_code, "{}: stdout={} stderr={}", name, stdout, stderr);
        assert_eq!(stderr, expected_stderr, "{}: unexpected stderr", name);
        if expected_code == 0 || expected_stderr.is_empty() {
            assert!(stdout.is_empty(), "{}: unexpected stdout: {}", name, stdout);
        }
    }
}

#[test]
fn m5_quill_test_harness_handles_result_tests() {
    let f = PathBuf::from("m5_harness_test.quill");
    let passing = r#"
fn test_a() -> Result[(), str] {
    let x: Option[int] = Some(2);
    assert(x.unwrap() == 2);
    return Ok(());
}
"#;
    let transformed = crate::test_source_for(&f, passing);
    let (prog, diags) = {
        let ast = lex_and_parse(&transformed, "m5_harness_test.quill").expect("parse");
        let loaded = vec![(String::new(), ast, "m5_harness_test.quill".to_string())];
        let inputs = ModuleInput::from_loaded(&loaded);
        lower_check_and_analyze(&inputs)
    };
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir(&prog).unwrap_or_else(|e| panic!("verify_hir failed: {:?}", e));
    verify_hir_post_m4(&prog)
        .unwrap_or_else(|e| panic!("verify_hir_post_m4 failed: {:?}", e));
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "{:?}", cerrs);
    let (code, stdout, stderr) = compile_and_run_c(&c_src, "m5_harness_pass");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);

    let failing = r#"
fn test_a() -> Result[(), str] {
    return Err("harness failure");
}
"#;
    let transformed = crate::test_source_for(&f, failing);
    let ast = lex_and_parse(&transformed, "m5_harness_test.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "m5_harness_test.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (prog, diags) = lower_check_and_analyze(&inputs);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir(&prog).unwrap_or_else(|e| panic!("verify_hir failed: {:?}", e));
    verify_hir_post_m4(&prog)
        .unwrap_or_else(|e| panic!("verify_hir_post_m4 failed: {:?}", e));
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "{:?}", cerrs);
    let (code, _stdout, stderr) = compile_and_run_c(&c_src, "m5_harness_fail");
    assert_ne!(code, 0);
    assert!(
        stderr.contains("harness failure"),
        "expected panic message in stderr: {}",
        stderr
    );
}

#[test]
fn m5_quill_test_harness_rejects_unsupported_return_types() {
    let f = PathBuf::from("m5_harness_unsupported.quill");
    let cases = [
        (
            "m5_harness_unsup_result_int",
            "fn test_bad() -> Result[int, str] {\n    return Ok(1);\n}\n",
        ),
        (
            "m5_harness_unsup_option",
            "fn test_bad() -> Option[int] {\n    return Some(1);\n}\n",
        ),
        (
            "m5_harness_unsup_int",
            "fn test_bad() -> int {\n    return 1;\n}\n",
        ),
    ];
    for (name, src) in cases {
        let transformed = crate::test_source_for(&f, src);
        assert!(
            transformed.contains("unsupported return type"),
            "{}: harness silently discards unsupported return type; transformed source:\n{}",
            name,
            transformed
        );
        let ast = lex_and_parse(&transformed, "m5_harness_unsupported.quill").expect("parse");
        let loaded = vec![(String::new(), ast, "m5_harness_unsupported.quill".to_string())];
        let inputs = ModuleInput::from_loaded(&loaded);
        let (prog, diags) = lower_check_and_analyze(&inputs);
        assert!(diags.is_empty(), "{}: {:?}", name, diags);
        verify_hir(&prog).unwrap_or_else(|e| panic!("{}: verify_hir failed: {:?}", name, e));
        verify_hir_post_m4(&prog)
            .unwrap_or_else(|e| panic!("{}: verify_hir_post_m4 failed: {:?}", name, e));
        let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
        assert!(cerrs.is_empty(), "{}: {:?}", name, cerrs);
        let (code, stdout, stderr) = compile_and_run_c(&c_src, name);
        assert_ne!(
            code, 0,
            "{}: unsupported-return test silently passed; stdout={} stderr={}",
            name, stdout, stderr
        );
        assert!(
            stderr.contains("unsupported return type"),
            "{}: expected unsupported-return panic, got stdout={} stderr={}",
            name,
            stdout,
            stderr
        );
    }
}

#[test]
fn m5_legacy_backend_skips_hir_only_and_default_runs_them() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Prefer the binary matching the current test profile so a stale binary
    // from the other profile cannot mask a regression.
    let profile_dir = if cfg!(debug_assertions) { "debug" } else { "release" };
    let q = root.join("target").join(profile_dir).join("quill");
    assert!(
        q.is_file(),
        "{} not found; build the compiler first (cargo build{})",
        q.display(),
        if cfg!(debug_assertions) { "" } else { " --release" }
    );
    let dir = std::env::temp_dir().join(format!(
        "quill_legacy_backend_check_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(
        dir.join("hir_only_test.quill"),
        "// quill-test: hir-only\nfn test_hir_only() {\n    let x: Option[int] = Some(1);\n    assert(x.unwrap() == 1);\n}\n",
    )
    .expect("write hir-only test");
    fs::write(
        dir.join("normal_test.quill"),
        "fn test_plain() {\n    assert(1 + 1 == 2);\n}\n",
    )
    .expect("write normal test");

    let run = |legacy: bool| {
        let mut cmd = Command::new(&q);
        cmd.current_dir(&root).arg("test").arg(&dir);
        if legacy {
            cmd.env("QUILL_BACKEND", "legacy");
        } else {
            cmd.env_remove("QUILL_BACKEND");
        }
        cmd.output().expect("run quill test")
    };

    let legacy_out = run(true);
    let legacy_stdout = String::from_utf8_lossy(&legacy_out.stdout).into_owned();
    let legacy_stderr = String::from_utf8_lossy(&legacy_out.stderr).into_owned();
    assert!(
        legacy_out.status.success(),
        "legacy quill test failed: stdout={} stderr={}",
        legacy_stdout,
        legacy_stderr
    );
    // The harness reports paths relative to the target root, never absolute.
    let hir_only_ok = "ok   hir_only_test.quill".to_string();
    let normal_ok = "ok   normal_test.quill".to_string();
    assert!(
        legacy_stdout.contains("skip") && legacy_stdout.contains("hir_only_test.quill"),
        "legacy backend did not skip hir-only file: stdout={} stderr={}",
        legacy_stdout,
        legacy_stderr
    );
    assert!(
        legacy_stdout.contains(&normal_ok) && !legacy_stdout.contains(&hir_only_ok),
        "legacy backend should run only the normal test: stdout={} stderr={}",
        legacy_stdout,
        legacy_stderr
    );
    assert!(
        !legacy_stdout.contains(&dir.to_string_lossy().to_string()),
        "legacy backend leaked an absolute test path: stdout={}",
        legacy_stdout
    );
    assert!(
        legacy_stdout.contains("1 passed, 0 failed, 1 skipped"),
        "legacy backend summary mismatch: stdout={} stderr={}",
        legacy_stdout,
        legacy_stderr
    );
    assert!(
        !legacy_stdout.contains("FAIL"),
        "legacy backend reported failures: {}",
        legacy_stdout
    );

    let default_out = run(false);
    let default_stdout = String::from_utf8_lossy(&default_out.stdout).into_owned();
    let default_stderr = String::from_utf8_lossy(&default_out.stderr).into_owned();
    assert!(
        default_out.status.success(),
        "default quill test failed: stdout={} stderr={}",
        default_stdout,
        default_stderr
    );
    assert!(
        !default_stdout.contains("skip"),
        "default backend unexpectedly skipped a test: stdout={} stderr={}",
        default_stdout,
        default_stderr
    );
    assert!(
        default_stdout.contains(&hir_only_ok) && default_stdout.contains(&normal_ok),
        "default backend did not run both tests: stdout={} stderr={}",
        default_stdout,
        default_stderr
    );
    assert!(
        default_stdout.contains("2 passed, 0 failed"),
        "default backend summary mismatch: stdout={} stderr={}",
        default_stdout,
        default_stderr
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn m5_unsupported_test_fns_helper_contract() {
    let f = PathBuf::from("helper_test.quill");
    // Supported: unit and Result[(), str].
    assert!(crate::unsupported_test_fns(
        &f,
        "fn test_a() {}\nfn test_b() -> Result[(), str] { return Ok(()); }\n"
    )
    .is_empty());
    // Unsupported return types are returned by name; test_* with params or
    // extern are not harness functions and are excluded.
    let src = r#"
fn test_bad() -> Result[int, str] { return Ok(1); }
fn test_opt() -> Option[int] { return Some(1); }
fn test_num() -> int { return 1; }
fn test_with_param(x: int) -> Result[int, str] { return Ok(x); }
extern fn test_ext() -> int;
fn not_a_test() -> int { return 1; }
"#;
    assert_eq!(
        crate::unsupported_test_fns(&f, src),
        vec!["test_bad".to_string(), "test_opt".to_string(), "test_num".to_string()]
    );
    // Files defining their own main are not transformed.
    assert!(crate::unsupported_test_fns(
        &f,
        "fn main() {}\nfn test_bad() -> int { return 1; }\n"
    )
    .is_empty());
    // Parse failures are not classified here (they fail at build time).
    assert!(crate::unsupported_test_fns(&f, "fn test_bad( -> int {").is_empty());
}

#[test]
fn m5_diagnostics_never_receiver_and_ok_or_expected_mismatch() {
    // A method on a diverging receiver type-checks without E169 and runs the
    // receiver's divergence (including unknown method names/arity: bottom
    // already diverges before arguments are evaluated).
    for src in [
        "fn main() { panic(\"boom\").unwrap(); }",
        "fn main() { panic(\"boom\").unwrap_or(1); }",
        "fn main() { panic(\"boom\").no_such_method(1, 2); }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(d.is_empty(), "unexpected diagnostics for `{}`: {:?}", src, d);
    }
    let (code, _stdout, stderr) = run_with_hir_backend(
        "fn main() { panic(\"boom\").unwrap(); }",
        "m5_never_receiver_runtime",
    );
    assert_ne!(code, 0);
    assert!(stderr.contains("boom"), "stderr={}", stderr);

    // Discarded arguments of a diverging receiver still get normal inference
    // diagnostics instead of an internal E999.
    let (_, d) = parse_and_lower("fn main() { panic(\"x\").unwrap_or(None); }");
    assert_eq!(codes(&d), vec!["E180"], "{:?}", d);
    let (_, d) = parse_and_lower("fn main() { panic(\"x\").unwrap_or(Ok(1)); }");
    assert_eq!(codes(&d), vec!["E181"], "{:?}", d);
    let (_, d) = parse_and_lower("fn main() { panic(\"x\").unwrap_or([]); }");
    assert_eq!(codes(&d), vec!["E129"], "{:?}", d);

    // ok_or with a mismatched expected Result payload reports E135 at the call
    // (single diagnostic, not a deferred generic E135).
    let (_, d) = parse_and_lower("fn f() -> Result[float, str] { return Some(1).ok_or(\"e\"); }");
    assert_eq!(codes(&d), vec!["E135"], "{:?}", d);
    assert!(
        d[0].msg.contains("expected float") && d[0].msg.contains("int"),
        "unexpected E135 message: {}",
        d[0].msg
    );
    for src in [
        "fn g() -> Result[float, str] { return None.ok_or(\"e\"); }",
        "fn h() -> Result[int, str] { return Some(1).ok_or(\"e\"); }",
        "fn k() { let r = Some(1).ok_or(\"e\"); }",
        "fn m() { let r: Result[int, str] = Some(1).ok_or(\"e\"); }",
    ] {
        let (_, d) = parse_and_lower(src);
        assert!(d.is_empty(), "valid ok_or rejected for `{}`: {:?}", src, d);
    }
}

#[test]
fn hir_gen_emits_uint32_reduction_fast_path() {
    let src = r#"
fn main() {
    var s = 0;
    for i in 0..1000 {
        s += i % 7;
    }
    assert(s == 2997);
    var high = 4294967295;
    for i in 0..2 {
        high += i;
    }
    assert(high == 4294967296);
}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    verify_hir_post_m4(&prog).unwrap_or_else(|e| panic!("verify_hir_post_m4 failed: {:?}", e));
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "{:?}", cerrs);
    assert!(
        c_src.contains("uint32_t _qi_") && c_src.contains("_Pragma(\"GCC unroll 8\")"),
        "expected uint32 reduction loop in generated C:\n{}",
        c_src
    );
    let (code, stdout, stderr) = compile_and_run_c(&c_src, "m5_u32_reduction");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);

    // Explicit wrapping_add must also reach the uint32 fast path while the
    // guard-failure fallback keeps wrapping semantics.
    let src = r#"
fn main() {
    var s = 0;
    for i in 0..1000 {
        s = s.wrapping_add(i % 7);
    }
    assert(s == 2997);
    var wrapped: int = 9223372036854775807;
    for i in 1..3 {
        wrapped = wrapped.wrapping_add(1);
    }
    assert(wrapped == -9223372036854775807);
}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "{:?}", diags);
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "{:?}", cerrs);
    assert!(
        c_src.contains("uint32_t _qi_") && c_src.contains("q_wrapping_add_i"),
        "expected wrapping-add uint32 reduction and wrapping fallback:\n{}",
        c_src
    );
    let (code, stdout, stderr) = compile_and_run_c(&c_src, "m5_u32_reduction_wrap");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}
