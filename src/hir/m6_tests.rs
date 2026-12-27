//! Phase 10B M6 tests: postfix `?` propagation for `Option` and `Result`.

use crate::codegen::Diagnostic;
use crate::hir::verify::{verify_hir, verify_hir_post_m4};
use crate::hir::{lower_check_and_analyze, EnsuresStrategy, HirProgram, ModuleInput};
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

fn diag_codes(src: &str) -> Vec<String> {
    let (_, diags) = parse_and_lower(src);
    diags.into_iter().map(|d| d.code.to_string()).collect()
}

fn cc_cmd() -> String {
    std::env::var("CC").unwrap_or_else(|_| "cc".to_string())
}

fn compile_and_run_c_opts(
    c_src: &str,
    name: &str,
    extra_flags: &[&str],
    envs: &[(&str, &str)],
) -> (i32, String, String) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("m6_test_tmp")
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
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("m6_test_tmp")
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
    .any(|n| stderr.contains(n))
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

fn run_with_hir_backend(src: &str, name: &str) -> (i32, String, String) {
    let c_src = generate_c_for(src, name);
    compile_and_run_c_opts(&c_src, name, &[], &[])
}

#[test]
fn m6_main_result_try_failure_contract() {
    // `?` inside `main() -> Result` must abort at the first Err and surface the
    // documented process contract: exit 1, stderr "error: <msg>\n", empty stdout.
    let src = r#"
fn step(ok: bool) -> Result[int, str] {
    if ok { return Ok(3); }
    return Err("main-fail");
}
fn main() -> Result[(), str] {
    let a = step(true)?;
    assert(a == 3);
    let b = step(false)?;
    assert(b == 3);
    return Ok(());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "m6_main_try_fail");
    assert_eq!(code, 1, "stdout={} stderr={}", stdout, stderr);
    assert_eq!(stdout, "");
    assert_eq!(stderr, "error: main-fail\n");
}

/* ---------- Diagnostics ---------- */

#[test]
fn m6_diagnostics_e182_e186_and_no_cascade() {
    let cases = [
        (
            "fn f(x: Option[int]) -> int { let y = x?; return y; } fn main() {}",
            "E182",
        ),
        (
            "fn f(x: Result[int, str]) -> int { let y = x?; return y; } fn main() {}",
            "E182",
        ),
        (
            "fn f(x: Option[int]) -> Result[int, str] { let y = x?; return Ok(y); } fn main() {}",
            "E183",
        ),
        (
            "fn f(x: Result[int, str]) -> Option[int] { let y = x?; Some(y) } fn main() {}",
            "E183",
        ),
        (
            "fn f(x: Result[int, str]) -> Result[int, int] { let y = x?; return Ok(y); } fn main() {}",
            "E184",
        ),
        (
            "fn f(x: int) -> Option[int] { let y = x?; Some(y) } fn main() {}",
            "E186",
        ),
    ];
    for (src, want) in cases {
        let codes = diag_codes(src);
        assert!(codes.iter().any(|c| c == want), "want {} got {:?}: {}", want, codes, src);
        assert!(
            !codes.iter().any(|c| c == "E109" || c == "E129" || c == "E300"),
            "unexpected cascade {:?} for {}",
            codes,
            src
        );
    }

    // Operand error is suppressed when the return type is not Option/Result
    // and the operand is not Option/Result: E186 only.
    let codes = diag_codes("fn f() -> int { let y = 1?; return y; } fn main() {}");
    assert!(codes.contains(&"E186".to_string()), "{:?}", codes);

    // Chained `?` over an unresolved constructor payload must resolve from
    // the enclosing return shape (no spurious E186/E180/E181).
    let chained_valid = [
        "fn f() -> Option[Option[int]] { let y = None??; Some(y) } fn main() {}",
        "fn f() -> Option[Option[int]] { let y = Some(None)??; Some(y) } fn main() {}",
        "fn f() -> Result[(), str] { Err(\"x\")??; return Ok(()); } fn main() {}",
        "fn f() -> Result[Result[int, str], str] { let y = Err(\"x\")??; Ok(y) } fn main() {}",
    ];
    for src in chained_valid {
        let (_, diags) = parse_and_lower(src);
        assert!(diags.is_empty(), "unexpected diagnostics {:?} for {}", diags, src);
    }

    // Valid compositions typecheck without diagnostics.
    let valid = [
        "fn f(x: Option[int]) -> Option[int] { let y = x?; Some(y + 1) } fn main() {}",
        "fn f(x: Result[int, str]) -> Result[int, str] { let y = x?; Ok(y * 2) } fn main() {}",
        "fn f(x: Option[int]) -> Option[int] { let y: int = x?; Some(y) } fn main() {}",
        "fn f(x: Result[int, str]) -> Result[int, str] { let y: int = x?; Ok(y) } fn main() {}",
    ];
    for src in valid {
        let (_, diags) = parse_and_lower(src);
        assert!(diags.is_empty(), "unexpected diagnostics {:?} for {}", diags, src);
    }
}

