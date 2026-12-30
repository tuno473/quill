# Quill

Quill is a systems programming language with Rust-like syntax, runtime-checked
contracts (`requires` / `ensures`), deterministic reference-counted memory (no
GC), and a Rust-written compiler that emits C and uses `gcc` or `clang` as its
backend.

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

Status: **v0.1.0 experimental release.** Primary validated environment: **Arch
Linux and Arch-based distributions (x86_64)** — validated on CachyOS Linux
x86_64. Other Linux distributions, macOS and Windows have **not** received
equivalent native validation; compatibility outside Arch Linux is experimental
and not guaranteed. Alpine/musl, cross-compiled Windows (Wine smoke) and
aarch64 (QEMU smoke) have partial validation only; macOS remains unvalidated.
See [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md)
for the exact scope, and
[docs/RELEASE_READINESS_REPORT.md](docs/RELEASE_READINESS_REPORT.md) for the
verified evidence and accepted limitations.

> **Experimental release.** Quill 0.1.0 is a young language implementation;
> expect rough edges and avoid assuming production readiness.

## Update 2026-12-30 — scalar and string runtime follow-up

Follow-up optimization pass on top of the 2026-12-29 snapshot. Main changes:

- **Scalar codegen:** counted integer reductions whose range proof keeps every
  term and the accumulator in `[0, u32::MAX]` now emit a guarded `uint32_t`
  loop with `_Pragma("GCC unroll 8")`, with the signed `i64` and checked
  fallbacks preserved (including panic lines).
- **String runtime:** inline slab-part release during array cleanup and a
  best-effort Linux `MADV_POPULATE_WRITE` hint for large blocks that are
  written whole (split slab/array, join and replace output). Ownership and
  peak RSS are unchanged.

### Benchmarks on the development host (2026-12-30)

Measured on **Intel Core i5-11400H, 16 GiB RAM, CachyOS Linux x86_64, glibc
2.44, gcc 16.2.1, Rust 1.99.1, Blood 0.0.26 with clang 22.1.8**, 9 rounds
after 3 warmups, CPU 2 pinned, stdout matched on every run. Quill uses its
default portable target (`--release`, no `--native`); Blood uses its default
`x86-64-v3` target with LTO off and overflow checks on. Both languages run
interleaved in the same suite.

| Workload | Quill ms | Blood ms | Blood/Quill | RSS Q / B (KiB) |
|---|---:|---:|---:|---:|
| startup | 0.291 | 0.309 | 1.06× | 1816 / 1816 |
| scalar | 62.353 | 77.835 | 1.25× | 1944 / 1944 |
| mem_rc | 4.697 | 16.439 | 3.50× | 1944 / 2164 |
| containers | 14.120 | 21.556 | 1.53× | 2072 / 2272 |
| str_ops | 0.999 | 1.059 | 1.06× | 4120 / 3320 |
| json_rt | 4.488 | 5.118 | 1.14× | 1944 / 2156 |

Quill's median beat Blood on all six workloads in this run, while using less
or equal peak RSS on five of six (`str_ops` still uses more because split
parts live in a slab; 4120 vs 3320 KiB). In the companion multilingual suite
(`bench/suite/results/phase11.json`), Quill's median also beat Rust 1.99.1 on
all six microbenchmarks (`startup` 0.297 vs 0.409 ms, `scalar` 62.401 vs
173.677 ms, `mem_rc` 4.840 vs 5.782 ms, `containers` 13.969 vs 38.808 ms,
`str_ops` 1.137 vs 1.327 ms, `json_rt` 4.556 vs 8.536 ms); C still wins
`containers` (8.126 ms) and Go wins `scalar`/`mem_rc` (161.449/2.478 ms).
These are six small microbenchmarks on **this specific hardware/system**; they
do not prove overall superiority for serious projects, and results will vary
elsewhere. The `startup` and `str_ops` margins vs Blood are single-digit and
sensitive to run noise. See
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §11 for full tables
(including C, C++ and Go), method, compiler flags and caveats.

