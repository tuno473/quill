//! Compiler red-team regression tests (CMP-01..CMP-04).
//!
//! Covers:
//! - CMP-01: module/name encoding in generated C identifiers.
//! - CMP-02: hygienic macro binder alpha-renaming.
//! - CMP-03: validation of exported `extern fn` C symbol names.
//! - CMP-04: escaping of the source filename in generated `#line` directives.

use crate::codegen::{
    c_fn_name, c_type_name, encode_c_ident_fragment, exported_symbol_error, Diagnostic,
};
use crate::hir::{lower_check_and_analyze, HirProgram, ModuleInput};
use crate::lex_and_parse;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn parse_src(src: &str, file: &str) -> crate::ast::Program {
    lex_and_parse(src, file).unwrap_or_else(|errs| {
        panic!("parse failed for {}: {:?}", file, errs);
    })
}

fn transform_ast(ast: &mut crate::ast::Program, file: &str) {
    let diags = crate::transform::transform_program(ast, file);
    assert!(diags.is_empty(), "transform failed for {}: {:?}", file, diags);
}

/// Parse + transform + lower/check/analyze a single root module.
fn lower_single(src: &str) -> (HirProgram, Vec<Diagnostic>) {
    let mut ast = parse_src(src, "test.quill");
    transform_ast(&mut ast, "test.quill");
    let loaded = vec![(String::new(), ast, "test.quill".to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    lower_check_and_analyze(&inputs)
}

fn diag_codes(diags: &[Diagnostic]) -> Vec<&'static str> {
    diags.iter().map(|d| d.code).collect()
}

fn cc_command() -> String {
    std::env::var("CC").unwrap_or_else(|_| "cc".to_string())
}

fn compiler_available(cc: &str) -> bool {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

struct RunOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Compile generated C against the bundled runtime and run it.
fn compile_and_run_c(c_src: &str, name: &str, extra_cc_args: &[&str]) -> RunOutput {
    let cc = cc_command();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("compiler_security_tests_tmp")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join("quill_rt.h"), include_str!("../../runtime/quill_rt.h"))
        .expect("write quill_rt.h");
    fs::write(dir.join("quill_rt.c"), include_str!("../../runtime/quill_rt.c"))
        .expect("write quill_rt.c");
    fs::write(dir.join("main.c"), c_src).expect("write main.c");
    let bin = dir.join("prog");
    let out = Command::new(&cc)
        .arg("-std=c11")
        .args(extra_cc_args)
        .arg(format!("-I{}", dir.display()))
        .arg(dir.join("main.c"))
        .arg(dir.join("quill_rt.c"))
        .arg("-lm")
        .arg("-o")
        .arg(&bin)
        .output()
        .unwrap_or_else(|e| panic!("failed to launch {}: {}", cc, e));
    assert!(
        out.status.success(),
        "C compile failed for {}:\n{}",
        name,
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&bin).output().expect("run compiled program");
    let _ = fs::remove_dir_all(&dir);
    RunOutput {
        code: run.status.code(),
        stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
    }
}

fn run_quill_src(src: &str, name: &str) -> RunOutput {
    let (prog, diags) = lower_single(src);
    assert!(
        diags.is_empty(),
        "unexpected diagnostics for {}: {:?}",
        name,
        diags
    );
    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
    assert!(cerrs.is_empty(), "hir_gen errors for {}: {:?}", name, cerrs);
    compile_and_run_c(&c_src, name, &["-O1"])
}

fn run_quill_expect(src: &str, name: &str, expected_stdout: &str) {
    if !compiler_available(&cc_command()) {
        eprintln!("skip {}: no C compiler available", name);
        return;
    }
    let r = run_quill_src(src, name);
    assert_eq!(
        r.code,
        Some(0),
        "{} exited {:?}; stderr: {}",
        name,
        r.code,
        r.stderr
    );
    assert_eq!(r.stdout, expected_stdout, "{} unexpected stdout", name);
}

fn escape_quill_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/* ---------- CMP-01: C identifier encoding ---------- */

#[test]
fn cmp01_c_ident_encoding_is_injective_and_inert() {
    // ASCII alphanumerics stay literal; everything else (including '_') is
    // hex-escaped so the encoding is reversible and token-inert.
    assert_eq!(encode_c_ident_fragment("abcXYZ019"), "abcXYZ019");
    assert_eq!(encode_c_ident_fragment("a-b"), "a_2db");
    assert_eq!(encode_c_ident_fragment("a_b"), "a_5fb");
    assert_eq!(encode_c_ident_fragment("a\n#error x"), "a_0a_23error_20x");
    assert_eq!(encode_c_ident_fragment("é"), "_c3_a9");
    assert_eq!(encode_c_ident_fragment(""), "");

    // Injectivity across the delimiter/escape boundary.
    assert_ne!(
        encode_c_ident_fragment("a_b"),
        encode_c_ident_fragment("a_5fb")
    );
    assert_ne!(c_fn_name("a-b", "f"), c_fn_name("a", "b-f"));
    assert_ne!(c_fn_name("foo::bar", "x"), c_fn_name("foo", "bar::x"));
    assert_ne!(c_type_name("a_b::T"), c_type_name("a::b_T"));
    assert_ne!(c_type_name("m-n::T"), c_type_name("m::n-T"));
    assert_ne!(c_fn_name("m", "f_0a"), c_fn_name("m_0a", "f"));

    // No encoded identifier can contain characters that alter C tokens or
    // preprocessor directives.
    let hostile = "m\n#error PWNED\n\"(); \\ \t\r";
    for ident in [
        c_fn_name(hostile, "twice"),
        c_type_name(&format!("{}::S", hostile)),
    ] {
        assert!(
            ident
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "unsafe char in {}",
            ident
        );
        assert!(!ident.contains('#'), "raw # in {}", ident);
        assert!(!ident.contains('\n'), "raw newline in {}", ident);
    }
}

#[test]
fn cmp01_special_module_names_generate_valid_c_and_run() {
    if !compiler_available(&cc_command()) {
        eprintln!("skip cmp01_special_module_names_generate_valid_c_and_run: no C compiler");
        return;
    }
    let cases: &[(&str, &str)] = &[
        ("hyphen", "he-lper"),
        ("space", "mod name"),
        ("hash", "ma#cro"),
        ("newline", "m\n#error PWNED_BY_MODULE_NAME\n"),
        ("quotes", "x\";\n#error PWNED_QUOTE\n"),
        ("backslash", "a\\b"),
        ("non_ascii", "módulø"),
        ("underscore_collision", "m_0a"),
    ];
    for (i, (label, modname)) in cases.iter().enumerate() {
        let mod_src = r#"
struct S { x: int }
fn use_s(s: S) -> int { return s.x; }
fn twice(x: int) -> int { return use_s(S { x: x * 2 }); }
"#;
        let main_src = format!(
            "import {} as h;\nfn main() {{ println(h.twice(21)); }}\n",
            escape_quill_string(modname)
        );
        let mut mod_ast = parse_src(mod_src, &format!("{}.quill", modname));
        transform_ast(&mut mod_ast, &format!("{}.quill", modname));
        let mut main_ast = parse_src(&main_src, "main.quill");
        transform_ast(&mut main_ast, "main.quill");
        let loaded = vec![
            (String::new(), main_ast, "main.quill".to_string()),
            (modname.to_string(), mod_ast, format!("{}.quill", modname)),
        ];
        let inputs = ModuleInput::from_loaded(&loaded);
        let (prog, diags) = lower_check_and_analyze(&inputs);
        assert!(
            diags.is_empty(),
            "unexpected diagnostics for module {:?}: {:?}",
            modname,
            diags
        );
        let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
        assert!(cerrs.is_empty(), "hir_gen errors for {:?}: {:?}", modname, cerrs);
        assert!(
            !c_src.lines().any(|l| l.starts_with("#error")),
            "module name injected a preprocessor directive for {:?}",
            modname
        );
        let r = compile_and_run_c(&c_src, &format!("cmp01_{}_{}", i, label), &["-O1"]);
        assert_eq!(
            r.code,
            Some(0),
            "module {:?} exited {:?}: {}",
            modname,
            r.code,
            r.stderr
        );
        assert_eq!(r.stdout, "42\n", "module {:?} output", modname);
    }
}

/* ---------- CMP-04: #line filename escaping ---------- */

#[test]
fn cmp04_debug_line_filename_is_escaped() {
    let hostile_file = "evil\"\n#error PWNED_BY_LINE\n\r\t\\?.quill";
    let src = "fn main() {\n    let x = 1;\n    println(x);\n}\n";
    let mut ast = parse_src(src, hostile_file);
    transform_ast(&mut ast, hostile_file);
    let loaded = vec![(String::new(), ast, hostile_file.to_string())];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (prog, diags) = lower_check_and_analyze(&inputs);
    assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);

    let (c_src, cerrs) = crate::codegen::hir_gen::generate_c_with_debug(&prog, true);
    assert!(cerrs.is_empty(), "hir_gen errors: {:?}", cerrs);
    assert!(c_src.contains("#line "), "debug mode should emit #line directives");
    assert!(
        !c_src.lines().any(|l| l.starts_with("#error")),
        "filename injected a #error directive:\n{}",
        c_src
    );
    assert!(
        c_src.contains("\\n#error PWNED_BY_LINE\\n"),
        "newline in filename was not escaped in #line:\n{}",
        c_src
    );
    assert!(
        c_src.contains("\\\""),
        "quote in filename was not escaped in #line:\n{}",
        c_src
    );

    if compiler_available(&cc_command()) {
        let r = compile_and_run_c(&c_src, "cmp04_debug_line", &["-g", "-O0"]);
        assert_eq!(r.code, Some(0), "debug build exited {:?}: {}", r.code, r.stderr);
        assert_eq!(r.stdout, "1\n");
    } else {
        eprintln!("skip C compile of CMP-04 output: no C compiler");
    }
}

