# Quill

Quill is an experimental systems programming language with Rust-like syntax,
runtime-checked contracts (`requires` / `ensures`), deterministic
reference-counted memory (no GC), and a zero-dependency Rust compiler that
emits portable C11 and builds with `gcc` or `clang`.

```quill
struct Point { x: int, y: int }

enum Shape {
    Circle(float),
    Rect { w: float, h: float },
    Dot,
}

fn area(s: Shape) -> float {
    return match s {
        Shape.Circle(r) => 3.0 * r * r,
        Shape.Rect { w, h } => w * h,
        Shape.Dot => 0.0,
    }
}

fn fact(n: int) -> int
    requires { n >= 0 }
    ensures { result >= 1 }
{
    if n <= 1 { return 1; }
    return n * fact(n - 1)
}

fn main() {
    println("area = ", area(Shape.Circle(2.0)));
    println("fact(10) = ", fact(10));
}
```

## Status

**v0.1.0 experimental release.** The primary validated environment is **Arch
Linux and Arch-based distributions on x86_64** (validated on CachyOS Linux
x86_64). Other Linux distributions, macOS and Windows have not received
equivalent native validation; Alpine/musl, cross-compiled Windows (Wine smoke)
and aarch64 (QEMU smoke) have partial validation only. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for exact scope,
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §19.10 for the current
validated evidence and accepted limitations
(`docs/evidence/validation_1091664.log`), and the historical 2026-12-27
snapshot [docs/RELEASE_READINESS_REPORT.md](docs/RELEASE_READINESS_REPORT.md).

Quill is young: expect rough edges and do not assume production readiness.
Stability policy: exit codes (`0`/`1`/`2`), diagnostic codes and JSON schema
names are stable and additive; fields and tools may be added, never renamed or
removed. Source-level compatibility is not yet promised across versions
(SemVer `0.x`). Known limits: RC cycles leak by design (no GC/`Weak`), there is
no `Send`/`Sync` checker and concurrent mutation of shared values is
unsupported, contracts are runtime-checked only, `quill fmt` normalizes
indentation/blank lines and collapses runs of inline spaces/tabs outside
strings/comments (single file, does not split/join lines, so minified input can
stay unchanged), and
`quill check`/`verify`/`fmt` take one file per invocation. Real-model agent
evidence is one single-sample smoke run (4 fixtures, one model, commit
`30b3e84`); no general agent-superiority claim is made. MITNC-1.0 is
source-available, not an OSI-approved license.

## Quick start

Prerequisites: Rust 1.85 or newer (edition 2024), `gcc` or `clang`, and
`python3` for validation scripts.

```bash
cargo build --release
export PATH="$PWD/target/release:$PATH"

quill new my_app
cd my_app
quill run
```

A new project contains `quill.toml`, `src/main.quill`,
`tests/basic_test.quill`, `AGENTS.md` and `.gitignore`. The agent loop is:

```bash
quill check --json src/main.quill
quill verify --json
quill test --json
quill fmt --check --json src/main.quill
```

See [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md) for a walkthrough and
[docs/LANGUAGE_REFERENCE.md](docs/LANGUAGE_REFERENCE.md) for the full language
and standard library reference.

## CLI

| Command | Purpose |
|---|---|
| `quill new <name>` | create a project scaffold |
| `quill run [file] [-- args...]` | compile and run (default `./src/main.quill`) |
| `quill build [file]` | build a native binary under `.quill/` |
| `quill check [file]` | lex, parse, typecheck and prepare codegen without invoking C |
| `quill verify [file]` | typecheck plus static lints (unused locals, unreachable code) |
| `quill test [file\|dir]` | run `fn test_*` tests or all `.quill` files in a directory |
| `quill fmt [file] [--check]` | format source in place; `--check` is a dry run |
| `quill ast [file] [--full]` | print the AST as JSON |
| `quill symbols [file]` | print a symbol index as JSON |
| `quill context [file]` | print project context JSON for agents |
| `quill skills [list\|ref]` | print the bundled agent skill or a reference |
| `quill lsp` | Language Server Protocol server on stdio |
| `quill mcp` | read-only Model Context Protocol server on stdio |
| `quill clean` | remove `.quill/` build artifacts |
| `quill help [command]` | focused per-command help |

