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

## Update 2026-12-30 — phase 12: audits, 10-workload benchmarks and real apps

Phase-12 update. The microbenchmark evidence was measured on the code that
became commit `4a30fbc`; the app benchmark ran from a clean tree at `55ec7ea`;
the documentation and results were committed afterwards on `main`. Main
changes:

- **Scalar audit and workloads:** the `uint32_t` reduction fast path was
  audited for soundness, UB and panic parity without finding bugs; regression
  tests were added (`tests/scalar_u32_audit_test.quill` and six panic cases).
  Four new scalar workloads (`scalar_mod_var`, `scalar_mul_mod`,
  `scalar_neg_div`, `scalar_branch`) run in both benchmark runners.
- **Benchmark method:** both runners now use randomized balanced order
  (ABBA/BAAB pairs for Quill vs Blood; randomized Latin-block rotations for
  five languages), 9 rounds after 3 warmups, 95% confidence intervals, IQR,
  peak RSS, binary size, compiler flags and source/tree fingerprints.
- **Memory/concurrency audit:** no new UAF, double free or race was found. The
  missing direct self-insertion guard for `QK_MAP` was added (panic
  `cycle: map contains itself`) with a regression test, and the cycle and
  concurrency documentation was corrected. User-defined `Map`/struct cycles
  still leak by design; mutating a shared JSON graph concurrently is
  unsupported.
- **String RSS and slabs:** `str_ops` peak RSS remains 4120 KiB vs Blood 3320
  KiB (split parts live in a 48-byte-stride slab with a NUL terminator). An
  A/B run with a local `madvise`-disabling shim measured `str_ops` at 1.264 ms
  without `MADV_POPULATE_WRITE` vs 1.043 ms with it (21 alternating reps, same
  peak RSS); `json_rt` was unchanged (4.369 vs 4.381 ms). Slab probes covering
  reuse, large-block release and partial release were clean under
  ASan+UBSan+LSan.
- **Apps:** Go ports were added for the JSON processor, notes CLI and HTTP
  server. `apps/bench/run_bench.py` now builds every app from source, records
  full binary SHA-256, compiler flags, source fingerprint and load average,
  measures compilation and runs a 20 s stability phase. The C CLI link was
  fixed (`-ljson-c`).
- **Platform checks:** Windows x86_64/x86 cross-compile + Wine smoke, Alpine
  3.25.1/musl under `bwrap`, x86_64 static-musl and aarch64 static-musl +
  QEMU smoke/tests passed. macOS remains unvalidated beyond emitting Mach-O
  objects.
- **Full gate:** `scripts/validate.sh` passed with exit 0 (25 PASS stages,
  158 Rust tests, 35 Quill tests with 3 informational skips, GCC/Clang
  ASan+UBSan+LSan, TSan, apps 343/343 plus 39/39 security checks, fuzzing
  20,000 frontend + 100,000 runtime cases, mutation 17/17).

### Benchmarks on the development host

Measured on **Intel Core i5-11400H, 16 GiB RAM, CachyOS Linux x86_64, glibc
2.44, gcc 16.2.1, Rust 1.99.1, Go 1.27.4, Blood 0.0.26 with clang 22.1.8**.
Both runners pinned execution to CPU 2, with 9 rounds and 3 warmups; stdout
matched on every run. Quill uses its portable `--release` target (`-O3
-DNDEBUG -flto`, no `--native`); Blood uses its default release target
(`x86-64-v3`, LTO off, overflow checks on). Package temperatures during phase
12 ranged 66–98 °C and the CPU governor was `powersave` (EPP
`performance`); absolute times were about 20% slower than the cooler phase-11
run, so compare ratios rather than cross-phase absolute times.

| Workload | Quill ms | Blood ms | Blood/Quill | RSS Q / B (KiB) |
|---|---:|---:|---:|---:|
| startup | 0.283 | 0.291 | 1.03× | 1816 / 1816 |
| scalar | 62.391 | 79.129 | 1.27× | 1944 / 1944 |
| mem_rc | 5.099 | 17.887 | 3.51× | 1944 / 2164 |
| containers | 15.262 | 23.607 | 1.55× | 2072 / 2272 |
| str_ops | 0.997 | 1.034 | 1.04× | 4120 / 3320 |
| json_rt | 4.363 | 5.045 | 1.16× | 1944 / 2156 |
| scalar_mod_var | 64.181 | 83.409 | 1.30× | 1944 / 1948 |
| scalar_mul_mod | 54.375 | 66.203 | 1.22× | 1944 / 1948 |
| scalar_neg_div | 28.428 | 31.028 | 1.09× | 1944 / 1948 |
| scalar_branch | 429.513 | 366.044 | 0.85× | 1944 / 1948 |