#[test]
fn m6_diagnostics_e185_contracts_and_discarded_defaults() {
    let req = "fn f(x: Option[int]) -> Option[int] requires { x? == 1 } { x } fn main() {}";
    let codes = diag_codes(req);
    assert!(codes.contains(&"E185".to_string()), "{:?}", codes);
    assert!(!codes.contains(&"E186".to_string()), "{:?}", codes);

    let ens = "fn f(x: Option[int]) -> Option[int] ensures { x? == 1 } { x } fn main() {}";
    let codes = diag_codes(ens);
    assert!(codes.contains(&"E185".to_string()), "{:?}", codes);
    assert!(!codes.contains(&"E186".to_string()), "{:?}", codes);

    // Discarded `None?;` / `Err(e)?;` default the unreachable payload to `()`.
    let discarded = [
        "fn f() -> Option[()] { None?; return Some(()); } fn main() {}",
        "fn f() -> Option[()] { Option.None?; return Some(()); } fn main() {}",
        "fn f() -> Result[(), str] { Err(\"x\")?; return Ok(()); } fn main() {}",
        "fn f() -> Result[(), str] { Result.Err(\"x\")?; return Ok(()); } fn main() {}",
    ];
    for src in discarded {
        let (_, diags) = parse_and_lower(src);
        assert!(diags.is_empty(), "unexpected diagnostics {:?} for {}", diags, src);
    }

    // Same expressions in value position keep E180/E181.
    let value_none = "fn f() -> Option[()] { let x = None?; return Some(()); } fn main() {}";
    let codes = diag_codes(value_none);
    assert!(codes.contains(&"E180".to_string()), "{:?}", codes);
    let value_err = "fn f() -> Result[(), str] { let x = Err(\"x\")?; return Ok(()); } fn main() {}";
    let codes = diag_codes(value_err);
    assert!(codes.contains(&"E181".to_string()), "{:?}", codes);

    // Discard default stays narrow: cross-type propagation still fails.
    let cross = "fn f() -> Option[int] { Err(\"x\")?; return None; } fn main() {}";
    let codes = diag_codes(cross);
    assert!(codes.contains(&"E183".to_string()), "{:?}", codes);
}

#[test]
fn m6_analysis_ensures_strategy_and_e145() {
    // `?` does not count as definitely returning.
    let codes = diag_codes(
        "fn f(x: Option[int]) -> Option[int] { let y = x?; } fn main() {}",
    );
    assert!(codes.contains(&"E145".to_string()), "{:?}", codes);

    let single = r#"
fn f(x: Option[int]) -> Option[int]
    ensures { result.is_none() || result.unwrap() >= 0 }
{
    let v = x?;
    Some(v)
}
fn main() {}
"#;
    let (prog, diags) = parse_and_lower(single);
    assert!(diags.is_empty(), "{:?}", diags);
    // M-1: any `?` selects Inline so early-exit cleanup stays path-aware.
    let f = prog.fns.iter().find(|(_, f)| f.name == "f").unwrap().1;
    assert_eq!(f.ensures_strategy, EnsuresStrategy::Inline);

    let inline = r#"
fn f(x: Option[int]) -> Option[int]
    ensures { result.is_none() || marker == 1 }
{
    let marker = 1;
    let v = x?;
    Some(v + marker)
}
fn main() {}
"#;
    let (prog, diags) = parse_and_lower(inline);
    assert!(diags.is_empty(), "{:?}", diags);
    let f = prog.fns.iter().find(|(_, f)| f.name == "f").unwrap().1;
    assert_eq!(f.ensures_strategy, EnsuresStrategy::Inline);
}

