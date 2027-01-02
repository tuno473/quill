mod ast;
mod cache;
mod fmt;
mod codegen;
mod hir;
mod lexer;
mod lint;
mod lsp;
mod mcp;
mod parser;
mod prof;
mod transform;

use ast::{Program, Ty};
use codegen::{Diagnostic, Gen};
use std::collections::{HashMap, VecDeque};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const RT_H: &str = include_str!("../runtime/quill_rt.h");
const RT_C: &str = include_str!("../runtime/quill_rt.c");
pub(crate) const VERSION: &str = "0.1.0";
const BUILTIN_MODULES: &[&str] = &["math", "json", "fs", "os", "time", "cli", "thread", "net"];

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args[0] == "help" || args[0] == "--help" || args[0] == "-h" {
        if args[0] == "help" && args.len() > 1 && args[1] != "--help" && args[1] != "-h" {
            if let Some(h) = command_help(&args[1]) {
                print!("{}", h);
                return ExitCode::SUCCESS;
            }
            eprintln!("error: unknown command '{}'", args[1]);
            return ExitCode::from(2);
        }
        print_help();
        return ExitCode::SUCCESS;
    }
    // Focused help: `quill <cmd> --help` (arguments after `--` belong to the program).
    if args[1..]
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--help" || a == "-h")
    {
        if let Some(h) = command_help(&args[0]) {
            print!("{}", h);
            return ExitCode::SUCCESS;
        }
    }
    let code = match args[0].as_str() {
        "version" | "--version" | "-V" => {
            if args.len() > 1 {
                eprintln!("error: quill {} takes no arguments", args[0]);
                2
            } else {
                println!("quill {}", VERSION);
                0
            }
        }
        "help" | "--help" | "-h" => {
            print_help();
            0
        }
        "new" => cmd_new(&args[1..]),
        "build" => cmd_build(&args[1..], false),
        "run" => cmd_run(&args[1..]),
        "check" => cmd_build(&args[1..], true),
        "test" => cmd_test(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "ast" => cmd_ast(&args[1..]),
        "symbols" => cmd_symbols(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "context" => cmd_context(&args[1..]),
        "skills" => cmd_skills(&args[1..]),
        "mcp" => mcp::run(&args[1..]),
        "lsp" => {
            if args.len() > 1 {
                eprintln!("error: quill lsp takes no arguments");
                eprintln!("usage: quill lsp");
                2
            } else {
                lsp::run()
            }
        }
        "clean" => cmd_clean(&args[1..]),
        other => {
            eprintln!("error: unknown command '{}'\n", other);
            print_help();
            2
        }
    };
    ExitCode::from(code as u8)
}

fn command_help(name: &str) -> Option<&'static str> {
    Some(match name {
        "new" => "quill new <name>\n\nCreate a new Quill project (quill.toml, src/main.quill,\ntests/basic_test.quill, AGENTS.md, .gitignore).\nExit codes: 0 ok, 1 error, 2 usage.\n",
        "run" => "quill run [file] [-- program-args]\n\nCompile and run a program (default: ./src/main.quill).\nFlags: --release --debug --native --emit-c --cc <compiler> --link <lib>.\nExit codes: program exit code, 1 build error, 2 usage.\n",
        "build" => "quill build [file]\n\nCompile to .quill/<name>.\nFlags: --release --debug --native --emit-c --cc <compiler> --link <lib>.\nExit codes: 0 ok, 1 error, 2 usage.\n",
        "check" => "quill check [file] [--json]\n\nTypecheck only (fast, no C compiler).\n--json emits one diagnostic object per line (NDJSON) on stdout.\nExit codes: 0 ok, 1 diagnostics, 2 usage.\n",
        "test" => "quill test [file|dir] [--json] [--cc <compiler>] [--link <lib>]\n\nRun tests (test_* functions or files under tests/).\n--json prints one JSON object (schema quill-test/1) with passed,\nfailed, skipped, tests (test_* functions) and per-file results.\nExit codes: 0 all passed, 1 failure, 2 usage.\n",
        "fmt" => "quill fmt [file] [--check] [--json]\n\nFormat source in place. --check is a dry run: never writes and exits 1\nwhen the file would change. --json uses schema quill-fmt/1.\nExit codes: 0 ok, 1 write/check failure or --check would change, 2 usage.\n",
        "ast" => "quill ast [file] [--full]\n\nPrint the single-file AST as JSON (syntax only, imports not loaded).\n--full adds spans and function bodies (schema quill-ast/1).\nExit codes: 0 ok, 1 parse error, 2 usage.\n",
        "symbols" => "quill symbols [file] [--json]\n\nPrint the project symbol index as JSON (schema quill-symbols/1).\nFile paths are project-relative.\nExit codes: 0 ok, 1 load error, 2 usage.\n",
        "verify" => "quill verify [file] [--json] [--deny-warnings]\n\nTypecheck plus static lints (W001 unused local, W002 unreachable code,\nW003 unused parameter). --json emits warning NDJSON on stdout.\nExit codes: 0 ok, 1 diagnostics or --deny-warnings with warnings, 2 usage.\n",
        "context" => "quill context [file] [--json]\n\nPrint compact project context JSON (schema quill-context/1): manifest\nmetadata, modules and symbols, tests, examples and canonical agent commands.\nPaths are project-relative. On load/parse failure prints schema\nquill-diagnostics/1 and exits 1.\nExit codes: 0 ok, 1 failure, 2 usage.\n",
        "skills" => "quill skills [list | <reference>] [--json]\n\nPrint the bundled Quill agent skill (default), list the skill and\nreferences, or print one reference: cli, mcp, errors, testing, projects,\nlanguage. --json uses schema quill-skills/1.\nExit codes: 0 ok, 2 usage.\n",
        "mcp" => "quill mcp\n\nRun the read-only Model Context Protocol server on stdio\n(newline-delimited JSON-RPC 2.0). Tools: quill_context, quill_check,\nquill_verify, quill_symbols, quill_ast, quill_format, quill_skills,\nquill_dependencies, quill_impact.\nPaths are confined to the workspace; no writes, code execution or network.\nExit codes: 0 on EOF, 2 usage (arguments are not accepted).\n",
        "lsp" => "quill lsp\n\nRun the Language Server Protocol server (Content-Length framing) on stdio.\nExit codes: 0 clean shutdown, 1 protocol/IO error.\n",
        "clean" => "quill clean\n\nRemove the .quill build cache directory.\nExit codes: 0 ok, 1 removal failure, 2 usage.\n",
        "version" => "quill version\n\nPrint the Quill version.\n",
        "help" => "quill help [command]\n\nPrint global help or focused help for a command.\n`quill <command> --help` is equivalent.\nExit codes: 0 ok, 2 unknown command.\n",
        _ => return None,
    })
}

fn print_help() {
    println!(
        "quill {} - the Quill programming language toolchain

USAGE:
    quill new <name>        create a new project
    quill run [file]        compile and run (default: ./src/main.quill)
    quill build [file]      compile to a native binary (.quill/<name>)
    quill check [file]      typecheck only (fast)
    quill test [file|dir]   run tests (functions named test_* or files in tests/)
    quill fmt [file]        format source in place (--check: dry run)
    quill ast [file]        print the program structure as JSON
    quill symbols [file]    print the symbol index as JSON
    quill verify [file]     typecheck plus static lints (unused locals, unreachable code)
    quill context [file]    print project context JSON for agents
    quill skills [list|ref] print the bundled agent skill or a reference
    quill mcp               run the read-only MCP server on stdio
    quill lsp               run the Language Server Protocol server on stdio
    quill clean             remove build artifacts
    quill help [command]    focused help for one command

OPTIONS:
    --json                  machine-readable diagnostics / reports
    --full                  complete AST with `quill ast`
    --check                 dry-run `quill fmt` (exit 1 if changes are needed)
    --release               optimize harder (-O3; ThinLTO with clang, runtime-only LTO with gcc)
    --native                tune generated code for this CPU (-march=native; not portable)
    --debug                 emit DWARF debug info (-g) with #line mapping to .quill
    --deny-warnings         make `quill verify` exit 1 when lints are reported
    --emit-c                keep the generated C file (.quill/<name>.c)
    --cc <compiler>         C compiler to use (default: cc / gcc / clang)
    --link <file|lib>       extra C/C++ object, archive or -l library to link (repeatable)

ENVIRONMENT:
    QUILL_BACKEND=legacy    use the frozen legacy backend for build/run/test
                            (no Option/Result/?; `check` always validates the HIR backend)",
        VERSION
    );
}

struct Flags {
    json: bool,
    full: bool,
    check: bool,
    release: bool,
    native: bool,
    debug: bool,
    deny_warnings: bool,
    emit_c: bool,
    cc: Option<String>,
    link: Vec<String>,
    rest: Vec<String>,
}

fn parse_flags(
    args: &[String],
    allow_program_args: bool,
    allowed: &[&str],
) -> Result<Flags, String> {
    let mut f = Flags { json: false, full: false, check: false, release: false, native: false, debug: false, deny_warnings: false, emit_c: false, cc: None, link: Vec::new(), rest: Vec::new() };
    let allow = |name: &str| -> Result<(), String> {
        if allowed.contains(&name) {
            Ok(())
        } else {
            Err(format!("flag '{}' is not supported by this command", name))
        }
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => { allow("--json")?; f.json = true; }
            "--full" => { allow("--full")?; f.full = true; }
            "--check" => { allow("--check")?; f.check = true; }
            "--release" => { allow("--release")?; f.release = true; }
            "--native" => { allow("--native")?; f.native = true; }
            "--debug" => { allow("--debug")?; f.debug = true; }
            "-g" => { allow("-g")?; f.debug = true; }
            "--deny-warnings" => { allow("--deny-warnings")?; f.deny_warnings = true; }
            "--emit-c" => { allow("--emit-c")?; f.emit_c = true; }
            "--cc" => {
                allow("--cc")?;
                if i + 1 < args.len() {
                    f.cc = Some(args[i + 1].clone());
                    i += 1;
                } else {
                    return Err("flag '--cc' requires a value".into());
                }
            }
            s if s.starts_with("--cc=") => {
                allow("--cc")?;
                if s.len() == 5 {
                    return Err("flag '--cc' requires a value".into());
                }
                f.cc = Some(s[5..].to_string());
            }
            "--link" => {
                allow("--link")?;
                if i + 1 < args.len() {
                    f.link.push(args[i + 1].clone());
                    i += 1;
                } else {
                    return Err("flag '--link' requires a value".into());
                }
            }
            s if s.starts_with("--link=") => {
                allow("--link")?;
                if s.len() == 7 {
                    return Err("flag '--link' requires a value".into());
                }
                f.link.push(s[7..].to_string());
            }
            "--" => {
                if !allow_program_args {
                    return Err("unexpected argument '--'".into());
                }
                break;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag '{}'", other));
            }
            other => f.rest.push(other.to_string()),
        }
        i += 1;
    }
    if f.rest.len() > 1 {
        return Err(format!("unexpected argument '{}'", f.rest[1]));
    }
    Ok(f)
}

fn cmd_new(args: &[String]) -> i32 {
    if args.len() != 1 || args[0].is_empty() || args[0].starts_with('-') {
        eprintln!("usage: quill new <name>");
        return 2;
    }
    let name = &args[0];
    let dir = PathBuf::from(name);
    if dir.exists() {
        eprintln!("error: '{}' already exists", name);
        return 1;
    }
    if let Err(e) = fs::create_dir_all(dir.join("src")) {
        eprintln!("error: cannot create project: {}", e);
        return 1;
    }
    let pkg = name.rsplit('/').next().unwrap_or(name).replace('-', "_");
    let toml = format!("[package]\nname = \"{}\"\nversion = \"0.1.0\"\n\n[build]\nopt = 2\n", pkg);
    let main = "import os;\n\nfn main() {\n    println(\"hello from Quill\");\n}\n";
    let fail = |e: std::io::Error, what: &str| {
        eprintln!("error: cannot write {}: {}", what, e);
        1
    };
    if let Err(e) = fs::write(dir.join("quill.toml"), toml) {
        return fail(e, "quill.toml");
    }
    if let Err(e) = fs::write(dir.join("src").join("main.quill"), main) {
        return fail(e, "src/main.quill");
    }
    if let Err(e) = fs::create_dir_all(dir.join("tests")) {
        return fail(e, "tests/");
    }
    let tst = "fn test_arithmetic() {\n    assert(2 + 2 == 4);\n}\n\nfn test_strings() {\n    let s = \"quill\" + \"!\";\n    assert(s.len() == 6);\n    assert(s.upper() == \"QUILL!\");\n}\n";
    if let Err(e) = fs::write(dir.join("tests").join("basic_test.quill"), tst) {
        return fail(e, "tests/basic_test.quill");
    }
    let agents = format!(
        "# Agent notes: {}\n\nThis is a Quill project. Use the Quill CLI as the source of truth.\n\n- Help: `quill help` or `quill help <command>`\n- Project context: `quill context --json`\n- Typecheck: `quill check --json [file]` (NDJSON diagnostics)\n- Lints: `quill verify --json [file]`\n- Format: `quill fmt --check [file]` (dry run), then `quill fmt [file]`\n- Tests: `quill test --json`\n- Guide: `quill skills`; references: `cli`, `mcp`, `errors`, `testing`, `projects`, `language`\n- Structure: `quill symbols [file]`; AST: `quill ast [file] [--full]`\n- Language reference: `quill skills language`\n- Read-only MCP server: `quill mcp`\n\nExit codes: 0 success, 1 diagnostics/check/operation failure, 2 usage error.\nKeep imports inside the project and do not edit `.quill/` (generated cache).\nUse portable `--release` builds for measurements; do not use `--native` for published evidence.\nStart from the first diagnostic, edit, then re-run `quill check`.\n",
        name
    );
    if let Err(e) = fs::write(dir.join("AGENTS.md"), agents) {
        return fail(e, "AGENTS.md");
    }
    if let Err(e) = fs::write(dir.join(".gitignore"), ".quill/\n") {
        return fail(e, ".gitignore");
    }
    println!("created project '{}'", name);
    println!("  cd {} && quill run", name);
    0
}

fn cmd_clean(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("error: unknown argument '{}' for quill clean", args[0]);
        eprintln!("usage: quill clean");
        return 2;
    }
    let root = find_root();
    let cache = root.join(".quill");
    if cache.exists() {
        if let Err(e) = fs::remove_dir_all(&cache) {
            eprintln!("error: cannot remove {}: {}", cache.display(), e);
            return 1;
        }
    }
    0
}

// A manifest must be a regular file: `exists()` follows a symlinked
// quill.toml (or a directory/FIFO) and anchors the project on a foreign tree.
fn has_regular_manifest(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join("quill.toml"))
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

// An anchor reached through a symlink that lives inside the current directory
// but resolves outside it would move confinement onto a foreign tree
// (BUILD3-05 class). Anchors already outside the cwd keep working.
fn project_candidate_safe(candidate: &Path) -> bool {
    let cwd = canonical_root(Path::new("."));
    let Some((physical, links)) = walk_path(&raw_abs(candidate)) else {
        return false;
    };
    if links.is_empty() || path_within_root(&cwd, &physical) {
        return true;
    }
    !links.iter().any(|l| path_within_root(&cwd, l))
}

fn project_anchor_ok(dir: &Path) -> bool {
    has_regular_manifest(dir) && project_candidate_safe(dir)
}

pub(crate) fn entry_project_root(file: &Path, root: &Path) -> PathBuf {
    let mut p = if file.is_absolute() {
        file.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| root.to_path_buf())
    } else {
        let abs = env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(file);
        abs.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| root.to_path_buf())
    };
    loop {
        if project_anchor_ok(&p) {
            return p;
        }
        if !p.pop() {
            break;
        }
    }
    if project_candidate_safe(root) {
        root.to_path_buf()
    } else {
        canonical_root(Path::new("."))
    }
}

pub(crate) fn find_root() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut p = cwd.clone();
    loop {
        if project_anchor_ok(&p) {
            return p;
        }
        if !p.pop() {
            break;
        }
    }
    cwd
}

fn resolve_entry(rest: &[String]) -> Option<(PathBuf, PathBuf)> {
    // returns (entry_file, root_dir)
    if let Some(p) = rest.first() {
        if p == "--" {
            return None;
        }
        let path = PathBuf::from(p);
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let abs = if path.is_absolute() { path.clone() } else { cwd.join(&path) };
        if path.is_dir() {
            let e = abs.join("src").join("main.quill");
            let entry = if e.exists() {
                e
            } else {
                let e2 = abs.join("main.quill");
                if e2.exists() { e2 } else { return None; }
            };
            let root = canonical_root(&entry_project_root(&entry, &abs));
            return Some((entry, root));
        }
        let fallback = abs
            .parent()
            .filter(|x| !x.as_os_str().is_empty())
            .map(|x| x.to_path_buf())
            .unwrap_or_else(|| cwd.clone());
        let root = canonical_root(&entry_project_root(&abs, &fallback));
        return Some((abs, root));
    }
    let root = find_root();
    let e = root.join("src").join("main.quill");
    if e.exists() {
        return Some((e, root));
    }
    let e2 = root.join("main.quill");
    if e2.exists() {
        return Some((e2, root));
    }
    None
}

fn parse_hint(code: &str, msg: &str) -> Option<String> {
    if code == "E001" && msg.starts_with("expected '=', found identifier") {
        return Some(
            "Quill binds immutable values with `let name = ...` and mutable ones with `var name = ...` (there is no `let mut`)"
                .to_string(),
        );
    }
    let hint = match code {
        "E000" => "fix the invalid token or character at the reported position",
        "E001" => "complete the syntax at the reported position",
        "E002" => "provide a valid identifier",
        "E003" => "write `import name;` or `import \"path\";`",
        "E004" => "move statements into `fn main` or add the missing item keyword",
        "E005" => "use `[T]`; fixed-size arrays are not supported",
        "E006" => "use a type name such as `int`, `str`, `[T]` or `Option[T]`",
        "E007" => "balance `{` and `}`",
        "E008" => "fill in the missing expression",
        "E009" => "use a numeric literal or bind the value in the pattern",
        "E010" => "use a literal, identifier, `_`, variant or `()` pattern",
        "E011" => "use a smaller literal; `int` is signed 64-bit",
        "E012" => "simplify deeply nested expressions or blocks",
        _ => return None,
    };
    Some(hint.to_string())
}

pub(crate) fn lex_and_parse(src: &str, file: &str) -> Result<Program, Vec<Diagnostic>> {
    let t_lex = std::time::Instant::now();
    let mut lx = lexer::Lexer::new(src);
    let toks = match lx.lex() {
        Ok(t) => t,
        Err(e) => {
            return Err(vec![Diagnostic {
                code: "E000",
                hint: parse_hint("E000", &e.msg),
                msg: e.msg,
                span: e.span,
                file: file.to_string(),
            }]);
        }
    };
    prof::report_file("lex", file, t_lex);
    let t_parse = std::time::Instant::now();
    let mut p = parser::Parser::new(toks);
    match p.parse_program() {
        Ok(prog) => {
            prof::report_file("parse", file, t_parse);
            Ok(prog)
        }
        Err(e) => Err(vec![Diagnostic {
            code: e.code,
            hint: parse_hint(e.code, &e.msg),
            msg: e.msg,
            span: e.span,
            file: file.to_string(),
        }]),
    }
}

/// Load the root program and its user modules recursively.
pub(crate) fn load_programs(entry: &Path, root: &Path) -> Result<Vec<(String, Program, String)>, Vec<Diagnostic>> {
    load_programs_overlay(entry, root, &HashMap::new())
}

fn import_path_lexically_unsafe(path: &str) -> bool {
    let p = Path::new(path);
    if p.is_absolute() {
        return true;
    }
    // Reject Windows absolute/UNC/drive-prefix syntax even on Unix.
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return true;
    }
    for comp in p.components() {
        if matches!(comp, Component::RootDir | Component::Prefix(_)) {
            return true;
        }
    }
    false
}

fn path_within_root(root: &Path, path: &Path) -> bool {
    path == root || path.starts_with(root)
}

