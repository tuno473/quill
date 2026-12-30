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

## Update 2026-12-30 — phase 13: fair scalar policy, 15 rounds, faster processor and interleaved apps

Phase-13 update. The microbenchmark and app evidence was measured on HEAD
`0765909` plus the phase-13 working tree (`worktree_sha256`
`156ead80cd4b970acb228aebeb34520baf950db32956b3fc2ded6a13a544c50f`, dirty
because these results and docs were committed afterwards); phase-12 details
remain in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §12. Main
changes:

- **Fair scalar arithmetic policy:** all `+ - *` scalar workloads now use
  defined 64-bit signed wrapping in every language (Quill `.wrapping_*`, Blood
  `@overflow(wrap)`, C/C++ `-fwrapv`, Rust `-C overflow-checks=off`, Go native).
  Quill's `uint32_t` reduction fast path now recognizes `IntWrappingAdd/Sub/Mul`
  instead of falling back to checked helpers. Division and remainder semantics
  stay per language; all 10 workloads print identical stdout in Quill, C, C++,
  Rust, Go and Blood.
- **Statistics and order:** both microbenchmark runners now default to 15
  rounds after 3 warmups, with an exact distribution-free order-statistic 95%
  interval for the median (`[x(4), x(12)]`, coverage 96.484%) and a separate
  Student-t interval for the mean. Execution order is randomized and balanced
  (ABBA/BAAB for Quill vs Blood; balanced Latin-block rotations for five
  languages). `scripts/test_bench_harness.py`, run by `scripts/validate.sh`,
  self-checks the statistics, order, pairs and load gate.
- **App harness:** `apps/bench/run_bench.py` now uses 15 interleaved rounds
  (15 compile repetitions), randomizes compile-task order per round, gates the
  start on 1-minute loadavg, and samples loadavg, CPU frequency and package
  temperature throughout.
- **JSON processor:** `QJObj` stores 6 inline entries (was 4); `qsb_grow` uses
  `realloc` in place for large non-pooled blocks; `q_str_append_move` grows
  large strings by 1.5×; `q_str_casemap` returns the retained input when ASCII
  case folding changes nothing; `lower_ascii`/`upper_ascii` take an ASCII fast
  path when `char_len() == len()`. On 100k records Quill measured 254.8 ms /
  175,844 kB, versus 378.0 ms / 265,952 kB in the phase-12 app run (conditions
  changed, so compare within-run ratios).
- **HTTP slow clients:** `recv_chunk` caps each blocking receive at the
  remaining 2 s request budget and restores the 500 ms inactivity timeout;
  `drain_and_close` waits at most 100 ms. In the slow-client probe (4 half-sent
  requests, then one fast request with a 1.5 s timeout) Quill answers in
  0.309 s and Go in 0.001 s; C and Rust time out at 1.502 s.
- **Compilation time:** the final link uses `-flto=auto -flto=partition=max`
  only for GCC + LTO when at least 4 CPUs are available (objects still compile
  with `-flto`). The processor app compiles in 841.9 ms median (down from
  1,192.7 ms in the phase-12 app run) and the server in 860.3 ms, still slower
  than C and Go and faster than Rust on the processor and CLI.
- **Cycles:** direct array self-insertion (`push`, `insert`, `set`) and direct
  `Map` self-insertion are rejected with a controlled panic in release builds;
  direct and indirect `Json` cycles are rejected too. Indirect `Map`/struct/
  enum cycles and cycles through user hooks remain documented leaks.
- **`scalar_branch` diagnosis:** the loss is a GCC-vs-Clang backend difference,
  not overflow policy: on the same generated code Quill-GCC takes 334.0 ms and
  C-GCC 405.6 ms, while Quill-Clang takes 220.1 ms and C-Clang 212.9 ms,
  matching Blood's 212.9 ms (Blood uses Clang 22). For `scalar_neg_div`, C-GCC
  takes 27.9 ms vs C-Clang 13.7 ms.
- **Documentation fixes:** `upper`/`lower` are documented as full Unicode 16
  case folding with an ASCII fast path (grapheme clusters unsupported) and the
  cycle limits are stated consistently.

### Benchmarks on the development host