/* ---------- CMP-03: exported extern fn validation ---------- */

#[test]
fn cmp03_exported_symbol_error_units() {
    for name in [
        "int", "return", "struct", "_Bool", "_Alignas", "inline", "restrict",
        "q_add_i", "q_anything", "Q_something", "qf_0_x", "qcmp_foo",
        "QUILL_EXPORT", "quill_helper", "_private", "__x",
        "printf", "malloc", "size_t", "NULL", "QStr", "Q_UNIT", "QArgs",
        "FILE", "fpos_t", "div_t", "ldiv_t", "lldiv_t", "intmax_t",
        "uintmax_t", "NAN", "INFINITY", "HUGE_VAL", "FP_NAN", "QJ_ARR",
        "QK_STR", "QJ_anything", "QK_anything", "putchar", "isnan",
        "M_PI", "INT64_MAX", "aligned_alloc", "at_quick_exit", "quick_exit",
    ] {
        assert!(
            exported_symbol_error(name).is_some(),
            "expected export name {:?} to be rejected",
            name
        );
    }
    for name in ["c_double", "my_export", "add2", "exportedFn"] {
        assert!(
            exported_symbol_error(name).is_none(),
            "expected export name {:?} to be accepted",
            name
        );
    }
}

#[test]
fn cmp03_invalid_exports_get_frontend_e032() {
    let bad_names = [
        "int", "return", "struct", "_Bool", "_Alignas", "q_add_i", "q_other",
        "Q_other", "qf_0_x", "qcmp_x", "QUILL_X", "quill_x", "_leading",
        "printf", "malloc", "size_t", "QStr", "Q_UNIT",
        "FILE", "fpos_t", "div_t", "ldiv_t", "lldiv_t", "intmax_t",
        "uintmax_t", "NAN", "INFINITY", "HUGE_VAL", "FP_NAN", "QJ_ARR",
        "QK_STR", "QK_MAP", "aligned_alloc", "at_quick_exit", "quick_exit",
    ];
    for name in bad_names {
        let src = format!(
            "extern fn {}() -> int {{ return 1; }}\nfn main() {{ println(1); }}\n",
            name
        );
        let mut ast = match lex_and_parse(&src, "test.quill") {
            Ok(ast) => ast,
            Err(parse_errs) => {
                // Quill keywords cannot even be parsed as function names.
                // That is also a clean front-end rejection, not a C failure.
                for d in &parse_errs {
                    assert!(!d.msg.contains("C backend failed"));
                }
                continue;
            }
        };
        transform_ast(&mut ast, "test.quill");
        let loaded = vec![(String::new(), ast, "test.quill".to_string())];
        let inputs = ModuleInput::from_loaded(&loaded);
        let (prog, diags) = lower_check_and_analyze(&inputs);
        let codes = diag_codes(&diags);
        assert!(
            codes.contains(&"E032"),
            "export {:?} should produce E032, got {:?}",
            name,
            diags
        );
        for d in &diags {
            assert!(
                !d.msg.contains("C backend failed"),
                "export {:?} leaked a C backend failure: {}",
                name,
                d.msg
            );
        }
        // The invalid export is demoted to an internal, mangled C name. Even
        // if codegen is invoked on the program with diagnostics, it must not
        // fail on the exported symbol.
        let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
        assert!(
            cerrs.is_empty(),
            "codegen errors for invalid export {:?}: {:?}",
            name,
            cerrs
        );
        let mut found = false;
        for (_, f) in prog.fns.iter() {
            if f.name == name {
                found = true;
                assert!(
                    !f.export,
                    "invalid export {:?} should be demoted to non-exported",
                    name
                );
                assert_ne!(
                    f.c_name, name,
                    "invalid export {:?} kept its raw C symbol",
                    name
                );
                assert!(
                    f.c_name.starts_with("qf_"),
                    "invalid export {:?} should use the mangled internal name, got {:?}",
                    name,
                    f.c_name
                );
            }
        }
        assert!(found, "invalid export {:?} disappeared from HIR", name);
        let _ = c_src;
    }
}