fn canonical_root(root: &Path) -> PathBuf {
    if root.as_os_str().is_empty() {
        return fs::canonicalize(".").unwrap_or_else(|_| PathBuf::from("."));
    }
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

pub(crate) const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

fn source_io_err(kind: std::io::ErrorKind, msg: String) -> std::io::Error {
    std::io::Error::new(kind, msg)
}

// Single-open read path for source files: reject a final symlink, a
// non-regular file (FIFO/device/directory), extra hard links on Unix, and
// oversized inputs before any bytes are read.
fn open_source_fd(path: &Path) -> std::io::Result<fs::File> {
    if is_symlink_path(path) {
        return Err(source_io_err(
            std::io::ErrorKind::InvalidData,
            format!("refusing symbolic link '{}'", display_rel(path)),
        ));
    }
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        // O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC. Platforms without known
        // flag values fall back to the lstat precheck above and fstat below.
        // shortcut: non-Linux ancestor-swap race relies on walk_path/canonicalize
        // and the post-open fd check in fd_real_path.
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(
                crate::cache::O_NOFOLLOW | crate::cache::O_NONBLOCK | crate::cache::O_CLOEXEC,
            )
            .open(path)?
    };
    #[cfg(not(unix))]
    let file = {
        // shortcut: non-Unix keeps the existing lstat check and fstat below;
        // there is no O_NOFOLLOW equivalent to close the final-component race.
        let md = fs::symlink_metadata(path)?;
        if md.file_type().is_symlink() {
            return Err(source_io_err(
                std::io::ErrorKind::InvalidData,
                format!("refusing symbolic link '{}'", display_rel(path)),
            ));
        }
        if !md.is_file() {
            return Err(source_io_err(
                std::io::ErrorKind::InvalidData,
                format!("refusing non-regular file '{}'", display_rel(path)),
            ));
        }
        fs::File::open(path)?
    };
    let md = file.metadata()?;
    if !md.is_file() {
        return Err(source_io_err(
            std::io::ErrorKind::InvalidData,
            format!("refusing non-regular file '{}'", display_rel(path)),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.nlink() != 1 {
            return Err(source_io_err(
                std::io::ErrorKind::InvalidData,
                format!("refusing hard-linked file '{}'", display_rel(path)),
            ));
        }
    }
    if md.len() > MAX_SOURCE_BYTES {
        return Err(source_io_err(
            std::io::ErrorKind::InvalidData,
            format!("refusing oversized source '{}'", display_rel(path)),
        ));
    }
    Ok(file)
}

// Resolve the physical path of an already-open fd. Linux uses /proc so an
// ancestor swapped after path checks cannot redirect the read; other
// platforms fall back to canonicalize(path) (see shortcut in open_source_fd).
fn fd_real_path(file: &fs::File, path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::io::AsRawFd;
        let link = format!("/proc/self/fd/{}", file.as_raw_fd());
        if let Ok(real) = fs::read_link(&link) {
            let fmd = file.metadata().ok();
            let live_here = match (fmd.as_ref(), fs::metadata(&real).ok().as_ref()) {
                (Some(a), Some(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
                _ => false,
            };
            // The kernel appends " (deleted)" to unlinked entries; a live file
            // legitimately named that way still matches its own dev/ino.
            if !live_here && real.to_string_lossy().ends_with(" (deleted)") {
                return Err(source_io_err(
                    std::io::ErrorKind::NotFound,
                    format!("refusing deleted source '{}'", display_rel(path)),
                ));
            }
            return Ok(fs::canonicalize(&real).unwrap_or(real));
        }
        // Fallback when /proc is unavailable: compare the fd identity with
        // the canonicalized path before trusting it.
        let canon = fs::canonicalize(path)?;
        let pmd = fs::metadata(&canon)?;
        let fmd = file.metadata()?;
        if pmd.dev() != fmd.dev() || pmd.ino() != fmd.ino() {
            return Err(source_io_err(
                std::io::ErrorKind::PermissionDenied,
                format!("refusing changed source '{}'", display_rel(path)),
            ));
        }
        Ok(canon)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        Ok(fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
    }
}

pub(crate) struct OpenedSource {
    pub(crate) file: fs::File,
    pub(crate) real: PathBuf,
}

fn open_source_in_root(path: &Path, root: &Path) -> std::io::Result<OpenedSource> {
    let file = open_source_fd(path)?;
    let real = fd_real_path(&file, path)?;
    let canon_root = canonical_root(root);
    // Linux verifies the open fd's real path; other platforms verify the
    // canonicalized path (with the documented ancestor-swap residual).
    if !path_within_root(&canon_root, &real) {
        return Err(source_io_err(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing to read '{}' outside project root", display_rel(path)),
        ));
    }
    Ok(OpenedSource { file, real })
}

fn read_opened_source(file: &mut fs::File) -> std::io::Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_SOURCE_BYTES {
        return Err(source_io_err(
            std::io::ErrorKind::InvalidData,
            "refusing oversized source".to_string(),
        ));
    }
    String::from_utf8(buf).map_err(|_| {
        source_io_err(
            std::io::ErrorKind::InvalidData,
            "refusing non-UTF-8 source".to_string(),
        )
    })
}

pub(crate) fn read_source_in_root(
    path: &Path,
    root: &Path,
) -> std::io::Result<(PathBuf, String)> {
    let mut opened = open_source_in_root(path, root)?;
    let src = read_opened_source(&mut opened.file)?;
    Ok((opened.real, src))
}

// Absolutize `path` against the current directory WITHOUT collapsing `..`.
// The OS resolves a symlink component before a following `..`, so lexical
// normalization inspects a different path than the kernel does.
fn raw_abs(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    }
}

#[derive(Clone)]
enum WalkSeg {
    Prefix(std::ffi::OsString),
    Root,
    Cur,
    Parent,
    Normal(std::ffi::OsString),
}

fn walk_segs(path: &Path) -> VecDeque<WalkSeg> {
    path.components()
        .map(|c| match c {
            Component::Prefix(p) => WalkSeg::Prefix(p.as_os_str().to_os_string()),
            Component::RootDir => WalkSeg::Root,
            Component::CurDir => WalkSeg::Cur,
            Component::ParentDir => WalkSeg::Parent,
            Component::Normal(s) => WalkSeg::Normal(s.to_os_string()),
        })
        .collect()
}

// Resolve `raw` the way the kernel does (symlink target expanded in place
// before any following `..`), returning the physical path and every symlink
// path actually traversed. None on a symlink loop/read error (fail closed).
fn walk_path(raw: &Path) -> Option<(PathBuf, Vec<PathBuf>)> {
    let mut cur = PathBuf::new();
    let mut links = Vec::new();
    let mut pending = walk_segs(raw);
    let mut hops = 0usize;
    while let Some(c) = pending.pop_front() {
        match c {
            WalkSeg::Prefix(p) => cur = PathBuf::from(p),
            WalkSeg::Root => {
                let prefix = match cur.components().next() {
                    Some(Component::Prefix(p)) => p.as_os_str().to_os_string(),
                    _ => std::ffi::OsString::new(),
                };
                cur = PathBuf::from(prefix);
                cur.push(std::path::MAIN_SEPARATOR_STR);
            }
            WalkSeg::Cur => {}
            WalkSeg::Parent => {
                cur.pop();
            }
            WalkSeg::Normal(seg) => {
                cur.push(&seg);
                if is_symlink_path(&cur) {
                    hops += 1;
                    if hops > 40 {
                        return None;
                    }
                    links.push(cur.clone());
                    let target = fs::read_link(&cur).ok()?;
                    cur.pop();
                    for tc in walk_segs(&target).into_iter().rev() {
                        pending.push_front(tc);
                    }
                }
            }
        }
    }
    Some((cur, links))
}

// Outermost lexical ancestor of the raw (un-normalized) path containing
// quill.toml. Textual prefixes anchor `a/link/../b` at the project dir even
// when the OS resolves the symlink before `..`; no depth cap. `exists`
// follows the anchor itself, allowing a top-level alias to a real project.
fn project_root_above(raw: &Path) -> Option<PathBuf> {
    let mut p = raw.to_path_buf();
    let mut found = None;
    loop {
        if project_anchor_ok(&p) {
            found = Some(p.clone());
        }
        if !p.pop() {
            break;
        }
    }
    found
}

// Physical path source/build paths must stay within: the canonical owning
// project root (so a top-level alias to the project is allowed) or, when no
// quill.toml exists, the canonical current directory.
fn confinement_anchor(raw: &Path) -> PathBuf {
    match project_root_above(raw) {
        Some(project) => canonical_root(&project),
        None => canonical_root(Path::new(".")),
    }
}

fn symlink_escapes(links: &[PathBuf], anchor: &Path) -> bool {
    links.iter().any(|link| {
        matches!(link.strip_prefix(anchor), Ok(rel) if !rel.as_os_str().is_empty())
    })
}

// Never print a host absolute path to an agent: report the path relative to
// the current directory, or only the file name when it lies outside it.
fn display_rel(path: &Path) -> String {
    let raw = raw_abs(path);
    let cwd = canonical_root(Path::new("."));
    let rel = raw
        .strip_prefix(&cwd)
        .map(|r| r.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "<path>".to_string())
        });
    rel.replace('\\', "/")
}

// Shared source-entry confinement: refuse a symlinked source file or a
// symlinked component inside the owning project, resolving symlinks before
// any `..` exactly as the OS does. `verb` is "format" or "read".
fn source_path_unsafe(file: &Path, verb: &str) -> Option<String> {
    if is_symlink_path(file) {
        return Some(format!("refusing to {} symbolic link '{}'", verb, display_rel(file)));
    }
    let raw = raw_abs(file);
    let Some((_, links)) = walk_path(&raw) else {
        return Some(format!(
            "refusing to {} through symbolic link '{}'",
            verb,
            display_rel(file)
        ));
    };
    if symlink_escapes(&links, &confinement_anchor(&raw)) {
        return Some(format!(
            "refusing to {} through symbolic link '{}'",
            verb,
            display_rel(file)
        ));
    }
    None
}

// FMT3-01: `quill fmt` rewrites the source file in place. Refuse to write
// through a symlink at the destination or through a symlinked ancestor inside
// the owning project.
fn fmt_target_unsafe(file: &Path) -> Option<String> {
    source_path_unsafe(file, "format")
}

// BUILD3-03: explicit source arguments derive the build root from the source
// file's parent path. Refuse a root reached through a symlink inside the
// project, otherwise `.quill` (runtime sources, lock, binary) is written into
// the link target outside the project.
fn build_root_unsafe(root: &Path) -> Option<String> {
    let refuse = || {
        format!(
            "refusing to write build artifacts through symbolic link '{}'",
            display_rel(root)
        )
    };
    if is_symlink_path(root) {
        return Some(refuse());
    }
    let raw = raw_abs(root);
    let Some((_, links)) = walk_path(&raw) else {
        return Some(refuse());
    };
    if symlink_escapes(&links, &confinement_anchor(&raw)) {
        return Some(refuse());
    }
    None
}

/// Load programs like `load_programs`, but serve unsaved editor buffers from
/// `overlay` (keyed by canonical path) instead of the filesystem. Used by the LSP.
pub(crate) fn load_programs_overlay(
    entry: &Path,
    root: &Path,
    overlay: &HashMap<PathBuf, String>,
) -> Result<Vec<(String, Program, String)>, Vec<Diagnostic>> {
    let mut out: Vec<(String, Program, String)> = Vec::new();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    let mut stack: Vec<(PathBuf, String, Option<String>)> =
        vec![(entry.to_path_buf(), String::new(), None)];
    let canon_root = canonical_root(root);
    while let Some((file, module, preloaded)) = stack.pop() {
        if let Some(prev) = seen.get(&module) {
            if prev != &file {
                return Err(vec![Diagnostic {
                    code: "E021",
                    msg: format!(
                        "module '{}' is defined twice: '{}' and '{}'",
                        module,
                        relative_path(&canon_root, &prev.to_string_lossy()),
                        relative_path(&canon_root, &file.to_string_lossy())
                    ),
                    span: lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                    hint: Some("module identity is the file stem: rename one of the files".to_string()),
                    file: file.to_string_lossy().to_string(),
                }]);
            }
            continue;
        }
        seen.insert(module.clone(), file.clone());
        let t_read = std::time::Instant::now();
        let (file, src) = if let Some(src) = preloaded {
            (file, src)
        } else {
            let canon_hint = fs::canonicalize(&file).ok();
            let overlay_buf = canon_hint
                .as_ref()
                .and_then(|c| overlay.get(c))
                .or_else(|| overlay.get(&file));
            if let Some(buf) = overlay_buf {
                // Unsaved editor buffer: still verify the on-disk entry (if
                // any) stays inside the root before trusting the path.
                if file.exists() {
                    if let Err(e) = open_source_in_root(&file, &canon_root) {
                        return Err(vec![Diagnostic {
                            code: "E000",
                            msg: format!(
                                "cannot read '{}': {}",
                                relative_path(&canon_root, &file.to_string_lossy()),
                                e
                            ),
                            span: lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                            hint: None,
                            file: file.to_string_lossy().to_string(),
                        }]);
                    }
                } else {
                    let raw = raw_abs(&file);
                    if !path_within_root(&canon_root, &raw)
                        && !path_within_root(&canon_root, &lexical_normalize(&raw))
                    {
                        return Err(vec![Diagnostic {
                            code: "E020",
                            msg: format!("refusing to read '{}' outside project root", relative_path(&canon_root, &file.to_string_lossy())),
                            span: lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                            hint: Some("sources must stay within the project root".to_string()),
                            file: file.to_string_lossy().to_string(),
                        }]);
                    }
                }
                (canon_hint.unwrap_or(file), buf.clone())
            } else {
                match read_source_in_root(&file, &canon_root) {
                    Ok((real, s)) => (real, s),
                    Err(e) => {
                        return Err(vec![Diagnostic {
                            code: "E000",
                            msg: format!(
                                "cannot read '{}': {}",
                                relative_path(&canon_root, &file.to_string_lossy()),
                                e
                            ),
                            span: lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                            hint: None,
                            file: file.to_string_lossy().to_string(),
                        }]);
                    }
                }
            }
        };
        let file_str = file.to_string_lossy().to_string();
        prof::report_file("read", &module, t_read);
        let mut prog = lex_and_parse(&src, &file_str)?;
        let t_transform = std::time::Instant::now();
        let tdiags = transform::transform_program(&mut prog, &file_str);
        prof::report_file("transform", &module, t_transform);
        if !tdiags.is_empty() {
            return Err(tdiags);
        }
        let dir = file.parent().unwrap_or(&canon_root).to_path_buf();
        for (path, _alias, isp) in &prog.imports {
            if BUILTIN_MODULES.contains(&path.as_str()) {
                continue;
            }
            let file_str = file.to_string_lossy().to_string();
            let escape_diag = || Diagnostic {
                code: "E020",
                msg: format!("import '{}' resolves outside the project root", path),
                span: *isp,
                hint: Some("imports must stay within the project root".to_string()),
                file: file_str.clone(),
            };
            if import_path_lexically_unsafe(path) {
                return Err(vec![escape_diag()]);
            }
            let candidates = [
                dir.join(format!("{}.quill", path)),
                dir.join(path).join("mod.quill"),
                canon_root.join("src").join(format!("{}.quill", path)),
            ];
            let mut cand: Option<(PathBuf, String)> = None;
            for c in candidates {
                match open_source_in_root(&c, &canon_root) {
                    Ok(mut opened) => {
                        let real = opened.real.clone();
                        if !path_within_root(&canon_root, &real) {
                            return Err(vec![escape_diag()]);
                        }
                        let src = if let Some(buf) = overlay.get(&real) {
                            buf.clone()
                        } else {
                            match read_opened_source(&mut opened.file) {
                                Ok(s) => s,
                                Err(e) => {
                                    return Err(vec![Diagnostic {
                                        code: "E000",
                                        msg: format!("cannot read module '{}': {}", path, e),
                                        span: *isp,
                                        hint: None,
                                        file: file_str.clone(),
                                    }]);
                                }
                            }
                        };
                        cand = Some((real, src));
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => return Err(vec![escape_diag()]),
                }
            }
            let Some((real, src)) = cand else {
                return Err(vec![Diagnostic {
                    code: "E020",
                    msg: format!("cannot find module '{}'", path),
                    span: *isp,
                    hint: Some("expected <name>.quill next to the importing file or in src/".to_string()),
                    file: file_str.clone(),
                }]);
            };
            let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".quill").to_string();
            stack.push((real, stem, Some(src)));
        }
        out.push((module, prog, file.to_string_lossy().to_string()));
    }
    Ok(out)
}

/// Lower, typecheck and independently verify loaded modules.
pub(crate) fn check_loaded(
    loaded: &[(String, Program, String)],
) -> Result<hir::HirProgram, Vec<Diagnostic>> {
    let root_f = loaded
        .iter()
        .find(|(m, _, _)| m.is_empty())
        .map(|(_, _, f)| f.clone())
        .unwrap_or_default();
    let inputs = hir::ModuleInput::from_loaded(loaded);
    let (prog, errs) = hir::lower_check_and_analyze(&inputs);
    if !errs.is_empty() {
        return Err(errs);
    }
    if let Err(verrs) = hir::verify::verify_hir_post_m4(&prog) {
        return Err(verrs.iter().map(|e| e.to_diagnostic(&root_f)).collect());
    }
    Ok(prog)
}

fn cmd_verify(args: &[String]) -> i32 {
    let flags = match parse_flags(args, false, &["--json", "--deny-warnings"]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        eprintln!("error: no quill source file found (expected ./src/main.quill)");
        return 2;
    };
    if let Some(msg) = source_path_unsafe(&file, "read") {
        eprintln!("error: {}", msg);
        return 1;
    }
    let root_dir = if root.is_file() { root.parent().unwrap_or(&root).to_path_buf() } else { root.clone() };
    let loaded = match load_programs(&file, &root_dir) {
        Ok(l) => l,
        Err(errs) => {
            report_errors(&errs, &file.to_string_lossy(), flags.json);
            return 1;
        }
    };
    if let Err(errs) = check_loaded(&loaded) {
        report_errors(&errs, &file.to_string_lossy(), flags.json);
        return 1;
    }
    let mut lints = Vec::new();
    for (_, prog, f) in &loaded {
        lints.extend(lint::lint_program(prog, f));
    }
    let proj = entry_project_root(&file, &root_dir);
    if flags.json {
        for l in &lints {
            println!("{}", lint_json_relative(l, &proj));
        }
    } else if lints.is_empty() {
        println!("ok");
    } else {
        for l in &lints {
            let mut r = l.clone();
            r.file = relative_path(&proj, &l.file);
            eprint!("{}", r.to_human());
        }
        eprintln!("{} warning(s)", lints.len());
    }
    if flags.deny_warnings && !lints.is_empty() {
        1
    } else {
        0
    }
}

fn report_errors(errs: &[Diagnostic], file: &str, json: bool) {
    let fp = Path::new(file);
    let fallback = fp.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let proj = entry_project_root(fp, fallback);
    let rel_fallback = relative_path(&proj, file);
    if json {
        for e in errs {
            let ef = if e.file.is_empty() { rel_fallback.clone() } else { relative_path(&proj, &e.file) };
            let mut d = e.clone();
            d.file = ef.clone();
            println!("{}", d.to_json(&ef));
        }
    } else {
        for e in errs {
            let ef = if e.file.is_empty() { rel_fallback.clone() } else { relative_path(&proj, &e.file) };
            let mut d = e.clone();
            d.file = ef.clone();
            eprint!("{}", d.to_human(&ef));
        }
        eprintln!("{} error(s)", errs.len());
    }
}

fn report_io_error(file: &str, msg: String, json: bool) -> i32 {
    if json {
        let d = Diagnostic {
            code: "E000",
            msg,
            span: lexer::Span { start: 0, end: 0, line: 1, col: 1 },
            hint: None,
            file: file.to_string(),
        };
        report_errors(&[d], file, true);
    } else {
        eprintln!("error: {}", msg);
    }
    1
}

struct BuildCtx {
    display: String,
    entry: PathBuf,
    first_error: Option<String>,
}

fn build_report(errs: &[Diagnostic], file: &str, json: bool, ctx: Option<&mut BuildCtx>) {
    let Some(c) = ctx else {
        report_errors(errs, file, json);
        return;
    };
    let mapped: Vec<Diagnostic> = errs
        .iter()
        .map(|e| {
            let mut d = e.clone();
            let is_entry = d.file.is_empty()
                || Path::new(&d.file) == c.entry
                || fs::canonicalize(&d.file).map(|p| p == c.entry).unwrap_or(false);
            if is_entry {
                d.file = c.display.clone();
            }
            d
        })
        .collect();
    if c.first_error.is_none() {
        if let Some(e) = mapped.first() {
            let mut s = format!("{} {} at {}:{}:{}", e.code, e.msg, e.file, e.span.line, e.span.col);
            if let Some(h) = &e.hint {
                s.push_str(&format!("; hint: {}", h));
            }
            c.first_error = Some(s);
        }
    }
    report_errors(&mapped, &c.display, json);
}

fn find_cc(preferred: &Option<String>) -> String {
    if let Some(c) = preferred {
        return c.clone();
    }
    if let Ok(c) = env::var("CC") {
        if !c.is_empty() {
            return c;
        }
    }
    // Prefer Clang on Unix: its if-conversion (cmov) of branchy scalar loops
    // beats GCC on scalar_branch/scalar_neg_div with the same C11 output, and
    // it still links -flto. Windows keeps MinGW GCC first.
    let candidates = if cfg!(windows) { vec!["gcc", "clang", "cc"] } else { vec!["clang", "cc", "gcc"] };
    for c in candidates {
        if Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
            return c.to_string();
        }
    }
    "cc".to_string()
}

fn cc_is_gcc(cc: &str) -> bool {
    let Ok(out) = Command::new(cc).arg("--version").output() else {
        return false;
    };
    let v = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
    (v.contains("gcc") || v.contains("free software foundation")) && !v.contains("clang")
}

fn cc_is_clang(cc: &str) -> bool {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("clang"))
        .unwrap_or(false)
}

// Every build writes into the shared <root>/.quill cache (runtime sources,
// runtime object, generated C and the final binary). Serialize builds per
// project root so concurrent `quill build` invocations cannot link a
// half-written object or race on the same output file.
#[derive(Debug)]
struct BuildLock {
    file: fs::File,
}

fn is_symlink_path(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

impl BuildLock {
    fn acquire(cache: &Path) -> Result<BuildLock, String> {
        if is_symlink_path(cache) {
            return Err(format!("refusing symlinked cache directory {}", cache.display()));
        }
        fs::create_dir_all(cache).map_err(|e| format!("cannot create {}: {}", cache.display(), e))?;
        if is_symlink_path(cache) {
            return Err(format!("refusing symlinked cache directory {}", cache.display()));
        }
        let path = cache.join("build.lock");
        if is_symlink_path(&path) {
            return Err(format!("refusing symlinked build lock {}", path.display()));
        }
        let mut opts = fs::OpenOptions::new();
        opts.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // O_NONBLOCK keeps a raced-in FIFO from hanging the open; the fstat
            // checks below reject any non-regular file.
            opts.custom_flags(
                crate::cache::O_NOFOLLOW | crate::cache::O_CLOEXEC | crate::cache::O_NONBLOCK,
            );
        }
        let file = match opts.open(&path) {
            Ok(f) => f,
            Err(e) => {
                if is_symlink_path(&path) {
                    return Err(format!("refusing symlinked build lock {}", path.display()));
                }
                return Err(format!("cannot open build lock {}: {}", path.display(), e));
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let md = file
                .metadata()
                .map_err(|e| format!("cannot inspect build lock {}: {}", path.display(), e))?;
            if !md.is_file() {
                return Err(format!("refusing non-regular build lock {}", path.display()));
            }
            if md.nlink() != 1 {
                return Err(format!("refusing hard-linked build lock {}", path.display()));
            }
            let pmeta = fs::symlink_metadata(&path)
                .map_err(|e| format!("cannot inspect build lock {}: {}", path.display(), e))?;
            if pmeta.file_type().is_symlink() {
                return Err(format!("refusing symlinked build lock {}", path.display()));
            }
            if !pmeta.is_file()
                || pmeta.nlink() != 1
                || pmeta.dev() != md.dev()
                || pmeta.ino() != md.ino()
            {
                return Err(format!("refusing changed build lock {}", path.display()));
            }
        }
        #[cfg(not(unix))]
        {
            // shortcut: non-Unix BuildLock relies on the lstat pre/post check;
            // Windows lacks an O_NOFOLLOW-style open flag in std. Update when a
            // verified Windows reparse-point/identity check is available.
            if is_symlink_path(&path) {
                return Err(format!("refusing symlinked build lock {}", path.display()));
            }
        }
        file.lock().map_err(|e| format!("cannot lock {}: {}", path.display(), e))?;
        Ok(BuildLock { file })
    }
}

impl Drop for BuildLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}.{}.{}", std::process::id(), n, nanos)
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("tmp");
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!(".{}.tmp.{}", name, unique_suffix()))
}

// Create a brand-new file with O_CREAT|O_EXCL semantics (create_new) and
// owner-only permissions on Unix. It never follows a pre-existing symlink at
// the destination: the open fails with AlreadyExists instead.
// On Windows create_new maps to CREATE_NEW, which likewise fails if the path
// exists (including a reparse point); symlink ancestors are not followed by
// the kernel for the final component.
fn create_new_private(path: &Path) -> std::io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        #[cfg(target_os = "linux")]
        {
            // O_CREAT|O_EXCL from create_new plus O_NOFOLLOW|O_CLOEXEC.
            opts.custom_flags(0o2400000);
        }
    }
    let f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A restrictive umask can strip the mode passed to open; enforce 0600.
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
    }
    Ok(f)
}

fn write_new_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut f = create_new_private(path)
        .map_err(|e| format!("cannot create {}: {}", path.display(), e))?;
    f.write_all(bytes)
        .map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
    Ok(())
}