Measured on **Intel Core i5-11400H, 16 GiB RAM, CachyOS Linux x86_64, kernel
7.3.10-2-ai-hw, glibc 2.44, gcc 16.2.1, clang 23.1.5, Rust 1.99.1, Go 1.27.4,
Blood 0.0.26 with clang 22.1.8**. Both microbenchmark runners pinned execution
to CPU 2, with 15 rounds and 3 warmups (seed 20261230); stdout matched on every
workload. Quill uses its portable `--release` target (`-O3 -DNDEBUG -flto`, no
`--native`); Blood uses its default release target with Clang 22.1.8. Package
temperatures were 66–93 °C in the microbenchmark runs and 64–98 °C (median
94 °C) in the app run; the CPU governor was `powersave` (EPP
`balance_performance`). The app run passed the load gate at loadavg 0.65 (max
gate 1.0), but the continuous monitor observed median 4.18 and max 7.11
loadavg, so app absolute values are noisy; interleaving and medians mitigate
but do not remove that noise.

| Workload | Quill ms (95% CI) | Blood ms (95% CI) | Blood/Quill | RSS Q / B (KiB) |
|---|---:|---:|---:|---:|
| startup | 0.278 (0.273–0.283) | 0.289 (0.282–0.293) | 1.04× | 1816 / 1816 |
| scalar | 68.675 (68.423–69.052) | 74.055 (73.896–74.137) | 1.08× | 1944 / 1948 |
| mem_rc | 4.721 (4.653–4.822) | 16.543 (16.501–16.576) | 3.50× | 1944 / 2164 |
| containers | 14.692 (14.373–14.730) | 22.567 (22.535–22.615) | 1.54× | 2072 / 2272 |
| str_ops | 0.922 (0.918–0.964) | 1.001 (0.996–1.031) | 1.09× | 4120 / 3320 |
| json_rt | 4.506 (4.491–4.540) | 4.970 (4.954–5.012) | 1.10× | 1944 / 2156 |
| scalar_mod_var | 63.281 (63.139–63.425) | 82.268 (82.158–82.373) | 1.30× | 1944 / 1944 |
| scalar_mul_mod | 54.255 (54.179–54.445) | 66.122 (65.998–66.262) | 1.22× | 1944 / 1948 |
| scalar_neg_div | 27.341 (27.201–27.404) | 10.427 (10.352–10.496) | 0.38× | 1944 / 1948 |
| scalar_branch | 334.161 (333.768–334.512) | 212.949 (212.717–213.236) | 0.64× | 1944 / 1944 |

Quill had the lower median on 8/10 workloads; Blood won `scalar_neg_div`
(0.38×) and `scalar_branch` (0.64×), both consistent with the GCC-vs-Clang
backend difference above rather than the arithmetic policy. The `startup`
margin is within noise (1.04×, CIs overlap at 0.282–0.283). Quill used equal
or less peak RSS on 9/10; `str_ops` remains higher (4120 vs 3320 KiB). Quill
binaries were 16,320–61,360 bytes vs Blood 104,688–223,096 bytes; Blood builds
were faster on all 10 workloads (217–322 ms vs Quill 335–640 ms). Full CIs,
IQRs and temperatures are in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md)
§13.2 and `bench/blood/results/phase13.json`.

| Workload | Quill (95% CI) | C | C++ | Rust | Go | RSS Q KiB |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.287 (0.284–0.294) | 0.332 | 0.767 | 0.398 | 0.564 | 1816 |
| scalar | 68.540 (68.453–68.850) | 168.067 | 169.193 | 173.021 | 160.569 | 1944 |
| mem_rc | 4.712 (4.647–4.744) | 12.421 | 8.050 | 5.577 | 2.382 | 1944 |
| containers | 14.195 (13.921–14.267) | 8.090 | 10.133 | 38.039 | 38.590 | 2072 |
| str_ops | 0.953 (0.942–0.994) | 1.554 | 2.527 | 1.218 | 2.226 | 4120 |
| json_rt | 4.460 (4.424–4.494) | 7.407 | 6.587 | 8.172 | 54.424 | 1944 |
| scalar_mod_var | 63.105 (63.062–63.529) | 63.177 | 63.613 | 64.827 | 78.298 | 1944 |
| scalar_mul_mod | 54.251 (54.128–54.396) | 54.294 | 54.801 | 68.348 | 63.866 | 1944 |
| scalar_neg_div | 27.294 (27.231–27.364) | 27.296 | 27.762 | 36.849 | 30.863 | 1944 |
| scalar_branch | 334.051 (333.973–334.454) | 405.584 | 284.239 | 212.002 | 400.387 | 1944 |