Common flags: `--json` for machine-readable diagnostics/reports, `--release`
(`-O3 -DNDEBUG`; Clang uses ThinLTO on runtime and user modules, GCC keeps
runtime-only `-flto`), `--native` (`-march=native`, host-only and not
portable), `--debug`, `--deny-warnings`, `--emit-c`, `--cc <compiler>` and
repeatable `--link <file|lib>`. `QUILL_BACKEND=legacy` selects the frozen
legacy backend for `build`/`run`/`test`; it does not support
`Option`/`Result`/`?`, and `check` always uses the typed HIR backend.

Diagnostics are available as text or NDJSON, for example:

```json
{"code":"E135","severity":"error","file":"src/main.quill","line":2,"col":18,"message":"expected int, found str","hint":"use `as` for an explicit conversion"}
```

## Language at a glance

- **Types**: `int` (i64), `float` (f64), `bool`, `str`, `()`, `[T]`,
  `Map[K, V]`, `Json`, `Option[T]`, `Result[T, E]`, structs and enums (unit,
  tuple or named fields).
- **Bindings**: `let` immutable, `var` mutable; optional `: T` annotations.
- **Control flow**: `if`/`else` expressions, `while`, `loop`, `for` over ranges
  and arrays, `break`, `continue`, `return`, and `match`.
- **Contracts**: `requires { ... }` and `ensures { ... }` (with `result`) are
  runtime checks today; there is no static/formal verifier yet.
- **Modules**: `import foo;` resolves `foo.quill` beside the file or in `src/`;
  call members as `foo.bar()`. Aliases use `import foo as f;`.
- **Generics, traits, closures**: generic functions/structs/enums, trait bounds,
  and closures with capture are supported.
- **Checked arithmetic**: `+ - *`, unary `-`, `abs`, `/` and `%` have defined
  semantics and panic on overflow, zero divisor or `MIN / -1` in debug and
  release. `wrapping_*` and `saturating_*` methods are available.
- **Standard library**: built-in modules `json`, `fs`, `os` (alias `cli`),
  `time`, `math`, `thread` and `net`; global builtins include `print`,
  `println`, `len`, `panic`, `assert`, `read_line`, `read_file`,
  `write_file`, `args`, `clock_ms`, `random` and `exit`.
- **FFI and network**: `extern fn` for C ABI interop, TCP sockets and
  nonblocking `net.poll_read`, `net.poll_write`, `net.try_send` and
  `net.try_recv`.

Full syntax, methods and examples are in
[docs/LANGUAGE_REFERENCE.md](docs/LANGUAGE_REFERENCE.md).

## Built for AI agents

- **Self-contained reference**: `quill skills list` exposes the bundled agent
  skill and references (`cli`, `errors`, `testing`, `projects`, `language`);
  the binary embeds them, so no external docs are required.
- **Machine-readable by default**: `check`, `verify`, `test`, `fmt`, `ast`,
  `symbols`, `context` and `skills` support JSON output with stable schemas
  (`quill-test/1`, `quill-skills/1`, and NDJSON diagnostics). Failure paths
  report real paths and causes, including missing targets and unreadable files.
- **Actionable diagnostics**: errors carry a code, location and hint (for
  example `let mut` suggests `var`, and missing imports list searched
  locations).
- **Consistent imports**: `quill check` and `quill test` both resolve
  `src/<module>.quill`, including from test files.
- **Editor and agent integration**: `quill lsp` provides diagnostics, hover,
  completion, definitions, references, symbols, rename and workspace symbols;
  `quill mcp` exposes read-only tools confined to the workspace (no writes,
  code execution or network). See
  [skills/quill/SKILL.md](skills/quill/SKILL.md) and
  [docs/AI_FIRST_CONTRACT.md](docs/AI_FIRST_CONTRACT.md).