fn check_exported_symbols(cc: &str, dir: &Path, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    // Mirror the runtime translation unit's declaration environment (same
    // feature-test macros and header set) so every libc/POSIX/Windows symbol
    // the runtime may reference is visible to the collision probe.
    let mut probe = String::from(
        "#if !defined(_WIN32)\n\
         #ifndef _GNU_SOURCE\n\
         #define _GNU_SOURCE\n\
         #endif\n\
         #define _POSIX_C_SOURCE 200809L\n\
         #endif\n\
         #include \"quill_rt.h\"\n\
         #include <errno.h>\n\
         #include <math.h>\n\
         #include <string.h>\n\
         #include <time.h>\n\
         #if defined(_WIN32)\n\
         #include <winsock2.h>\n\
         #include <ws2tcpip.h>\n\
         #include <windows.h>\n\
         #include <fcntl.h>\n\
         #include <sys/stat.h>\n\
         #include <direct.h>\n\
         #include <io.h>\n\
         #else\n\
         #include <pthread.h>\n\
         #include <unistd.h>\n\
         #include <fcntl.h>\n\
         #include <poll.h>\n\
         #include <signal.h>\n\
         #include <sys/types.h>\n\
         #include <sys/socket.h>\n\
         #include <sys/select.h>\n\
         #include <sys/stat.h>\n\
         #include <netdb.h>\n\
         #include <netinet/in.h>\n\
         #include <arpa/inet.h>\n\
         #include <dirent.h>\n\
         #include <utime.h>\n\
         #include <sys/wait.h>\n\
         #if defined(__linux__)\n\
         #include <sys/epoll.h>\n\
         #endif\n\
         #endif\n",
    );
    for name in names {
        probe.push_str(&format!("int {} = 0;\n", name));
    }
    let probe_c = dir.join("export_probe.c");
    write_new_private(&probe_c, probe.as_bytes())?;
    let mut cmd = Command::new(cc);
    cmd.arg("-std=c11");
    if !cfg!(windows) {
        cmd.arg("-pthread");
    }
    let out = cmd
        .arg("-fsyntax-only")
        .arg(format!("-I{}", dir.display()))
        .arg(&probe_c)
        .output()
        .map_err(|e| format!("cannot run C compiler '{}' to validate exported symbols: {}", cc, e))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "exported extern fn collides with a C header or runtime symbol; rename the exported function\n{}",
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

// CMP3-02: some headers bind a C identifier to a different assembler symbol
// (MinGW `stat` -> `stat64i32`), so a name absent from the declaration probe
// can still interpose a symbol the runtime calls. Check every exported name
// against the compiled runtime object's symbol table, using the target's
// COFF/Mach-O decoration rules so the probe matches the linked ABI.
fn cc_macro_dump(cc: &str) -> Option<String> {
    let out = Command::new(cc)
        .args(["-dM", "-E", "-"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn cc_targets_windows(cc: &str) -> bool {
    match cc_macro_dump(cc) {
        Some(macros) => macros.lines().any(|l| l.starts_with("#define _WIN32 ")),
        None => true, // unknown target: keep the portable non-LTO default
    }
}

fn symbol_style(cc: &str) -> (bool, bool) {
    // (strip leading underscores, strip Windows __imp_ imports)
    let Some(macros) = cc_macro_dump(cc) else { return (true, true) };
    let win = macros.lines().any(|l| l.starts_with("#define _WIN32 "));
    let mac = macros.lines().any(|l| l.starts_with("#define __APPLE__ "));
    (win || mac, win)
}

fn symbol_matches_export(sym: &str, export: &str, strip_underscore: bool, strip_imp: bool) -> bool {
    let base = sym.split('@').next().unwrap_or(sym);
    if base == export {
        return true;
    }
    if strip_imp {
        if let Some(rest) = base.strip_prefix("__imp_") {
            if rest == export || (strip_underscore && rest.trim_start_matches('_') == export) {
                return true;
            }
        }
    }
    strip_underscore && base.trim_start_matches('_') == export
}

fn check_runtime_symbol_collisions(cc: &str, rt_obj: &Path, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let nm = Command::new(cc)
        .arg("-print-prog-name=nm")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| env::var("NM").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "nm".to_string());
    let run = |posix: bool| -> Result<String, String> {
        let mut c = Command::new(&nm);
        if posix {
            c.arg("-P");
        }
        c.arg(rt_obj);
        let out = c
            .output()
            .map_err(|e| format!("cannot run symbol lister '{}' to validate exported symbols: {}", nm, e))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    };
    let (text, posix) = match run(true) {
        Ok(t) => (t, true),
        Err(_) => (run(false).map_err(|e| format!("cannot list runtime symbols with '{}': {}", nm, e))?, false),
    };
    let (strip_underscore, strip_imp) = symbol_style(cc);
    let mut hits: Vec<String> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (sym, kind) = if posix {
            if fields.len() < 2 { continue; }
            (fields[0], fields[1])
        } else if fields.len() >= 3 {
            (fields[fields.len() - 1], fields[fields.len() - 2])
        } else if fields.len() == 2 {
            (fields[1], fields[0])
        } else {
            continue;
        };
        let Some(t) = kind.chars().next() else { continue };
        let external = t.is_ascii_uppercase() || matches!(t, 'w' | 'v' | 'i');
        if !external {
            continue;
        }
        for name in names {
            if symbol_matches_export(sym, name, strip_underscore, strip_imp)
                && !hits.iter().any(|h| h == name)
            {
                hits.push(name.clone());
            }
        }
    }
    if hits.is_empty() {
        Ok(())
    } else {
        hits.sort();
        Err(format!(
            "exported extern fn collides with a runtime symbol ({}); rename the exported function",
            hits.join(", ")
        ))
    }
}

// Write to a unique sibling temporary created exclusively and rename into
// place, so readers never observe a truncated file and a crashed build cannot
// leave a file that looks complete. `rename` replaces the destination
// atomically on POSIX and Windows without following a symlink at the target.
fn write_atomic_mode(path: &Path, bytes: &[u8], perms: Option<fs::Permissions>) -> Result<(), String> {
    write_atomic_mode_checked(path, bytes, perms, None)
}

fn write_atomic_mode_checked(
    path: &Path,
    bytes: &[u8],
    perms: Option<fs::Permissions>,
    expected: Option<&fs::Metadata>,
) -> Result<(), String> {
    #[cfg(all(
        unix,
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )
    ))]
    {
        return write_atomic_dirfd(path, bytes, perms, expected);
    }
    #[cfg(not(all(
        unix,
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )
    )))]
    {
        let _ = expected;
        write_atomic_generic(path, bytes, perms)
    }
}

#[cfg(all(
    unix,
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )
))]
mod atomic_ffi {
    use std::os::raw::{c_char, c_int};
    unsafe extern "C" {
        pub fn openat(dirfd: c_int, pathname: *const c_char, flags: c_int, ...) -> c_int;
        pub fn renameat(
            olddirfd: c_int,
            oldpath: *const c_char,
            newdirfd: c_int,
            newpath: *const c_char,
        ) -> c_int;
        pub fn unlinkat(dirfd: c_int, pathname: *const c_char, flags: c_int) -> c_int;
    }

    pub const O_WRONLY: c_int = 1;
    pub const O_RDWR: c_int = 2;
    #[cfg(target_os = "linux")]
    pub const O_CREAT: c_int = 0o100;
    #[cfg(not(target_os = "linux"))]
    pub const O_CREAT: c_int = 0x200;
    #[cfg(target_os = "linux")]
    pub const O_EXCL: c_int = 0o200;
    #[cfg(not(target_os = "linux"))]
    pub const O_EXCL: c_int = 0x800;
}

#[cfg(all(
    unix,
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )
))]
fn write_atomic_dirfd(
    path: &Path,
    bytes: &[u8],
    perms: Option<fs::Permissions>,
    expected: Option<&fs::Metadata>,
) -> Result<(), String> {
    use std::ffi::CString;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::{AsRawFd, FromRawFd};

    let name = path
        .file_name()
        .ok_or_else(|| format!("invalid target path {}", path.display()))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut popts = fs::OpenOptions::new();
    popts.read(true);
    popts.custom_flags(
        crate::cache::O_NOFOLLOW | crate::cache::O_CLOEXEC | crate::cache::O_DIRECTORY,
    );
    let dir = popts.open(parent).map_err(|e| {
        if is_symlink_path(parent) {
            format!("refusing symlinked directory {}", parent.display())
        } else {
            format!("cannot open directory {}: {}", parent.display(), e)
        }
    })?;
    let dmd = dir
        .metadata()
        .map_err(|e| format!("cannot inspect directory {}: {}", parent.display(), e))?;
    if !dmd.is_dir() {
        return Err(format!("refusing non-directory {}", parent.display()));
    }
    let dirfd = dir.as_raw_fd();
    let cname = CString::new(name.as_bytes())
        .map_err(|_| format!("invalid target path {}", path.display()))?;

    // Refuse to replace a symlink or non-regular destination, and (for fmt)
    // verify the directory entry still names the file we opened for reading.
    // The expected (fmt) case writes through the verified fd instead of
    // renameat, so a path swapped after the check can never be overwritten.
    let flags = crate::cache::O_NOFOLLOW | crate::cache::O_NONBLOCK | crate::cache::O_CLOEXEC
        | if expected.is_some() { atomic_ffi::O_RDWR } else { 0 };
    let check_fd = unsafe { atomic_ffi::openat(dirfd, cname.as_ptr(), flags) };
    if check_fd >= 0 {
        let mut f = unsafe { fs::File::from_raw_fd(check_fd) };
        let md = f
            .metadata()
            .map_err(|e| format!("cannot inspect {}: {}", path.display(), e))?;
        if !md.is_file() {
            return Err(format!("refusing non-regular destination {}", path.display()));
        }
        if md.nlink() != 1 {
            return Err(format!("refusing hard-linked destination {}", path.display()));
        }
        if let Some(exp) = expected {
            if exp.dev() != md.dev() || exp.ino() != md.ino() {
                return Err(format!("refusing to replace changed target {}", path.display()));
            }
            if let Err(e) = f.write_all(bytes).and_then(|_| f.set_len(bytes.len() as u64)) {
                return Err(format!("cannot write {}: {}", path.display(), e));
            }
            return Ok(());
        }
    } else {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::NotFound {
            if expected.is_some() {
                return Err(format!("refusing to replace changed target {}", path.display()));
            }
        } else if is_symlink_path(path) {
            return Err(format!("refusing to replace symlink {}", path.display()));
        } else {
            return Err(format!("cannot inspect {}: {}", path.display(), err));
        }
    }

    let mut last_err = String::new();
    for _ in 0..32 {
        let tmp_name = format!(
            ".{}.tmp.{}",
            name.to_str().unwrap_or("tmp"),
            unique_suffix()
        );
        let ctmp = CString::new(tmp_name.as_str())
            .map_err(|_| format!("invalid temporary name for {}", path.display()))?;
        let tmp_flags = atomic_ffi::O_WRONLY
            | atomic_ffi::O_CREAT
            | atomic_ffi::O_EXCL
            | crate::cache::O_NOFOLLOW
            | crate::cache::O_CLOEXEC;
        let fd = unsafe {
            atomic_ffi::openat(dirfd, ctmp.as_ptr(), tmp_flags, 0o600u32)
        };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                last_err = e.to_string();
                continue;
            }
            return Err(format!("cannot create {}: {}", tmp_name, e));
        }
        let mut f = unsafe { fs::File::from_raw_fd(fd) };
        if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
            drop(f);
            unsafe { atomic_ffi::unlinkat(dirfd, ctmp.as_ptr(), 0) };
            return Err(format!("cannot write {}: {}", tmp_name, e));
        }
        let target_perms = perms
            .clone()
            .unwrap_or_else(|| fs::Permissions::from_mode(0o600));
        if let Err(e) = f.set_permissions(target_perms) {
            drop(f);
            unsafe { atomic_ffi::unlinkat(dirfd, ctmp.as_ptr(), 0) };
            return Err(format!("cannot preserve permissions on {}: {}", tmp_name, e));
        }
        drop(f);
        let rc = unsafe {
            atomic_ffi::renameat(dirfd, ctmp.as_ptr(), dirfd, cname.as_ptr())
        };
        if rc != 0 {
            let e = std::io::Error::last_os_error();
            unsafe { atomic_ffi::unlinkat(dirfd, ctmp.as_ptr(), 0) };
            return Err(format!("cannot replace {}: {}", path.display(), e));
        }
        return Ok(());
    }
    Err(format!(
        "cannot create unique temporary for {}: {}",
        path.display(),
        last_err
    ))
}

#[cfg(not(all(
    unix,
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )
)))]
fn write_atomic_generic(
    path: &Path,
    bytes: &[u8],
    perms: Option<fs::Permissions>,
) -> Result<(), String> {
    // shortcut: non-Unix and unrecognized Unix platforms use path-based
    // temp+rename instead of a dirfd; an ancestor swapped between the symlink
    // check and rename is not bound to a pinned directory. Update when that
    // platform's O_NOFOLLOW/O_CREAT flags are verified.
    if is_symlink_path(path) {
        return Err(format!("refusing to replace symlink {}", path.display()));
    }
    let mut last_err = String::new();
    for _ in 0..32 {
        let tmp = tmp_path_for(path);
        match create_new_private(&tmp) {
            Ok(mut f) => {
                use std::io::Write;
                if let Err(e) = f.write_all(bytes) {
                    drop(f);
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("cannot write {}: {}", tmp.display(), e));
                }
                if let Some(p) = &perms {
                    if let Err(e) = f.set_permissions(p.clone()) {
                        drop(f);
                        let _ = fs::remove_file(&tmp);
                        return Err(format!("cannot preserve permissions on {}: {}", tmp.display(), e));
                    }
                }
                drop(f);
                if let Err(e) = fs::rename(&tmp, path) {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("cannot replace {}: {}", path.display(), e));
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = e.to_string();
                continue;
            }
            Err(e) => return Err(format!("cannot create {}: {}", tmp.display(), e)),
        }
    }
    Err(format!("cannot create unique temporary for {}: {}", path.display(), last_err))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_atomic_mode(path, bytes, None)
}

#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
}

// Private per-invocation directory for ephemeral build artifacts. Created with
// mkdir (fails if the path exists, including a symlink), mode 0700 on Unix, in
// the system temp directory rather than the project-writable `.quill` cache.
fn make_private_temp_dir() -> Result<PathBuf, String> {
    #[cfg(unix)]
    let base = {
        let given = env::temp_dir();
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // BUILD3-02: validate the real path and every ancestor. A leaf under a
        // world-writable non-sticky parent can itself be renamed by another
        // user, swapping our private directory for attacker content.
        let real = fs::canonicalize(&given)
            .map_err(|e| format!("cannot access temporary directory {}: {}", given.display(), e))?;
        let me = unsafe { geteuid() };
        let mut cur: Option<&Path> = Some(real.as_path());
        while let Some(p) = cur {
            let meta = fs::metadata(p)
                .map_err(|e| format!("cannot access temporary directory {}: {}", p.display(), e))?;
            if !meta.is_dir() {
                return Err(format!("temporary directory {} is not a directory", p.display()));
            }
            let mode = meta.permissions().mode();
            if mode & 0o022 != 0 && mode & 0o1000 == 0 {
                return Err(format!(
                    "refusing writable non-sticky temporary directory {} (mode {:o})",
                    p.display(),
                    mode & 0o7777
                ));
            }
            // Its owner can chmod or (with the sticky bit) rename our entries.
            let uid = meta.uid();
            if uid != 0 && uid != me {
                return Err(format!(
                    "refusing temporary directory {} owned by uid {}",
                    p.display(),
                    uid
                ));
            }
            cur = p.parent();
        }
        // Use the resolved path so a symlinked TMPDIR cannot be retargeted later.
        real
    };
    #[cfg(not(unix))]
    let base = {
        // shortcut: non-Unix temp dirs skip ancestor ownership, sticky-bit,
        // permission and symlink validation and rely on std::env::temp_dir's
        // per-user profile; update when verified Windows ACL/security-
        // descriptor FFI is available.
        env::temp_dir()
    };
    for _ in 0..32 {
        let p = base.join(format!(".rt_tmp_{}", unique_suffix()));
        let mut b = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        match b.create(&p) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    // Explicitly enforce 0700 even under a restrictive umask.
                    if fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).is_err() {
                        let _ = fs::remove_dir_all(&p);
                        return Err(format!("cannot secure temporary dir {}", p.display()));
                    }
                }
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot create temporary dir {}: {}", p.display(), e)),
        }
    }
    Err(format!("cannot create private temporary dir in {}", base.display()))
}

struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone, Copy)]
struct CacheDirId {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn pin_cache_dir(cache: &Path) -> Result<CacheDirId, String> {
    if is_symlink_path(cache) {
        return Err(format!("refusing symlinked cache directory {}", cache.display()));
    }
    fs::create_dir_all(cache).map_err(|e| format!("cannot create {}: {}", cache.display(), e))?;
    let md = fs::symlink_metadata(cache)
        .map_err(|e| format!("cannot inspect {}: {}", cache.display(), e))?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(format!("refusing non-directory cache {}", cache.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(CacheDirId { dev: md.dev(), ino: md.ino() })
    }
    #[cfg(not(unix))]
    {
        Ok(CacheDirId {})
    }
}

fn verify_cache_dir(cache: &Path, id: &CacheDirId) -> Result<(), String> {
    // shortcut: check-before-write leaves a tiny TOCTOU window between the
    // inode check and rename; a full dirfd/openat/renameat rewrite would close
    // it. A swapped symlink still never makes rename follow the destination
    // symlink, and the check rejects directory replacement before each write.
    let md = fs::symlink_metadata(cache)
        .map_err(|e| format!("cannot inspect {}: {}", cache.display(), e))?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(format!("refusing changed cache directory {}", cache.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.dev() != id.dev || md.ino() != id.ino {
            return Err(format!("refusing changed cache directory {}", cache.display()));
        }
    }
    #[cfg(not(unix))]
    let _ = id;
    Ok(())
}

fn read_runtime_source(p: &Path, cache: &Path) -> Result<Option<String>, String> {
    if is_symlink_path(p) {
        return Err(format!("refusing symlinked runtime source in {}", cache.display()));
    }
    match open_source_in_root(p, cache) {
        Ok(mut opened) => match read_opened_source(&mut opened.file) {
            Ok(s) => Ok(Some(s)),
            Err(e) => Err(format!("refusing unsafe runtime source in {}: {}", cache.display(), e)),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("refusing unsafe runtime source in {}: {}", cache.display(), e)),
    }
}

fn ensure_runtime(cache: &Path, id: &CacheDirId) -> Result<PathBuf, String> {
    verify_cache_dir(cache, id)?;
    let h = cache.join("quill_rt.h");
    let c = cache.join("quill_rt.c");
    if is_symlink_path(&h) || is_symlink_path(&c) {
        return Err(format!("refusing symlinked runtime source in {}", cache.display()));
    }
    let need = |p: &Path, content: &str| -> Result<bool, String> {
        match read_runtime_source(p, cache)? {
            Some(old) => Ok(old != content),
            None => Ok(true),
        }
    };
    if need(&h, RT_H)? {
        verify_cache_dir(cache, id)?;
        write_atomic(&h, RT_H.as_bytes())?;
    }
    if need(&c, RT_C)? {
        verify_cache_dir(cache, id)?;
        write_atomic(&c, RT_C.as_bytes())?;
    }
    Ok(cache.to_path_buf())
}

fn build_binary(
    entry: &Path,
    root: &Path,
    flags: &Flags,
    quiet: bool,
    mut ctx: Option<&mut BuildCtx>,
) -> Result<PathBuf, i32> {
    let root = if root.is_file() { root.parent().unwrap_or(root).to_path_buf() } else { root.to_path_buf() };
    let t_total = std::time::Instant::now();
    let t_load = std::time::Instant::now();
    let loaded = match load_programs(entry, &root) {
        Ok(l) => l,
        Err(errs) => {
            build_report(&errs, &entry.to_string_lossy(), flags.json, ctx.as_deref_mut());
            return Err(1);
        }
    };
    prof::report("load_programs", t_load);
    let use_legacy = env::var("QUILL_BACKEND").as_deref() == Ok("legacy");
    let t_codegen = std::time::Instant::now();
    let mut split: Option<codegen::hir_gen::CSplit> = None;
    let (c_src, exported_names) = if use_legacy {
        let mut progs: Vec<(String, Program)> = Vec::new();
        let mut mod_files: HashMap<String, String> = HashMap::new();
        // put non-root first so root types can reference imported types
        for (m, p, f) in &loaded {
            mod_files.insert(m.clone(), f.clone());
            if !m.is_empty() {
                progs.push((m.clone(), p.clone()));
            }
        }
        let root_file = loaded.iter().find(|(m, _, _)| m.is_empty()).map(|(_, p, f)| (p.clone(), f.clone()));
        let Some((root_prog, root_f)) = root_file else {
            eprintln!("error: no root program");
            return Err(1);
        };
        progs.push((String::new(), root_prog));
        let exported_names: Vec<String> = progs
            .iter()
            .flat_map(|(_, p)| p.fns.iter())
            .filter(|f| f.export)
            .map(|f| f.name.clone())
            .collect();
        let mut g = Gen::new();
        g.module_files = mod_files;
        let (c_src, errs) = g.generate(&progs, "");
        if !errs.is_empty() {
            build_report(&errs, &root_f, flags.json, ctx.as_deref_mut());
            return Err(1);
        }
        (c_src, exported_names)
    } else {
        let root_f = loaded
            .iter()
            .find(|(m, _, _)| m.is_empty())
            .map(|(_, _, f)| f.clone())
            .unwrap_or_else(|| entry.to_string_lossy().to_string());
        let t_hir = std::time::Instant::now();
        let inputs = hir::ModuleInput::from_loaded(&loaded);
        let (prog, errs) = hir::lower_check_and_analyze(&inputs);
        if !errs.is_empty() {
            build_report(&errs, &root_f, flags.json, ctx.as_deref_mut());
            return Err(1);
        }
        prof::report("hir+analyze", t_hir);
        let t_verify = std::time::Instant::now();
        if let Err(verrs) = hir::verify::verify_hir_post_m4(&prog) {
            let ice_diags: Vec<Diagnostic> =
                verrs.iter().map(|e| e.to_diagnostic(&root_f)).collect();
            build_report(&ice_diags, &root_f, flags.json, ctx.as_deref_mut());
            return Err(1);
        }
        prof::report("verify_hir", t_verify);
        let t_gen = std::time::Instant::now();
        let (split_gen, cerrs) = codegen::hir_gen::generate_c_split(&prog, flags.debug);
        if !cerrs.is_empty() {
            build_report(&cerrs, &root_f, flags.json, ctx.as_deref_mut());
            return Err(1);
        }
        prof::report("hir_codegen", t_gen);
        let exported_names: Vec<String> = prog
            .fns
            .iter()
            .filter(|(_, f)| f.export)
            .map(|(_, f)| f.c_name.clone())
            .collect();
        let c_src = split_gen.combined.clone();
        split = Some(split_gen);
        (c_src, exported_names)
    };
    if use_legacy {
        prof::report("legacy_codegen", t_codegen);
    }
    let t_setup = std::time::Instant::now();
    let cache = root.join(".quill");
    let _lock = match BuildLock::acquire(&cache) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {}", e);
            return Err(1);
        }
    };
    let cache_id = match pin_cache_dir(&cache) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("error: {}", e);
            return Err(1);
        }
    };
    if let Err(e) = ensure_runtime(&cache, &cache_id) {
        eprintln!("error: {}", e);
        return Err(1);
    }
    let stem = entry.file_stem().and_then(|s| s.to_str()).unwrap_or("main");
    let gen_c = cache.join(format!("{}.c", stem));
    if let Err(e) = verify_cache_dir(&cache, &cache_id) {
        eprintln!("error: {}", e);
        return Err(1);
    }
    if let Err(e) = write_atomic(&gen_c, c_src.as_bytes()) {
        eprintln!("error: {}", e);
        return Err(1);
    }
    let cc = find_cc(&flags.cc);
    // Never trust a pre-existing runtime object in the project cache
    // (BUILD-01). Compile the embedded, freshly-written runtime source into a
    // private per-invocation temporary directory and delete it after linking.
    // Build modes (-O2/-flto vs -O3/-DNDEBUG/-flto) are preserved exactly.
    let rt_tmp_dir = match make_private_temp_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {}", e);
            return Err(1);
        }
    };
    let _rt_guard = TempDirGuard { path: rt_tmp_dir.clone() };
    // BUILD2-01: compile runtime and generated C only from a private temp dir.
    // Never use the project `.quill` cache as an include directory or compile
    // generated C from there, since GCC searches the source directory for
    // quoted includes. The cache copies remain for compatibility/--emit-c only.
    let rt_h = rt_tmp_dir.join("quill_rt.h");
    let rt_c = rt_tmp_dir.join("quill_rt.c");
    let gen_c_private = rt_tmp_dir.join(format!("{}.c", stem));
    for (path, bytes) in [(&rt_h, RT_H.as_bytes()), (&rt_c, RT_C.as_bytes())] {
        if let Err(e) = write_new_private(path, bytes) {
            eprintln!("error: {}", e);
            return Err(1);
        }
    }
    // Incremental builds split the generated C into a shared header plus one
    // translation unit per module. Each module is compiled to a native object
    // and cached by a hash of compiler, flags, header and module source;
    // unchanged modules are reused. `--debug` keeps the single-unit path so
    // `#line`/DWARF output is unchanged.
    let incremental = split.is_some() && !flags.debug;
    let mut mod_objs: Vec<PathBuf> = Vec::new();
    let mut entry_obj: Option<PathBuf> = None;
    if incremental {
        let sp = split.as_ref().unwrap();
        let header_path = rt_tmp_dir.join("quill_gen.h");
        if let Err(e) = write_new_private(&header_path, sp.shared.as_bytes()) {
            eprintln!("error: {}", e);
            return Err(1);
        }
        for (mid, code) in &sp.modules {
            let src = rt_tmp_dir.join(format!("quill_mod_{}.c", mid));
            let body = format!("#include \"quill_gen.h\"\n{}", code);
            if let Err(e) = write_new_private(&src, body.as_bytes()) {
                eprintln!("error: {}", e);
                return Err(1);
            }
            mod_objs.push(rt_tmp_dir.join(format!("quill_mod_{}.o", mid)));
        }
        let src = rt_tmp_dir.join("quill_entry.c");
        let body = format!("#include \"quill_gen.h\"\n{}", sp.entry);
        if let Err(e) = write_new_private(&src, body.as_bytes()) {
            eprintln!("error: {}", e);
            return Err(1);
        }
        entry_obj = Some(rt_tmp_dir.join("quill_entry.o"));
    } else if let Err(e) = write_new_private(&gen_c_private, c_src.as_bytes()) {
        eprintln!("error: {}", e);
        return Err(1);
    }
    prof::report("setup+write_sources", t_setup);
    let t_sym = std::time::Instant::now();
    if let Err(e) = check_exported_symbols(&cc, &rt_tmp_dir, &exported_names) {
        eprintln!("error[E032]: {}", e);
        return Err(1);
    }
    prof::report("exported_symbol_probe", t_sym);
    let rt_o = rt_tmp_dir.join("quill_rt.o");
    // GCC 16 optimizes this runtime ~5x faster with LTO at -O2. Use it for
    // native default builds too, but not when cross-compiling to Windows:
    // MinGW's lld link pulls long-double libm symbols that fail to resolve.
    let default_lto = !flags.release && !cc_targets_windows(&cc);
    // Clang uses ThinLTO across the runtime and user modules in release
    // (generated C changes one partition at a time, and native user objects
    // left no caller IR to inline). Debug builds keep native user objects.
    let thin_lto = cc_is_clang(&cc) && !cc_targets_windows(&cc);
    let lto_flag = if thin_lto { "-flto=thin" } else { "-flto" };
    // Build modes (-O2/-flto vs -O3/-DNDEBUG/-flto) are preserved exactly.
    let mut rt_flags: Vec<String> = vec!["-std=c11".to_string()];
    if !cfg!(windows) {
        rt_flags.push("-pthread".to_string());
    }
    if flags.release {
        rt_flags.push("-O3".to_string());
        rt_flags.push("-DNDEBUG".to_string());
        rt_flags.push(lto_flag.to_string()); // link-time optimization across runtime and generated code
    } else {
        // debug checks stay active because NDEBUG is not defined.
        rt_flags.push("-O2".to_string());
        if default_lto {
            rt_flags.push(lto_flag.to_string());
        }
    }
    if flags.native {
        rt_flags.push("-march=native".to_string());
    }
    let opt = if flags.release { "-O3" } else { "-O2" };
    if incremental {
        let t_backend = std::time::Instant::now();
        let sp = split.as_ref().unwrap();
        let cache = cache::UserCache::open();
        let cc_id = if cache.is_some() {
            cache::compiler_identity(&cc)
        } else {
            String::new()
        };
        let rt_flags_key = rt_flags.join(" ");
        let rt_key = cache.as_ref().map(|_| {
            cache::hash_parts(&[
                b"quill-rt-v1",
                cc_id.as_bytes(),
                rt_flags_key.as_bytes(),
                RT_H.as_bytes(),
                RT_C.as_bytes(),
            ])
        });
        let mut mod_flags: Vec<String> = vec!["-std=c11".to_string(), opt.to_string()];
        if flags.release {
            mod_flags.push("-DNDEBUG".to_string());
            if thin_lto {
                mod_flags.push(lto_flag.to_string());
            }
        }
        if flags.native {
            mod_flags.push("-march=native".to_string());
        }
        if !cfg!(windows) {
            mod_flags.push("-pthread".to_string());
        }
        let mod_flags_key = mod_flags.join(" ");
        struct CompileJob {
            src: PathBuf,
            obj: PathBuf,
            args: Vec<String>,
            key: Option<String>,
            runtime: bool,
        }
        let mut jobs: Vec<CompileJob> = Vec::with_capacity(sp.modules.len() + 2);
        jobs.push(CompileJob {
            src: rt_c.clone(),
            obj: rt_o.clone(),
            args: rt_flags.clone(),
            key: rt_key,
            runtime: true,
        });
        for (idx, (mid, code)) in sp.modules.iter().enumerate() {
            let key = cache.as_ref().map(|_| {
                cache::hash_parts(&[
                    b"quill-mod-v1",
                    cc_id.as_bytes(),
                    mod_flags_key.as_bytes(),
                    RT_H.as_bytes(),
                    sp.shared.as_bytes(),
                    code.as_bytes(),
                ])
            });
            jobs.push(CompileJob {
                src: rt_tmp_dir.join(format!("quill_mod_{}.c", mid)),
                obj: mod_objs[idx].clone(),
                args: mod_flags.clone(),
                key,
                runtime: false,
            });
        }
        let entry_code = &sp.entry;
        let entry_key = cache.as_ref().map(|_| {
            cache::hash_parts(&[
                b"quill-entry-v1",
                cc_id.as_bytes(),
                mod_flags_key.as_bytes(),
                RT_H.as_bytes(),
                sp.shared.as_bytes(),
                entry_code.as_bytes(),
            ])
        });
        jobs.push(CompileJob {
            src: rt_tmp_dir.join("quill_entry.c"),
            obj: entry_obj.clone().unwrap(),
            args: mod_flags.clone(),
            key: entry_key,
            runtime: false,
        });
        let total_jobs = jobs.len();
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(total_jobs);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let hits = std::sync::atomic::AtomicUsize::new(0);
        let results: Vec<std::sync::Mutex<Result<(), String>>> =
            (0..total_jobs).map(|_| std::sync::Mutex::new(Ok(()))).collect();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= jobs.len() {
                        break;
                    }
                    let job = &jobs[i];
                    if let (Some(c), Some(k)) = (cache.as_ref(), job.key.as_deref()) {
                        if c.get(k, &job.obj) {
                            hits.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    let out = Command::new(&cc)
                        .args(&job.args)
                        .arg("-c")
                        .arg(&job.src)
                        .arg("-o")
                        .arg(&job.obj)
                        .arg(format!("-I{}", rt_tmp_dir.display()))
                        .output();
                    match out {
                        Ok(o) if o.status.success() => {
                            if let (Some(c), Some(k)) = (cache.as_ref(), job.key.as_deref()) {
                                c.put(k, &job.obj);
                            }
                        }
                        Ok(o) => {
                            *results[i].lock().unwrap() = Err(String::from_utf8_lossy(&o.stderr).into_owned());
                        }
                        Err(e) => {
                            *results[i].lock().unwrap() = Err(format!("\0spawn\0{}", e));
                        }
                    }
                });
            }
        });
        let hit_count = hits.load(Ordering::Relaxed);
        for (job, r) in jobs.iter().zip(results.into_iter()) {
            let r = r.into_inner().unwrap();
            if let Err(msg) = r {
                if job.runtime {
                    if let Some(e) = msg.strip_prefix("\0spawn\0") {
                        eprintln!("error: cannot run C compiler '{}': {}", cc, e);
                    } else {
                        eprintln!("error: failed to compile runtime with {}:\n{}", cc, msg);
                    }
                } else {
                    eprintln!("error: C backend failed (this is a compiler bug):\n{}", msg);
                }
                return Err(1);
            }
        }
        prof::report("backend_compile", t_backend);
        prof::report_count("cache_hits", hit_count, total_jobs);
    } else {
        let t_rt = std::time::Instant::now();
        let mut rt_cmd = Command::new(&cc);
        rt_cmd
            .args(&rt_flags)
            .arg("-c")
            .arg(&rt_c)
            .arg("-o")
            .arg(&rt_o)
            .arg(format!("-I{}", rt_tmp_dir.display()));
        let out = rt_cmd.output();
        let ok = match out {
            Ok(o) if o.status.success() => true,
            Ok(o) => {
                eprintln!("error: failed to compile runtime with {}:\n{}", cc, String::from_utf8_lossy(&o.stderr));
                false
            }
            Err(e) => {
                eprintln!("error: cannot run C compiler '{}': {}", cc, e);
                false
            }
        };
        if !ok {
            return Err(1);
        }
        prof::report("runtime_cc_compile", t_rt);
    }
    let t_rt_sym = std::time::Instant::now();
    if let Err(e) = check_runtime_symbol_collisions(&cc, &rt_o, &exported_names) {
        eprintln!("error[E032]: {}", e);
        return Err(1);
    }
    prof::report("runtime_symbol_check", t_rt_sym);
    let t_cc_link = std::time::Instant::now();
    let bin_name = if cfg!(windows) { format!("{}.exe", stem) } else { stem.to_string() };
    let bin = cache.join(&bin_name);
    // GCC's default LTO jobs are serial with many partitions; parallel LTO
    // only pays off when there are enough CPUs to hide the link cost.
    let parallel_lto = (flags.release || default_lto)
        && cc_is_gcc(&cc)
        && std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) >= 4;
    let mut cmd = Command::new(&cc);
    cmd.arg("-std=c11").arg(opt);
    if flags.debug {
        cmd.arg("-g");
    }
    if flags.release || default_lto {
        if thin_lto {
            cmd.arg("-flto=thin");
        } else if parallel_lto {
            cmd.arg("-flto=auto").arg("-flto-partition=max");
        } else {
            cmd.arg("-flto");
        }
    }
    if flags.release {
        cmd.arg("-DNDEBUG");
    }
    if flags.native {
        cmd.arg("-march=native");
    }
    if !cfg!(windows) {
        cmd.arg("-pthread");
    }
    cmd.arg(format!("-I{}", rt_tmp_dir.display()));
    if incremental {
        for obj in &mod_objs {
            cmd.arg(obj);
        }
        if let Some(obj) = &entry_obj {
            cmd.arg(obj);
        }
    } else {
        cmd.arg(&gen_c_private);
    }
    cmd.arg(&rt_o);
    for l in &flags.link {
        if l.starts_with("-l") || l.starts_with('-') {
            cmd.arg(l);
        } else {
            cmd.arg(l);
        }
    }
    // Link into a temporary and rename so a concurrent reader never sees a
    // partially linked executable at the final path.
    if let Err(e) = verify_cache_dir(&cache, &cache_id) {
        eprintln!("error: {}", e);
        return Err(1);
    }
    let bin_tmp = tmp_path_for(&bin);
    cmd.arg("-o").arg(&bin_tmp);
    if !cfg!(windows) {
        // Drop unused DSOs (notably libm) so the loader doesn't map them at
        // startup; GNU ld only honors --as-needed on ELF hosts.
        if cfg!(target_os = "linux") {
            cmd.arg("-Wl,--as-needed");
        }
        cmd.arg("-lm");
    }
    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            let _ = fs::remove_file(&bin_tmp);
            eprintln!("error: cannot run C compiler '{}': {}", cc, e);
            return Err(1);
        }
    };
    if !out.status.success() {
        let _ = fs::remove_file(&bin_tmp);
        eprintln!("error: C backend failed (this is a compiler bug):\n{}", String::from_utf8_lossy(&out.stderr));
        return Err(1);
    }
    if is_symlink_path(&bin_tmp) {
        let _ = fs::remove_file(&bin_tmp);
        eprintln!("error: refusing symlinked build output {}", bin_tmp.display());
        return Err(1);
    }
    if let Err(e) = verify_cache_dir(&cache, &cache_id) {
        let _ = fs::remove_file(&bin_tmp);
        eprintln!("error: {}", e);
        return Err(1);
    }
    if let Err(e) = fs::rename(&bin_tmp, &bin) {
        let _ = fs::remove_file(&bin_tmp);
        eprintln!("error: cannot write binary {}: {}", bin.display(), e);
        return Err(1);
    }
    if !flags.emit_c {
        if verify_cache_dir(&cache, &cache_id).is_ok() {
        let _ = fs::remove_file(&gen_c);
        }
    }
    prof::report("cc_compile_link", t_cc_link);
    prof::report("BUILD_TOTAL", t_total);
    if !quiet {
        println!("built {}", relative_path(&root, &bin.to_string_lossy()));
    }
    Ok(bin)
}

fn cmd_build(args: &[String], check_only: bool) -> i32 {
    let allowed: &[&str] = if check_only {
        &["--json"]
    } else {
        &["--json", "--release", "--native", "--debug", "-g", "--emit-c", "--cc", "--link"]
    };
    let flags = match parse_flags(args, false, allowed) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        eprintln!("error: no quill source file found (expected ./src/main.quill)");
        return 2;
    };
    if let Some(msg) = source_path_unsafe(&file, "read") {
        eprintln!("error: {}", msg);
        return 1;
    }
    // check only: lex+parse+HIR Passes 1-4 + independent verify_hir_post_m4 (no C emission)
    if check_only {
        let root_dir = if root.is_file() { root.parent().unwrap_or(&root).to_path_buf() } else { root.clone() };
        let loaded = match load_programs(&file, &root_dir) {
            Ok(l) => l,
            Err(errs) => {
                report_errors(&errs, &file.to_string_lossy(), flags.json);
                return 1;
            }
        };
        let root_f = loaded
            .iter()
            .find(|(m, _, _)| m.is_empty())
            .map(|(_, _, f)| f.clone())
            .unwrap_or_else(|| file.to_string_lossy().to_string());
        let inputs = hir::ModuleInput::from_loaded(&loaded);
        let (prog, errs) = hir::lower_check_and_analyze(&inputs);
        if !errs.is_empty() {
            report_errors(&errs, &root_f, flags.json);
            return 1;
        }
        if let Err(verrs) = hir::verify::verify_hir_post_m4(&prog) {
            let ice_diags: Vec<Diagnostic> =
                verrs.iter().map(|e| e.to_diagnostic(&root_f)).collect();
            report_errors(&ice_diags, &root_f, flags.json);
            return 1;
        }
        if env::var("QUILL_DUMP_HIR").as_deref() == Ok("1") {
            eprint!("{}", prog.dump_headers());
        }
        if !flags.json {
            println!("ok");
        }
        return 0;
    }
    if let Some(msg) = build_root_unsafe(&root) {
        eprintln!("error: {}", msg);
        return 1;
    }
    match build_binary(&file, &root, &flags, false, None) {
        Ok(_) => 0,
        Err(c) => c,
    }
}

fn cmd_run(args: &[String]) -> i32 {
    let flags = match parse_flags(
        args,
        true,
        &["--json", "--release", "--native", "--debug", "-g", "--emit-c", "--cc", "--link"],
    ) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        eprintln!("error: no quill source file found (expected ./src/main.quill)");
        return 2;
    };
    if let Some(msg) = source_path_unsafe(&file, "read") {
        eprintln!("error: {}", msg);
        return 1;
    }
    // program arguments come after `--`
    let mut prog_args: Vec<String> = Vec::new();
    let mut in_rest = false;
    for a in args {
        if in_rest {
            prog_args.push(a.clone());
        } else if a == "--" {
            in_rest = true;
        }
    }
    let quiet_flags = Flags { json: flags.json, full: flags.full, check: false, release: flags.release, native: flags.native, debug: flags.debug, deny_warnings: flags.deny_warnings, emit_c: flags.emit_c, cc: flags.cc.clone(), link: flags.link.clone(), rest: vec![] };
    if let Some(msg) = build_root_unsafe(&root) {
        eprintln!("error: {}", msg);
        return 1;
    }
    let bin = match build_binary(&file, &root, &quiet_flags, true, None) {
        Ok(b) => b,
        Err(c) => return c,
    };
    match Command::new(&bin).args(&prog_args).status() {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("error: cannot run '{}': {}", bin.display(), e);
            1
        }
    }
}

fn collect_test_files(root: &Path, target: Option<&Path>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut add_dir = |dir: &Path| {
        if let Ok(rd) = fs::read_dir(dir) {
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            entries.sort();
            for p in entries {
                if p.is_dir() {
                    if let Ok(rd2) = fs::read_dir(&p) {
                        let mut sub: Vec<PathBuf> = rd2.filter_map(|e| e.ok().map(|e| e.path())).collect();
                        sub.sort();
                        for q in sub {
                            if q.extension().and_then(|s| s.to_str()) == Some("quill")
                                && !q.file_name().and_then(|s| s.to_str()).map(|s| s.starts_with(".quill_test_")).unwrap_or(false)
                            {
                                files.push(q);
                            }
                        }
                    }
                } else if p.extension().and_then(|s| s.to_str()) == Some("quill")
                    && !p.file_name().and_then(|s| s.to_str()).map(|s| s.starts_with(".quill_test_")).unwrap_or(false)
                {
                    files.push(p);
                }
            }
        }
    };
    if let Some(t) = target {
        if t.is_dir() {
            add_dir(t);
        } else if t.exists() {
            // Explicit non-directory targets (including FIFOs/devices) go
            // through the safe source reader so it can refuse them.
            files.push(t.to_path_buf());
        }
        return files;
    }
    let tests = root.join("tests");
    if tests.is_dir() {
        add_dir(&tests);
    }
    files
}

/// How the test harness treats a zero-arg `test_*` function's return type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestSig {
    /// Returns unit (`()` or no return type): called as a statement.
    Unit,
    /// Returns `Result[(), str]`: `Ok` passes, `Err(msg)` panics with `msg`.
    ResultUnitStr,
    /// Any other return type: never silently discarded; the harness fails.
    Unsupported,
}

/// Classify a `test_*` return type against the supported harness policy:
/// only `()` and `Result[(), str]` are supported.
fn classify_test_ret(ret: &Ty) -> TestSig {
    if *ret == Ty::Unit {
        TestSig::Unit
    } else if matches!(
        ret,
        Ty::Named { name, args, .. }
            if name == "Result"
                && args.len() == 2
                && args[0] == Ty::Unit
                && args[1] == Ty::Str
    ) {
        TestSig::ResultUnitStr
    } else {
        TestSig::Unsupported
    }
}

/// Names of zero-argument, non-exported `test_*` functions whose return type
/// is not supported by the test harness (supported: `()` and
/// `Result[(), str]`). Returns an empty list when `src` fails to parse or
/// defines its own `main` (the harness transforms neither).
fn unsupported_test_fns(file: &Path, src: &str) -> Vec<String> {
    let prog = match lex_and_parse(src, &file.to_string_lossy()) {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    if prog.fns.iter().any(|f| f.name == "main") {
        return Vec::new();
    }
    prog.fns
        .iter()
        .filter(|f| f.name.starts_with("test_") && f.params.is_empty() && !f.export)
        .filter(|f| matches!(classify_test_ret(&f.ret), TestSig::Unsupported))
        .map(|f| f.name.clone())
        .collect()
}

fn test_source_for(file: &Path, src: &str) -> String {
    // If the file has no main, append a main that calls every zero-arg `test_*` function.
    let prog = match lex_and_parse(src, &file.to_string_lossy()) {
        Ok(p) => p,
        Err(_) => return src.to_string(),
    };
    let has_main = prog.fns.iter().any(|f| f.name == "main");
    if has_main {
        return src.to_string();
    }
    let tests: Vec<(&str, TestSig)> = prog
        .fns
        .iter()
        .filter(|f| f.name.starts_with("test_") && f.params.is_empty() && !f.export)
        .map(|f| (f.name.as_str(), classify_test_ret(&f.ret)))
        .collect();
    let mut out = String::from(src);
    out.push_str("\nfn main() {\n");
    for (t, sig) in tests {
        match sig {
            TestSig::ResultUnitStr => {
                out.push_str(&format!(
                    "    match {}() {{\n        Ok(_) => {{}},\n        Err(msg) => {{ panic(msg); }},\n    }}\n",
                    t
                ));
            }
            TestSig::Unit => {
                out.push_str(&format!("    {}();\n", t));
            }
            TestSig::Unsupported => {
                // Fail loudly instead of discarding a non-unit/unsupported
                // return value and reporting the test as passing.
                out.push_str(&format!(
                    "    panic(\"quill test: unsupported return type for {}; use () or Result[(), str]\");\n",
                    t
                ));
            }
        }
    }
    out.push_str("}\n");
    out
}

// Collapse `.` and `..` textually (no filesystem access) so a rejected
// `link/../file` is reported by its in-project name instead of leaking `..`.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

pub(crate) fn relative_path(root: &Path, file: &str) -> String {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root_abs = if root.as_os_str().is_empty() {
        cwd.clone()
    } else if root.is_absolute() {
        root.to_path_buf()
    } else {
        cwd.join(root)
    };
    let root_c = fs::canonicalize(&root_abs).unwrap_or_else(|_| root_abs.clone());
    let raw = Path::new(file);
    let abs0 = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    };
    // Keep the lexical path when it is already under the project so a
    // rejected symlink is reported by its in-project name, not its target.
    // The textually normalized form goes first so `link/../file` never emits
    // `../outside/file`.
    let lexical = [lexical_normalize(&abs0), abs0.clone()].iter().find_map(|cand| {
        cand.strip_prefix(&root_abs)
            .or_else(|_| cand.strip_prefix(&root_c))
            .ok()
            .filter(|r| !r.components().any(|c| matches!(c, Component::ParentDir)))
            .map(|r| r.to_path_buf())
    });
    let rel = match lexical {
        Some(r) => r,
        None => {
            let abs = fs::canonicalize(&abs0).unwrap_or(abs0);
            match abs.strip_prefix(&root_c) {
                Ok(r) => r.to_path_buf(),
                Err(_) => {
                    let ac: Vec<_> = abs.components().collect();
                    let rc: Vec<_> = root_c.components().collect();
                    let common = ac.iter().zip(&rc).take_while(|(a, b)| a == b).count();
                    let mut out = PathBuf::new();
                    for _ in common..rc.len() {
                        out.push("..");
                    }
                    for c in &ac[common..] {
                        out.push(c.as_os_str());
                    }
                    if out.as_os_str().is_empty() {
                        abs.file_name().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
                    } else {
                        out
                    }
                }
            }
        }
    };
    let mut s = rel.to_string_lossy().replace('\\', "/");
    // Defensive clamp: never emit an absolute, drive-prefixed or verbatim path.
    if s.starts_with('/')
        || s.starts_with('\\')
        || (s.len() >= 2 && s.as_bytes()[1] == b':')
    {
        s = raw
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
    }
    if s.is_empty() { ".".to_string() } else { s }
}

fn test_result_json(file: &str, status: &str, tests: usize, message: Option<&str>) -> String {
    let mut s = format!(
        "{{\"file\":\"{}\",\"status\":\"{}\",\"tests\":{}",
        jstr(file),
        status,
        tests
    );
    if let Some(m) = message {
        s.push_str(&format!(",\"message\":\"{}\"", jstr(m)));
    }
    s.push('}');
    s
}