Quill had the lower median on 9/10 workloads; Blood won `scalar_branch`
(366.044 vs 429.513 ms, 0.85×). The `startup` (1.03×) and `str_ops` (1.04×)
margins are single-digit and their 95% CIs touch or overlap, so they are not a
clear speed separation. Quill used equal or less peak RSS on 9/10; `str_ops`
remains higher (4120 vs 3320 KiB). Quill binaries were 16–60 KB vs Blood
105–223 KB, and Quill builds were 335–933 ms vs Blood's 209–955 ms. Full CIs,
IQRs and temperatures are in
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §12.2 and
`bench/blood/results/phase12.json`.

| Workload | Quill | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|
| startup | 0.356 | 0.434 | 0.980 | 0.517 | 0.763 |
| scalar | 72.452 | 194.156 | 194.948 | 203.964 | 188.635 |
| mem_rc | 5.236 | 13.775 | 8.829 | 6.016 | 2.794 |
| containers | 15.915 | 8.854 | 11.236 | 41.823 | 44.725 |
| str_ops | 1.011 | 1.653 | 2.680 | 1.281 | 2.348 |
| json_rt | 5.354 | 9.179 | 8.202 | 10.167 | 70.297 |
| scalar_mod_var | 74.453 | 73.129 | 74.104 | 75.324 | 90.992 |
| scalar_mul_mod | 54.000 | 54.068 | 54.624 | 68.006 | 63.626 |
| scalar_neg_div | 29.425 | 27.959 | 28.504 | 38.472 | 31.932 |
| scalar_branch | 436.761 | 268.953 | 273.775 | 214.356 | 405.177 |

Quill's median beat Rust on 9/10 (it loses `scalar_branch`, 436.761 vs
214.356 ms, 0.49×). C was fastest on `containers`, `scalar_mod_var` and
`scalar_neg_div`; Go was fastest on `mem_rc`; Rust was fastest on
`scalar_branch`; Quill was fastest on `startup`, `scalar`, `str_ops`,
`json_rt` and, narrowly, `scalar_mul_mod`. Quill peak RSS was 1816–4120 KiB
(C 2036–4104, C++ 4112–6560, Rust 2456–3824, Go 1784–8180) and binaries were
16–60 KB vs C 16–21 KB, C++ 16–45 KB, Rust 4.5 MB and Go 2.4–4.0 MB. Quill's warm compile median was
424.6 ms, slower than C (37.8), C++ (318.3), Rust (62.3) and Go (36.1). Full
CIs, IQRs and per-workload compile data are in report §12.3 and
`bench/suite/results/phase12.json`.

### Real application benchmarks

Three complete apps (JSON processor, notes CLI, HTTP server) were built from
source and compared across Quill, C, Rust and Go. All 18 output/equivalence
checks matched, all HTTP profiles had zero errors, and all four servers were
alive after load. Medians: compile 2 reps, processor 5/5/3 reps
(1k/10k/100k), CLI 5 reps (startup 30), HTTP 3 reps, stability 20 s. This app
run used fixed implementation order Quill→C→Rust→Go and recorded load average
6.36 at start, so it is less controlled than the randomized microbenchmarks.

| Measurement | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| Processor 100k (ms / maxRSS kB) | 378.0 / 265,952 | 380.7 / 282,780 | 77.3 / 56,624 | 429.3 / 148,096 |
| CLI startup (ms / RSS kB) | 0.393 / 1,912 | 0.453 / 1,984 | 0.517 / 2,624 | 0.800 / 2,840 |
| HTTP `mixed_c8` (rps / p99 ms) | 136,613 / 0.083 | 129,401 / 0.086 | 124,035 / 0.091 | 79,709 / 0.250 |
| Server RSS after load (kB) | 2,256 | 2,184 | 2,756 | 11,004 |
| Compile server (ms / bytes) | 1,192.7 / 88,000 | 205.1 / 25,912 | 462.3 / 4,633,144 | 139.5 / 3,925,557 |

