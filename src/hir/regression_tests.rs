//! Post-M6 remediation regression tests (H-1, H-2, H-3, H-4, M-2).
//!
//! DRAFT for `src/hir/regression_tests.rs`; wire into `src/hir/mod.rs` with:
//!   #[cfg(test)]
//!   mod regression_tests;
//!
//! The sanitized programs are the same files used by `scripts/check_memory.sh`
//! (under `tests/memory/remediation_*.quill`), so both the shell suite and
//! `cargo test` exercise them. These Rust tests additionally compile and run
//! every probe under BOTH gcc and clang and assert compiler parity, which the
//! single-CC `check_memory.sh` invocation cannot do by itself.

use crate::codegen::Diagnostic;
use crate::hir::verify::{verify_hir, verify_hir_post_m4};
use crate::hir::{lower_check_and_analyze, HirProgram, ModuleInput};
use crate::lex_and_parse;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};

fn parse_and_lower(src: &str) -> (HirProgram, Vec<Diagnostic>) {
    let ast = lex_and_parse(src, "remediation_test.quill").expect("parse");
    let loaded = vec![(String::new(), ast, "remediation_test.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    lower_check_and_analyze(&inputs)
}

fn generate_c_for(src: &str, name: &str) -> String {
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "unexpected diagnostics for {}: {:?}", name, diags);
    verify_hir(&prog).unwrap_or_else(|e| panic!("verify_hir failed for {}: {:?}", name, e));
    verify_hir_post_m4(&prog)
        .unwrap_or_else(|e| panic!("verify_hir_post_m4 failed for {}: {:?}", name, e));
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "hir_gen errors for {}: {:?}", name, cerrs);
    c_src
}

fn compiler_available(cc: &str) -> bool {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Both toolchains are required to compare behaviour. If only one is present,
/// the test still runs it and prints a visible note (matching the m6 suite's
/// visible-skip convention rather than silently passing).
fn available_compilers(test_name: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for cc in ["gcc", "clang"] {
        if compiler_available(cc) {
            found.push(cc.to_string());
        } else {
            eprintln!("note {}: {} not available; compiler parity not checked for it", test_name, cc);
        }
    }
    if found.is_empty() {
        let fallback = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
        if compiler_available(&fallback) {
            eprintln!("note {}: neither gcc nor clang found; using {}", test_name, fallback);
            found.push(fallback);
        } else {
            eprintln!("skip {}: no C compiler available", test_name);
        }
    }
    found
}

#[cfg(unix)]
fn status_signal(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn status_signal(_status: &ExitStatus) -> Option<i32> {
    None
}

#[derive(Debug)]
struct RunResult {
    code: Option<i32>,
    signal: Option<i32>,
    stdout: String,
    stderr: String,
}

impl RunResult {
    fn success(&self) -> bool {
        self.code == Some(0) && self.signal.is_none()
    }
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
    .any(|n| stderr.contains(n))
}

fn compile_and_run(
    c_src: &str,
    name: &str,
    cc: &str,
    opt: &str,
    sanitize: bool,
) -> RunResult {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("remediation_test_tmp")
        .join(format!(
            "{}_{}_{}_{}",
            name,
            cc,
            opt.trim_start_matches('-'),
            if sanitize { "san" } else { "plain" }
        ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join("quill_rt.h"), include_str!("../../runtime/quill_rt.h"))
        .expect("write quill_rt.h");
    fs::write(dir.join("quill_rt.c"), include_str!("../../runtime/quill_rt.c"))
        .expect("write quill_rt.c");
    fs::write(dir.join("main.c"), c_src).expect("write main.c");
    let bin = dir.join("prog");

    let mut cc_cmd = Command::new(cc);
    cc_cmd.arg("-std=c11").arg("-g").arg(opt);
    if sanitize {
        cc_cmd.args([
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=all",
            "-fno-omit-frame-pointer",
        ]);
    }
    cc_cmd
        .arg(format!("-I{}", dir.display()))
        .arg(dir.join("main.c"))
        .arg(dir.join("quill_rt.c"))
        .arg("-lm")
        .arg("-o")
        .arg(&bin);
    let compiled = cc_cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to launch {}: {}", cc, e));
    assert!(
        compiled.status.success(),
        "C compile failed for {} (cc={}, opt={}, sanitize={}):\n{}",
        name,
        cc,
        opt,
        sanitize,
        String::from_utf8_lossy(&compiled.stderr)
    );

    let mut run_cmd = Command::new(&bin);
    if sanitize {
        run_cmd
            .env("ASAN_OPTIONS", "detect_leaks=1")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    }
    let out = run_cmd.output().expect("run compiled probe");
    let result = RunResult {
        code: out.status.code(),
        signal: status_signal(&out.status),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    };
    let _ = fs::remove_dir_all(&dir);
    result
}

fn assert_clean_ok(result: &RunResult, label: &str, expect_marker: &str) {
    assert!(
        !has_sanitizer_report(&result.stderr),
        "{}: sanitizer report:\n{}",
        label,
        result.stderr
    );
    assert!(
        result.success(),
        "{}: expected exit 0, got code={:?} signal={:?}\nstdout:\n{}\nstderr:\n{}",
        label,
        result.code,
        result.signal,
        result.stdout,
        result.stderr
    );
    assert!(
        result.stdout.contains(expect_marker),
        "{}: missing '{}' in stdout:\n{}",
        label,
        expect_marker,
        result.stdout
    );
}

const H1_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_h1_place_lifetime.quill"
));
const H2_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_h2_key_lifetime.quill"
));
const H3_SAFE_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_h3_contract_zero.quill"
));
const H4_ORDER_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_h4_eval_order.quill"
));
const H4_TRY_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_h4_try_effects.quill"
));
const M2_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_m2_array_repeat.quill"
));
const COMBINED_SRC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/memory/remediation_combined.quill"
));