**Outside this hardware/system, Quill is experimental.** The primary validated
environment is Arch Linux / Arch-based x86_64 on the host above; other Linux
distributions, macOS and Windows have not received equivalent native validation,
and performance and compatibility elsewhere are not guaranteed. Alpine/musl has
partial test validation, Windows has cross-compile + Wine smoke only, and
aarch64 has cross-compile + QEMU smoke only (see `docs/PLATFORM_SUPPORT.md`).
There is no formal safety proof, reference cycles still leak by design, and no claim is
made that Quill is safer than Rust. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md).

## Update 2026-12-29 — optimization snapshot and cleanup

This update publishes the hardened Quill tree after a focused optimization and
sanitization pass. Main changes:

- **Runtime:** glibc ≥ 2.32 single-threaded refcount fast path, LTO for the
  release runtime object, `-Wl,--as-needed` on Linux, 8-byte container moves.
- **Compiler/codegen:** opt-in `--native` (`-march=native`, not portable), a
  sound range-proof fast path for counted integer reductions with checked
  fallback, and `__builtin_add_overflow`-based checked add.
- **Strings:** split slab with dynamic stride, SSE2 helpers for byte stats,
  short copies and equal-length replace, single-byte split/join fast paths, and
  `q_str_append_move` for local `s = s + rhs` / `s += rhs`.
- **JSON/containers:** compact inline JSON objects (4 entries) and arrays (8
  slots) that promote to maps/arrays, per-thread QJson/QStr/QMap/QSB pools,
  SSE2 SwissTable maps, FNV key hashing, and iterative release of deep/wide
  trees.
- **Benchmarks:** new `bench/blood/` ports and runner covering six workloads in
  Quill and Blood 0.0.26; `bench/blood/results/phase10.json` and
  `bench/suite/results/phase10.json` carry the recorded evidence.
- **Cleanup:** removed local absolute paths and unrelated notes from tracked
  files; executable PoCs now derive the repository root relative to themselves.

### Benchmarks on the development host

Measured on **Intel Core i5-11400H, 16 GiB RAM, CachyOS Linux x86_64, glibc
2.44, gcc 16.2.1, Rust 1.99.1, Blood 0.0.26 with clang 22.1.8**, 7 rounds
after 2 warmups, CPU 2 pinned, stdout matched on every run. Quill uses its
default portable target (`--release`, no `--native`); Blood uses its default
`x86-64-v3` target with LTO off and overflow checks on.

| Workload | Quill ms | Rust ms | Blood ms |
|---|---:|---:|---:|
| startup | 0.288 | 0.397 | 0.285 |
| scalar | 161.997 | 172.844 | 77.881 |
| mem_rc | 3.891 | 5.518 | 16.734 |
| containers | 13.980 | 37.905 | 22.003 |
| str_ops | 1.102 | 1.156 | 1.037 |
| json_rt | 4.245 | 7.947 | 5.026 |

Quill's median was lower than Rust's on all six microbenchmarks in this run,
and it beat Blood on `mem_rc`, `containers` and `json_rt` while losing `scalar`
and `str_ops` (and tying `startup` within noise). These are six small
microbenchmarks on **this specific hardware/system**; they do not prove overall
superiority for serious projects, and results will vary elsewhere. See
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §10 for full tables
(including C, C++ and Go), method, compiler flags and caveats.

**Outside this hardware/system, Quill is experimental.** The primary validated
environment is Arch Linux / Arch-based x86_64 on the host above; other Linux
distributions, macOS and Windows have not received equivalent native validation,
and performance and compatibility elsewhere are not guaranteed. Alpine/musl has
partial test validation, Windows has cross-compile + Wine smoke only, and
aarch64 has cross-compile + QEMU smoke only (see `docs/PLATFORM_SUPPORT.md`).
There is no formal safety proof, reference cycles still leak by design, and no claim is
made that Quill is safer than Rust. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md).

## Installation and use

Prerequisites: Rust (edition 2024, so Rust 1.85 or newer), `gcc` or `clang`, and
`python3` for the validation scripts. `make` is used by some scripts.

```bash
cargo build --release            # compiler at target/release/quill
export PATH="$PWD/target/release:$PATH"
quill new my_app && cd my_app && quill run
```