- **Blind AI-first evaluations**: two fresh-context evaluators scored the
  toolchain on first run, error actionability, JSON fidelity, learnability and
  loop efficiency. The second run (commit `fad43e1`) scored **5/5, 4/5, 4/5,
  5/5, 4/5** and completed a `src/lib.quill` + imported-test task in four
  commands. These are single samples, not a general agent benchmark; details
  are in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §19.7.

## Memory, safety and runtime

- **Deterministic memory**: `str`, `[T]`, `Map`, `Json`, structs and enums use
  reference counting with automatic retain/release; there is no tracing GC.
  Refcounts are atomic on multi-threaded paths, making shared read-only JSON
  access safe; concurrent mutation of the same JSON graph is unsupported.
- **Cycle policy**: direct self-insertion and direct/indirect `Json` cycles are
  rejected with a panic. Indirect `Map` and struct/enum cycles can leak until
  `Weak[T]` or cycle collection exists; see
  [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md).
- **Checked runtime**: arithmetic overflow and division rules are defined in
  release as well as debug; `assert` and failed contracts panic with file/line
  information. Release builds do not disable overflow checks.
- **Hardened tool boundaries**: source reads are confined and checked;
  `quill fmt` writes atomically through a verified descriptor and rejects
  swapped ancestors/symlink targets; build cache entries are sealed, locked
  and bounded; `quill mcp` is read-only and workspace-confined.
- **Security is not absolute**: accepted TOCTOU/platform boundaries and the
  full remediation history are documented in
  [docs/PERSISTENT_SECURITY_MISSION_REPORT.md](docs/PERSISTENT_SECURITY_MISSION_REPORT.md).

## Performance snapshot

Clean-tree benchmarks at commit `e3c7398` (15 rounds, 3 warmups, no
`taskset`, single noisy host; evidence in `bench/*/results/phase18.json`) are
summarized in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §19:

- **Versus C/C++/Rust/Go**: Quill had the lowest median on **6/10** workloads
  and lowest-or-equal peak RSS on **10/10**.
- **Re-measured at `1091664`** (clean tree, 15 rounds, cooling pause 80 °C):
  `bench/suite/results/phase20.json` shows **6/10** lowest medians and 10/10
  lowest-or-equal RSS versus C/C++/Rust/Go; losses are `mem_rc`, `containers`,
  `scalar_mul_mod` and `scalar_branch`.
- **Versus Blood 0.0.30**: Quill won **5/10** workloads at phase 18. At
  `1091664` (`bench/blood/results/phase20.json`): Quill wins **6/10**; Blood
  wins `scalar`, `json_rt`, `scalar_neg_div` and `scalar_branch`; Quill RSS is
  lowest-or-equal on 5/10.
- **Versus Rattle 0.1.0-preview.4**: Quill won **6/10** workloads at phase 18;
  Rattle ships a `static-pie` binary (explaining most of the `startup` gap)
  and its ownership drops beat Quill's atomic RC on `mem_rc`. At `1091664`
  (`bench/rattle/results/phase20.json`): Quill wins **7/10**, Rattle wins
  `startup`, `mem_rc` and `containers`, and Rattle RSS is lower on 10/10.
- **Zero 0.21.2**: only a flow probe was measured (`test`, `verify`, `audit`
  and MCP tool count), not the full performance suite.

These are per-host measurements, not a general superiority claim. Open
performance gaps include `scalar`, `json_rt`, `scalar_neg_div` and
`scalar_branch` versus Blood, and `startup`, `mem_rc` and `containers` versus
Rattle.

## Testing and validation

```bash
quill test tests/                 # Quill-level tests
cargo test --release              # compiler and integration tests
scripts/test_tooling.sh           # CLI, JSON, LSP and project tooling
scripts/check_memory.sh           # ASan + UBSan + LSan
scripts/fuzz.sh                   # deterministic frontend + runtime fuzzing
scripts/mutation_check.sh         # inject defects and verify detection
scripts/validate.sh --fast        # build, unit, security, apps, tooling (skips fuzz/mutation/benchmarks)
scripts/validate.sh               # full validation
```