Quill had the lowest median on 7/10 workloads; on `scalar_mod_var`,
`scalar_mul_mod` and `scalar_neg_div` it edged C by under 0.1% with overlapping
intervals. It lost `containers` to C and C++, `mem_rc` to Go, and
`scalar_branch` to Rust and C++; it beat Rust on 9/10 workloads. Quill's peak RSS was 1816–4120 KiB (C 2052–4120, C++ 4072–6660,
Rust 2560–3820, Go 1784–8180), and its binaries were 16,320–61,360 bytes vs C
15,976–20,944, C++ 16,160–44,504, Rust 4.53–4.58 MB and Go 2.40–4.02 MB.
Quill's warm compile median was 334.9–634.9 ms, slower than C
(29.2–126.8 ms), Rust (41.4–175.8 ms) and Go (22.3–24.7 ms), and faster than
C++ on `json_rt` only (524.2 vs 805.0 ms). Full CIs and IQRs are in report
§13.3 and `bench/suite/results/phase13.json`.

### Real application benchmarks

Three complete apps (JSON processor, notes CLI, HTTP server) were built from
source and compared across Quill, C, Rust and Go with 15 interleaved rounds
(15 compile repetitions) and randomized balanced compile-task order. All 18
output/equivalence checks matched, all HTTP profiles and stability runs had
zero errors, and all four servers were alive after load.

Compilation from source (median ms, 95% CI, binary bytes):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 841.9 (836.6–845.5) / 127,192 B | 188.0 / 31,184 B | 5,087.4 / 567,352 B | 109.0 / 4,112,376 B |
| CLI | 1,064.0 (1,061.0–1,074.0) / 129,416 B | 223.3 / 36,320 B | 4,595.6 / 584,704 B | 109.8 / 4,166,510 B |
| server | 860.3 (852.4–868.8) / 100,360 B | 206.4 / 25,912 B | 303.1 / 4,633,144 B | 131.5 / 3,925,557 B |

Processor (median wall ms / max RSS kB):

| Records | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1,000 | 2.84 / 3,752 | 3.67 / 5,116 | 1.38 / 3,184 | 5.28 / 5,120 |
| 10,000 | 25.81 / 19,668 | 37.62 / 30,344 | 7.97 / 8,008 | 42.66 / 17,792 |
| 100,000 | 254.77 (252.6–257.6) / 175,844 | 362.37 (357.7–368.9) / 282,784 | 73.29 (73.0–74.3) / 56,624 | 393.71 (392.1–394.5) / 148,184 |

Quill was faster than C and Go on every size and used less RSS than C and Go;
Rust remained 3.48× faster at 100k and used 3.1× less memory.

- **CLI:** Quill was fastest at startup (0.402 ms, 1,824 kB vs C 0.430/1,984,
  Rust 0.519/2,736, Go 0.773/2,840) and faster than C and Go on every 10k
  operation. Rust was faster on all 10k operations (e.g. `validate_10k`: 9.63
  vs Quill 11.90, C 18.42, Go 23.78 ms) with similar RSS (13.5–14.3 MB vs
  Quill 11.9–13.2 MB).
- **HTTP:** Quill led median throughput on 7/9 profiles; C edged
  `echo_small_c8` (122,072 vs 117,343 rps) and Rust edged `echo_4k_c8`
  (106,783 vs 107,735 rps). Quill server RSS after load was 2,256 kB (idle
  2,196) vs C 2,184, Rust 2,760 and Go 11,396 (idle 5,348, peak 13,072). In
  the 20 s stability phase (mixed, concurrency 8) Quill sustained 117,432 rps
  with 0 errors, p99 0.097 ms and flat RSS 2256→2256 kB; C reached 114,976,
  Rust 117,226 and Go 73,895 (p99 0.271 ms). In the slow-client probe Quill
  (0.309 s) and Go (0.001 s) answered the fast request; C and Rust timed out
  at 1.5 s.