See [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md) for a walkthrough and
[docs/LANGUAGE_REFERENCE.md](docs/LANGUAGE_REFERENCE.md) for the language and
standard library.

### CLI

| Command | Description |
|---|---|
| `quill new <name>` | creates a project with `quill.toml`, `src/main.quill`, `tests/basic_test.quill` |
| `quill run [file] [-- args...]` | compiles and runs (default `./src/main.quill`) |
| `quill build [file]` | builds a native binary at `.quill/<name>` |
| `quill check [file]` | lexes, parses, typechecks and runs codegen preparation without invoking C |
| `quill test [file\|dir]` | runs `fn test_*` functions or every `.quill` file in a directory |
| `quill fmt [file]` | formats source in place (idempotent) |
| `quill ast [file] [--full]` | prints the AST as JSON; `--full` includes bodies, patterns and spans |
| `quill symbols [file]` | prints a symbol index as JSON (modules, imports, functions, structs, enums) |
| `quill verify [file]` | typechecks plus static lints (unused locals, unreachable code) |
| `quill lsp` | runs a Language Server Protocol server on stdio |
| `quill clean` | removes `.quill/` |

Options: `--json` (machine-readable diagnostics), `--full` (complete AST),
`--release` (`-O3 -DNDEBUG -flto`), `--native` (`-march=native`, tunes for the
host CPU and is not portable), `--debug` (DWARF debug info with `#line`
mapping), `--deny-warnings` (`quill verify` exits 1 on lints), `--emit-c` (keep
the generated C at `.quill/<name>.c`), `--cc <compiler>`, `--link <file|lib>`
(repeatable; link C/C++ objects, archives, sources or `-l` libraries).
`QUILL_BACKEND=legacy` selects the frozen legacy backend for `build`/`run`/`test`
(no `Option`/`Result`/`?`; `check` always uses the HIR backend).

Diagnostics are available as text or JSON, e.g.:

```json
{"code":"E135","severity":"error","file":"bad.quill","line":2,"col":18,"message":"expected int, found str","hint":"use `as` for an explicit conversion"}
```

There is no per-subcommand `--help`; run `quill --help` for the full listing.

## Language at a glance

- **Types**: `int` (i64), `float` (f64), `bool`, `str`, `()`, `[T]`,
  `Map[K, V]` (`K` must be hashable: `int`, `str`, `bool`, `()`, or a
  struct/enum of those; `float` is not allowed),
  `Json`, `Option[T]`, `Result[T, E]`, structs, enums (unit, tuple or named
  fields), arrays/tuples of user types.
- **Variables**: `let x = ...` immutable, `var x = ...` mutable; optional
  annotation `let x: T = ...`. Fields, indices and map entries are assignable
  when the base binding is `var`.
- **Control flow**: `if`/`else` (also as an expression), `while`, `loop`,
  `for x in a..b`, `for x in a..=b`, `for x in array`, `break`, `continue`,
  `return`.
- **`match`**: literal patterns (`int`, `str`, `bool`), `_`, `if` guards, enum
  variants `Enum.Variant(a, b)` and `Enum.Variant { field, .. }`. `match` is
  exhaustive at runtime (a panic if no arm matches).
- **Operators**: `+ - * / %`, `== != < <= > >=`, `&& || !`, `as` (int <-> float),
  compound assignments `+= -= *= /=`. `+` concatenates `str`.
- **Checked arithmetic (defined semantics, identical in debug and release)**:
  `+ - *`, unary negation and `abs` panic on `int` overflow (`.wrapping_*` and
  `.saturating_*` methods exist); `/` and `%` panic on zero divisor or
  `MIN / -1` / `MIN % -1`. Constant overflow/division is rejected at compile
  time (`E143`/`E144`). `float as int` and `to_int` panic on non-finite or
  out-of-`i64` values; `int as float` is the IEEE conversion.
- **Functions**: `fn name(a: T) -> R { ... }`; the last expression without `;`
  is the return value.
- **Contracts**: optional `requires { cond }` (checked on entry) and
  `ensures { cond }` (checked before each `return`, with `result` bound to the
  returned value). These are runtime checks today; there is no static/formal
  verifier yet.