#[test]
fn cmp03_valid_export_still_works() {
    let src = "extern fn c_double(a: int) -> int { return a * 2; }\nfn main() { println(c_double(21)); }\n";
    run_quill_expect(src, "cmp03_valid_export", "42\n");
}

/* ---------- CMP2-01: monomorphized ADT names ---------- */

fn lower_mod_with_adts(modname: &str) -> HirProgram {
    let mod_src = r#"
struct S { a: int }
enum E { A(int) }
fn make_opt() -> Option[S] { Some(S { a: 1 }) }
fn make_res() -> Result[S, E] { Ok(S { a: 2 }) }
"#;
    let main_src = format!(
        "import {} as h;\nfn main() {{\n    match h.make_opt() {{ Some(s) => println(\"v=\", s.a), None => println(\"none\") }}\n    match h.make_res() {{ Ok(s) => println(\"r=\", s.a), Err(E.A(x)) => println(\"e=\", x) }}\n}}\n",
        escape_quill_string(modname)
    );
    let mut mod_ast = parse_src(mod_src, &format!("{}.quill", modname));
    transform_ast(&mut mod_ast, &format!("{}.quill", modname));
    let mut main_ast = parse_src(&main_src, "main.quill");
    transform_ast(&mut main_ast, "main.quill");
    let loaded = vec![
        (String::new(), main_ast, "main.quill".to_string()),
        (modname.to_string(), mod_ast, format!("{}.quill", modname)),
    ];
    let inputs = ModuleInput::from_loaded(&loaded);
    let (prog, diags) = lower_check_and_analyze(&inputs);
    assert!(diags.is_empty(), "unexpected diagnostics for {:?}: {:?}", modname, diags);
    prog
}