HTTP medians (rps / p99 ms; 0 errors in every profile):

| Profile | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| health_c1 | 34,198 / 0.035 | 33,261 / 0.036 | 33,495 / 0.037 | 24,762 / 0.061 |
| health_c8 | 139,321 / 0.081 | 132,570 / 0.083 | 133,427 / 0.084 | 86,508 / 0.233 |
| health_c32 | 131,532 / 0.288 | 124,771 / 0.302 | 124,962 / 0.300 | 95,789 / 0.822 |
| health_c64 | 125,372 / 0.587 | 120,274 / 0.587 | 120,158 / 0.603 | 89,806 / 1.459 |
| json_c8 | 133,353 / 0.085 | 127,449 / 0.089 | 125,132 / 0.090 | 82,128 / 0.243 |
| hello_c8 | 129,652 / 0.084 | 124,572 / 0.089 | 125,829 / 0.088 | 81,716 / 0.240 |
| echo_small_c8 | 117,343 / 0.094 | 122,072 / 0.090 | 124,922 / 0.091 | 77,944 / 0.254 |
| echo_4k_c8 | 107,735 / 0.097 | 110,739 / 0.099 | 106,783 / 0.101 | 59,723 / 0.315 |
| mixed_c8 | 125,210 / 0.089 | 121,250 / 0.092 | 122,296 / 0.091 | 75,655 / 0.268 |

Full app tables are in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md)
§13.4 and `apps/bench/results/bench_phase13.json`
(`apps/bench/results/bench_latest.json`). Raw microbenchmark evidence:
`bench/blood/results/phase13.json` and `bench/suite/results/phase13.json`.
Their `meta.git_commit` is `0765909` because the runs preceded this commit; the
same `worktree_sha256` (`156ead80…`) was recorded for the suite and Blood runs
and includes the uncommitted phase-13 code, while the results and these docs
were committed afterwards.

**Limits.** This is one host and one toolchain; there is no formal safety
proof; concurrent mutation of a shared object is unsupported; macOS was not
executed; other Linux distributions and architectures have partial emulated
validation only; Go's JSON parser is not strict. These results do not
establish general superiority over Rust, Blood, C or Go: Rust is clearly faster
on the JSON processor and CLI apps and uses less RSS there; Quill's `str_ops`
RSS is higher than Blood's; `scalar_neg_div` and `scalar_branch` lose to Blood;
`containers` loses to C/C++; compile times are slower than all four references.
The app run's load monitor reached median 4.18 / max 7.11 loadavg after the
gate, so app absolute times are noisy. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for the exact platform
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
  (Intel Core i5-11400H, CachyOS Linux x86_64, glibc 2.44; 2026-12-30, 15
  rounds, randomized balanced order, CPU 2 pinned, 10 workloads) Quill's median
  beat Rust 1.99.1 on 9/10 microbenchmarks (it loses `scalar_branch`: 334.1 vs
  212.0 ms) and Blood 0.0.26 on 8/10 (it loses `scalar_neg_div` and
  `scalar_branch`, both GCC-vs-Clang backend differences). On real apps Rust
  was faster on the JSON processor (3.5× at 100k) and CLI, while Quill led
  median HTTP throughput on 7/9 profiles and used 2,256 kB after load versus
  Rust's 2,760 kB and Go's 11,396 kB. These are one-host measurements, not a
  general superiority claim; outside this hardware/system Quill is
  experimental. See [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md)
  for method, full tables and caveats.

### Known limitations (v0.1)

- Reference cycles are not collected: RC does not break cycles. Direct
  self-insertion (`a.push(a)`, `a.insert(i, a)`, `a[i] = a`, `m[k] = m`,
  `j.set(k, j)`) and direct or indirect `Json` cycles are rejected with a panic
  at runtime (release included). Indirect `Map` and struct/enum cycles are not detected
  and leak until `Weak[T]`/cycle collection exists (`docs/MEMORY_MODEL.md`).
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
  `chars()` and `char_len()` operate on code points. `upper`/`lower` fold full
  Unicode (Unicode 16 tables with an ASCII fast path); grapheme clusters are
  not supported.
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