`scripts/validate.sh` builds the release compiler first, runs the Rust and
Quill tests, sanitizer/security suites, apps/SSG tests, cross-compile, tooling
and feature tests, then fuzzing, mutation testing and benchmarks. It exits `77`
with `VALIDATION INCOMPLETE` when any prerequisite is skipped (for example
`validate.sh --fast` skips fuzzing/mutation/benchmarks). On the primary
validated environment, full `scripts/validate.sh` passed on the candidate code
commit `1091664` with `VALIDATION OK` (exit 0, 35 PASS, 0 SKIP), including
ASan/UBSan/LSan, TSan, security suites, apps/SSG, fuzzing, mutation testing and
benchmarks; `cargo test --release` reported 197 passed/1 ignored and
`quill test tests/` 36 passed/3 skipped. The sanitized log with commit,
toolchain and binary hash is archived at
`docs/evidence/validation_1091664.log` with a SHA-256 sidecar.
The 5-language matrix, Blood and Rattle comparisons and the scripted agent
evaluation were re-measured on the clean tree at `1091664`
(`bench/*/results/phase20.json`); application benchmarks were re-measured on
the clean docs commit `766ccee` (same code,
`apps/bench/results/bench_phase20.json`). Zero remains a workflow probe only
(see `docs/PERFORMANCE_REPORT.md` §19).

## Repository layout

- `src/` — Rust compiler frontend, typed HIR backend, codegen, formatter, CLI,
  LSP and MCP server.
- `runtime/` — embedded C11 runtime (`quill_rt.{h,c}`).
- `tests/` — Rust/Quill tests, memory, module, security and feature suites.
- `bench/` — benchmark harnesses and archived evidence for Quill, Blood,
  Rattle and Zero.
- `apps/` — example and benchmark applications (HTTP server, JSON processor,
  notes CLI and shared SSG).
- `skills/` — bundled agent skill and references.
- `scripts/` — validation, security, fuzzing and tooling checks.
- `docs/` — language reference, design, security, performance and platform
  reports.
- `examples/`, `redteam/`, `ssg/` — examples, historical red-team evidence and
  static site generator.

## Documentation

- [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md) — install, workflow,
  examples and troubleshooting.
- [docs/LANGUAGE_REFERENCE.md](docs/LANGUAGE_REFERENCE.md) — language, stdlib,
  CLI, FFI and memory model.
- [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) — reproducible
  benchmarks, phase-18/19 evidence and limits.
- [docs/AI_FIRST_CONTRACT.md](docs/AI_FIRST_CONTRACT.md) — CLI/JSON/LSP/MCP
  contracts for agents.
- [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) — tested and untested
  platforms.
- [docs/RELEASE_READINESS_REPORT.md](docs/RELEASE_READINESS_REPORT.md) —
  release verdict and accepted limitations.
- [docs/PERSISTENT_SECURITY_MISSION_REPORT.md](docs/PERSISTENT_SECURITY_MISSION_REPORT.md)
  — security results and residual boundaries.
- Design/architecture: [docs/COMPILER_ARCH.md](docs/COMPILER_ARCH.md),
  [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md), [docs/STDLIB.md](docs/STDLIB.md)
  and [docs/ROADMAP.md](docs/ROADMAP.md).

## License

This project is licensed under the **MIT + NO CLAUDE License (MITNC-1.0)**, a
source-available license that excludes Anthropic, PBC and its Affiliates from
usage rights while permitting others. See [LICENSE](LICENSE),
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and
[docs/LICENSE_EVALUATION.md](docs/LICENSE_EVALUATION.md) for details.

## Roadmap

REPL and richer LSP, static contract verification, `Weak[T]`/cycle collection,
channels/capture in `thread.spawn`, and native Windows builds. See
[docs/ROADMAP.md](docs/ROADMAP.md).