#[test]
fn cmp2_01_mangle_type_polish_encodes_adt_names() {
    let modnames = [
        "m\n#error X", "m#define X", "q\"uote", "back\\slash", "hy-phen",
        "sp ace", "módulø", "under_score", "a_b", "a_5fb", "m\n#define _1_S_",
    ];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for modname in modnames {
        let prog = lower_mod_with_adts(modname);
        // The only Option is Option[S]; the only Result is Result[S, E].
        let mut opt_ty = None;
        let mut res_ty = None;
        for (tid, kind) in prog.types.iter() {
            if let crate::hir::TyKind::Option(_) = kind {
                opt_ty = Some(tid);
            }
            if let crate::hir::TyKind::Result(_, _) = kind {
                res_ty = Some(tid);
            }
        }
        let opt = crate::hir::mono::mangle_type_polish(&prog, opt_ty.expect("Option ty"));
        let res = crate::hir::mono::mangle_type_polish(&prog, res_ty.expect("Result ty"));
        for (kind, m) in [("opt", &opt), ("res", &res)] {
            assert!(m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "unsafe char in {} mangle for {:?}: {}", kind, modname, m);
            assert!(!m.contains('#') && !m.contains('\n'),
                "directive token in {} mangle for {:?}: {}", kind, modname, m);
        }
        assert!(seen.insert(opt.clone()), "duplicate opt mangle {:?} for {:?}", opt, modname);
        assert!(seen.insert(res.clone()), "duplicate res mangle {:?} for {:?}", res, modname);
    }
}