fn cmd_test(args: &[String]) -> i32 {
    let flags = match parse_flags(args, false, &["--json", "--cc", "--link"]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let target = flags.rest.first().map(PathBuf::from);
    let target_ref = target.as_ref().map(|p| p.as_path());
    let fallback = find_root();
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let target_abs = target_ref.map(|p| {
        if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) }
    });
    let root = match target_abs.as_deref() {
        Some(abs) => {
            let start = if abs.is_dir() { abs.to_path_buf() } else { abs.parent().unwrap_or(abs).to_path_buf() };
            let mut cur = start.clone();
            let mut found = None;
            loop {
                if project_anchor_ok(&cur) {
                    found = Some(cur.to_path_buf());
                    break;
                }
                match cur.parent() {
                    Some(p) => cur = p.to_path_buf(),
                    None => break,
                }
            }
            let fallback_root = if abs.is_dir() && project_candidate_safe(&start) { start.clone() } else { fallback };
            found.unwrap_or(fallback_root)
        }
        None => fallback,
    };
    let mut files = collect_test_files(&root, target_ref);
    if files.is_empty() && target_ref.is_none() {
        // single-file test mode: find src/main.quill and run its test_* functions
        let entry = root.join("src").join("main.quill");
        if entry.exists() {
            files.push(entry);
        }
    }
    if files.is_empty() {
        let msg = match target_ref {
            Some(t) if !t.exists() => format!("no tests found: '{}' does not exist", t.display()),
            Some(t) => format!("no tests found in '{}'", t.display()),
            None => "no tests found (looked in ./tests)".to_string(),
        };
        if flags.json {
            let file = target_ref.map(|t| t.to_string_lossy().to_string()).unwrap_or_else(|| "tests".to_string());
            let row = test_result_json(&file, "fail", 0, Some(&msg));
            println!(
                "{{\"schema\":\"quill-test/1\",\"passed\":0,\"failed\":1,\"skipped\":0,\"tests\":0,\"results\":[{}]}}",
                row
            );
        } else {
            eprintln!("error: {}", msg);
        }
        return 2;
    }
    let legacy = env::var("QUILL_BACKEND").as_deref() == Ok("legacy");
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut total_tests = 0usize;
    let mut results: Vec<String> = Vec::new();
    for f in &files {
        let rel = relative_path(&root, &f.to_string_lossy());
        // Test sources are source entries too: refuse symlinked files and
        // symlinked ancestors inside the owning project/cwd (BUILD3-04 class).
        if let Some(msg) = source_path_unsafe(f, "read") {
            failed += 1;
            let msg = msg.replace(&f.to_string_lossy().to_string(), &rel);
            let text = format!("{} ({})", rel, msg);
            results.push(test_result_json(&rel, "fail", 0, Some(&text)));
            if !flags.json {
                eprintln!("FAIL {}", text);
            }
            continue;
        }
        let src = match open_source_in_root(f, &root)
            .and_then(|mut opened| read_opened_source(&mut opened.file))
        {
            Ok(s) => s,
            Err(e) => {
                failed += 1;
                let msg = format!("cannot read: {}", e);
                results.push(test_result_json(&rel, "fail", 0, Some(&msg)));
                if !flags.json {
                    eprintln!("FAIL {} ({})", rel, msg);
                }
                continue;
            }
        };
        // The legacy backend predates Option/Result; tests that require them
        // are skipped instead of failing the whole legacy suite.
        if legacy && src.lines().take(3).any(|l| l.trim() == "// quill-test: hir-only") {
            skipped += 1;
            results.push(test_result_json(
                &rel,
                "skip",
                0,
                Some("HIR-only test; legacy backend lacks Option/Result"),
            ));
            if !flags.json {
                println!("skip {} (HIR-only test; legacy backend lacks Option/Result)", rel);
            }
            continue;
        }
        // A helper module (no `main`, no `test_*` functions) has nothing to
        // run. Report it as skipped instead of appending an empty main and
        // counting it as a passing test file.
        let test_info: Option<(bool, usize)> = lex_and_parse(&src, &f.to_string_lossy())
            .ok()
            .map(|p| {
                let has_main = p.fns.iter().any(|fun| fun.name == "main");
                let count = p
                    .fns
                    .iter()
                    .filter(|fun| fun.name.starts_with("test_") && fun.params.is_empty() && !fun.export)
                    .count();
                (has_main, count)
            });
        if let Some((false, 0)) = test_info {
            skipped += 1;
            results.push(test_result_json(&rel, "skip", 0, Some("no main or test_* functions")));
            if !flags.json {
                println!("skip {} (no main or test_* functions)", rel);
            }
            continue;
        }
        // Unsupported `test_*` return types are a harness error: refuse to
        // compile or run the file instead of silently ignoring the result.
        let unsupported = unsupported_test_fns(f, &src);
        if !unsupported.is_empty() {
            failed += 1;
            let count = test_info.map(|(_, n)| n).unwrap_or(0);
            let msg = format!(
                "unsupported test_* return type for {}; use () or Result[(), str]",
                unsupported.join(", ")
            );
            total_tests += count;
            results.push(test_result_json(&rel, "fail", count, Some(&msg)));
            if !flags.json {
                println!("FAIL {}: {}", rel, msg);
            }
            continue;
        }
        let transformed = test_source_for(f, &src);
        let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("test");
        // Compile next to the original file so relative `import`s resolve, with a
        // unique name so parallel or nested tests do not collide. The build root
        // stays the project root so tests can import `src/<module>.quill` and
        // share the project `.quill` cache like any other entry.
        let dir = f.parent().unwrap_or(Path::new(".")).to_path_buf();
        let tmp_stem = format!(".quill_test_{}_{}", stem, unique_suffix());
        let mut tmp = dir.join(format!("{}.quill", tmp_stem));
        let mut test_root = root.clone();
        // BUILD3-01: never write/delete through project-writable `.quill/tests`.
        // Fallback for a read-only source tree, or a test reached through a
        // symlink resolving outside the project root, uses a private temp dir
        // that is exclusively created and removed with this invocation.
        let dir_in_root = fs::canonicalize(&dir)
            .map(|d| path_within_root(&canonical_root(&root), &d))
            .unwrap_or(false);
        let mut fallback_guard: Option<TempDirGuard> = None;
        if !dir_in_root || write_new_private(&tmp, transformed.as_bytes()).is_err() {
            let fallback_dir = match make_private_temp_dir() {
                Ok(d) => d,
                Err(e) => {
                    failed += 1;
                    let msg = format!("cannot create private fallback dir: {}", e);
                    results.push(test_result_json(&rel, "fail", 0, Some(&msg)));
                    if !flags.json {
                        eprintln!("FAIL {} ({})", rel, msg);
                    }
                    continue;
                }
            };
            let fallback = fallback_dir.join(format!("{}.quill", tmp_stem));
            if let Err(e2) = write_new_private(&fallback, transformed.as_bytes()) {
                let _ = fs::remove_dir_all(&fallback_dir);
                failed += 1;
                let msg = format!("cannot write temp test: {}", e2);
                results.push(test_result_json(&rel, "fail", 0, Some(&msg)));
                if !flags.json {
                    eprintln!("FAIL {} ({})", rel, msg);
                }
                continue;
            }
            tmp = fallback;
            test_root = fallback_dir.clone();
            fallback_guard = Some(TempDirGuard { path: fallback_dir });
        }
        let quiet_flags = Flags { json: false, full: flags.full, check: false, release: false, native: flags.native, debug: false, deny_warnings: false, emit_c: false, cc: flags.cc.clone(), link: flags.link.clone(), rest: vec![] };
        let test_count = test_info.map(|(_, n)| n).unwrap_or(0);
        let mut build_ctx = BuildCtx {
            display: rel.clone(),
            entry: fs::canonicalize(&tmp).unwrap_or_else(|_| tmp.clone()),
            first_error: None,
        };
        let build_result = build_binary(&tmp, &test_root, &quiet_flags, true, Some(&mut build_ctx));
        match build_result {
            Ok(bin) => {
                let out = Command::new(&bin).output();
                match out {
                    Ok(o) if o.status.success() => {
                        passed += 1;
                        total_tests += test_count;
                        results.push(test_result_json(&rel, "pass", test_count, None));
                        if !flags.json {
                            match test_info {
                                Some((false, n)) => println!(
                                    "ok   {} ({} test{})",
                                    rel,
                                    n,
                                    if n == 1 { "" } else { "s" }
                                ),
                                _ => println!("ok   {}", rel),
                            }
                        }
                    }
                    Ok(o) => {
                        failed += 1;
                        let stderr = String::from_utf8_lossy(&o.stderr);
                        let first = stderr.lines().next().unwrap_or("test binary failed").trim();
                        let msg = format!("tests failed (exit {}): {}", o.status.code().unwrap_or(-1), first);
                        total_tests += test_count;
                        results.push(test_result_json(&rel, "fail", test_count, Some(&msg)));
                        if !flags.json {
                            println!("FAIL {}", rel);
                            for line in stderr.lines() {
                                println!("     {}", line);
                            }
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        let msg = format!("cannot run test binary: {}", e);
                        total_tests += test_count;
                        results.push(test_result_json(&rel, "fail", test_count, Some(&msg)));
                        if !flags.json {
                            println!("FAIL {} ({})", rel, msg);
                        }
                    }
                }
            }
            Err(code) => {
                failed += 1;
                let msg = match &build_ctx.first_error {
                    Some(first) => format!("build failed: {}", first),
                    None => format!("build failed (code {})", code),
                };
                total_tests += test_count;
                results.push(test_result_json(&rel, "fail", test_count, Some(&msg)));
                if !flags.json {
                    println!("FAIL {} ({})", rel, msg);
                }
            }
        }
        let _ = fs::remove_file(&tmp);
        let bin_name = if cfg!(windows) { format!("{}.exe", tmp_stem) } else { tmp_stem.clone() };
        let _ = fs::remove_file(test_root.join(".quill").join(&bin_name));
        drop(fallback_guard);
    }
    if flags.json {
        println!(
            "{{\"schema\":\"quill-test/1\",\"passed\":{},\"failed\":{},\"skipped\":{},\"tests\":{},\"results\":[{}]}}",
            passed,
            failed,
            skipped,
            total_tests,
            results.join(",")
        );
    } else if skipped > 0 {
        println!("\n{} passed, {} failed, {} skipped", passed, failed, skipped);
    } else {
        println!("\n{} passed, {} failed", passed, failed);
    }
    if failed > 0 { 1 } else { 0 }
}

fn fmt_target_still_safe(file: &Path, opened_md: &fs::Metadata) -> Result<(), String> {
    let rel = display_rel(file);
    let md = fs::symlink_metadata(file)
        .map_err(|e| format!("cannot inspect '{}': {}", rel, e))?;
    if md.file_type().is_symlink() {
        return Err(format!("refusing to format symbolic link '{}'", rel));
    }
    if !md.is_file() {
        return Err(format!("refusing to format non-regular file '{}'", rel));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.nlink() != 1 {
            return Err(format!("refusing to format hard-linked file '{}'", rel));
        }
        if md.dev() != opened_md.dev() || md.ino() != opened_md.ino() {
            return Err(format!("refusing to format changed target '{}'", rel));
        }
    }
    Ok(())
}

fn cmd_fmt(args: &[String]) -> i32 {
    let flags = match parse_flags(args, false, &["--json", "--check"]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        eprintln!("error: no quill source file found");
        return 2;
    };
    let proj = entry_project_root(&file, &root);
    let file_s = file.to_string_lossy().to_string();
    let rel = relative_path(&proj, &file_s);
    if file.extension().and_then(|s| s.to_str()) != Some("quill") {
        return report_io_error(&file_s, format!("refusing to format non-Quill file '{}'", rel), flags.json);
    }
    if let Some(msg) = fmt_target_unsafe(&file) {
        return report_io_error(&file_s, msg, flags.json);
    }
    let mut opened = match open_source_in_root(&file, &proj) {
        Ok(o) => o,
        Err(e) => {
            return report_io_error(&file_s, format!("cannot read {}: {}", rel, e), flags.json);
        }
    };
    let opened_md = match opened.file.metadata() {
        Ok(m) => m,
        Err(e) => {
            return report_io_error(&file_s, format!("cannot read {}: {}", rel, e), flags.json);
        }
    };
    let src = match read_opened_source(&mut opened.file) {
        Ok(s) => s,
        Err(e) => {
            return report_io_error(&file_s, format!("cannot read {}: {}", rel, e), flags.json);
        }
    };
    if let Err(errs) = lex_and_parse(&src, &file_s) {
        report_errors(&errs, &file_s, flags.json);
        return 1;
    }
    let formatted = fmt::format_source(&src);
    let changed = formatted != src;
    let mut written = false;
    if flags.check {
        if flags.json {
            println!(
                "{{\"schema\":\"quill-fmt/1\",\"file\":\"{}\",\"changed\":{},\"written\":false}}",
                jstr(&rel),
                changed
            );
        } else if changed {
            println!("would format {}", rel);
        } else {
            println!("ok {}", rel);
        }
        return if changed { 1 } else { 0 };
    }
    if changed {
        if let Err(e) = fmt_target_still_safe(&file, &opened_md) {
            return report_io_error(&file_s, e, flags.json);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if opened_md.permissions().mode() & 0o200 == 0 {
                return report_io_error(&file_s, format!("cannot write {}: permission denied", rel), flags.json);
            }
        }
        #[cfg(not(unix))]
        if opened_md.permissions().readonly() {
            return report_io_error(&file_s, format!("cannot write {}: permission denied", rel), flags.json);
        }
        #[cfg(unix)]
        let perms = {
            use std::os::unix::fs::PermissionsExt;
            Some(fs::Permissions::from_mode(opened_md.permissions().mode() & 0o7777))
        };
        #[cfg(not(unix))]
        let perms = Some(opened_md.permissions());
        #[cfg(unix)]
        let write_path = opened.real.as_path();
        #[cfg(not(unix))]
        let write_path = file.as_path();
        if let Err(e) =
            write_atomic_mode_checked(write_path, formatted.as_bytes(), perms, Some(&opened_md))
        {
            return report_io_error(&file_s, format!("cannot write {}: {}", rel, e), flags.json);
        }
        written = true;
    }
    if flags.json {
        println!(
            "{{\"schema\":\"quill-fmt/1\",\"file\":\"{}\",\"changed\":{},\"written\":{}}}",
            jstr(&rel),
            changed,
            written
        );
    } else {
        if changed {
            println!("formatted {}", rel);
        } else {
            println!("ok {}", rel);
        }
    }
    0
}

fn cmd_symbols(args: &[String]) -> i32 {
    let flags = match parse_flags(args, false, &["--json"]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        eprintln!("error: no quill source file found");
        return 2;
    };
    if let Some(msg) = source_path_unsafe(&file, "read") {
        eprintln!("error: {}", msg);
        return 1;
    }
    let root_dir = if root.is_file() { root.parent().unwrap_or(&root).to_path_buf() } else { root };
    let proj = entry_project_root(&file, &root_dir);
    match load_programs(&file, &root_dir) {
        Ok(loaded) => {
            println!("{}", symbols_json(&loaded, &proj));
            0
        }
        Err(errs) => {
            report_errors(&errs, &file.to_string_lossy(), flags.json);
            1
        }
    }
}

fn cmd_ast(args: &[String]) -> i32 {
    let flags = match parse_flags(args, false, &["--json", "--full"]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        eprintln!("error: no quill source file found");
        return 2;
    };
    let file_s = file.to_string_lossy().to_string();
    if let Some(msg) = source_path_unsafe(&file, "read") {
        return report_io_error(&file_s, msg, flags.json);
    }
    let proj = entry_project_root(&file, &root);
    let src = match read_source_in_root(&file, &proj) {
        Ok((_real, src)) => src,
        Err(e) => {
            return report_io_error(
                &file_s,
                format!("cannot read {}: {}", relative_path(&proj, &file_s), e),
                flags.json,
            );
        }
    };
    let prog = match lex_and_parse(&src, &file_s) {
        Ok(p) => p,
        Err(errs) => {
            report_errors(&errs, &file_s, flags.json);
            return 1;
        }
    };
    if flags.full {
        println!("{}", ast_json_full(&prog));
    } else {
        println!("{}", ast_json(&prog));
    }
    0
}

pub(crate) const SKILL_MAIN: &str = include_str!("../skills/quill/SKILL.md");
const SKILL_CLI: &str = include_str!("../skills/quill/references/cli.md");
const SKILL_MCP: &str = include_str!("../skills/quill/references/mcp.md");
const SKILL_ERRORS: &str = include_str!("../skills/quill/references/errors.md");
const SKILL_TESTING: &str = include_str!("../skills/quill/references/testing.md");
const SKILL_PROJECTS: &str = include_str!("../skills/quill/references/projects.md");
const SKILL_LANGUAGE: &str = include_str!("../docs/LANGUAGE_REFERENCE.md");

pub(crate) struct SkillReference {
    pub name: &'static str,
    pub path: &'static str,
    pub description: &'static str,
    pub content: &'static str,
}

pub(crate) const SKILL_REFS: &[SkillReference] = &[
    SkillReference {
        name: "cli",
        path: "references/cli.md",
        description: "Command reference, flags, JSON schemas and exit codes",
        content: SKILL_CLI,
    },
    SkillReference {
        name: "mcp",
        path: "references/mcp.md",
        description: "Read-only MCP server protocol, tools, limits and confinement",
        content: SKILL_MCP,
    },
    SkillReference {
        name: "errors",
        path: "references/errors.md",
        description: "Diagnostic and lint codes with fixes",
        content: SKILL_ERRORS,
    },
    SkillReference {
        name: "testing",
        path: "references/testing.md",
        description: "Writing and running tests, formatting and verification",
        content: SKILL_TESTING,
    },
    SkillReference {
        name: "projects",
        path: "references/projects.md",
        description: "Project layout, manifest, modules and build cache",
        content: SKILL_PROJECTS,
    },
    SkillReference {
        name: "language",
        path: "references/language.md",
        description: "Language reference: syntax, types, semantics and stdlib",
        content: SKILL_LANGUAGE,
    },
];

fn skill_refs_json() -> String {
    SKILL_REFS
        .iter()
        .map(|r| {
            format!(
                "{{\"name\":\"{}\",\"path\":\"{}\",\"description\":\"{}\"}}",
                jstr(r.name),
                jstr(r.path),
                jstr(r.description)
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn skills_list_json() -> String {
    format!(
        "{{\"schema\":\"quill-skills/1\",\"ok\":true,\"skill\":\"quill\",\"reference\":\"list\",\"path\":\"SKILL.md\",\"references\":[{}]}}",
        skill_refs_json()
    )
}

pub(crate) fn skill_main_json() -> String {
    format!(
        "{{\"schema\":\"quill-skills/1\",\"ok\":true,\"skill\":\"quill\",\"reference\":\"main\",\"path\":\"SKILL.md\",\"references\":[{}],\"content\":\"{}\"}}",
        skill_refs_json(),
        jstr(SKILL_MAIN)
    )
}

pub(crate) fn skill_ref_json(r: &SkillReference) -> String {
    format!(
        "{{\"schema\":\"quill-skills/1\",\"ok\":true,\"skill\":\"quill\",\"reference\":\"{}\",\"path\":\"{}\",\"references\":[{}],\"content\":\"{}\"}}",
        jstr(r.name),
        jstr(r.path),
        skill_refs_json(),
        jstr(r.content)
    )
}

pub(crate) fn resolve_skill_ref(arg: &str) -> Option<&'static SkillReference> {
    let name = arg
        .strip_prefix("references/")
        .unwrap_or(arg)
        .strip_suffix(".md")
        .unwrap_or(arg.strip_prefix("references/").unwrap_or(arg));
    SKILL_REFS.iter().find(|r| r.name == name)
}

fn cmd_skills(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let mut pos: Vec<&str> = Vec::new();
    for a in args {
        if a == "--json" {
            continue;
        } else if a.starts_with('-') {
            let msg = format!("unknown flag '{}' for quill skills", a);
            if json {
                println!("{{\"schema\":\"quill-skills/1\",\"ok\":false,\"error\":\"{}\"}}", jstr(&msg));
            } else {
                eprintln!("error: {}", msg);
            }
            return 2;
        } else {
            pos.push(a.as_str());
        }
    }
    if pos.len() > 1 {
        let msg = "usage: quill skills [list | cli|mcp|errors|testing|projects|language] [--json]".to_string();
        if json {
            println!("{{\"schema\":\"quill-skills/1\",\"ok\":false,\"error\":\"{}\"}}", jstr(&msg));
        } else {
            eprintln!("{}", msg);
        }
        return 2;
    }
    let arg = pos.first().copied().unwrap_or("main");
    if arg == "list" {
        if json {
            println!("{}", skills_list_json());
        } else {
            println!("quill\tSKILL.md\tBundled Quill agent skill");
            for r in SKILL_REFS {
                println!("{}\t{}\t{}", r.name, r.path, r.description);
            }
        }
        return 0;
    }
    if arg == "main" || arg == "SKILL.md" {
        if json {
            println!("{}", skill_main_json());
        } else {
            print!("{}", SKILL_MAIN);
        }
        return 0;
    }
    match resolve_skill_ref(arg) {
        Some(r) => {
            if json {
                println!("{}", skill_ref_json(r));
            } else {
                print!("{}", r.content);
            }
            0
        }
        None => {
            let msg = format!(
                "unknown skill reference '{}' (expected list, cli, mcp, errors, testing, projects or language)",
                arg
            );
            if json {
                println!("{{\"schema\":\"quill-skills/1\",\"ok\":false,\"error\":\"{}\"}}", jstr(&msg));
            } else {
                eprintln!("error: {}", msg);
            }
            2
        }
    }
}

pub(crate) fn diagnostic_json(d: &Diagnostic, fallback: &str, root: &Path) -> String {
    let f = if d.file.is_empty() {
        fallback.to_string()
    } else {
        relative_path(root, &d.file)
    };
    let mut s = format!(
        "{{\"code\":\"{}\",\"severity\":\"error\",\"file\":\"{}\",\"line\":{},\"col\":{},\"message\":\"{}\"",
        d.code,
        jstr(&f),
        d.span.line,
        d.span.col,
        jstr(&d.msg)
    );
    if let Some(h) = &d.hint {
        s.push_str(&format!(",\"hint\":\"{}\"", jstr(h)));
    }
    s.push('}');
    s
}

pub(crate) fn lint_json_relative(l: &lint::Lint, root: &Path) -> String {
    let mut s = format!(
        "{{\"code\":\"{}\",\"severity\":\"warning\",\"file\":\"{}\",\"line\":{},\"col\":{},\"message\":\"{}\"",
        l.code,
        jstr(&relative_path(root, &l.file)),
        l.span.line,
        l.span.col,
        jstr(&l.msg)
    );
    if let Some(h) = l.hint() {
        s.push_str(&format!(",\"hint\":\"{}\"", jstr(h)));
    }
    s.push('}');
    s
}

pub(crate) fn diagnostics_report_json(
    command: &str,
    entry: &str,
    root: &Path,
    errors: &[Diagnostic],
    warnings: &[lint::Lint],
) -> String {
    let mut ds: Vec<String> = errors
        .iter()
        .map(|d| diagnostic_json(d, entry, root))
        .collect();
    ds.extend(warnings.iter().map(|l| lint_json_relative(l, root)));
    format!(
        "{{\"schema\":\"quill-diagnostics/1\",\"command\":\"{}\",\"ok\":{},\"entry\":\"{}\",\"errors\":{},\"warnings\":{},\"diagnostics\":[{}]}}",
        command,
        errors.is_empty(),
        jstr(entry),
        errors.len(),
        warnings.len(),
        ds.join(",")
    )
}

// Open the manifest through the shared single-open source helper: rejects
// symlinks, FIFOs/devices, hard links and oversized files, and on Linux
// verifies the open fd stays inside the project root.
fn open_manifest(path: &Path, root: &Path) -> Option<fs::File> {
    open_source_in_root(path, root).ok().map(|o| o.file)
}

pub(crate) fn manifest_meta(root: &Path) -> (String, String) {
    let mut name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("quill")
        .to_string();
    let mut version = "0.1.0".to_string();
    let manifest = root.join("quill.toml");
    // Manifest metadata is optional, but a symlinked or non-regular manifest
    // must never make a tool read outside the workspace (or block on a FIFO).
    if let Some(mut handle) = open_manifest(&manifest, root) {
        if let Ok(toml) = read_opened_source(&mut handle) {
            let mut in_pkg = false;
            for line in toml.lines() {
                let t = line.trim();
                if t.starts_with('[') {
                    in_pkg = t == "[package]";
                    continue;
                }
                if in_pkg {
                    if let Some(v) = t.strip_prefix("name").and_then(|x| x.trim_start().strip_prefix('=')) {
                        if let Some(s) = v.trim().strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
                            name = s.to_string();
                        }
                    } else if let Some(v) = t.strip_prefix("version").and_then(|x| x.trim_start().strip_prefix('=')) {
                        if let Some(s) = v.trim().strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
                            version = s.to_string();
                        }
                    }
                }
            }
        }
    }
    (name, version)
}

fn list_project_quill_files(root: &Path, sub: &str) -> Vec<String> {
    let mut out = Vec::new();
    let base = root.join(sub);
    if is_symlink_path(&base) {
        return out;
    }
    let mut stack = vec![base];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries.into_iter().rev() {
            if is_symlink_path(&p) {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|s| s.to_str()) == Some("quill") {
                // Never list a source that the single-open reader rejects
                // (symlink/hard link/FIFO/outside the project root).
                if open_source_in_root(&p, root).is_ok() {
                    out.push(relative_path(root, &p.to_string_lossy()));
                }
            }
        }
    }
    out.sort();
    out
}