- **`extern fn`**: declares a C function (`extern fn c_add(a: int, b: int) -> int;`)
  or exports a Quill function with C ABI (`extern fn f(...) { ... }`).
- **Modules**: `import foo;` resolves `foo.quill` next to the file or in `src/`;
  call as `foo.bar()`. Alias with `import foo as f;`.
- **Phase 2 features** (covered by `scripts/test_features.sh`): macros
  (`macro double(x) { x + x }`, invoke with `double!(21)`), generics for
  functions/structs/enums with inference, traits and bounds
  (`trait Show { fn show(self) -> str; }`, `impl Show for Point { ... }`,
  `fn render[T: Show](v: T) -> str`), closures with capture, threads and
  blocking TCP (`net`).

### Option / Result and `?`

`Option[T]` (`Some(v)` / `None`) and `Result[T, E]` (`Ok(v)` / `Err(e)`) are
implemented in the Typed-HIR backend. Postfix `?` propagates `None`/`Err` from
a function returning the matching type; in a `fn main() -> Result[T, E]` it
returns early with the error. The legacy backend (`QUILL_BACKEND=legacy`) does
not support them.

### Standard library

Built-in modules: `json`, `fs`, `os` (alias `cli`), `time`, `math`, `thread`,
`net`. Global builtins: `print`, `println`, `eprint`, `eprintln`, `len`,
`str`/`to_str`, `int`, `float`, `abs`/`min`/`max`,
`sqrt`/`pow`/`floor`/`ceil`/`round`/`sin`/`cos`/`tan`/`log`/`exp`, `panic`,
`assert`, `read_line`, `read_file` (returns `""` on error), `write_file -> bool`,
`args`, `clock_ms`, `random(lo, hi)`, `exit`.

Common methods:

- `str`: `len is_empty trim trim_start trim_end upper/to_upper lower/to_lower
  find/index_of contains starts_with ends_with replace repeat slice/substr
  char_at split chars char_len/chars_count lines to_int/parse_int
  to_float/parse_float to_str`
- `[T]`: `len is_empty push pop get first last clear copy slice join sort
  reverse contains index_of remove insert reserve` (`join` only on `[str]`;
  `sort` on int/float/str arrays)
- `Map`: `len is_empty has get get_or set remove keys values clear reserve` plus
  `m[k]` sugar
- `Json`: `kind is_null len as_int/int as_float/float as_bool/bool as_str/str
  get get_or has at set push stringify/to_str pretty`
- `int`: `abs to_str to_float min max wrapping_add wrapping_sub wrapping_mul
  saturating_add saturating_sub saturating_mul`
- `float`: `abs to_int to_str round floor ceil fmt(dec)`
- `bool`: `to_str`
- `Option`: `is_some is_none unwrap expect unwrap_or ok_or`
- `Result`: `is_ok is_err unwrap expect unwrap_err unwrap_or ok err`

`fs.write_atomic` writes a temporary file in the same directory, `fsync`s and
replaces via `rename` (POSIX) or `_commit` + `MoveFileExA` (Windows). It does
not implement a lock for read-modify-write.

Full details: [docs/LANGUAGE_REFERENCE.md](docs/LANGUAGE_REFERENCE.md).

## Memory, performance and safety

- `str`, `[T]`, `Map` and `Json` use **reference counting** (deterministic, no
  GC). Codegen inserts `retain`/`release` automatically; variables are released
  at scope exit and temporaries at statement end, including `return`, `break`
  and `continue`. Structs and enums own their refcounted fields via generated
  `q_ret_<T>` / `q_drop_<T>` hooks, and containers of user types use retain/drop
  hooks.
- Reference counts are **atomic** (`q_rc_*`) on the multi-threaded and
  non-glibc paths, which makes concurrent retain/release and shared read-only
  JSON graphs safe. On glibc ≥ 2.32 single-threaded processes a
  `__libc_single_threaded` fast path avoids locked read-modify-writes; mutating
  the same JSON graph from several threads is not supported. See
  [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md).
- In release (`-O3 -DNDEBUG -flto`) `gcc`/`clang` can inline and optimize the
  generated C. In debug/`check`, extra checks and hints are active.