#[test]
fn m6_statement_position_exhaustive_match_has_no_false_e145() {
    let src = r#"
enum E { A, B }
fn f(e: E) -> int {
    match e {
        E.A => { return 1; }
        E.B => { panic("b"); }
    };
}
fn main() { }
"#;
    let (_, diags) = parse_and_lower(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
}

/* ---------- Runtime semantics ---------- */

#[test]
fn m6_option_result_propagation_runtime() {
    let src = r#"
fn half(n: int) -> Result[int, str] {
    if n % 2 == 0 { return Ok(n / 2); }
    return Err("odd");
}

fn chain(n: int) -> Result[int, str] {
    let a = half(n)?;
    let b = half(a)?;
    return Ok(b + 10);
}

fn first_pair(xs: [Option[int]]) -> Option[int] {
    let a = xs[0]?;
    let b = xs[1]?;
    return Some(a + b);
}

fn nested(xs: [Option[Option[int]]]) -> Option[int] {
    let y = xs[0]??;
    return Some(y + 1);
}

fn flag_opt(x: Option[bool]) -> Option[int] {
    if x? { return Some(1); }
    return None;
}

fn maybe_double(n: int) -> Option[int] {
    if n >= 0 { return Some(n * 2); }
    return None;
}

fn via_match(x: Option[int]) -> Option[int] {
    match x {
        Some(v) => {
            let d = maybe_double(v)?;
            return Some(d);
        }
        None => { return None; }
    }
}

fn loop_first(xs: [Option[int]]) -> Option[int] {
    var i = 0;
    while i < xs.len() {
        let v = xs[i]?;
        if v > 5 { return Some(v); }
        i += 1;
    }
    return None;
}

fn iter_first(xs: [Option[int]]) -> Option[int] {
    for x in xs {
        let v = x?;
        if v > 5 { return Some(v); }
    }
    return None;
}

fn guarded_match(x: Option[int]) -> Option[int] {
    match x {
        Some(v) if maybe_double(v)? > 0 => { return Some(v); }
        Some(_) => { return Some(-1); }
        None => { return None; }
    }
}

fn and_try(x: Option[bool], y: Option[int]) -> Option[int] {
    if x? && y? > 0 { return Some(1); }
    return Some(0);
}

fn or_try(x: Option[bool], y: Option[int]) -> Option[int] {
    if x? || y? > 0 { return Some(1); }
    return Some(0);
}

fn chained_none() -> Option[Option[int]] {
    let y = None??;
    return Some(y);
}

fn chained_err() -> Result[(), str] {
    Err("x")??;
    return Ok(());
}

fn chained_err_value() -> Result[Result[int, str], str] {
    let y = Err("x")??;
    return Ok(y);
}

fn main() {
    assert(chain(8).unwrap() == 12);
    assert(chain(4).unwrap() == 11);
    assert(chain(6).unwrap_err() == "odd");

    let a: [Option[int]] = [Some(1), Some(2)];
    let b: [Option[int]] = [Some(1), None];
    assert(first_pair(a).unwrap() == 3);
    assert(first_pair(b).is_none());

    let n1: [Option[Option[int]]] = [Some(Some(5))];
    let n2: [Option[Option[int]]] = [Some(None)];
    let n3: [Option[Option[int]]] = [None];
    assert(nested(n1).unwrap() == 6);
    assert(nested(n2).is_none());
    assert(nested(n3).is_none());

    assert(flag_opt(Some(true)).unwrap() == 1);
    assert(flag_opt(Some(false)).is_none());
    assert(flag_opt(None).is_none());

    assert(via_match(Some(3)).unwrap() == 6);
    assert(via_match(Some(-2)).is_none());
    assert(via_match(None).is_none());

    let l1: [Option[int]] = [Some(2), Some(9)];
    let l2: [Option[int]] = [Some(2), None, Some(9)];
    assert(loop_first(l1).unwrap() == 9);
    assert(loop_first(l2).is_none());
    assert(iter_first(l1).unwrap() == 9);
    assert(iter_first(l2).is_none());

    assert(guarded_match(Some(3)).unwrap() == 3);
    assert(guarded_match(Some(0)).unwrap() == -1);
    assert(guarded_match(Some(-2)).is_none());
    assert(guarded_match(None).is_none());
    assert(and_try(Some(true), Some(2)).unwrap() == 1);
    assert(and_try(Some(true), Some(0)).unwrap() == 0);
    assert(and_try(Some(true), None).is_none());
    assert(and_try(Some(false), None).unwrap() == 0);
    assert(or_try(Some(true), None).unwrap() == 1);
    assert(or_try(Some(false), Some(2)).unwrap() == 1);
    assert(or_try(Some(false), Some(0)).unwrap() == 0);
    assert(or_try(Some(false), None).is_none());

    assert(chained_none().is_none());
    assert(chained_err().unwrap_err() == "x");
    assert(chained_err_value().unwrap_err() == "x");

    assert(discard_none().is_none());
    assert(discard_err().unwrap_err() == "x");
    assert(discard_opt_local().is_none());
    assert(discard_res_local().unwrap_err() == "done");
}

fn discard_none() -> Option[()] {
    None?;
    return Some(());
}

fn discard_err() -> Result[(), str] {
    Err("x")?;
    return Ok(());
}

fn discard_opt_local() -> Option[()] {
    let r: Option[int] = None;
    r?;
    return Some(());
}

fn discard_res_local() -> Result[(), str] {
    let er: Result[int, str] = Err("done");
    er?;
    return Ok(());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "m6_prop");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}

#[test]
fn m6_owned_payloads_args_containers_runtime() {
    let src = r#"
struct Rec { a: str, b: str }

fn mk(prefix: str, n: int) -> str {
    return prefix + ":" + n.to_str();
}

fn opt_str(ok: bool) -> Option[str] {
    if ok { return Some(mk("s", 1)); }
    return None;
}

fn res_str(ok: bool) -> Result[str, str] {
    if ok { return Ok(mk("ok", 2)); }
    return Err(mk("err", 3));
}

fn res_int(ok: bool) -> Result[int, str] {
    if ok { return Ok(2); }
    return Err(mk("n", 0));
}

fn take(a: str, b: str) -> str {
    return a + ":" + b;
}

fn chain_opt(ok: bool) -> Option[str] {
    let s = opt_str(ok)?;
    return Some(s + "!");
}

fn chain_res(ok: bool) -> Result[str, str] {
    let s = res_str(ok)?;
    return Ok(s + "!");
}

fn keep_local(ok: bool) -> Result[str, str] {
    let r: Result[str, str] = res_str(ok);
    let s = r?;
    assert(r.is_ok());
    assert(r.unwrap() == s);
    return Ok(s);
}

fn with_args(ok: bool) -> Result[str, str] {
    let out = take(mk("left", 1), res_str(ok)?);
    return Ok(out);
}

fn with_method(ok: bool) -> Result[str, str] {
    let base = mk("recv", 1);
    let out = base.replace("recv", res_str(ok)?);
    return Ok(out);
}

fn make_rec(ok: bool) -> Result[Rec, str] {
    let r = Rec { a: mk("a", 1), b: res_str(ok)? };
    return Ok(r);
}

fn make_arr(ok: bool) -> Result[[str], str] {
    let arr: [str] = [mk("a", 1), res_str(ok)?];
    return Ok(arr);
}

fn repeat_arr(ok: bool) -> Result[[str], str] {
    let arr = [mk("x", 1); res_int(ok)?];
    return Ok(arr);
}

fn main() {
    assert(opt_str(true).unwrap() == "s:1");
    assert(opt_str(false).is_none());
    assert(res_str(false).unwrap_err() == "err:3");

    assert(chain_opt(true).unwrap() == "s:1!");
    assert(chain_opt(false).is_none());
    assert(chain_res(true).unwrap() == "ok:2!");
    assert(chain_res(false).unwrap_err() == "err:3");

    assert(keep_local(true).unwrap() == "ok:2");
    assert(keep_local(false).unwrap_err() == "err:3");

    assert(with_args(true).unwrap() == "left:1:ok:2");
    assert(with_args(false).unwrap_err() == "err:3");
    assert(with_method(true).unwrap() == "ok:2:1");
    assert(with_method(false).unwrap_err() == "err:3");

    assert(make_rec(true).unwrap().b == "ok:2");
    assert(make_rec(false).unwrap_err() == "err:3");
    assert(make_arr(true).unwrap().len() == 2);
    assert(make_arr(false).unwrap_err() == "err:3");
    assert(repeat_arr(true).unwrap().len() == 2);
    assert(repeat_arr(false).unwrap_err() == "n:0");
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "m6_owned");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}

#[test]
fn m6_compound_assignment_try_runtime() {
    let src = r#"
fn mk(prefix: str, n: int) -> str {
    return prefix + ":" + n.to_str();
}

fn res_str(ok: bool) -> Result[str, str] {
    if ok { return Ok(mk("ok", 2)); }
    return Err(mk("err", 3));
}

fn arr_plus(ok: bool) -> Result[(), str] {
    var arr: [str] = [mk("v", 1)];
    arr[0] += res_str(ok)?;
    assert(arr[0].len() > 0);
    return Ok(());
}

fn arr_numeric(ok: bool) -> Result[(), str] {
    var arr: [int] = [10];
    arr[0] += res_int(ok)?;
    assert(arr[0] == 12);
    return Ok(());
}

fn res_int(ok: bool) -> Result[int, str] {
    if ok { return Ok(2); }
    return Err(mk("n", 0));
}

fn map_plus(ok: bool) -> Result[(), str] {
    var m: Map[str, str] = Map.new();
    m["k"] = mk("m", 1);
    m["k"] += res_str(ok)?;
    assert(m["k"].len() > 0);
    return Ok(());
}

fn map_numeric(ok: bool) -> Result[(), str] {
    var m: Map[str, int] = Map.new();
    m["k"] = 10;
    m["k"] += res_int(ok)?;
    assert(m["k"] == 12);
    return Ok(());
}

fn main() {
    assert(arr_plus(true).is_ok());
    assert(arr_plus(false).is_err());
    assert(arr_numeric(true).is_ok());
    assert(arr_numeric(false).is_err());
    assert(map_plus(true).is_ok());
    assert(map_plus(false).is_err());
    assert(map_numeric(true).is_ok());
    assert(map_numeric(false).is_err());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "m6_compound");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}

/* ---------- `ensures` on early `?` ---------- */

#[test]
fn m6_ensures_runs_on_try_early_return() {
    let src = r#"
fn single_opt(x: Option[int]) -> Option[int]
    ensures { result.is_none() || result.unwrap() > 0 }
{
    let v = x?;
    Some(v)
}

fn single_res(x: Result[int, str]) -> Result[int, str]
    ensures { result.is_err() || result.unwrap() > 0 }
{
    let v = x?;
    Ok(v)
}

fn inline_opt(x: Option[int]) -> Option[int]
    ensures { result.is_none() || (marker == 7 && result.unwrap() > 0) }
{
    let marker = 7;
    let v = x?;
    Some(v + marker - 7)
}

fn inline_res(x: Result[int, str]) -> Result[int, str]
    ensures { result.is_err() || (marker == 9 && result.unwrap() > 0) }
{
    let marker = 9;
    let v = x?;
    Ok(v + marker - 9)
}

fn with_return(x: Option[int]) -> Option[int]
    ensures { result.is_none() || result.unwrap() > 0 }
{
    let v = x?;
    return Some(v);
}

fn main() {
    assert(single_opt(Some(4)).unwrap() == 4);
    assert(single_opt(None).is_none());
    let e: Result[int, str] = Err("bad");
    assert(single_res(e).unwrap_err() == "bad");
    assert(single_res(Ok(3)).unwrap() == 3);

    assert(inline_opt(Some(2)).unwrap() == 2);
    assert(inline_opt(None).is_none());
    let e2: Result[int, str] = Err("no");
    assert(inline_res(e2).unwrap_err() == "no");
    assert(inline_res(Ok(5)).unwrap() == 5);

    assert(with_return(Some(6)).unwrap() == 6);
    assert(with_return(None).is_none());
}
"#;
    let (code, stdout, stderr) = run_with_hir_backend(src, "m6_ensures");
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}

#[test]
fn m6_ensures_panic_on_failed_postcondition() {
    let single = r#"
fn bad(x: Option[int]) -> Option[int]
    ensures { result.is_some() }
{
    let v = x?;
    Some(v)
}
fn main() {
    let r = bad(None);
    assert(r.is_some());
}
"#;
    let (code, _, stderr) = run_with_hir_backend(single, "m6_ensures_single_fail");
    assert_ne!(code, 0);
    assert!(stderr.contains("postcondition failed"), "stderr={}", stderr);

    let inline = r#"
fn bad(x: Option[int]) -> Option[int]
    ensures { result.is_some() && marker == 1 }
{
    let marker = 1;
    let v = x?;
    Some(v)
}
fn main() {
    let r = bad(None);
    assert(r.is_some());
}
"#;
    let (code, _, stderr) = run_with_hir_backend(inline, "m6_ensures_inline_fail");
    assert_ne!(code, 0);
    assert!(stderr.contains("postcondition failed"), "stderr={}", stderr);

    let res = r#"
fn bad(x: Result[int, str]) -> Result[int, str]
    ensures { result.is_err() }
{
    let v = x?;
    Ok(v)
}
fn main() {
    let r = bad(Ok(1));
    assert(r.is_ok());
}
"#;
    let (code, _, stderr) = run_with_hir_backend(res, "m6_ensures_res_fail");
    assert_ne!(code, 0);
    assert!(stderr.contains("postcondition failed"), "stderr={}", stderr);
}

/* ---------- Deterministic M6 type/lowering fuzz matrix ---------- */

#[test]
fn m6_fuzz_try_matrix_never_panics() {
    let rets = [
        ("Option[int]", "None"),
        ("Result[int, str]", "Err(\"f\")"),
        ("Option[()]", "None"),
        ("Result[(), str]", "Err(\"f\")"),
        ("int", "0"),
    ];
    let exprs = [
        "x", "r", "xs[0]", "Some(1)", "None", "Some(true)", "Ok(1)", "Err(\"e\")",
        "x?", "r?", "x??", "some_fn()", "res_fn()", "1", "\"s\"", "true",
    ];
    let templates = [
        "let y = {e}; return {fb};",
        "{e}; return {fb};",
        "if {e} { return {fb}; } else { return {fb}; }",
        "return {e};",
        "{e}",
        "let a = {e}; let b = a?; return {fb};",
        "match x { Some(v) => { let z = {e}; return {fb}; } None => { return {fb}; } }",
        "for it in xs { let z = it?; if z > 0 { return {fb}; } } return {fb};",
        "let m: Map[str, int] = Map.new(); m[\"k\"] = 1; let z = {e}; return {fb};",
        "while true { let z = {e}; break; } return {fb};",
    ];
    let mut total = 0usize;
    let mut parsed = 0usize;
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for (ret, fb) in rets {
        for e in exprs {
            for t in templates {
                total += 1;
                let body = t.replace("{e}", e).replace("{fb}", fb);
                let src = format!(
                    "fn some_fn() -> Option[int] {{ Some(2) }}\n\
                     fn res_fn() -> Result[int, str] {{ Ok(3) }}\n\
                     fn f(x: Option[int], r: Result[int, str], xs: [Option[int]]) -> {ret} {{ {body} }}\n\
                     fn main() {{}}"
                );
                let ast = lex_and_parse(&src, "fuzz_m6.quill")
                    .unwrap_or_else(|err| panic!("matrix source must parse: {}\n{:?}", src, err));
                parsed += 1;
                let loaded = vec![(String::new(), ast, "fuzz_m6.quill".to_string())];
                let inputs = ModuleInput::from_loaded(&loaded);
                let (prog, diags) = lower_check_and_analyze(&inputs);
                if diags.is_empty() {
                    accepted += 1;
                    verify_hir(&prog).unwrap_or_else(|err| {
                        panic!("verify_hir failed for {}: {:?}", src, err)
                    });
                    verify_hir_post_m4(&prog).unwrap_or_else(|err| {
                        panic!("verify_hir_post_m4 failed for {}: {:?}", src, err)
                    });
                    let (_, cerrs) = crate::codegen::hir_gen::generate_c(&prog);
                    assert!(cerrs.is_empty(), "hir_gen errors for {}: {:?}", src, cerrs);
                } else {
                    rejected += 1;
                }
            }
        }
    }
    assert_eq!(parsed, total, "every generated matrix source must parse");
    assert_eq!(accepted + rejected, parsed);
    // Guards against a future change silently turning the matrix into an
    // all-rejected or all-accepted no-op. Observed baseline after fixing the
    // four templates that contained literal double braces: 293 accepted / 507
    // rejected out of 800 combinations.
    assert!(
        accepted >= 280,
        "M6 matrix accepted count dropped: {} accepted / {} total ({} rejected)",
        accepted,
        total,
        rejected
    );
    assert!(
        rejected >= 500,
        "M6 matrix rejected count dropped: {} rejected / {} total ({} accepted)",
        rejected,
        total,
        accepted
    );
    eprintln!(
        "m6_fuzz_try_matrix: {} total, {} parsed, {} accepted, {} rejected",
        total, parsed, accepted, rejected
    );

    // Contract `?` forms must report E185; non-`?` forms must never report it.
    for e in exprs {
        for contract in ["requires", "ensures"] {
            let src = format!(
                "fn f(x: Option[int], r: Result[int, str]) -> Option[int] {contract} {{ {e} == {e} }} {{ x }} fn main() {{}}"
            );
            let ast = lex_and_parse(&src, "fuzz_m6_contract.quill")
                .unwrap_or_else(|err| panic!("contract source must parse: {}\n{:?}", src, err));
            let loaded = vec![(String::new(), ast, "fuzz_m6_contract.quill".to_string())];
            let inputs = ModuleInput::from_loaded(&loaded);
            let (_, diags) = lower_check_and_analyze(&inputs);
            let codes: Vec<&str> = diags.iter().map(|d| &d.code[..]).collect();
            if e.contains('?') {
                assert!(
                    codes.contains(&"E185"),
                    "expected E185 for `{}` in {} contract, got {:?}",
                    e,
                    contract,
                    codes
                );
                assert!(
                    !codes.contains(&"E186"),
                    "spurious E186 for `{}` in {} contract: {:?}",
                    e,
                    contract,
                    codes
                );
            } else {
                assert!(
                    !codes.contains(&"E185"),
                    "unexpected E185 for contract without `?`: `{}` in {} ({:?})",
                    e,
                    contract,
                    codes
                );
            }
        }
    }
}

/* ---------- Sanitized ownership/leak coverage ---------- */

#[test]
fn m6_sanitized_cleanup_paths() {
    if !sanitizers_supported() {
        eprintln!(
            "skip m6_sanitized_cleanup_paths: ASan/UBSan not supported by {}",
            cc_cmd()
        );
        return;
    }
    let src = r#"
struct Rec { a: str, b: str }

fn mk(prefix: str, n: int) -> str {
    return prefix + ":" + n.to_str();
}

fn res_str(ok: bool) -> Result[str, str] {
    if ok { return Ok(mk("ok", 2)); }
    return Err(mk("err", 3));
}

fn res_int(ok: bool) -> Result[int, str] {
    if ok { return Ok(2); }
    return Err(mk("n", 0));
}

fn take(a: str, b: str) -> str {
    return a + ":" + b;
}

fn with_args(ok: bool) -> Result[str, str] {
    let out = take(mk("left", 1), res_str(ok)?);
    return Ok(out);
}

fn with_method(ok: bool) -> Result[str, str] {
    let base = mk("recv", 1);
    let out = base.replace("recv", res_str(ok)?);
    return Ok(out);
}

fn make_rec(ok: bool) -> Result[Rec, str] {
    let r = Rec { a: mk("a", 1), b: res_str(ok)? };
    return Ok(r);
}

fn make_arr(ok: bool) -> Result[[str], str] {
    let arr: [str] = [mk("a", 1), res_str(ok)?];
    return Ok(arr);
}

fn repeat_arr(ok: bool) -> Result[[str], str] {
    let arr = [mk("x", 1); res_int(ok)?];
    return Ok(arr);
}

fn compound(ok: bool) -> Result[(), str] {
    var arr: [str] = [mk("v", 1)];
    arr[0] += res_str(ok)?;
    var m: Map[str, str] = Map.new();
    m["k"] = mk("m", 1);
    m["k"] += res_str(ok)?;
    assert(arr[0].len() > 0 && m["k"].len() > 0);
    return Ok(());
}

fn iter_fail(xs: [Option[int]]) -> Option[int] {
    for x in xs {
        let v = x?;
        if v > 5 { return Some(v); }
    }
    return None;
}

fn guarded(x: Option[int]) -> Option[int]
    ensures { result.is_none() || result.unwrap() > 0 }
{
    let marker = mk("e", 1);
    let v = x?;
    Some(v + marker.len() - marker.len())
}

// Hoisted root aggregates that `ensures` observes on an early `?` exit:
// they are still zero-initialized (NULL), so reads must be NULL-safe.
fn early_arr(ok: bool) -> Option[str]
    ensures { (arr.len() == 0 && arr.is_empty()) || result.is_none() }
{
    let v = if ok { Some(mk("a", 1)) } else { None }?;
    let arr: [str] = [];
    return Some(v);
}

fn early_map(ok: bool) -> Option[str]
    ensures { (m.len() == 0) == result.is_none() && (!m.has("k")) == result.is_none() }
{
    let v = if ok { Some(mk("a", 2)) } else { None }?;
    var m: Map[str, int] = Map.new();
    m["k"] = 1;
    return Some(v + m.len().to_str());
}

fn main() -> Result[(), str] {
    assert(with_args(true).is_ok());
    assert(with_args(false).is_err());
    assert(with_method(true).is_ok());
    assert(with_method(false).is_err());
    assert(make_rec(true).is_ok());
    assert(make_rec(false).is_err());
    assert(make_arr(true).is_ok());
    assert(make_arr(false).is_err());
    assert(repeat_arr(true).is_ok());
    assert(repeat_arr(false).is_err());
    assert(compound(true).is_ok());
    assert(compound(false).is_err());

    let xs: [Option[int]] = [Some(1), None, Some(9)];
    assert(iter_fail(xs).is_none());
    assert(guarded(Some(3)).is_some());
    assert(guarded(None).is_none());
    assert(early_arr(true).is_some());
    assert(early_arr(false).is_none());
    assert(early_map(true).is_some());
    assert(early_map(false).is_none());
    Ok(())
}
"#;
    let c_src = generate_c_for(src, "m6_san");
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
    let (code, stdout, stderr) =
        compile_and_run_c_opts(&c_src, "m6_san", &san_flags, &envs);
    assert!(
        !has_sanitizer_report(&stderr),
        "sanitizer report:\n{}",
        stderr
    );
    assert_eq!(code, 0, "stdout={} stderr={}", stdout, stderr);
}