fn context_module_json(
    module: &str,
    file: &str,
    prog: &Program,
    lines: usize,
) -> String {
    let imports: Vec<String> = prog
        .imports
        .iter()
        .map(|(path, alias, _)| format!("{{\"path\":\"{}\",\"alias\":\"{}\"}}", jstr(path), jstr(alias)))
        .collect();
    let fns: Vec<String> = prog
        .fns
        .iter()
        .map(|f| {
            let params: Vec<String> = f
                .params
                .iter()
                .map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":\"{}\"}}", jstr(n), jstr(&format!("{}", t))))
                .collect();
            format!(
                "{{\"name\":\"{}\",\"line\":{},\"export\":{},\"params\":[{}],\"ret\":\"{}\",\"requires\":{},\"ensures\":{},\"has_body\":{}}}",
                jstr(&f.name),
                f.span.line,
                f.export,
                params.join(","),
                jstr(&format!("{}", f.ret)),
                f.requires.len(),
                f.ensures.len(),
                f.body.is_some()
            )
        })
        .collect();
    let structs: Vec<String> = prog
        .structs
        .iter()
        .map(|s| {
            let fields: Vec<String> = s
                .fields
                .iter()
                .map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":\"{}\"}}", jstr(n), jstr(&format!("{}", t))))
                .collect();
            format!(
                "{{\"name\":\"{}\",\"line\":{},\"fields\":[{}]}}",
                jstr(&s.name),
                s.span.line,
                fields.join(",")
            )
        })
        .collect();
    let enums: Vec<String> = prog
        .enums
        .iter()
        .map(|e| {
            let variants: Vec<String> = e
                .variants
                .iter()
                .map(|v| format!("\"{}\"", jstr(&v.name)))
                .collect();
            format!(
                "{{\"name\":\"{}\",\"line\":{},\"variants\":[{}]}}",
                jstr(&e.name),
                e.span.line,
                variants.join(",")
            )
        })
        .collect();
    format!(
        "{{\"module\":\"{}\",\"file\":\"{}\",\"lines\":{},\"imports\":[{}],\"functions\":[{}],\"structs\":[{}],\"enums\":[{}]}}",
        jstr(if module.is_empty() { "::" } else { module }),
        jstr(file),
        lines,
        imports.join(","),
        fns.join(","),
        structs.join(","),
        enums.join(",")
    )
}

pub(crate) fn context_json(entry: &Path, root: &Path, loaded: &[(String, Program, String)]) -> String {
    let (name, version) = manifest_meta(root);
    let entry_rel = relative_path(root, &entry.to_string_lossy());
    let mut mods: Vec<String> = Vec::new();
    let (mut nf, mut ns, mut ne) = (0usize, 0usize, 0usize);
    for (m, prog, file) in loaded {
        // Re-open each module through the confined single-open helper; never
        // follow a path string that may have been swapped after loading.
        let raw_text = if file.is_empty() {
            String::new()
        } else {
            read_source_in_root(Path::new(file), root)
                .map(|(_, s)| s)
                .unwrap_or_default()
        };
        let lines = raw_text.lines().count();
        let raw_prog = lex_and_parse(&raw_text, file).ok();
        let p = raw_prog.as_ref().unwrap_or(prog);
        nf += p.fns.len();
        ns += p.structs.len();
        ne += p.enums.len();
        mods.push(context_module_json(m, &relative_path(root, file), p, lines));
    }
    let tests = list_project_quill_files(root, "tests");
    let examples = list_project_quill_files(root, "examples");
    format!(
        "{{\"schema\":\"quill-context/1\",\"ok\":true,\"project\":{{\"name\":\"{}\",\"version\":\"{}\",\"root\":\".\",\"entry\":\"{}\"}},\"counts\":{{\"modules\":{},\"functions\":{},\"structs\":{},\"enums\":{},\"tests\":{}}},\"modules\":[{}],\"tests\":[{}],\"examples\":[{}],\"commands\":{{\"check\":\"quill check --json [file]\",\"verify\":\"quill verify --json [file]\",\"test\":\"quill test\",\"format\":\"quill fmt --check [file]\",\"symbols\":\"quill symbols [file]\",\"ast\":\"quill ast [file]\",\"mcp\":\"quill mcp\"}}}}",
        jstr(&name),
        jstr(&version),
        jstr(&entry_rel),
        mods.len(),
        nf,
        ns,
        ne,
        tests.len(),
        mods.join(","),
        tests.iter().map(|s| format!("\"{}\"", jstr(s))).collect::<Vec<_>>().join(","),
        examples.iter().map(|s| format!("\"{}\"", jstr(s))).collect::<Vec<_>>().join(",")
    )
}

fn cmd_context(args: &[String]) -> i32 {
    let flags = match parse_flags(args, false, &["--json"]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}", e);
            return 2;
        }
    };
    let Some((file, root)) = resolve_entry(&flags.rest) else {
        if flags.json {
            eprintln!("error: no quill source file found");
        } else {
            eprintln!("error: no quill source file found");
        }
        return 2;
    };
    let root_dir = if root.is_file() { root.parent().unwrap_or(&root).to_path_buf() } else { root };
    let proj = entry_project_root(&file, &root_dir);
    let entry_rel = relative_path(&proj, &file.to_string_lossy());
    let diag_fail = |errs: &[Diagnostic]| -> i32 {
        if flags.json {
            println!("{}", diagnostics_report_json("context", &entry_rel, &proj, errs, &[]));
        } else {
            for e in errs {
                let ef = if e.file.is_empty() { entry_rel.clone() } else { relative_path(&proj, &e.file) };
                let mut d = e.clone();
                d.file = ef.clone();
                eprint!("{}", d.to_human(&ef));
            }
            eprintln!("{} error(s)", errs.len());
        }
        1
    };
    if let Some(msg) = source_path_unsafe(&file, "read") {
        let msg = msg.replace(&file.to_string_lossy().to_string(), &entry_rel);
        let d = Diagnostic {
            code: "E000",
            msg,
            span: lexer::Span { start: 0, end: 0, line: 1, col: 1 },
            hint: None,
            file: file.to_string_lossy().to_string(),
        };
        return diag_fail(&[d]);
    }
    let loaded = match load_programs(&file, &root_dir) {
        Ok(l) => l,
        Err(errs) => return diag_fail(&errs),
    };
    if flags.json {
        println!("{}", context_json(&file, &proj, &loaded));
    } else {
        let (name, version) = manifest_meta(&proj);
        println!("{} {} ({})", name, version, entry_rel);
        for (m, p, _) in &loaded {
            println!("  {}  {} fn, {} struct, {} enum", if m.is_empty() { "::" } else { m }, p.fns.len(), p.structs.len(), p.enums.len());
        }
    }
    0
}

fn jstr(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

pub(crate) fn ast_json(p: &Program) -> String {
    let mut out = String::from("{\"kind\":\"program\",");
    out.push_str("\"imports\":[");
    let imps: Vec<String> = p
        .imports
        .iter()
        .map(|(path, alias, _)| format!("{{\"path\":\"{}\",\"alias\":\"{}\"}}", jstr(path), jstr(alias)))
        .collect();
    out.push_str(&imps.join(","));
    out.push_str("],\"structs\":[");
    let sts: Vec<String> = p
        .structs
        .iter()
        .map(|s| {
            let fields: Vec<String> = s.fields.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":\"{}\"}}", jstr(n), jstr(&format!("{}", t)))).collect();
            format!("{{\"name\":\"{}\",\"line\":{},\"fields\":[{}]}}", jstr(&s.name), s.span.line, fields.join(","))
        })
        .collect();
    out.push_str(&sts.join(","));
    out.push_str("],\"enums\":[");
    let ens: Vec<String> = p
        .enums
        .iter()
        .map(|e| {
            let vs: Vec<String> = e.variants.iter().map(|v| format!("{{\"name\":\"{}\"}}", jstr(&v.name))).collect();
            format!("{{\"name\":\"{}\",\"line\":{},\"variants\":[{}]}}", jstr(&e.name), e.span.line, vs.join(","))
        })
        .collect();
    out.push_str(&ens.join(","));
    out.push_str("],\"functions\":[");
    let fns: Vec<String> = p
        .fns
        .iter()
        .map(|f| {
            let params: Vec<String> = f.params.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":\"{}\"}}", jstr(n), jstr(&format!("{}", t)))).collect();
            format!(
                "{{\"name\":\"{}\",\"line\":{},\"export\":{},\"params\":[{}],\"ret\":\"{}\",\"requires\":{},\"ensures\":{},\"has_body\":{}}}",
                jstr(&f.name),
                f.span.line,
                f.export,
                params.join(","),
                jstr(&format!("{}", f.ret)),
                f.requires.len(),
                f.ensures.len(),
                f.body.is_some()
            )
        })
        .collect();
    out.push_str(&fns.join(","));
    out.push_str("]}");
    out
}

#[cfg(test)]
mod fuzz_tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
            &xs[(self.next() as usize) % xs.len()]
        }
    }

    fn random_source(rng: &mut Rng) -> String {
        const FRAGS: &[&str] = &[
            "fn", "main", "(", ")", "{", "}", "let", "var", "x", "y", "=", "1", "2.5", "..", "..=",
            "match", "=>", ",", ";", "if", "else", "return", "struct", "enum", "import", "requires",
            "ensures", "extern", "while", "for", "in", "loop", "break", "continue", "[", "]", "\"s\"",
            "P", "E", "V", ".", "->", ":", "+", "-", "*", "/", "as", "int", "str", "true", "false",
            "requires { x >= 0 }", "ensures { result >= 1 }", "&", "|", "!", "?",
            "Option", "Result", "Some", "None", "Ok", "Err", "Option.Some", "Result.Err",
            "Some(", "Ok(",
        ];
        let mut s = String::new();
        let n = (rng.next() % 40) as usize;
        for _ in 0..n {
            s.push_str(rng.pick(FRAGS));
            s.push(' ');
        }
        s
    }

    #[test]
    fn ast_full_json_is_valid_for_control_chars() {
        let src = "fn main() {\n    let s = \"a\\x0cb\\0c\\u{1}\";\n    println(s.len());\n}\n";
        let prog = lex_and_parse(src, "t.quill").unwrap();
        let out = ast_json_full(&prog);
        assert!(!out.bytes().any(|b| b < 0x20), "raw control byte in JSON output");
        assert!(out.contains("\\u000c") && out.contains("\\u0000") && out.contains("\\u0001"));
    }

    #[test]
    fn non_finite_float_literal_is_rejected() {
        assert!(lex_and_parse("fn main() { let x = 1e400; }", "t.quill").is_err());
    }

    #[test]
    fn parser_depth_boundary_and_error_location() {
        // Moderate nesting must succeed even on the default 2 MiB debug test thread.
        let mod_src = format!("fn main() {{ let x = {}1{}; }}", "(".repeat(150), ")".repeat(150));
        assert!(lex_and_parse(&mod_src, "mod.quill").is_ok());

        // Full MAX_NESTING_DEPTH boundary check on an 8 MiB stack (matching OS main thread).
        let handle = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let max = parser::MAX_NESTING_DEPTH;
                // Just below limit (account for outer fn main() block = 1 depth)
                let ok_d = max - 2;
                let ok_src = format!("fn main() {{ let x = {}1{}; }}", "(".repeat(ok_d), ")".repeat(ok_d));
                let prog = lex_and_parse(&ok_src, "ok.quill").expect("below limit should parse");
                let _ = ast_json_full(&prog);
                let g = codegen::Gen::new();
                let (_c, errs) = g.generate(&[(String::new(), prog)], "");
                assert!(errs.is_empty(), "expected no codegen errors, got {}", errs.len());

                // Above limit: controlled E012 diagnostic with nonzero line/col
                let bad_d = max + 10;
                let bad_src = format!("fn main() {{\n    let x = {}1{};\n}}", "(".repeat(bad_d), ")".repeat(bad_d));
                let errs = lex_and_parse(&bad_src, "bad.quill").expect_err("above limit must fail");
                assert_eq!(errs[0].code, "E012");
                assert_eq!(errs[0].span.line, 2);
                assert!(errs[0].span.col > 0);
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn parser_deep_nesting_never_overflows() {
        let handle = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                for d in [500usize, 1000, 1500, 2000, 4000, 8000] {
                    let src = format!("fn main() {{ let x = {}1{} ; }}", "(".repeat(d), " + 1)".repeat(d));
                    let res = lex_and_parse(&src, "deep.quill");
                    if d < parser::MAX_NESTING_DEPTH - 1 {
                        assert!(res.is_ok(), "depth {} should parse", d);
                    } else {
                        let errs = res.expect_err(&format!("depth {} must return E012", d));
                        assert_eq!(errs[0].code, "E012", "depth {} error code", d);
                    }
                }
                // Flat binary chain, unary chain, nested blocks, else-if ladder, nested types, nested patterns
                let cases = [
                    format!("fn main() {{ let x = 1{}; }}", " + 1".repeat(4000)),
                    format!("fn main() {{ let x = {}1; }}", "-".repeat(4000)),
                    format!("fn main() {{ let x = {}true; }}", "!".repeat(4000)),
                    format!("fn main() {{ {} let x = 1; {} }}", "{".repeat(4000), "}".repeat(4000)),
                    format!("fn main() {{ {} }}", vec!["if false { let x = 1; }"; 4000].join(" else ")),
                    format!("fn f(x: {}int{}) {{}}\nfn main() {{}}", "[".repeat(4000), "]".repeat(4000)),
                    format!("fn f(x: {}int{}) {{}}\nfn main() {{}}", "Option[".repeat(4000), "]".repeat(4000)),
                    format!("fn main() {{ let x = {}1{}; }}", "[".repeat(4000), "]".repeat(4000)),
                    format!("fn id(x: int) -> int {{ return x; }}\nfn main() {{ let x = {}1{}; }}", "id(".repeat(4000), ")".repeat(4000)),
                    format!("fn main() {{ match 0 {{ {}1{} => 1, _ => 0 }}; }}", "A(".repeat(4000), ")".repeat(4000)),
                ];
                for (i, src) in cases.iter().enumerate() {
                    let errs = lex_and_parse(src, "deep_case.quill")
                        .expect_err(&format!("case {} must hit E012", i));
                    assert_eq!(errs[0].code, "E012", "case {} error code", i);
                }
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn parser_pratt_precedence_and_associativity() {
        // 1 + 2 * 3 => Add(1, Mul(2, 3))
        let p = lex_and_parse("fn main() { let x = 1 + 2 * 3; }", "p.quill").unwrap();
        let j = ast_json_full(&p);
        assert!(j.contains("\"op\":\"Add\""));
        assert!(j.contains("\"op\":\"Mul\""));
        let add_pos = j.find("\"op\":\"Add\"").unwrap();
        let mul_pos = j.find("\"op\":\"Mul\"").unwrap();
        assert!(add_pos < mul_pos, "Add must be root of 1 + 2 * 3");

        // 10 - 3 - 2 => Sub(Sub(10, 3), 2)
        let p = lex_and_parse("fn main() { let x = 10 - 3 - 2; }", "p.quill").unwrap();
        let j = ast_json_full(&p);
        assert!(j.contains("\"left\":{\"kind\":\"binary\",\"op\":\"Sub\""));

        // Non-associative comparisons: 1 < 2 < 3 and a && b == c == d must fail to parse
        assert!(lex_and_parse("fn main() { let x = 1 < 2 < 3; }", "p.quill").is_err());
        assert!(lex_and_parse("fn main() { let x = true && 1 == 1 == true; }", "p.quill").is_err());
        assert!(lex_and_parse("fn main() { let x = false || 1 < 2 == true; }", "p.quill").is_err());

        // Compound boolean + comparison + arithmetic
        assert!(lex_and_parse("fn main() { let x = 1 + 2 == 3 && 4 < 5 || false; }", "p.quill").is_ok());

        // Deep if-expression else-if ladder must hit E012 instead of overflowing
        let if_expr_src = format!(
            "fn main() {{ let x = {} else {{ 0 }}; }}",
            vec!["if false { 1 }"; 1000].join(" else ")
        );
        let handle = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let errs = lex_and_parse(&if_expr_src, "if_expr.quill").expect_err("deep if-expr must hit E012");
                assert_eq!(errs[0].code, "E012");
            })
            .unwrap();
        handle.join().unwrap();

        // i64::MIN literal still works
        assert!(lex_and_parse("fn main() { let x = -9223372036854775808; }", "p.quill").is_ok());
    }

    #[test]
    fn fuzz_frontend_never_panics() {
        let mut rng = Rng(0x9e3779b97f4a7c15);
        let mut parsed = 0usize;
        let mut accepted = 0usize;
        for _ in 0..20000 {
            let src = random_source(&mut rng);
            let Ok(prog) = lex_and_parse(&src, "fuzz.quill") else {
                continue;
            };
            parsed += 1;
            // Legacy backend must survive any parsable program.
            let g = codegen::Gen::new();
            let _ = g.generate(&[(String::new(), prog.clone())], "");
            // Default HIR pipeline: lower/check/analyze, independent verifiers
            // and C emission must survive every HIR-accepted program.
            let loaded = vec![(String::new(), prog, "fuzz.quill".to_string())];
            let inputs = crate::hir::ModuleInput::from_loaded(&loaded);
            let (hir_prog, diags) = crate::hir::lower_check_and_analyze(&inputs);
            if diags.is_empty() {
                accepted += 1;
                crate::hir::verify::verify_hir(&hir_prog)
                    .unwrap_or_else(|e| panic!("verify_hir failed for source:\n{}\n{:?}", src, e));
                crate::hir::verify::verify_hir_post_m4(&hir_prog).unwrap_or_else(|e| {
                    panic!("verify_hir_post_m4 failed for source:\n{}\n{:?}", src, e)
                });
                let (_, cerrs) = crate::codegen::hir_gen::generate_c(&hir_prog);
                assert!(cerrs.is_empty(), "hir_gen errors for source:\n{}\n{:?}", src, cerrs);
            }
        }
        assert!(parsed > 0, "fuzz corpus produced no parsable programs");
        assert!(
            accepted > 0,
            "fuzz corpus produced no HIR-accepted programs (parsed={})",
            parsed
        );
        eprintln!("fuzz_frontend: 20000 cases, {} parsed, {} accepted", parsed, accepted);
    }
}

/* ---------- full AST as JSON (AI-first tooling) ---------- */

fn ty_json(t: &ast::Ty) -> String {
    format!("\"{}\"", jstr(&format!("{}", t)))
}

fn span_json(sp: &lexer::Span) -> String {
    format!("\"start\":{},\"end\":{},\"line\":{},\"col\":{}", sp.start, sp.end, sp.line, sp.col)
}

fn expr_json(e: &ast::Expr) -> String {
    use ast::ExprKind::*;
    let head = match &e.kind {
        Int(v) => format!("\"kind\":\"int\",\"value\":{}", v),
        Float(v) => format!("\"kind\":\"float\",\"value\":{}", if v.is_finite() { v.to_string() } else { "null".to_string() }),
        Str(s) => format!("\"kind\":\"str\",\"value\":\"{}\"", jstr(s)),
        Bool(b) => format!("\"kind\":\"bool\",\"value\":{}", b),
        Unit => "\"kind\":\"unit\"".to_string(),
        Try { expr, q_span } => format!("\"kind\":\"try\",\"expr\":{},\"q_span\":{{{}}}", expr_json(expr), span_json(q_span)),
        Ident(n) => format!("\"kind\":\"ident\",\"name\":\"{}\"", jstr(n)),
        Unary(op, x) => format!("\"kind\":\"unary\",\"op\":\"{:?}\",\"expr\":{}", op, expr_json(x)),
        Binary(op, l, r, _) => format!("\"kind\":\"binary\",\"op\":\"{:?}\",\"left\":{},\"right\":{}", op, expr_json(l), expr_json(r)),
        Cast(x, t, _) => format!("\"kind\":\"cast\",\"expr\":{},\"type\":{}", expr_json(x), ty_json(t)),
        Call { callee, module, args } => format!(
            "\"kind\":\"call\",\"callee\":\"{}\",\"module\":{},\"args\":[{}]",
            jstr(callee),
            module.as_ref().map(|m| format!("\"{}\"", jstr(m))).unwrap_or_else(|| "null".into()),
            args.iter().map(expr_json).collect::<Vec<_>>().join(",")
        ),
        MethodCall { recv, name, args, .. } => format!(
            "\"kind\":\"method\",\"name\":\"{}\",\"recv\":{},\"args\":[{}]",
            jstr(name),
            expr_json(recv),
            args.iter().map(expr_json).collect::<Vec<_>>().join(",")
        ),
        Index { base, index } => format!("\"kind\":\"index\",\"base\":{},\"index\":{}", expr_json(base), expr_json(index)),
        Field { base, name } => format!("\"kind\":\"field\",\"base\":{},\"name\":\"{}\"", expr_json(base), jstr(name)),
        StructLit { name, fields } => format!(
            "\"kind\":\"struct_lit\",\"name\":\"{}\",\"fields\":[{}]",
            jstr(name),
            fields.iter().map(|(n, x)| format!("{{\"name\":\"{}\",\"value\":{}}}", jstr(n), expr_json(x))).collect::<Vec<_>>().join(",")
        ),
        ArrayLit(items) => format!("\"kind\":\"array_lit\",\"items\":[{}]", items.iter().map(expr_json).collect::<Vec<_>>().join(",")),
        ArrayRepeat { value, count } => format!("\"kind\":\"array_repeat\",\"value\":{},\"count\":{}", expr_json(value), expr_json(count)),
        Match { scrutinee, arms } => format!(
            "\"kind\":\"match\",\"scrutinee\":{},\"arms\":[{}]",
            expr_json(scrutinee),
            arms.iter().map(|a| format!(
                "{{\"pat\":{},\"guard\":{},\"body\":{}}}",
                pat_json(&a.pat),
                a.guard.as_ref().map(expr_json).unwrap_or_else(|| "null".into()),
                expr_json(&a.body)
            )).collect::<Vec<_>>().join(",")
        ),
        If { cond, then, else_ } => format!(
            "\"kind\":\"if\",\"cond\":{},\"then\":{},\"else\":{}",
            expr_json(cond),
            block_json(then),
            else_.as_ref().map(|x| expr_json(x)).unwrap_or_else(|| "null".into())
        ),
        Block(b) => format!("\"kind\":\"block\",\"body\":{}", block_json(b)),
        Assign { target, op, value } => format!(
            "\"kind\":\"assign\",\"target\":{},\"op\":{},\"value\":{}",
            expr_json(target),
            op.map(|o| format!("\"{:?}\"", o)).unwrap_or_else(|| "null".into()),
            expr_json(value)
        ),
        Return(v) => format!("\"kind\":\"return\",\"value\":{}", v.as_ref().map(|x| expr_json(x)).unwrap_or_else(|| "null".into())),
        GenericCall { callee, type_args, args } => format!(
            "\"kind\":\"generic_call\",\"callee\":\"{}\",\"type_args\":[{}],\"args\":[{}]",
            jstr(callee),
            type_args.iter().map(ty_json).collect::<Vec<_>>().join(","),
            args.iter().map(expr_json).collect::<Vec<_>>().join(",")
        ),
        GenericStructLit { name, type_args, fields } => format!(
            "\"kind\":\"generic_struct_lit\",\"name\":\"{}\",\"type_args\":[{}],\"fields\":[{}]",
            jstr(name),
            type_args.iter().map(ty_json).collect::<Vec<_>>().join(","),
            fields.iter().map(|(n, x)| format!("{{\"name\":\"{}\",\"value\":{}}}", jstr(n), expr_json(x))).collect::<Vec<_>>().join(",")
        ),
        GenericValue { name, type_args, member } => format!(
            "\"kind\":\"generic_value\",\"name\":\"{}\",\"type_args\":[{}],\"member\":{}",
            jstr(name),
            type_args.iter().map(ty_json).collect::<Vec<_>>().join(","),
            member.as_ref().map(|m| format!("\"{}\"", jstr(m))).unwrap_or_else(|| "null".into())
        ),
        Lambda { params, ret, body } => format!(
            "\"kind\":\"lambda\",\"params\":{},\"ret\":{},\"body\":{}",
            format!("[{}]", params.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":{}}}", jstr(n), t.as_ref().map(ty_json).unwrap_or_else(|| "null".into()))).collect::<Vec<_>>().join(",")),
            ret.as_ref().map(ty_json).unwrap_or_else(|| "null".into()),
            block_json(body)
        ),
        MacroCall { name, args } => format!(
            "\"kind\":\"macro_call\",\"name\":\"{}\",\"args\":[{}]",
            jstr(name),
            args.iter().map(expr_json).collect::<Vec<_>>().join(",")
        ),
        ThreadSpawn(name) => format!("\"kind\":\"thread_spawn\",\"fn\":\"{}\"", jstr(name)),
    };
    format!("{{{},{}}}", head, span_json(&e.span))
}