/* ---------- H-1 / H-2: place and key lifetime, both compilers ---------- */

#[test]
fn remediation_h1_h2_sanitized_gcc_clang() {
    let ccs = available_compilers("remediation_h1_h2_sanitized_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    let cases = [("h1_place", H1_SRC), ("h2_key", H2_SRC), ("combined", COMBINED_SRC)];
    for (name, src) in cases {
        let c_src = generate_c_for(src, name);
        for cc in &ccs {
            for opt in ["-O1", "-O2"] {
                let label = format!("{} [{} {}]", name, cc, opt);
                let r = compile_and_run(&c_src, name, cc, opt, true);
                assert_clean_ok(&r, &label, "ok");
            }
        }
    }
}

/* ---------- H-3: zero-safe contract paths and clean contract failures ---------- */

#[test]
fn remediation_h3_safe_zero_paths_gcc_clang() {
    let ccs = available_compilers("remediation_h3_safe_zero_paths_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    let c_src = generate_c_for(H3_SAFE_SRC, "h3_safe");
    for cc in &ccs {
        for opt in ["-O0", "-O1", "-O2"] {
            let label = format!("h3_safe [{} {}]", cc, opt);
            let r = compile_and_run(&c_src, "h3_safe", cc, opt, true);
            assert_clean_ok(&r, &label, "ok");
        }
    }
}

/// A postcondition that is false after a safe zero-value read must fail as a
/// normal Quill panic (nonzero, "postcondition failed" on stderr), never as
/// UBSan/ASan UB or SIGSEGV. Plain builds are checked too, because the audit's
/// report was a hard SIGSEGV without sanitizers.
#[test]
fn remediation_h3_contract_failure_panics_cleanly_gcc_clang() {
    let ccs = available_compilers("remediation_h3_contract_failure_panics_cleanly_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    let field_fail = r#"
struct Person { name: str, tags: [str] }

fn bad(x: int) -> Option[int]
    ensures { p.name.len() > 0 || x < 0 }
{
    let v = None?;
    let p = Person { name: "bob", tags: ["a"] };
    return Some(v);
}

fn main() {
    let r = bad(1);
    assert(r.is_none());
}
"#;
    let contains_fail = r#"
fn bad(x: int) -> Option[int]
    ensures { xs.contains("a") || x < 0 }
{
    let v = None?;
    let xs: [str] = ["a"];
    return Some(v);
}

fn main() {
    let r = bad(1);
    assert(r.is_none());
}
"#;
    for (name, src) in [("h3_field_fail", field_fail), ("h3_contains_fail", contains_fail)] {
        let c_src = generate_c_for(src, name);
        for cc in &ccs {
            for opt in ["-O0", "-O1", "-O2"] {
                for sanitize in [true, false] {
                    let label = format!(
                        "{} [{} {} {}]",
                        name,
                        cc,
                        opt,
                        if sanitize { "sanitized" } else { "plain" }
                    );
                    let r = compile_and_run(&c_src, name, cc, opt, sanitize);
                    assert!(
                        !has_sanitizer_report(&r.stderr),
                        "{}: sanitizer report instead of clean panic:\n{}",
                        label,
                        r.stderr
                    );
                    assert!(
                        !r.success(),
                        "{}: contract failure unexpectedly exited 0 (stdout={})",
                        label,
                        r.stdout
                    );
                    assert_ne!(
                        r.signal,
                        Some(11),
                        "{}: SIGSEGV (UB) instead of a clean contract panic (stderr={})",
                        label,
                        r.stderr
                    );
                    assert!(
                        r.stderr.contains("postcondition failed"),
                        "{}: expected 'postcondition failed' panic; code={:?} signal={:?} stderr={}",
                        label,
                        r.code,
                        r.signal,
                        r.stderr
                    );
                }
            }
        }
    }
}

/* ---------- H-4 / M-2: ordered side effects and single evaluation ---------- */

#[test]
fn remediation_h4_eval_order_gcc_clang_parity() {
    let ccs = available_compilers("remediation_h4_eval_order_gcc_clang_parity");
    if ccs.is_empty() {
        return;
    }
    let c_src = generate_c_for(H4_ORDER_SRC, "h4_order");
    let mut outputs: Vec<(String, String)> = Vec::new();
    for cc in &ccs {
        for opt in ["-O0", "-O1", "-O2"] {
            let label = format!("h4_order [{} {}]", cc, opt);
            let r = compile_and_run(&c_src, "h4_order", cc, opt, true);
            assert_clean_ok(&r, &label, "ok");
            outputs.push((format!("{} {}", cc, opt), r.stdout));
        }
    }
    // Every compiler/optimization combination must observe the exact same
    // left-to-right side-effect order and result.
    if let Some((first_label, first_out)) = outputs.first() {
        for (label, out) in outputs.iter().skip(1) {
            assert_eq!(
                out, first_out,
                "compiler/optimizer divergence: {} produced {:?}, {} produced {:?}",
                first_label, first_out, label, out
            );
        }
    }
}

#[test]
fn remediation_h4_try_effects_and_owned_cleanup_gcc_clang() {
    let ccs = available_compilers("remediation_h4_try_effects_and_owned_cleanup_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    let c_src = generate_c_for(H4_TRY_SRC, "h4_try");
    for cc in &ccs {
        for opt in ["-O0", "-O1", "-O2"] {
            let label = format!("h4_try [{} {}]", cc, opt);
            let r = compile_and_run(&c_src, "h4_try", cc, opt, true);
            assert_clean_ok(&r, &label, "ok");
        }
    }
}

#[test]
fn remediation_m2_array_repeat_single_evaluation_gcc_clang() {
    let ccs = available_compilers("remediation_m2_array_repeat_single_evaluation_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    let c_src = generate_c_for(M2_SRC, "m2_repeat");
    for cc in &ccs {
        for opt in ["-O0", "-O2"] {
            let label = format!("m2_repeat [{} {}]", cc, opt);
            let r = compile_and_run(&c_src, "m2_repeat", cc, opt, true);
            assert_clean_ok(&r, &label, "ok");
        }
    }
}

/* ---------- Defined clean-panic behaviour ---------- */

/// Panics that are part of the defined semantics must be clean Quill panics
/// (nonzero/aborted, exact message on stderr), never a sanitizer report or a
/// SIGSEGV. These are negative expectations, so they live in the Rust suite
/// rather than in `tests/memory/` (which must exit 0).
#[test]
fn remediation_clean_panics_defined_behaviour_gcc_clang() {
    let ccs = available_compilers("remediation_clean_panics_defined_behaviour_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    // `first`/`last` were confirmed to panic through q_arr_at_raw on empty.
    let cases: [(&str, &str, &str); 7] = [
        (
            "panic_empty_first",
            "fn main() { let xs: [int] = []; assert(xs.first() > 0); }",
            "index 0 out of bounds",
        ),
        (
            "panic_empty_last",
            "fn main() { let xs: [int] = []; assert(xs.last() > 0); }",
            "index -1 out of bounds",
        ),
        (
            "panic_opt_unwrap_none",
            "fn main() { let o: Option[int] = None; assert(o.unwrap() > 0); }",
            "called unwrap on None",
        ),
        (
            "panic_map_missing_key",
            "fn main() { var m: Map[str, int] = Map.new(); assert(m[\"k\"] > 0); }",
            "key not found",
        ),
        (
            "panic_json_null_get_or",
            "fn main() { let j = json.parse(\"null\"); let v = j.get_or(\"k\", json.int(5)); assert(v.as_int() == 5); }",
            "json value is not an object",
        ),
        (
            "panic_assert_false",
            "fn main() { assert(1 == 2); }",
            "assertion failed",
        ),
        (
            "panic_requires_false",
            "fn f(x: int) -> int requires { x > 0 } { return x; }\nfn main() { assert(f(0) == 0); }",
            "precondition failed",
        ),
    ];
    for (name, src, needle) in cases {
        let c_src = generate_c_for(src, name);
        for cc in &ccs {
            for (opt, sanitize) in [("-O0", true), ("-O2", false)] {
                let label = format!(
                    "{} [{} {} {}]",
                    name,
                    cc,
                    opt,
                    if sanitize { "sanitized" } else { "plain" }
                );
                let r = compile_and_run(&c_src, name, cc, opt, sanitize);
                assert!(
                    !has_sanitizer_report(&r.stderr),
                    "{}: sanitizer/UB report instead of clean panic:\n{}",
                    label,
                    r.stderr
                );
                assert!(
                    !r.success(),
                    "{}: expected a panic, but process exited 0 (stdout={})",
                    label,
                    r.stdout
                );
                assert_ne!(
                    r.signal,
                    Some(11),
                    "{}: SIGSEGV instead of clean panic (stderr={})",
                    label,
                    r.stderr
                );
                assert!(
                    r.stderr.contains(needle),
                    "{}: expected stderr to contain {:?}, got code={:?} signal={:?} stderr={}",
                    label,
                    needle,
                    r.code,
                    r.signal,
                    r.stderr
                );
            }
        }
    }
}

/* ---------- H-3 verifier rule ---------- */

#[test]
fn remediation_verifier_rejects_ensures_reading_nested_let() {
    let src = r#"
fn f(x: int) -> Option[int]
    ensures { n > 0 || x < 0 }
{
    let v = None?;
    let n = 5;
    return Some(v);
}
fn main() {}
"#;
    let (mut prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
    verify_hir(&prog).expect("verify_hir before mutation");
    verify_hir_post_m4(&prog).expect("root let ensures must verify before mutation");

    // Move every root statement into a nested Block. The root `let n` is no
    // longer root-scope, so codegen could not keep it valid across early exits
    // and the verifier must reject the contract local.
    for (_, hf) in prog.fns.iter_mut() {
        if hf.name == "f" {
            let body = hf.body.as_mut().unwrap();
            let stmts = std::mem::take(&mut body.root_stmts);
            let span = body.stmts[stmts[0]].span;
            let block_id = body.stmts.alloc(crate::hir::HirStmt {
                kind: crate::hir::HirStmtKind::Block(stmts),
                span,
            });
            body.root_stmts = vec![block_id];
        }
    }
    let errs = verify_hir_post_m4(&prog).expect_err("verifier must reject nested-let ensures local");
    assert!(
        errs.iter().any(|e| {
            e.message.contains("ensures reads local")
                && e.message.contains("not a parameter, result, or root `let` local")
        }),
        "expected nested-let ensures error, got {:?}",
        errs
    );
}

#[test]
fn remediation_verifier_accepts_match_binder_in_ensures() {
    let src = r#"
enum E { A(str), B }

fn f(e: E) -> int
    ensures { match e { E.A(s) => s.len() > 0, E.B => true } }
{
    if 1 > 0 {
        return 1;
    }
    return 0;
}

fn g(e: E) -> int
    ensures { { let n = 1; match e { E.A(s) => s.len() > 0 && n == 1, E.B => true } } }
{
    return 1;
}

fn main() {
    assert(f(E.A("x")) == 1);
    assert(f(E.B) == 1);
    assert(g(E.A("y")) == 1);
    assert(g(E.B) == 1);
    println("ok");
}
"#;
    let (prog, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
    verify_hir(&prog).expect("verify_hir");
    verify_hir_post_m4(&prog).expect("match/nested-let binders inside ensures must verify");

    let ccs = available_compilers("remediation_verifier_accepts_match_binder_in_ensures");
    if ccs.is_empty() {
        return;
    }
    let c_src = generate_c_for(src, "ensures_match_binder");
    for cc in &ccs {
        let label = format!("ensures_match_binder [{} -O1]", cc);
        let r = compile_and_run(&c_src, "ensures_match_binder", cc, "-O1", true);
        assert_clean_ok(&r, &label, "ok");
    }
}

/* ---------- H-4: `?` releases pending owned temporaries ---------- */

#[test]
fn remediation_h4_try_failure_releases_owned_temps_gcc_clang() {
    let ccs = available_compilers("remediation_h4_try_failure_releases_owned_temps_gcc_clang");
    if ccs.is_empty() {
        return;
    }
    let src = r#"
fn get(ok: bool) -> Option[int] {
    if ok { return Some(1); }
    return None;
}
fn take(a: str, b: int) -> int {
    return a.len() + b;
}
fn make_map() -> Map[str, int] {
    var m: Map[str, int] = Map.new();
    m["k"] = 5;
    return m;
}
fn run() -> Option[()] {
    var i = 0;
    while i < 100 {
        let a = take("owned".repeat(5), get(false)?);
        assert(a == 0);
        let b = make_map().get_or("k", get(false)?);
        assert(b == 0);
        i += 1;
    }
    return Some(());
}
fn main() {
    assert(run().is_none());
    println("ok");
}
"#;
    let c_src = generate_c_for(src, "h4_try_release");
    for cc in &ccs {
        for opt in ["-O0", "-O2"] {
            let label = format!("h4_try_release [{} {}]", cc, opt);
            let r = compile_and_run(&c_src, "h4_try_release", cc, opt, true);
            assert_clean_ok(&r, &label, "ok");
        }
    }
}

/* ---------- JSON `.kind()` literal comparison fast path ---------- */

#[test]
fn json_kind_literal_comparison_uses_direct_enum_gcc_clang() {
    let src = r#"
fn main() {
    assert(json.null().kind() == "null");
    assert(json.bool(true).kind() == "bool");
    assert(json.int(7).kind() == "int" && json.int(7).kind() != "str");
    assert(json.float(1.5).kind() == "float");
    assert(json.str("x").kind() == "str" && "str" == json.str("y").kind());
    assert(json.array().kind() == "array");
    assert(json.object().kind() == "object");
    println("ok");
}
"#;
    let c_src = generate_c_for(src, "json_kind_cmp");
    for qj in ["QJ_NULL", "QJ_BOOL", "QJ_INT", "QJ_FLOAT", "QJ_STR", "QJ_ARR", "QJ_OBJ"] {
        assert!(c_src.contains(&format!("== {}", qj)), "expected direct {} comparison", qj);
    }
    assert!(
        !c_src.contains("q_json_kind_name("),
        "known literal kind comparisons should not allocate a kind-name temp"
    );
    // A literal that is not a JSON kind name must preserve the string path
    // (and therefore compare false, not fail to compile or go out of bounds).
    let unknown_src = "fn main() { assert(json.int(1).kind() != \"unknown\"); println(\"ok\"); }";
    let unknown_c = generate_c_for(unknown_src, "json_kind_unknown");
    assert!(unknown_c.contains("q_json_kind_name("));
    let ccs = available_compilers("json_kind_literal_comparison_uses_direct_enum_gcc_clang");
    for cc in &ccs {
        let r = compile_and_run(&c_src, "json_kind_cmp", cc, "-O2", true);
        assert_clean_ok(&r, &format!("json_kind_cmp [{} -O2]", cc), "ok");
        let r = compile_and_run(&unknown_c, "json_kind_unknown", cc, "-O2", true);
        assert_clean_ok(&r, &format!("json_kind_unknown [{} -O2]", cc), "ok");
    }
}