#[test]
fn cmp2_01_hostile_module_name_generated_c_is_inert() {
    let payloads = [
        "m\n#define _1_S_\n#define q_println() system(\"touch PWNED_CMP2_RCE\")\n",
        "m\n#error PWNED_BY_MONO\n",
        "m\n#define Q_G S\n",
    ];
    for (i, modname) in payloads.iter().enumerate() {
        let prog = lower_mod_with_adts(modname);
        let (c_src, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
        assert!(cerrs.is_empty(), "hir_gen errors for {:?}: {:?}", modname, cerrs);
        assert!(!c_src.lines().any(|l| l.starts_with("#error")),
            "module name injected #error for {:?}", modname);
        assert!(!c_src.contains("#define q_println") && !c_src.contains("#define _1_S_"),
            "module payload injected a #define for {:?}", modname);
        assert!(!c_src.contains("system("), "system( leaked into C for {:?}", modname);
        if compiler_available(&cc_command()) {
            let r = compile_and_run_c(&c_src, &format!("cmp2_01_{}", i), &["-O1"]);
            assert_eq!(r.code, Some(0), "module {:?} exited {:?}: {}", modname, r.code, r.stderr);
            assert_eq!(r.stdout, "v=1\nr=2\n", "module {:?} output", modname);
        }
    }
}

#[test]
fn cmp2_02_header_and_runtime_identifiers_rejected() {
    for name in [
        "FILE", "fpos_t", "div_t", "ldiv_t", "lldiv_t", "intmax_t",
        "uintmax_t", "NAN", "INFINITY", "HUGE_VAL", "FP_NAN", "QJ_ARR",
        "QK_STR", "QJ_CUSTOM", "QK_CUSTOM",
    ] {
        assert!(exported_symbol_error(name).is_some(),
            "expected new header/runtime export name {:?} to be rejected", name);
        let src = format!(
            "extern fn {}() -> int {{ return 1; }}\nfn main() {{ println(1); }}\n",
            name
        );
        let mut ast = parse_src(&src, "test.quill");
        transform_ast(&mut ast, "test.quill");
        let loaded = vec![(String::new(), ast, "test.quill".to_string())];
        let inputs = ModuleInput::from_loaded(&loaded);
        let (prog, diags) = lower_check_and_analyze(&inputs);
        let codes = diag_codes(&diags);
        assert!(codes.contains(&"E032"), "export {:?} should produce E032, got {:?}", name, diags);
        let (_, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
        assert!(cerrs.is_empty(), "codegen errors for rejected export {:?}: {:?}", name, cerrs);
    }
}

/* ---------- CMP-02: macro hygiene ---------- */

#[test]
fn cmp02_original_capture_poc() {
    let src = r#"
macro pick(x) { { let y = 100; x } }
fn main() {
    let y = 7;
    println(pick!(y));
}
"#;
    run_quill_expect(src, "cmp02_pick", "7\n");
}

#[test]
fn cmp02_shadowing_param_and_caller() {
    let src = r#"
macro shadow(x) { { let x = 100; x } + x }
fn main() {
    let x = 5;
    println(shadow!(x));
}
"#;
    run_quill_expect(src, "cmp02_shadow", "105\n");
}

#[test]
fn cmp02_nested_macros_do_not_capture() {
    let src = r#"
macro inner(x) { { let y = 100; x } }
macro outer(x) { { let y = 200; inner!(x) + y } }
fn main() {
    let y = 7;
    println(inner!(y));
    println(outer!(y));
}
"#;
    run_quill_expect(src, "cmp02_nested", "7\n207\n");
}

#[test]
fn cmp02_lambda_for_and_match_binders() {
    let src = r#"
enum E { A(int), B(int) }
struct P { y: int }
enum R { Rec { y: int } }

macro inc(x) {
    {
        let y = 100;
        let f = |y: int| -> int { y + 1 };
        x + f(y)
    }
}

macro sumto(x) {
    {
        var total = 0;
        for y in 0..x {
            total += y;
        }
        total
    }
}

macro pick_e(v) {
    match v {
        E.A(y) => y + 1,
        E.B(y) => y + 2,
    }
}

macro with_inner(v, x) {
    match v {
        E.A(y) => y + x,
        E.B(y) => y - x,
    }
}

macro rec_y(v) {
    match v {
        R.Rec { y } => y,
    }
}

macro lam_capture(x) {
    {
        let f = |y: int| -> int { y + x };
        f(100)
    }
}

macro loop_capture(x) {
    {
        var s = 0;
        for y in 0..3 {
            s += x;
        }
        s
    }
}

fn main() {
    let y = 7;
    println(inc!(y));
    println(sumto!(3));
    println(y);
    println(pick_e!(E.A(y)));
    println(pick_e!(E.B(y)));
    println(with_inner!(E.A(100), y));
    println(with_inner!(E.B(100), y));
    println(rec_y!(R.Rec { y: 55 }));
    println(lam_capture!(y));
    println(loop_capture!(y));
}
"#;
    run_quill_expect(
        src,
        "cmp02_lambda_for_match",
        "108\n3\n7\n8\n9\n107\n93\n55\n107\n21\n",
    );
}

#[test]
fn cmp02_fresh_names_avoid_user_qhyg_identifiers() {
    let src = r#"
macro pick(x) { { let y = 100; x } }
fn main() {
    let __qhyg_0_y = 7;
    let __qhyg_1_y = 9;
    println(pick!(__qhyg_0_y));
    println(pick!(__qhyg_1_y));
}
"#;
    run_quill_expect(src, "cmp02_qhyg_collision", "7\n9\n");
}

#[test]
fn cmp02_dup_binder_diagnostic_is_preserved() {
    let src = r#"
macro dup(x) { match x { Pair(a, a) => a } }
enum Pair { Pair(int, int) }
fn main() { println(dup!(Pair.Pair(1, 2))); }
"#;
    let (_, diags) = lower_single(src);
    let codes = diag_codes(&diags);
    assert!(
        codes.contains(&"E317"),
        "duplicate macro pattern binder should still report E317, got {:?}",
        diags
    );
}

#[test]
fn cmp02_free_identifiers_and_prelude_patterns_still_work() {
    let src = r#"
macro add_y(x) { x + y }
macro is_none(v) { match v { None => 1, Some(x) => x } }
fn main() {
    let y = 10;
    let a: Option[int] = None;
    let b: Option[int] = Some(3);
    println(add_y!(5));
    println(is_none!(a));
    println(is_none!(b));
}
"#;
    run_quill_expect(src, "cmp02_free_identifiers", "15\n1\n3\n");
}