fn pat_json(p: &ast::Pat) -> String {
    use ast::Pat;
    match p {
        Pat::Wildcard => "{\"kind\":\"wildcard\"}".into(),
        Pat::Ident(n) => format!("{{\"kind\":\"ident\",\"name\":\"{}\"}}", jstr(n)),
        Pat::Int(v) => format!("{{\"kind\":\"int\",\"value\":{}}}", v),
        Pat::Str(s) => format!("{{\"kind\":\"str\",\"value\":\"{}\"}}", jstr(s)),
        Pat::Bool(b) => format!("{{\"kind\":\"bool\",\"value\":{}}}", b),
        Pat::Unit => "{\"kind\":\"unit\"}".into(),
        Pat::Variant { qualifier, name, fields } => {
            use ast::PatFields::*;
            let f = match fields {
                None => "\"fields\":null".to_string(),
                Tuple(ps) => format!("\"fields\":[{}]", ps.iter().map(pat_json).collect::<Vec<_>>().join(",")),
                Named(fs) => format!(
                    "\"fields\":[{}]",
                    fs.iter().map(|(n, p)| format!("{{\"name\":\"{}\",\"pat\":{}}}", jstr(n), pat_json(p))).collect::<Vec<_>>().join(",")
                ),
            };
            let q = match qualifier {
                Some(q) => format!("\"qualifier\":\"{}\",", jstr(q)),
                Option::None => String::new(),
            };
            format!("{{\"kind\":\"variant\",{}\"name\":\"{}\",{}}}", q, jstr(name), f)
        }
    }
}

fn stmt_json(s: &ast::Stmt) -> String {
    use ast::Stmt;
    match s {
        Stmt::Let { name, ty, mutable, init, span } => format!(
            "{{\"kind\":\"let\",\"name\":\"{}\",\"type\":{},\"mutable\":{},\"init\":{},{}}}",
            jstr(name),
            ty.as_ref().map(ty_json).unwrap_or_else(|| "null".into()),
            mutable,
            expr_json(init),
            span_json(span)
        ),
        Stmt::Assign { target, op, value, span, .. } => format!(
            "{{\"kind\":\"assign\",\"target\":{},\"op\":{},\"value\":{},{}}}",
            expr_json(target),
            op.map(|o| format!("\"{:?}\"", o)).unwrap_or_else(|| "null".into()),
            expr_json(value),
            span_json(span)
        ),
        Stmt::Expr { expr, semi } => format!("{{\"kind\":\"expr\",\"semi\":{},\"expr\":{}}}", semi, expr_json(expr)),
        Stmt::Return { value, span } => format!(
            "{{\"kind\":\"return\",\"value\":{},{}}}",
            value.as_ref().map(expr_json).unwrap_or_else(|| "null".into()),
            span_json(span)
        ),
        Stmt::Break { span } => format!("{{\"kind\":\"break\",{}}}", span_json(span)),
        Stmt::Continue { span } => format!("{{\"kind\":\"continue\",{}}}", span_json(span)),
        Stmt::While { cond, body, span } => format!("{{\"kind\":\"while\",\"cond\":{},\"body\":{},{}}}", expr_json(cond), block_json(body), span_json(span)),
        Stmt::For { name, from, to, inclusive, iter, body, span } => format!(
            "{{\"kind\":\"for\",\"name\":\"{}\",\"from\":{},\"to\":{},\"inclusive\":{},\"iter\":{},\"body\":{},{}}}",
            jstr(name),
            expr_json(from),
            to.as_ref().map(expr_json).unwrap_or_else(|| "null".into()),
            inclusive,
            iter.as_ref().map(expr_json).unwrap_or_else(|| "null".into()),
            block_json(body),
            span_json(span)
        ),
        Stmt::Loop { body, span } => format!("{{\"kind\":\"loop\",\"body\":{},{}}}", block_json(body), span_json(span)),
        Stmt::If { cond, then, else_, span } => format!(
            "{{\"kind\":\"if_stmt\",\"cond\":{},\"then\":{},\"else\":{},{}}}",
            expr_json(cond),
            block_json(then),
            else_.as_ref().map(|b| block_json(b)).unwrap_or_else(|| "null".into()),
            span_json(span)
        ),
        Stmt::Block { body, span } => format!("{{\"kind\":\"block_stmt\",\"body\":{},{}}}", block_json(body), span_json(span)),
    }
}

fn block_json(b: &ast::Block) -> String {
    format!("[{}]", b.iter().map(stmt_json).collect::<Vec<_>>().join(","))
}

fn ast_json_full_fields(p: &ast::Program) -> String {
    let fns: Vec<String> = p
        .fns
        .iter()
        .map(|f| {
            format!(
                "{{\"name\":\"{}\",\"export\":{},\"params\":[{}],\"ret\":{},\"requires\":[{}],\"ensures\":[{}],\"body\":{},{}}}",
                jstr(&f.name),
                f.export,
                f.params.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":{}}}", jstr(n), ty_json(t))).collect::<Vec<_>>().join(","),
                ty_json(&f.ret),
                f.requires.iter().map(expr_json).collect::<Vec<_>>().join(","),
                f.ensures.iter().map(expr_json).collect::<Vec<_>>().join(","),
                f.body.as_ref().map(|b| block_json(b)).unwrap_or_else(|| "null".into()),
                span_json(&f.span)
            )
        })
        .collect();
    format!(
        "\"kind\":\"program\",\"imports\":[{}],\"structs\":[{}],\"enums\":[{}],\"functions\":[{}]",
        p.imports.iter().map(|(path, alias, _)| format!("{{\"path\":\"{}\",\"alias\":\"{}\"}}", jstr(path), jstr(alias))).collect::<Vec<_>>().join(","),
        p.structs.iter().map(|s| format!(
            "{{\"name\":\"{}\",\"fields\":[{}],{}}}",
            jstr(&s.name),
            s.fields.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":{}}}", jstr(n), ty_json(t))).collect::<Vec<_>>().join(","),
            span_json(&s.span)
        )).collect::<Vec<_>>().join(","),
        p.enums.iter().map(|e| format!(
            "{{\"name\":\"{}\",\"variants\":[{}],{}}}",
            jstr(&e.name),
            e.variants.iter().map(|v| {
                use ast::VariantFields::*;
                let f = match &v.fields {
                    Unit => "null".to_string(),
                    Tuple(ts) => format!("[{}]", ts.iter().map(ty_json).collect::<Vec<_>>().join(",")),
                    Named(fs) => format!("[{}]", fs.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":{}}}", jstr(n), ty_json(t))).collect::<Vec<_>>().join(",")),
                };
                format!("{{\"name\":\"{}\",\"fields\":{}}}", jstr(&v.name), f)
            }).collect::<Vec<_>>().join(","),
            span_json(&e.span)
        )).collect::<Vec<_>>().join(","),
        fns.join(",")
    )
}

pub(crate) fn ast_json_full(p: &ast::Program) -> String {
    format!("{{\"schema\":\"quill-ast/1\",{}}}", ast_json_full_fields(p))
}

/// Full AST object without the top-level schema wrapper (used by MCP).
pub(crate) fn ast_json_full_body(p: &ast::Program) -> String {
    format!("{{{}}}", ast_json_full_fields(p))
}

/* ---------- symbol index (AI-first tooling) ---------- */

fn collect_refs(e: &ast::Expr, out: &mut Vec<(String, u32)>) {
    use ast::ExprKind::*;
    match &e.kind {
        Ident(n) => out.push((n.clone(), e.span.line)),
        Call { callee, args, .. } => {
            out.push((callee.clone(), e.span.line));
            for a in args { collect_refs(a, out); }
        }
        MethodCall { recv, name, args, name_span } => {
            out.push((name.clone(), name_span.line));
            collect_refs(recv, out);
            for a in args { collect_refs(a, out); }
        }
        Unary(_, x) | Cast(x, _, _) => collect_refs(x, out),
        Binary(_, l, r, _) => { collect_refs(l, out); collect_refs(r, out); }
        Index { base, index } => { collect_refs(base, out); collect_refs(index, out); }
        Field { base, name } => { out.push((name.clone(), e.span.line)); collect_refs(base, out); }
        StructLit { name, fields } => {
            out.push((name.clone(), e.span.line));
            for (_, x) in fields { collect_refs(x, out); }
        }
        ArrayLit(xs) => for x in xs { collect_refs(x, out); },
        ArrayRepeat { value, count } => { collect_refs(value, out); collect_refs(count, out); }
        Match { scrutinee, arms } => {
            collect_refs(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard { collect_refs(g, out); }
                collect_refs(&a.body, out);
            }
        }
        If { cond, then, else_ } => {
            collect_refs(cond, out);
            for st in then { collect_stmt_refs(st, out); }
            if let Some(x) = else_ { collect_refs(x, out); }
        }
        Block(b) => for st in b { collect_stmt_refs(st, out); },
        Assign { target, value, .. } => { collect_refs(target, out); collect_refs(value, out); }
        Return(v) => { if let Some(x) = v { collect_refs(x, out); } }
        // Leaves with no sub-expressions or references. Listed explicitly so a new
        // ExprKind variant is a compile error here instead of silently dropping refs.
        Try { expr, .. } => collect_refs(expr, out),
        Int(_) | Float(_) | Str(_) | Bool(_) | Unit => {}
        GenericCall { callee, args, .. } => {
            out.push((callee.clone(), e.span.line));
            for a in args { collect_refs(a, out); }
        }
        GenericStructLit { name, fields, .. } => {
            out.push((name.clone(), e.span.line));
            for (_, x) in fields { collect_refs(x, out); }
        }
        GenericValue { name, member, .. } => {
            out.push((member.clone().unwrap_or_else(|| name.clone()), e.span.line));
        }
        Lambda { body, .. } => for st in body { collect_stmt_refs(st, out); },
        MacroCall { name, args } => {
            out.push((name.clone(), e.span.line));
            for a in args { collect_refs(a, out); }
        }
        ThreadSpawn(name) => out.push((name.clone(), e.span.line)),
    }
}

fn collect_stmt_refs(s: &ast::Stmt, out: &mut Vec<(String, u32)>) {
    use ast::Stmt;
    match s {
        Stmt::Let { init, .. } => collect_refs(init, out),
        Stmt::Assign { target, value, .. } => { collect_refs(target, out); collect_refs(value, out); }
        Stmt::Expr { expr, .. } => collect_refs(expr, out),
        Stmt::Return { value, .. } => { if let Some(x) = value { collect_refs(x, out); } }
        Stmt::While { cond, body, .. } => { collect_refs(cond, out); for st in body { collect_stmt_refs(st, out); } }
        Stmt::For { from, to, iter, body, .. } => {
            collect_refs(from, out);
            if let Some(x) = to { collect_refs(x, out); }
            if let Some(x) = iter { collect_refs(x, out); }
            for st in body { collect_stmt_refs(st, out); }
        }
        Stmt::Loop { body, .. } | Stmt::Block { body, .. } => for st in body { collect_stmt_refs(st, out); },
        Stmt::If { cond, then, else_, .. } => {
            collect_refs(cond, out);
            for st in then { collect_stmt_refs(st, out); }
            if let Some(b) = else_ { for st in b { collect_stmt_refs(st, out); } }
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

pub(crate) fn symbols_json(loaded: &[(String, Program, String)], root: &Path) -> String {
    let mut mods = Vec::new();
    for (m, p, file) in loaded {
        let fns: Vec<String> = p
            .fns
            .iter()
            .map(|f| {
                let mut refs = Vec::new();
                if let Some(b) = &f.body {
                    for st in b { collect_stmt_refs(st, &mut refs); }
                }
                for r in &f.requires { collect_refs(r, &mut refs); }
                for r in &f.ensures { collect_refs(r, &mut refs); }
                let refs_j: Vec<String> = refs
                    .iter()
                    .map(|(n, l)| format!("{{\"name\":\"{}\",\"line\":{}}}", jstr(n), l))
                    .collect();
                format!(
                    "{{\"name\":\"{}\",\"line\":{},\"export\":{},\"params\":[{}],\"ret\":\"{}\",\"refs\":[{}]}}",
                    jstr(&f.name),
                    f.span.line,
                    f.export,
                    f.params.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":\"{}\"}}", jstr(n), jstr(&format!("{}", t)))).collect::<Vec<_>>().join(","),
                    jstr(&format!("{}", f.ret)),
                    refs_j.join(",")
                )
            })
            .collect();
        let structs: Vec<String> = p
            .structs
            .iter()
            .map(|s| {
                format!(
                    "{{\"name\":\"{}\",\"line\":{},\"fields\":[{}]}}",
                    jstr(&s.name),
                    s.span.line,
                    s.fields.iter().map(|(n, t)| format!("{{\"name\":\"{}\",\"type\":\"{}\"}}", jstr(n), jstr(&format!("{}", t)))).collect::<Vec<_>>().join(",")
                )
            })
            .collect();
        let enums: Vec<String> = p
            .enums
            .iter()
            .map(|e| {
                format!(
                    "{{\"name\":\"{}\",\"line\":{},\"variants\":[{}]}}",
                    jstr(&e.name),
                    e.span.line,
                    e.variants.iter().map(|v| format!("\"{}\"", jstr(&v.name))).collect::<Vec<_>>().join(",")
                )
            })
            .collect();
        let imports: Vec<String> = p
            .imports
            .iter()
            .map(|(path, alias, _)| format!("{{\"path\":\"{}\",\"alias\":\"{}\"}}", jstr(path), jstr(alias)))
            .collect();
        mods.push(format!(
            "{{\"module\":\"{}\",\"file\":\"{}\",\"imports\":[{}],\"functions\":[{}],\"structs\":[{}],\"enums\":[{}]}}",
            jstr(if m.is_empty() { "::" } else { m }),
            jstr(&relative_path(root, file)),
            imports.join(","),
            fns.join(","),
            structs.join(","),
            enums.join(",")
        ));
    }
    format!("{{\"schema\":\"quill-symbols/1\",\"modules\":[{}]}}", mods.join(","))
}

/// Phase 10B M1: parser/AST generalization (generic type syntax, `()`, postfix `?`,
/// pattern qualifiers). These nodes are parsed and serialized but the backend
/// rejects them with a diagnostic until later milestones.
#[cfg(test)]
mod ast_generalization_tests {
    use super::*;
    use ast::{ExprKind, Pat, PatFields, Stmt, Ty, UnOp};

    fn init_of(src: &str) -> ast::Expr {
        let p = lex_and_parse(&format!("fn main() {{ let x = {}; }}", src), "t.quill").unwrap();
        match &p.fns[0].body.as_ref().unwrap()[0] {
            Stmt::Let { init, .. } => init.clone(),
            s => panic!("expected let, got {:?}", s),
        }
    }
    fn parse_err(src: &str) -> Vec<Diagnostic> {
        lex_and_parse(src, "t.quill").err().expect("expected parse error")
    }
    fn gen_errors(src: &str) -> Vec<&'static str> {
        let prog = lex_and_parse(src, "t.quill").unwrap();
        let (_, errs) = codegen::Gen::new().generate(&[(String::new(), prog)], "");
        errs.iter().map(|d| d.code).collect()
    }

    #[test]
    fn try_postfix_precedence() {
        // a.b()?.c[0]? as float  ==> Cast(Try(Index(Field(Try(MethodCall)), 0)))
        let e = init_of("a.b()?.c[0]? as float");
        let ExprKind::Cast(inner, Ty::Float, _) = &e.kind else { panic!("{:?}", e.kind) };
        let ExprKind::Try { expr, q_span } = &inner.kind else { panic!() };
        assert_eq!(q_span.end - q_span.start, 1);
        let ExprKind::Index { base, .. } = &expr.kind else { panic!() };
        let ExprKind::Field { base, .. } = &base.kind else { panic!() };
        let ExprKind::Try { expr, .. } = &base.kind else { panic!() };
        assert!(matches!(expr.kind, ExprKind::MethodCall { .. }));

        // -f()? ==> Neg(Try(Call))
        let e = init_of("-f()?");
        let ExprKind::Unary(UnOp::Neg, x) = &e.kind else { panic!() };
        assert!(matches!(&x.kind, ExprKind::Try { expr, .. } if matches!(expr.kind, ExprKind::Call { .. })));

        // f()?? ==> Try(Try(Call))
        let e = init_of("f()??");
        let ExprKind::Try { expr, .. } = &e.kind else { panic!() };
        assert!(matches!(&expr.kind, ExprKind::Try { expr, .. } if matches!(expr.kind, ExprKind::Call { .. })));

        // `?` binds tighter than binary operators.
        let e = init_of("f()? + 1");
        assert!(matches!(&e.kind, ExprKind::Binary(_, l, _, _) if matches!(l.kind, ExprKind::Try { .. })));

        // Span of the Try covers the operand and the `?`, and q_span is exact.
        let e = init_of("f()?");
        assert_eq!((e.span.start, e.span.end, e.span.line, e.span.col), (20, 24, 1, 21));
        let ExprKind::Try { q_span, .. } = &e.kind else { panic!() };
        assert_eq!((q_span.start, q_span.end, q_span.line, q_span.col), (23, 24, 1, 24));
    }

    #[test]
    fn try_chain_depth_limit_is_e012() {
        let h = std::thread::Builder::new().stack_size(8 * 1024 * 1024).spawn(|| {
            let max = parser::MAX_NESTING_DEPTH;
            // Inside fn main() block (depth = 1) + parse_expr_bp (depth = 2),
            // `max - 2` postfix `?` ops fits; `max - 1` exceeds MAX_NESTING_DEPTH.
            let ok = format!("fn main() {{ let x = f(){}; }}", "?".repeat(max - 2));
            assert!(lex_and_parse(&ok, "t.quill").is_ok());
            let bad = format!("fn main() {{ let x = f(){}; }}", "?".repeat(max - 1));
            let errs = lex_and_parse(&bad, "t.quill").err().unwrap();
            assert_eq!(errs[0].code, "E012");
        }).unwrap();
        h.join().unwrap();
    }

    #[test]
    fn generic_type_syntax() {
        let p = lex_and_parse(
            "fn f(a: Option[Result[int, str]], b: Map[str, [int]], c: Plain, d: Option[int,], e: Map[int, str,]) -> Result[(), str] {}",
            "t.quill",
        ).unwrap();
        let f = &p.fns[0];
        assert_eq!(f.params[0].1.to_string(), "Option[Result[int, str]]");
        assert_eq!(f.params[3].1.to_string(), "Option[int]");
        assert_eq!(f.params[4].1.to_string(), "Map[int, str]");
        assert_eq!(f.ret.to_string(), "Result[(), str]");
        let Ty::Named { name, args, span } = &f.params[0].1 else { panic!() };
        assert_eq!((name.as_str(), args.len()), ("Option", 1));
        assert!(span.end > span.start);
        let Ty::Named { name, args, .. } = &f.params[1].1 else { panic!() };
        assert_eq!((name.as_str(), args.len()), ("Map", 2));
        assert!(matches!(&f.params[2].1, Ty::Named { args, .. } if args.is_empty()));

        // PartialEq on Ty::Named ignores source span.
        let p2 = lex_and_parse("fn g(x: Option[int], y: Option[int]) {}", "t.quill").unwrap();
        assert_eq!(p2.fns[0].params[0].1, p2.fns[0].params[1].1);
    }

    #[test]
    fn generic_type_expr_syntax_is_rejected() {
        for src in [
            "fn main() { let x = Option[int].None; }",
            "fn main() { let x = Option[int].Some(1); }",
            "fn main() { let x = Option[[int]].None; }",
            "fn main() { let x = Option[()].None; }",
            "fn main() { let x = Result[int, str].Ok(1); }",
        ] {
            let errs = parse_err(src);
            assert_eq!(errs.len(), 1, "{}: {:?}", src, errs);
            assert_eq!(errs[0].code, "E008", "{}: {:?}", src, errs);
        }
    }

    #[test]
    fn malformed_generic_types_are_rejected() {
        for src in [
            "fn f(a: Foo[]) {}",
            "fn f(a: Foo[int) {}",
        ] {
            assert!(lex_and_parse(src, "t.quill").is_err(), "{}", src);
        }
        // `Map` arity is validated in sema (E107), not hardcoded in the parser.
        for src in [
            "fn f(a: Map[int]) {} fn main() {}",
            "fn f(a: Map[int, str, int]) {} fn main() {}",
            "fn f(a: Map) {} fn main() {}",
            "fn f(a: Json[int]) {} fn main() {}",
            "struct Foo {} fn main() { let x = Foo {}; let y = x as Foo[int]; }",
        ] {
            let errs = gen_errors(src);
            assert!(
                errs.contains(&"E107") || errs.contains(&"E101"),
                "{}: {:?}",
                src,
                errs
            );
        }
        assert!(gen_errors("fn f(a: Map[int]) {} fn main() {}").contains(&"E107"));
        assert!(gen_errors("fn f(a: Map[int, str, int]) {} fn main() {}").contains(&"E107"));
        assert!(gen_errors("fn f(a: Json[int]) {} fn main() {}").contains(&"E107"));
        assert!(gen_errors("struct Foo {} fn main() { let x = Foo {}; let y = x as Foo[int]; }").contains(&"E107"));
    }

    #[test]
    fn unit_expression_and_pattern() {
        let u = init_of("()");
        assert!(matches!(u.kind, ExprKind::Unit));
        assert_eq!((u.span.start, u.span.end), (20, 22));
        // Parenthesized expressions are unaffected.
        assert!(matches!(init_of("(1)").kind, ExprKind::Int(1)));
        let p = lex_and_parse("fn main() { match x { () => 1, _ => 2 }; }", "t.quill").unwrap();
        let Stmt::Expr { expr, .. } = &p.fns[0].body.as_ref().unwrap()[0] else { panic!() };
        let ExprKind::Match { arms, .. } = &expr.kind else { panic!() };
        assert!(matches!(arms[0].pat, Pat::Unit));
    }

    #[test]
    fn variant_pattern_qualifier_is_preserved() {
        let p = lex_and_parse(
            "fn main() { match x { Shape.Circle(r) => 1, Square(s) => 2, Shape.Dot => 3, Mode.fast => 4, Option.none => 5, _ => 6 }; }",
            "t.quill",
        ).unwrap();
        let Stmt::Expr { expr, .. } = &p.fns[0].body.as_ref().unwrap()[0] else { panic!() };
        let ExprKind::Match { arms, .. } = &expr.kind else { panic!() };
        let q = |i: usize| match &arms[i].pat {
            Pat::Variant { qualifier, name, fields } => (qualifier.clone(), name.clone(), matches!(fields, PatFields::None)),
            p => panic!("{:?}", p),
        };
        assert_eq!(q(0), (Some("Shape".into()), "Circle".into(), false));
        assert_eq!(q(1), (None, "Square".into(), false));
        assert_eq!(q(2), (Some("Shape".into()), "Dot".into(), true));
        assert_eq!(q(3), (Some("Mode".into()), "fast".into(), true));
        assert_eq!(q(4), (Some("Option".into()), "none".into(), true));
    }

    #[test]
    fn ast_json_covers_new_nodes() {
        let p = lex_and_parse(
            "fn f(m: Map[str, int]) { let a = (); let b = g()?; match a { () => 1, E.V(x) => 2, _ => 3 }; }",
            "t.quill",
        ).unwrap();
        let j = ast_json_full(&p);
        assert!(j.contains("\"kind\":\"unit\""), "{}", j);
        assert!(j.contains("\"kind\":\"try\"") && j.contains("\"q_span\""), "{}", j);
        assert!(j.contains("\"qualifier\":\"E\""), "{}", j);
        assert!(j.contains("Map[str, int]"), "{}", j);

        let sym = symbols_json(&[(String::new(), p, "t.quill".into())], Path::new("."));
        assert!(sym.contains("Map[str, int]"), "{}", sym);
        assert!(sym.contains("\"name\":\"g\""), "{}", sym);

        let mut refs = Vec::new();
        let e = init_of("g()?");
        assert!(matches!(e.kind, ExprKind::Try { .. }));
        collect_refs(&e, &mut refs);
        assert_eq!(refs.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), vec!["g"]);
    }

    #[test]
    fn try_analysis_predicates_are_conservative() {
        let e = init_of("k?");
        assert!(!codegen::expr_is_straight_line(&e));
        assert!(!codegen::expr_is_pure_key(&e));
        assert!(codegen::may_mutate(&e));
        let p = lex_and_parse("fn main() { let y = k?; }", "t.quill").unwrap();
        let body = p.fns[0].body.as_ref().unwrap();
        assert!(codegen::block_unsafe_for_fusion(body, "m", &[]));
    }

    #[test]
    fn backend_rejects_new_nodes_with_diagnostics_not_panics() {
        let unit_errs = gen_errors("fn main() { let x = (); }");
        assert!(unit_errs.contains(&"E108"), "{:?}", unit_errs);
        assert!(!unit_errs.contains(&"E300"), "{:?}", unit_errs);
        assert!(gen_errors("fn main() { let x = f()?; }").contains(&"E109"));
        assert!(gen_errors("fn main() { match 1 { () => 1, _ => 2 }; }").contains(&"E108"));
        assert!(gen_errors("fn f(a: Option[int]) {} fn main() {}").contains(&"E107"));
        // Existing generic builtin still works through the Named{Map,[k,v]} adapter.
        assert!(gen_errors("fn main() { let m: Map[str, int] = Map.new(); m.set(\"a\", 1); }").is_empty());
        assert!(gen_errors("fn f(m: Map[str, int]) -> int { return m.len(); } fn main() { }").is_empty());
    }
}