- Array bounds, division, map keys, `requires`/`ensures` and non-exhaustive
  `match` fail with a clear panic instead of corrupting memory.
- Benchmarks live in `bench/` (`bench/run.sh`, `bench/suite/run.py`,
  `bench/blood/run.py`, `bench/suite/rc_overhead.py`). On the development host
  (Intel Core i5-11400H, CachyOS Linux x86_64, glibc 2.44; 2026-12-30, 9 rounds,
  CPU pinned) Quill's median beat Rust 1.99.1 in the six microbenchmarks
  (`startup` 0.30 vs 0.41 ms, `scalar` 62.4 vs 173.7 ms, `mem_rc` 4.8 vs 5.8 ms,
  `containers` 14.0 vs 38.8 ms, `str_ops` 1.14 vs 1.33 ms, `json_rt` 4.56 vs
  8.54 ms). Against Blood 0.0.26 it won all six workloads (`startup` 1.06×,
  `scalar` 1.25×, `mem_rc` 3.50×, `containers` 1.53×, `str_ops` 1.06×,
  `json_rt` 1.14×), with equal or lower peak RSS on five of six. These are
  microbenchmarks measured on one specific hardware/system, not a general
  superiority claim; outside it Quill is experimental. See
  [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) for method, full
  tables and caveats.

### Known limitations (v0.1)

- Reference cycles are not collected: RC does not break cycles. Direct
  self-insertion (`a.push(a)`, `j.set(k, j)`) and direct or indirect `Json`
  cycles are rejected with a panic at runtime (release included). `Map` and
  struct cycles are not detected and leak until `Weak[T]`/cycle collection
  exists (`docs/MEMORY_MODEL.md`).
- `ensures` is a runtime check; there is no static/formal verifier.
- `thread.spawn` does not capture variables (`E267`) and does not accept nested
  closures (`E269`); there are no channels; `net` is blocking.
- Concurrency/JSON: shared read-only JSON access across threads is safe; mutating
  the same graph concurrently is unsupported.
- `fs.write_atomic` does not lock read-modify-write. The SSG serializes builds
  of the same project with a directory lock; the CLI and JSON processor have no
  read-modify-write lock (the file stays intact, but concurrent writers may lose
  updates).
- `Map` keys of user types are supported only when hashable (fields of
  `int/str/bool/()` or structs/enums of those; `float` is rejected); otherwise `E103`.
- Strings: `len()`, indexing and `slice` are byte-based UTF-8; `char_at`,
  `chars()` and `char_len()` operate on code points. `upper`/`lower` are ASCII
  only. Grapheme clusters require Unicode tables (roadmap).
- Nested enum patterns such as `Some(Some(x))` are not supported; bind the field
  and `match` again.
- `for` iterates ranges and arrays; for `Map` use `.keys()`/`.values()`, for
  `str` use `.chars()`/`.lines()`.
- Platform: the runtime has `_WIN32` code paths (console, `fs`, `os`, `sleep`)
  aimed at MinGW-w64. Windows has **not** received native validation and is not
  claimed supported; only cross-compilation from Linux (`zig cc`, optional
  Wine smoke) is checked. macOS is unvalidated; aarch64 Linux has only
  cross-compile + QEMU smoke validation; Alpine/musl has partial validation.
  See [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md).
- Security scope: see
  [docs/PERSISTENT_SECURITY_MISSION_REPORT.md](docs/PERSISTENT_SECURITY_MISSION_REPORT.md)
  for the accepted TOCTOU, `--link`/`CPATH`, NET-05 and platform boundaries.
  This is not a claim of absolute security.

## Security mission history

Historical security reports and PoCs are preserved under `docs/` and `redteam/`:
`PERSISTENT_SECURITY_MISSION_REPORT.md`,
`THIRD_RED_TEAM_SECURITY_REPORT.md`, remediation reports, and the full
`redteam/` evidence tree. They describe earlier tested commits; read the final
report for the disposition summary and accepted limitations.

## Tests

`quill test` runs every `.quill` in `tests/` (or the given file/directory). A
file without `main` gets a generated `main` that calls every parameterless
`fn test_*`. `assert(cond)` panics with file/line on failure.