- **Build:** across the three apps Quill took 1.19–1.58 s and produced
  88–119 KB binaries; C took 0.18–0.22 s and 26–36 KB; Rust 0.46–5.03 s and
  0.57–4.63 MB; Go 0.11–0.14 s and 3.9–4.2 MB.
- **Processor:** Quill was close to C and faster than Go, but Rust was about
  4.9× faster at 100k and used 56,624 kB vs Quill's 265,952 kB.
- **CLI:** Quill had the fastest startup. On 10k operations Quill was close
  to C (16.5–27.1 ms vs 17.7–26.8 ms), Rust was faster (9.3–13.7 ms) and Go
  slower (24.5–31.2 ms). CLI peak RSS: Quill 17,096–18,984 kB, C
  15,928–17,080 kB, Rust 13,468–14,260 kB, Go 12,824–16,152 kB.
- **HTTP:** Quill led median throughput on 7/9 profiles; C edged
  `echo_small_c8` (127,954 vs 126,844 rps) and Rust edged `health_c1`
  (33,732 vs 33,519), both under 1%. `mixed_c8` p99 was 0.083 ms (Quill),
  0.086 (C), 0.091 (Rust), 0.250 (Go). In the 20 s stability phase (mixed,
  concurrency 8) Quill sustained 132,139 rps with 0 errors, p99 0.089 ms and
  flat RSS 2256→2256 KiB; C reached 118,977 rps, Rust 117,633 and Go 74,400
  (p99 0.281 ms, RSS peak 13,332 KiB). In the slow-client probe Quill and Go
  answered a fast request (`fast_ok=true`); C and Rust did not (`false`, four
  blocking workers).

Full app tables are in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md)
§12.4 and `apps/bench/results/bench_20261230_061915.json`
(`apps/bench/results/bench_latest.json`). Raw microbenchmark evidence:
`bench/blood/results/phase12.json` and `bench/suite/results/phase12.json`.
Their `meta.git_commit` still says `9ef810c` because the run preceded the
commit; the recorded `worktree_sha256` (`9442875b…`) was verified against
commit `4a30fbc`'s content excluding result directories, and the compiler
SHA-256 was `82ef7aca…`. The app JSON records clean commit `55ec7ea`
(`worktree_sha256` `595ff553…`), which differs from `4a30fbc` only in the C CLI
link fix and the benchmark provenance code.

**Limits.** This is one host and one toolchain; there is no formal safety
proof; user-defined reference cycles leak; concurrent mutation of a shared
object is unsupported; macOS was not executed; other Linux distributions and
architectures have partial emulated validation only; Go's JSON parser is not
strict. These results do not establish general superiority over Rust, Blood,
C or Go: Rust is clearly faster on the JSON processor and CLI apps and uses
less RSS there; Quill's `str_ops` RSS is higher than Blood's; `scalar_branch`
loses to Blood and Rust; compile times are slower than all four references.
See [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for the exact platform
scope.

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
  randomized balanced order, CPU 2 pinned, 10 workloads) Quill's median beat
  Rust 1.99.1 on 9/10 microbenchmarks; it loses `scalar_branch` (436.8 vs
  214.4 ms, 0.49×). Against Blood 0.0.26 it won 9/10; Blood wins
  `scalar_branch` (366.0 vs 429.5 ms, 0.85×). On real apps, Rust was faster on
  the JSON processor and CLI (about 4.9× on processor 100k) and Quill led
  median HTTP throughput on 7/9 profiles while using 2,256 kB after load
  versus Rust's 2,756 kB and Go's 11,004 kB. These are one-host measurements,
  not a general superiority claim; outside this hardware/system Quill is
  experimental. See [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md)
  for method, full tables and caveats.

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
run passed with exit 0: all 25 PASS stages, 158 Rust tests, 35 passed/0 failed
Quill tests (3 informational skips), GCC/Clang ASan+UBSan+LSan, TSan, app
security 39/39 and functional 343/343, SSG 133 + 208 checks, fuzzing (20,000
frontend cases, 100,000 runtime iterations), 17/17 mutations detected, Windows
cross-compile + Wine smoke, and benchmarks. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) and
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