#[cfg(test)]
mod import_security_tests {
    use super::*;

    #[test]
    fn import_path_rejects_absolute_and_windows_prefixes() {
        for p in [
            "/etc/passwd",
            "\\server\\share",
            "C:\\tmp\\evil",
            "C:evil",
            "//server/share",
        ] {
            assert!(import_path_lexically_unsafe(p), "should reject {:?}", p);
        }
        for p in ["helper", "lib/util", "../inside", "sub/mod.quill"] {
            assert!(!import_path_lexically_unsafe(p), "should allow {:?}", p);
        }
    }

    #[test]
    fn containment_is_component_aware() {
        let root = Path::new("/tmp/proj");
        assert!(path_within_root(root, Path::new("/tmp/proj/src/a.quill")));
        assert!(path_within_root(root, Path::new("/tmp/proj")));
        assert!(!path_within_root(root, Path::new("/tmp/proj2/a.quill")));
        assert!(!path_within_root(root, Path::new("/tmp/outside.quill")));
    }

    #[test]
    fn loader_refuses_escaping_imports_but_allows_inside_parent() {
        let base = env::temp_dir().join(format!("quill_import_test_{}", unique_suffix()));
        let proj = base.join("proj");
        let src = proj.join("src");
        fs::create_dir_all(src.join("lib")).unwrap();
        fs::write(base.join("outside.quill"), "fn secret() -> int { return 123; }\n").unwrap();
        fs::write(src.join("helper.quill"), "fn help() -> int { return 7; }\n").unwrap();
        fs::write(src.join("lib").join("util.quill"), "fn val() -> int { return 9; }\n").unwrap();
        fs::write(src.join("lib").join("up.quill"), "import \"../helper\";\nimport \"rootmod\";\nfn up() -> int { return helper.help() + rootmod.r(); }\n").unwrap();
        fs::write(src.join("rootmod.quill"), "fn r() -> int { return 3; }\n").unwrap();

        let legit = src.join("legit.quill");
        fs::write(
            &legit,
            "import \"lib/up\";\nimport \"lib/util\";\nfn main() { println(up.up(), util.val()); }\n",
        )
        .unwrap();
        assert!(
            load_programs(&legit, &proj).is_ok(),
            "legitimate imports should stay allowed"
        );

        let outside = base.join("outside.quill");
        let abs = src.join("abs.quill");
        fs::write(
            &abs,
            format!("import \"{}\" as o;\nfn main() {{}}\n", outside.with_extension("").display()),
        )
        .unwrap();
        let abs_err = load_programs(&abs, &proj).expect_err("absolute import must fail");
        assert_eq!(abs_err[0].code, "E020");

        let trav = src.join("trav.quill");
        fs::write(&trav, "import \"../../outside\";\nfn main() {}\n").unwrap();
        let trav_err = load_programs(&trav, &proj).expect_err("traversal import must fail");
        assert_eq!(trav_err[0].code, "E020");

        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;

    fn mkproj() -> PathBuf {
        let base = env::temp_dir().join(format!("quill_hardening_{}", unique_suffix()));
        let proj = base.join("proj");
        fs::create_dir_all(proj.join("src")).unwrap();
        fs::write(
            proj.join("quill.toml"),
            "[package]\nname = \"hardening\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        base
    }

    #[cfg(unix)]
    #[test]
    fn fmt_rejects_symlink_and_hardlink_targets() {
        use std::os::unix::fs::PermissionsExt;
        let base = mkproj();
        let proj = base.join("proj");
        let unformatted = "fn main(){\nlet x=1;\n  println(x);\n}\n";

        let ext_sym = base.join("outside_sym.quill");
        fs::write(&ext_sym, unformatted).unwrap();
        let link = proj.join("src/link.quill");
        std::os::unix::fs::symlink(&ext_sym, &link).unwrap();
        assert_eq!(cmd_fmt(&[link.to_string_lossy().into_owned()]), 1);
        assert_eq!(fs::read_to_string(&ext_sym).unwrap(), unformatted);

        let ext_hard = base.join("outside_hard.quill");
        fs::write(&ext_hard, unformatted).unwrap();
        let hard = proj.join("src/hard.quill");
        fs::hard_link(&ext_hard, &hard).unwrap();
        assert_eq!(cmd_fmt(&[hard.to_string_lossy().into_owned()]), 1);
        assert_eq!(fs::read_to_string(&ext_hard).unwrap(), unformatted);

        // A swap to a symlink after opening must be rejected before writing.
        let normal = proj.join("src/normal.quill");
        fs::write(&normal, unformatted).unwrap();
        fs::set_permissions(&normal, fs::Permissions::from_mode(0o640)).unwrap();
        let opened = open_source_in_root(&normal, &proj).unwrap();
        let opened_md = opened.file.metadata().unwrap();
        assert!(fmt_target_still_safe(&normal, &opened_md).is_ok());
        fs::remove_file(&normal).unwrap();
        std::os::unix::fs::symlink(&ext_sym, &normal).unwrap();
        let err = fmt_target_still_safe(&normal, &opened_md).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
        assert_eq!(fs::read_to_string(&ext_sym).unwrap(), unformatted);

        // Regular formatting still writes atomically and preserves mode, but a
        // read-only file is not replaced via directory rename permission.
        fs::remove_file(&normal).unwrap();
        fs::write(&normal, unformatted).unwrap();
        fs::set_permissions(&normal, fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(cmd_fmt(&[normal.to_string_lossy().into_owned()]), 1);
        assert_eq!(fs::read_to_string(&normal).unwrap(), unformatted);
        fs::set_permissions(&normal, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(cmd_fmt(&[normal.to_string_lossy().into_owned()]), 0);
        assert_eq!(fs::metadata(&normal).unwrap().permissions().mode() & 0o777, 0o640);
        assert_ne!(fs::read_to_string(&normal).unwrap(), unformatted);
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn safe_reader_rejects_hardlink_fifo_symlink_and_oversize() {
        let base = mkproj();
        let proj = base.join("proj");
        let outside = base.join("outside.quill");
        fs::write(&outside, "fn secret() -> int { return 123; }\n").unwrap();

        let hard = proj.join("src/hard.quill");
        fs::hard_link(&outside, &hard).unwrap();
        let err = read_source_in_root(&hard, &proj).unwrap_err();
        assert!(err.to_string().contains("hard"), "{err}");

        let link = proj.join("src/link.quill");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let err = read_source_in_root(&link, &proj).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");

        let fifo = proj.join("src/pipe.quill");
        let made = Command::new("mkfifo").arg(&fifo).status().map(|s| s.success()).unwrap_or(false);
        if made {
            let err = read_source_in_root(&fifo, &proj).unwrap_err();
            assert!(err.to_string().contains("non-regular"), "{err}");
            assert!(!fs::symlink_metadata(&fifo).unwrap().is_file());
        }

        // A live file whose name ends in " (deleted)" is not mistaken for an
        // unlinked /proc entry.
        let named = proj.join("src/notes (deleted)");
        fs::write(&named, "fn main() {}\n").unwrap();
        assert_eq!(read_source_in_root(&named, &proj).unwrap().1, "fn main() {}\n");

        let big = proj.join("src/big.quill");
        let f = fs::File::create(&big).unwrap();
        f.set_len(MAX_SOURCE_BYTES + 1).unwrap();
        drop(f);
        let err = read_source_in_root(&big, &proj).unwrap_err();
        assert!(err.to_string().contains("oversized"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_runtime_rejects_unsafe_cache_sources() {
        let base = mkproj();
        let ext = base.join("outside_rt.c");
        fs::write(&ext, "int leaked = 1;\n").unwrap();

        // FIFO runtime source: must return an error without blocking.
        let fifo_cache = base.join("fifo_cache");
        fs::create_dir_all(&fifo_cache).unwrap();
        let made = Command::new("mkfifo")
            .arg(fifo_cache.join("quill_rt.c"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(made, "mkfifo unavailable");
        let id = pin_cache_dir(&fifo_cache).unwrap();
        let err = ensure_runtime(&fifo_cache, &id).unwrap_err();
        assert!(err.contains("unsafe runtime source"), "{err}");

        // Hard-linked runtime source: rejected, external file untouched.
        let hard_cache = base.join("hard_cache");
        fs::create_dir_all(&hard_cache).unwrap();
        fs::hard_link(&ext, hard_cache.join("quill_rt.c")).unwrap();
        let id = pin_cache_dir(&hard_cache).unwrap();
        assert!(ensure_runtime(&hard_cache, &id).is_err());
        assert_eq!(fs::read_to_string(&ext).unwrap(), "int leaked = 1;\n");

        // Symlinked runtime source: rejected with the legacy message.
        let sym_cache = base.join("sym_cache");
        fs::create_dir_all(&sym_cache).unwrap();
        std::os::unix::fs::symlink(&ext, sym_cache.join("quill_rt.h")).unwrap();
        let id = pin_cache_dir(&sym_cache).unwrap();
        let err = ensure_runtime(&sym_cache, &id).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&ext).unwrap(), "int leaked = 1;\n");

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn context_json_does_not_reread_unsafe_module_paths() {
        let base = mkproj();
        let proj = base.join("proj");
        let entry = proj.join("src/main.quill");
        fs::write(&entry, "fn main() {}\n").unwrap();

        let outside = base.join("outside.quill");
        fs::write(&outside, "fn leaked_secret_fn() -> int { return 42; }\n").unwrap();
        let hard = proj.join("src/hard.quill");
        fs::hard_link(&outside, &hard).unwrap();
        let tests_dir = proj.join("tests");
        fs::create_dir_all(&tests_dir).unwrap();
        fs::hard_link(&outside, tests_dir.join("hard_test.quill")).unwrap();
        std::os::unix::fs::symlink(&outside, tests_dir.join("link_test.quill")).unwrap();

        let prog = lex_and_parse("fn main() {}\n", &hard.to_string_lossy()).unwrap();
        let loaded = vec![(String::new(), prog, hard.to_string_lossy().into_owned())];
        let json = context_json(&entry, &proj, &loaded);
        assert!(!json.contains("leaked_secret_fn"), "{json}");
        assert!(json.contains("\"tests\":[]"), "{json}");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn build_lock_rejects_symlink_hardlink_and_fifo() {
        let base = mkproj();
        let cache = base.join("cache");
        fs::create_dir_all(&cache).unwrap();

        let outside = base.join("outside_lock");
        fs::write(&outside, "ORIGINAL\n").unwrap();
        let lock = cache.join("build.lock");
        std::os::unix::fs::symlink(&outside, &lock).unwrap();
        let err = BuildLock::acquire(&cache).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "ORIGINAL\n");
        fs::remove_file(&lock).unwrap();

        let made = Command::new("mkfifo")
            .arg(&lock)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if made {
            let err = BuildLock::acquire(&cache).unwrap_err();
            assert!(err.contains("non-regular"), "{err}");
            fs::remove_file(&lock).unwrap();
        }

        let outside2 = base.join("outside_lock2");
        fs::write(&outside2, "KEEP\n").unwrap();
        fs::hard_link(&outside2, &lock).unwrap();
        let err = BuildLock::acquire(&cache).unwrap_err();
        assert!(err.contains("hard-linked"), "{err}");
        assert_eq!(fs::read_to_string(&outside2).unwrap(), "KEEP\n");
        fs::remove_file(&lock).unwrap();

        fs::write(&lock, b"").unwrap();
        assert!(BuildLock::acquire(&cache).is_ok());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_rejects_swapped_ancestor_and_changed_target() {
        use std::os::unix::fs::PermissionsExt;
        let base = mkproj();
        let proj = base.join("proj");
        let src = proj.join("src");
        let target = src.join("out.c");
        fs::write(&target, "old").unwrap();
        write_atomic_mode(&target, b"new", None).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);

        let outside_file = base.join("outside.c");
        fs::write(&outside_file, "keep").unwrap();
        let link = src.join("link.c");
        std::os::unix::fs::symlink(&outside_file, &link).unwrap();
        let err = write_atomic_mode(&link, b"pwned", None).unwrap_err();
        assert!(err.contains("symlink") || err.contains("symbolic link"), "{err}");
        assert_eq!(fs::read_to_string(&outside_file).unwrap(), "keep");

        // A directory swapped for a symlink before the write must not redirect it.
        let outside_dir = base.join("outside_dir");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("out.c"), "outside-old").unwrap();
        let moved = proj.join("src_real");
        fs::rename(&src, &moved).unwrap();
        std::os::unix::fs::symlink(&outside_dir, &src).unwrap();
        let err = write_atomic_mode(&src.join("out.c"), b"pwned", None).unwrap_err();
        assert!(err.contains("symlink") || err.contains("symbolic link"), "{err}");
        assert_eq!(fs::read_to_string(outside_dir.join("out.c")).unwrap(), "outside-old");

        // A target replaced after fmt reads it (new inode) is refused.
        let victim = proj.join("fmt_target.quill");
        fs::write(&victim, "fn main(){}\n").unwrap();
        let opened = open_source_in_root(&victim, &proj).unwrap();
        let opened_md = opened.file.metadata().unwrap();
        let replacement = proj.join("replacement.quill");
        fs::write(&replacement, "fn main() {\n}\n").unwrap();
        fs::rename(&replacement, &victim).unwrap();
        let err = write_atomic_mode_checked(&opened.real, b"replacement", None, Some(&opened_md))
            .unwrap_err();
        assert!(err.contains("changed target"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "fn main() {\n}\n");

        // Swapping the parent directory for a symlink after fmt opened the file
        // must not redirect the write through the link.
        let deep = proj.join("deep");
        fs::create_dir_all(&deep).unwrap();
        let deep_file = deep.join("f.quill");
        fs::write(&deep_file, "fn main(){}\n").unwrap();
        let opened = open_source_in_root(&deep_file, &proj).unwrap();
        let opened_md = opened.file.metadata().unwrap();
        assert!(fmt_target_still_safe(&deep_file, &opened_md).is_ok());
        let outside_src = base.join("outside_src");
        fs::create_dir_all(&outside_src).unwrap();
        fs::write(outside_src.join("f.quill"), "outside").unwrap();
        fs::rename(&deep, proj.join("deep_real")).unwrap();
        std::os::unix::fs::symlink(&outside_src, &deep).unwrap();
        let err = write_atomic_mode_checked(&opened.real, b"pwned", None, Some(&opened_md))
            .unwrap_err();
        assert!(err.contains("symlink") || err.contains("symbolic link"), "{err}");
        assert_eq!(fs::read_to_string(outside_src.join("f.quill")).unwrap(), "outside");
        assert_eq!(
            fs::read_to_string(proj.join("deep_real").join("f.quill")).unwrap(),
            "fn main(){}\n"
        );
        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod ai_first_tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_flags_enforces_per_command_allowlist() {
        let f = parse_flags(&args(&["src/main.quill", "--json"]), false, &["--json"]).unwrap();
        assert!(f.json);
        assert_eq!(f.rest, vec!["src/main.quill".to_string()]);
        assert!(parse_flags(&args(&["--release"]), false, &["--json"]).is_err());
        assert!(parse_flags(&args(&["--json"]), false, &["--full"]).is_err());
        assert!(parse_flags(&args(&["--unknown"]), false, &["--json"]).is_err());
        assert!(parse_flags(&args(&["--"]), false, &["--json"]).is_err());
        assert!(parse_flags(&args(&["a.quill", "b.quill"]), false, &["--json"]).is_err());
        assert!(parse_flags(&args(&["--cc"]), true, &["--cc"]).is_err());
        assert!(parse_flags(&args(&["--link="]), true, &["--link"]).is_err());

        let f = parse_flags(
            &args(&["src/main.quill", "--cc", "clang", "--link=libm.a", "--link", "add.o", "--", "-x", "arg"]),
            true,
            &["--cc", "--link"],
        )
        .unwrap();
        assert_eq!(f.cc.as_deref(), Some("clang"));
        assert_eq!(f.link, vec!["libm.a".to_string(), "add.o".to_string()]);
        assert_eq!(f.rest, vec!["src/main.quill".to_string()]);
    }

    #[test]
    fn syntax_errors_carry_actionable_hints() {
        let errs = lex_and_parse("fn main() {\n    let mut total = 0;\n}\n", "t.quill").unwrap_err();
        assert_eq!(errs[0].code, "E001");
        assert!(errs[0].hint.as_deref().unwrap_or("").contains("var"), "{:?}", errs[0].hint);

        let errs = lex_and_parse("fn main( {", "t.quill").unwrap_err();
        assert_eq!(errs[0].code, "E002");
        assert!(errs[0].hint.is_some());

        let errs = lex_and_parse("fn main() {\n    let x = 1;\n", "t.quill").unwrap_err();
        assert_eq!(errs[0].code, "E007");
        assert!(errs[0].hint.is_some());
    }

    #[test]
    fn relative_path_never_emits_absolute_paths() {
        let base = env::temp_dir().join(format!("quill_relpath_test_{}", unique_suffix()));
        let proj = base.join("proj");
        let outside = base.join("outside.quill");
        fs::create_dir_all(proj.join("src")).unwrap();
        fs::write(proj.join("src/main.quill"), "fn main() {}\n").unwrap();
        fs::write(&outside, "fn main() {}\n").unwrap();

        let inside = proj.join("src/main.quill");
        assert_eq!(relative_path(&proj, inside.to_str().unwrap()), "src/main.quill");
        let out = relative_path(&proj, outside.to_str().unwrap());
        assert!(!Path::new(&out).is_absolute(), "absolute path leaked: {}", out);
        assert_eq!(out, "../outside.quill");

        #[cfg(unix)]
        {
            let link = proj.join("src/link.quill");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert_eq!(relative_path(&proj, link.to_str().unwrap()), "src/link.quill");
            // A rejected `link/../file` must stay in-project, never `../outside`.
            let dotdot = proj.join("src/link.quill/../main.quill");
            let rel = relative_path(&proj, dotdot.to_str().unwrap());
            assert_eq!(rel, "src/main.quill");
            assert!(!rel.contains(".."), "parent traversal leaked: {}", rel);
        }

        let cwd = env::current_dir().unwrap();
        let cargo = cwd.join("Cargo.toml");
        assert_eq!(relative_path(Path::new(""), cargo.to_str().unwrap()), "Cargo.toml");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn manifest_anchor_requires_regular_file() {
        let base = env::temp_dir().join(format!("quill_manifest_test_{}", unique_suffix()));
        let good = base.join("good");
        let linked = base.join("linked");
        let fifo_dir = base.join("fifo");
        fs::create_dir_all(&good).unwrap();
        fs::create_dir_all(&linked).unwrap();
        fs::create_dir_all(&fifo_dir).unwrap();
        fs::write(good.join("quill.toml"), "[package]\nname = \"good\"\n").unwrap();
        assert!(has_regular_manifest(&good));

        #[cfg(unix)]
        {
            let remote = base.join("remote.toml");
            fs::write(&remote, "[package]\nname = \"remote\"\n").unwrap();
            std::os::unix::fs::symlink(&remote, linked.join("quill.toml")).unwrap();
            assert!(!has_regular_manifest(&linked));
            // A symlinked manifest must never anchor project-root discovery.
            assert_ne!(project_root_above(&linked.join("src/main.quill")).as_deref(), Some(linked.as_path()));

            let status = Command::new("mkfifo").arg(fifo_dir.join("quill.toml")).status();
            if matches!(status, Ok(s) if s.success()) {
                assert!(!has_regular_manifest(&fifo_dir));
                assert_ne!(project_root_above(&fifo_dir.join("src/main.quill")).as_deref(), Some(fifo_dir.as_path()));
            }
        }

        let _ = fs::remove_dir_all(&base);
    }
}