```bash
quill test tests/
scripts/check_memory.sh        # ASan + UBSan + LSan
scripts/fuzz.sh                # deterministic frontend + runtime fuzzing
scripts/mutation_check.sh      # verifies the suite detects injected defects
scripts/validate.sh            # standard validation (--fast skips fuzz/mutation)
scripts/test_arith_panics.sh
scripts/test_overflow_fallback.sh
scripts/check_concurrency.sh
scripts/test_features.sh
```

`scripts/validate.sh` builds the release compiler first, runs the Rust and Quill
tests, sanitizer and security suites, apps/SSG tests, cross-compile, tooling and
feature tests, then fuzzing, mutation testing and benchmarks. It exits `77` with
`VALIDATION INCOMPLETE` if any prerequisite is skipped (for example
`validate.sh --fast` always skips fuzzing and mutation testing, so exit 77 is
not a PASS). Default per-step timeout is 600 s, mutation testing 1200 s.

On the primary validated environment (Arch-based CachyOS Linux x86_64, gcc
16.2.1, clang 23.1.5, zig 0.17.1, wine 11.22) the full `scripts/validate.sh`
run from a fresh export passed with exit 0: all 22 steps PASS, 157 Rust tests,
34 passed/0 failed Quill tests (3 informational skips), fuzzing (20,000
frontend cases, 100,000 runtime iterations),
17/17 mutations detected, Windows cross-compile + Wine smoke, and benchmarks.
See [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) and
[docs/RELEASE_READINESS_REPORT.md](docs/RELEASE_READINESS_REPORT.md).

## Repository layout

- `src/lexer.rs`, `src/parser.rs`, `src/ast.rs` — frontend.
- `src/hir/` — typed HIR backend (typecheck, ownership, codegen prep, M1–M6).
- `src/codegen/{mod,expr,stmt}.rs` — legacy backend: types, ownership/refcount,
  C codegen.
- `src/fmt.rs` — canonical formatter.
- `src/main.rs` — CLI, module resolution, diagnostics, C compiler invocation.
- `runtime/quill_rt.{h,c}` — C runtime embedded in the compiler.
- `tests/`, `tests/memory/`, `tests/modules/`, `tests/security/`, `examples/`,
  `bench/`, `apps/`, `ssg/`.
- `docs/` — design, audit, security and release documents.

## Documentation

- [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md) — install, project
  workflow, examples, troubleshooting.
- [docs/LANGUAGE_REFERENCE.md](docs/LANGUAGE_REFERENCE.md) — language, stdlib,
  CLI, FFI, memory model.
- [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) — reproducible
  benchmarks and the `mem_rc` refcount-overhead analysis.
- [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) — experimental release
  scope, primary validated environment (Arch Linux / Arch-based), and
  untested platforms.
- [docs/RELEASE_READINESS_REPORT.md](docs/RELEASE_READINESS_REPORT.md) —
  experimental release verdict, verified evidence, and accepted limitations.
- [docs/RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md) and
  [docs/CI_RECOMMENDATIONS.md](docs/CI_RECOMMENDATIONS.md) — release process.
- [docs/PERSISTENT_SECURITY_MISSION_REPORT.md](docs/PERSISTENT_SECURITY_MISSION_REPORT.md)
  — security mission results and accepted limitations.
- Design/architecture: `docs/COMPILER_ARCH.md`, `docs/MEMORY_MODEL.md`,
  `docs/STDLIB.md`, `docs/ROADMAP.md` (mostly Spanish and historical; the
  notes marked "vigencia" reflect the latest state).

## License

This project is licensed under the **MIT + NO CLAUDE License (MITNC-1.0)**, a source-available license that explicitly excludes Anthropic, PBC and its Affiliates from usage rights while permitting others. See the [LICENSE](LICENSE) file for full terms, [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for third-party dependency attribution, and [`docs/LICENSE_EVALUATION.md`](docs/LICENSE_EVALUATION.md) for detailed evaluation.

## Roadmap

REPL and richer LSP, static contract verification, `Weak[T]`/cycle collection,
channels and capture in `thread.spawn`, and native Windows builds. See
`docs/ROADMAP.md`.
