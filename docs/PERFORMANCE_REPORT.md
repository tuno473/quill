# Quill Performance Report — v0.1.0 (Experimental Release)

Date: 2026-12-30. Published snapshots: `9ef810c` (sections 10–11), the
phase-12 update (`4a30fbc` for code and microbenchmarks, `55ec7ea` for the
clean app benchmark) and the phase-13 update (measured on `0765909` plus the
phase-13 working-tree changes, committed afterwards). Sections 1–7 are kept
as the historical 2026-12-27 report measured at `e4d83d3`; sections 10–14
record the 2026-12-29/30 updates. Section 14 is a focused runtime follow-up
measured on the phase-14 working tree with a manual C build of the generated
apps (see its method and validation caveats).

## 1. Environment

| Item | Value |
|---|---|
| Host | CachyOS Linux x86_64, kernel 7.3.5 (sections 1–7; newer sections use 7.3.10-1-ai-hw) |
| CPU | 11th Gen Intel Core i5-11400H @ 2.70 GHz, 12 threads |
| RAM | 16 GiB |
| rustc / cargo | 1.99.1 |
| gcc / g++ | 16.2.1 (20260810) |
| clang | 23.1.5 |
| go | 1.27.4 (reference only) |
| Quill | 0.1.0 |

These are single-host measurements. They are reproducible on the same host and
toolchain, not a cross-machine guarantee.

## 2. Method

The interleaved runner is `bench/suite/rc_overhead.py` (committed with this
report). It compiles every workload with a **baseline** Quill compiler built
locally from commit `8ef6d49` (the protected repo's HEAD, pre-atomic-refcount
`eda209f`) and with the **current** compiler, plus native C, C++, Rust and Go
references. It then runs each binary once per round in a rotating order, so
host-load drift affects all variants equally, and reports median wall time, IQR
and peak RSS over 5 measured repetitions after 1 warmup.

Reproduce (build the baseline compiler from a checkout of `8ef6d49` first):

```bash
bench/suite/rc_overhead.py \
    --base /path/to/8ef6d49/target/release/quill \
    --current ./target/release/quill \
    --reps 5 \
    --output /tmp/quill/rc_perf/rc_overhead.json
```

Native references are built by the script with `gcc -O3`, `g++ -O3`, `rustc -O`
and `go build` as available. The raw JSON for the recorded run is
`/tmp/quill/rc_perf/rc_overhead_1.json` (machine-local artifact of this
session; the script + parameters reproduce it).

## 3. Results (median ms, 5 reps, interleaved)

| Workload | base Quill (`8ef6d49`) | current Quill | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.445 | 0.404 | 0.364 | 0.884 | 0.470 | 0.813 |
| scalar | 189.085 | 184.654 | 170.112 | 172.807 | 177.728 | 165.200 |
| **mem_rc** | **11.631** | **24.972** | 12.995 | 8.480 | 5.982 | 2.699 |
| containers | 65.228 | 18.703 | 8.524 | 10.633 | 39.236 | 38.639 |
| str_ops | 371.745 | 2.251 | 1.701 | 2.880 | 1.310 | 1.940 |
| json_rt | 13.761 | 8.258 | 7.758 | 6.917 | 8.669 | 54.286 |

IQRs (ms) for current Quill: startup 0.032, scalar 2.296, mem_rc 0.099,
containers 0.524, str_ops 0.027, json_rt 0.218. Peak RSS is comparable
(~1.9–2.3 MiB for most workloads, ~4.5 MiB for str_ops); no memory regression
was observed.

Workload definitions:

- `startup`: empty/near-empty program startup (process launch cost).
- `scalar`: 200M-iteration integer loop plus `fib(34)`.
- `mem_rc`: 3M iterations of push/pop of shared strings into an array
  (`bench/mem.quill`), i.e. retain/release churn on `QStr`/`QArr`.
- `containers`: 2M iterations mixing strings, arrays, maps, structs and enums.
- `str_ops`: concatenation/indexing/slice operations on strings
  (`bench/suite/str_ops.quill`).
- `json_rt`: JSON parse/stringify round-trips (`bench/suite/json_rt.quill`).

## 4. `mem_rc` overhead investigation

**What regressed:** only the refcount-heavy `mem_rc` microbenchmark, ~2.15×
(current 24.972 ms vs base 11.631 ms). Other workloads improved substantially
because they include the same period's codegen/optimization work (containers
~3.5× faster, str_ops ~165× faster, json_rt ~1.7× faster), and RSS is flat.

**Origin:** commit `eda209f` replaced the non-atomic refcount operations
(`s->rc++/--`, array/map refcounts) with atomic read-modify-write operations in
the C runtime so that retain/release is thread-safe for shared values:

```c
static inline int64_t q_rc_inc(int64_t *p) { return __atomic_add_fetch(p, 1, __ATOMIC_RELAXED); }
static inline int64_t q_rc_dec(int64_t *p) { return __atomic_sub_fetch(p, 1, __ATOMIC_ACQ_REL); }
```

On x86 this emits `lock xadd` for every retain/release. The `mem_rc` loop
performs a push or pop per iteration on shared strings (one retain on push,
one release on pop), so the lock-prefixed RMW dominates. The C reference
(strdup/free, no atomics) and Rust `Rc` (non-atomic, single-threaded) are
unaffected and therefore faster.

**Generated code is already minimal (verified 2026-12-27).** Building
`bench/mem.quill` with `--release --emit-c` in a temp copy showed the loop
body contains exactly one `q_str_retain` in the push branch and one
`q_str_release` in the pop branch; there are **zero** `q_arr_retain`/
`q_arr_release` calls in the loop, no receiver/condition temporary array copy,
and no avoidable allocation (the length is read directly as `_arr_7->len`;
push/pop use raw move functions). Over 3,000,000 iterations (about 1.5M pushes
and 1.5M pops) that is 3,000,000 locked RMWs plus 3,000,000 acquire loads for
the immortal-string check. Disassembly of the emitted binary shows `lock addq`
in the push path and `lock xadd` in the pop path. Interleaved emitted-binary
measurement: current atomics median **24.996 ms** vs a prototype fast-path
runtime **9.381 ms** (2.66×; ~5.2 ns per locked RMW on this host).

**Is it reducible safely?** Not as a small change to this release. The atomic
RC is required for the supported guarantee that `QStr`/`QArr`/`QMap`/`QJson`
can be retained and released across threads, and the generated loop has no
redundant retain/release sequence to remove. Potential directions:

- **glibc single-threaded fast path (prototype only, not applied):** check
  glibc's `__libc_single_threaded` (glibc >= 2.32, `#include
  <sys/single_threaded.h>`) in `q_rc_inc`/`q_rc_dec` and use plain `++`/`--`
  only while it is true; keep the existing atomic operations and orderings on
  the multi-threaded path and on all non-glibc platforms (including Windows).
  This is the pattern libstdc++ uses and removes ~15.6 ms in the microbenchmark
  (`mem_rc` 2.66× faster; `json_rt` ~8% faster; others roughly neutral).
  A prototype passed the concurrency harness and a direct `pthread_create`
  stress test under ASan+UBSan+LSan and TSan. Caveat: it relies on glibc
  accounting for thread creation; code bypassing `pthread_create` via raw
  `clone` syscalls would violate that contract. It was **not** applied here
  because it touches the runtime, needs the full regression/sanitizer suite
  and cross-platform checks, and is not required for release clearance.
- Non-atomic RC for provably single-threaded values (escape/thread-usage
  analysis in the compiler) — significant compiler work; would reintroduce the
  original data race if analysis is wrong.
- Biased reference counting / thread-local ownership — large design change
  requiring a cross-thread transfer/promotion protocol.
- Compile-time folding of constant `"..." .repeat(n)` — benchmark-specific and
  would mask rather than fix the general cost.
- Deferred/free-list release or batched drops — would not remove the atomic
  decrements on shared strings.
- A local/unique fast path (`rc == 1` non-atomic decrement) is not trivially
  safe: proving uniqueness still requires an atomic load and handling a racing
  retain; it is not implemented.

**Decision:** keep the atomic RC. The ~2.15× `mem_rc` cost is an **accepted,
documented tradeoff** for the thread-safe shared retain/release guarantee. No
blind micro-optimization or unsafe relaxation was applied. The glibc
single-threaded fast path is documented as validated prototype/future work;
revisit only with a profiling-backed design and full concurrency/ASan/TSan
coverage.

**Update 2026-12-29 — fast path applied.** The glibc `__libc_single_threaded`
fast path is now implemented in `runtime/quill_rt.c` (`q_rc_load/store/inc/dec`,
guarded by glibc >= 2.32; Windows, non-glibc and multi-threaded paths keep the
existing atomics). `q_arr_push_raw`/`pop_raw`/`set_raw`/`get_raw` also avoid a
PLT `memcpy` call for 8-byte elements. `--native` was added as an explicit
opt-in for `-march=native`, and default builds compile the runtime with
`-O2 -flto` (skipped for Windows cross-compiles). Re-measured with
`bench/suite/run.py --rounds 5 --warmup 2` (medians, ms): `mem_rc` 25.26 →
4.26 (Rust 5.90), `json_rt` 8.25 → 7.45 (Rust 8.51), `containers` 18.62 →
14.91 (Rust 38.95), `startup` 0.37 → 0.39 (Rust 0.47), `str_ops` 2.14 → 2.15
(Rust 1.37), `scalar` 181.9 → 182.1 (Rust 173.4). The verified concurrency
harness (ASan/UBSan/LSan and TSan) passes. `--native` showed no consistent
gain on this host and remains opt-in. At that intermediate point Quill beat
Rust on `mem_rc`, `containers`, `json_rt` and `startup`, while Rust still led
on `str_ops` and slightly on `scalar`; those intermediate numbers were later
superseded by the JSON, string-runtime and scalar optimizations in section 10.

## 5. Cross-language suite (`bench/suite/run.py`)

Run on 2026-12-27 against the `e4d83d3` release compiler (exit 0; all six
workloads built for Quill, C, C++, Rust and Go; stdout values matched across
languages and all runs were stable). Command and raw output are machine-local
artifacts under `/tmp/quill/perf_research/`:

```bash
TMPDIR=/tmp/quill/perf_research/tmp python3 bench/suite/run.py \
  --output /tmp/quill/perf_research/phase9.json --rounds 7 --warmup 2
```

Medians (ms), 7 rounds, 2 warmups:

| workload | quill | c | cpp | rust | go |
|---|---:|---:|---:|---:|---:|
| startup | 0.381 | 0.376 | 0.909 | 0.450 | 0.792 |
| scalar | 184.825 | 174.026 | 186.795 | 180.055 | 164.619 |
| mem_rc | 25.506 | 13.012 | 8.480 | 5.862 | 2.594 |
| containers | 18.456 | 8.342 | 10.448 | 38.745 | 37.172 |
| str_ops | 2.157 | 1.645 | 2.708 | 1.324 | 1.853 |
| json_rt | 8.166 | 7.686 | 6.765 | 8.545 | 53.041 |

Quill IQR / peak RSS: startup 0.025 / 2004 KiB; scalar 107.998 / 2156;
mem_rc 0.661 / 2164; containers 0.710 / 2284; str_ops 0.086 / 4592;
json_rt 0.224 / 2164. Scalar has high host variance (IQR ~108 ms for every
language), so scalar medians are only roughly comparable.

Caveats for `mem_rc` comparisons: `bench/mem.c` is not ownership-equivalent
(strdup/free per iteration, no shared refcount); Rust/Go use different
ownership/GC designs. C++ `std::shared_ptr` compiled with this libstdc++ checks
glibc `__libc_single_threaded` around its refcount operations, so its 8.48 ms
does not pay locked RMWs in a single-threaded process; Quill currently pays
them unconditionally. The runner copies sources into a private temp directory
and writes only the requested `--output` path; the repository stayed clean.

## 6. SSG benchmark (`ssg/scripts/bench.sh`)

Run on 2026-12-27 with default sizes/jobs (`100 500 1000 2000`, jobs `1 2 4 8`)
in a temp copy of `ssg/` with `target` symlinked, so ignored generated files did
not touch the repo; `BENCH_OUT` pointed outside the repo. Exit 0; every scenario
exit=0 and `build ok`; determinism was **identical** (byte-for-byte via
`diff -r`) for n=100, 500, 1000 and 2000 between fresh full builds with jobs=1
and jobs=4.

Wall ms:

| scenario | n=100 | n=500 | n=1000 | n=2000 |
|---|---:|---:|---:|---:|
| full jobs=1 | 53 | 257 | 486 | 973 |
| full jobs=2 | 35 | 176 | 321 | 641 |
| full jobs=4 | 24 | 122 | 212 | 421 |
| full jobs=8 | 20 | 96 | 182 | 370 |
| inc-init jobs=1 | 53 | 247 | 492 | 980 |
| inc-unchanged jobs=1 | 11 | 46 | 91 | 179 |
| inc-1doc jobs=1 | 11 | 47 | 91 | 178 |
| inc-template jobs=1 | 54 | 256 | 502 | 990 |
| inc-init jobs=4 | 23 | 110 | 221 | 468 |
| inc-unchanged jobs=4 | 9 | 39 | 79 | 157 |
| inc-1doc jobs=4 | 10 | 41 | 81 | 161 |
| inc-template jobs=4 | 25 | 114 | 223 | 450 |

Peak RSS ranged 3,596 KiB (inc-unchanged n=100 jobs=1) to 53,216 KiB (full
n=2000 jobs=8). Parallel full builds reduce wall time but total user time grows
(e.g. n=2000 full: user 931 ms at jobs=1 to 1,256 ms at jobs=8), consistent
with per-worker setup/merge overhead. Raw logs/results:
`/tmp/quill/perf_research/ssg_bench.log` and `ssg_results.tsv` (machine-local;
the script reproduces them).

## 7. Historical results for context

`bench/suite/run.py --rounds 5` and the earlier security report
(`docs/PERSISTENT_SECURITY_MISSION_REPORT.md`, section 7) measured a different
pair of commits and a different methodology (separate runs, non-interleaved):

| workload | historical baseline (2594b79) | at 2594b79/current | note |
|---|---:|---:|---|
| startup | 0.294 ms | 0.362 ms | |
| scalar | 183.930 ms | 181.841 ms | |
| mem_rc | 2.455 ms | 25.318 ms | different base; see section 4 |
| containers | 49.201 ms | 18.554 ms | |
| str_ops | 5.281 ms | 2.140 ms | |
| json_rt | 14.458 ms | 8.159 ms | |

Tracked snapshots under `bench/suite/results/` and `apps/bench/results/` are
historical; they are not refreshed by this RC. The interleaved numbers in
section 3 are the reproducible comparison used for this report.

## 8. Other benchmarks in the repository

- `bench/run.sh` — quick Quill/C/Rust comparison for scalar, mem, map ops and
  containers. It rebuilds the C/Rust binaries from source (the previously
  tracked ELF binaries were removed and are now ignored).
- `bench/suite/run.py` — multi-language suite with per-workload compile time,
  binary size, RSS and stdout stability checks; results in section 5.
- `ssg/scripts/bench.sh` — SSG end-to-end timing; results in section 6.
- `scripts/validate.sh` runs `bench/run.sh` as its final step.

Benchmarks are host/toolchain dependent; rerun on the release host before
quoting numbers publicly.

## 9. Verification status

- Verified: the interleaved run above (5 reps) completed with stable stdout;
  `bench/suite/run.py` (7 rounds, 2 warmups, exit 0, all languages built,
  stdout matched); `ssg/scripts/bench.sh` (exit 0, determinism identical at all
  four sizes); the full `validate.sh` from a fresh export of `1a14a3f` passed
  exit 0 with 22/22 steps (including fuzzing, mutation testing and
  benchmarks) in 1276 s. `validate.sh --fast` (all 19 executed steps PASS in the
  pre-build-step run) includes `benchmarks PASS`; commits after `1a14a3f`
  through `e4d83d3` touched only README/docs (this mission's uncommitted workflow
  edit is `.github/workflows/ci.yml` only).
- Not verified: cross-machine/cross-architecture behavior, per-workload CPU
  time on other CPUs, and at the time of this report the glibc single-threaded
  fast path (prototype only; superseded by the 2026-12-29 update in §4).
  Hosted GitHub Actions execution is not a release requirement and is not
  required to be run (no remote configured; local Zig 0.14.1 cross-script
  check passed with and without Wine).
- Skipped: attempting a refcount redesign or applying the prototype fast-path
  in this release.

## 10. Update 2026-12-29 — final optimization snapshot vs Blood and Rust

Public update (2026-12-29) based on the hardened optimization snapshot.
All measurements in this section were taken on the development host: Intel
Core i5-11400H (6 cores / 12 threads), 16 GiB RAM, CachyOS Linux x86_64
(kernel 7.3.10-1-ai-hw), glibc 2.44, gcc 16.2.1, clang 23.1.5, Rust 1.99.1.
**Outside this hardware/system Quill is experimental**: compatibility,
performance and validation results are not guaranteed on other CPUs, Linux
distributions, macOS or Windows. Changes since the 2026-12-27 report:

- **Runtime:** glibc ≥ 2.32 single-threaded RC fast path; 8-byte container
  moves without a PLT `memcpy`; `-Wl,--as-needed` Linux startup fix; release
  LTO runtime object; opt-in `--native` (`-march=native` only when requested).
- **Scalar codegen:** sound range-proof fast path for counted reductions with
  a checked fallback (`for i in a..b` with constant proven-safe bounds);
  `q_add_checked` uses `__builtin_add_overflow` under GCC/Clang.
- **Strings:** split slab with dynamic stride (32/40/48 bytes); SSE2 byte
  stats, equal-length replace and short-copy helpers; single-byte split/join
  fast paths; `q_str_append_move` for local `s = s + rhs` / `s += rhs` when
  the RHS cannot mention `s`.
- **JSON:** compact inline objects (4 entries) and arrays (8 slots) that
  promote to `QMap`/`QArr` when larger; per-thread QJson/QStr/QMap/QSB pools;
  SSE2 SwissTable maps with FNV key hashing; `noinline` parse/stringify
  boundaries to keep generated hot loops small; QSB appends into pooled
  blocks; iterative release of deep/wide trees.
- **Benchmarks:** new `bench/blood/` runner and six Blood ports; the runner now
  records both compilers, target settings and cache env in its metadata.

### 10.1 Quill vs Blood 0.0.26

```bash
mkdir -p /tmp/quill
TMPDIR=/tmp/quill BLOOD_CC=/usr/lib/llvm22/bin/clang \
BLOOD_CACHE_DIR=/tmp/quill/blood-cache22 python3 bench/blood/run.py \
  --blood /path/to/blood \
  --rounds 7 --warmup 2 --taskset 2 \
  --output bench/blood/results/phase10.json
```

Both languages run the same six workloads, stdout is compared on every run,
peak RSS comes from `wait4` (`ru_maxrss`), and medians are over 7 runs after 2
warmups on CPU 2. Quill is built with the default portable target (`--release`,
gcc 16.2.1, `-std=c11 -O3 -DNDEBUG -flto`, **no** `--native`). Blood 0.0.26 is
built with default release settings (LTO off, overflow checks enabled) using
clang 22.1.8; clang 23.1.5 miscompiled Blood's vectorized code on this host, so
`BLOOD_CC` pins clang 22. Blood's default CPU target is `x86-64-v3` (AVX2),
i.e. Blood's binary is more CPU-tuned than Quill's portable baseline.

| Workload | Quill ms | Blood ms | Blood/Quill | RSS Q / B (KiB) | Result |
|---|---:|---:|---:|---:|---|
| startup | 0.292 | 0.285 | 0.98× | 1816 / 1816 | tie (within noise) |
| scalar | 162.005 | 77.881 | 0.48× | 1944 / 1944 | Blood 2.08× faster |
| mem_rc | 4.095 | 16.734 | 4.09× | 1944 / 2164 | Quill 4.09× faster |
| containers | 14.190 | 22.003 | 1.55× | 2072 / 2272 | Quill 1.55× faster |
| str_ops | 1.146 | 1.037 | 0.90× | 4120 / 3320 | Blood 1.11× faster |
| json_rt | 4.282 | 5.026 | 1.17× | 1944 / 2156 | Quill 1.17× faster |

(Blood/Quill > 1 means Quill is faster.) Quill wins three of six, ties startup,
is within 10% on `str_ops`, and loses `scalar` by 2.08×. In `scalar`, Blood's
LLVM codegen produces a tighter loop; Quill's checked arithmetic path remains
slower. In `str_ops`, Quill's heap-allocated refcounted strings (no SSO) and
per-append RC/capacity checks make the build loop slower; Blood keeps its
24-byte strings inline and its join uses 8-byte word stores. Quill RSS is lower
or equal on 5/6 workloads; `str_ops` uses more (4120 vs 3320 KiB) because split
parts live in a slab. Raw evidence: `bench/blood/results/phase10.json`.

### 10.2 Quill vs Rust 1.99.1 (and C/C++/Go references)

```bash
mkdir -p /tmp/quill
TMPDIR=/tmp/quill taskset -c 2 python3 bench/suite/run.py \
  --rounds 7 --warmup 2 --output bench/suite/results/phase10.json
```

Medians (ms), 7 rounds, 2 warmups, CPU 2, all stdout values matched:

| Workload | Quill | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|
| startup | 0.288 | 0.334 | 0.741 | 0.397 | 0.557 |
| scalar | 161.997 | 168.521 | 168.721 | 172.844 | 160.722 |
| mem_rc | 3.891 | 12.191 | 7.852 | 5.518 | 2.323 |
| containers | 13.980 | 7.899 | 9.978 | 37.905 | 37.680 |
| str_ops | 1.102 | 1.465 | 2.450 | 1.156 | 2.090 |
| json_rt | 4.245 | 7.270 | 6.471 | 7.947 | 53.379 |

Quill IQRs: startup 0.012, scalar 0.970, mem_rc 0.150, containers 0.294,
str_ops 0.017, json_rt 0.095 ms. Quill peak RSS is 1816–4120 KiB (Rust
2432–2608 KiB, except `str_ops` 3820 KiB); Quill binaries are 16–60 KB vs
Rust 4.5 MB. Quill beat Rust's median on all six microbenchmarks in this run:
`mem_rc` 1.42×, `containers` 2.71×, `json_rt` 1.87×, `startup` 1.38×, `scalar`
1.07× and `str_ops` 1.05×. C still wins `containers` (7.899 vs 13.980 ms), and
Go wins `scalar`/`mem_rc`. Caveats: these are six small microbenchmarks on one
host; Rust uses `rustc -O` with wrapping release arithmetic while Quill keeps
checked arithmetic; Go uses a GC; C `mem_rc` is not ownership-equivalent. This
suite does not measure compile-time safety, large-project maintainability, the
ecosystem or all resource-management patterns, so it does **not** establish
overall superiority over Rust for serious projects. It shows that in this
snapshot Quill's runtime performance is competitive with Rust on these
workloads while keeping its memory/overflow/concurrency checks.

### 10.3 Reliability/security evidence and limits

The hardening evidence remains the sanitizer suites (GCC and Clang
ASan+UBSan+LSan memory suite, TSan concurrency harness, security regression
scripts) and the red-team reports in `docs/`, whose findings were triaged and
fixed where applicable. The red-team review of the safe language found no
confirmed exploitable memory-safety vulnerability (without FFI), but it was not
exhaustive: there is no formal proof, no exhaustive fuzzing across all
platforms, and reference cycles still leak by design (documented in
`README.md` and `docs/MEMORY_MODEL.md`). "Safer than Rust" is therefore not a
proven claim.

Validation run on 2026-12-29 against this tree: `cargo test --release` (157
passed), `./target/release/quill test tests/` (34 passed, 3 skipped),
`scripts/check_memory.sh` (GCC and Clang ASan+UBSan+LSan),
`scripts/check_concurrency.sh` (TSan), `scripts/security_*`,
`scripts/test_arith_panics.sh`, `scripts/validate.sh --fast` (all executed steps
PASS; exits 77 because `--fast` skips fuzzing and mutation), `scripts/fuzz.sh`
(frontend 20,000 cases and runtime 100,000 iterations pass) and
`scripts/mutation_check.sh` (17/17 injected defects detected). Not verified:
Windows/macOS runtime execution, cross-architecture behavior, or exhaustive
fuzzing.

## 11. Update 2026-12-30 — scalar and string runtime follow-up

Follow-up to the 2026-12-29 snapshot on the same development host (Intel Core
i5-11400H, 16 GiB RAM, CachyOS Linux x86_64, kernel 7.3.10-1-ai-hw, glibc
2.44, gcc 16.2.1, clang 23.1.5, Rust 1.99.1, Blood 0.0.26 with clang 22.1.8).
**Outside this hardware/system Quill is experimental**: compatibility,
performance and validation results are not guaranteed on other CPUs, Linux
distributions, macOS or Windows. Changes since section 10:

- **Scalar codegen:** a sound interval proof now emits a guarded `uint32_t`
  reduction loop with `_Pragma("GCC unroll 8")` when every term and the
  accumulator stay in `[0, u32::MAX]`; otherwise the signed `i64` fast path or
  the checked loop (`q_add_i`/`q_rem_i`, panic lines preserved) is used.
- **String runtime:** inline slab-part release in `q_str_release_zero` and the
  specialized `QK_STR` loop of `q_arr_free_zero`; best-effort Linux
  `MADV_POPULATE_WRITE` hint (`q_prefault_write`, blocks ≥ 64 KiB, page-aligned
  range, ignored if unsupported) for blocks written whole: split slab/array,
  join output, replace output and large `q_str_new`. No representation,
  ownership or peak-RSS change.

### 11.1 Quill vs Blood 0.0.26

```bash
mkdir -p /tmp/quill/blood-cache22
TMPDIR=/tmp/quill BLOOD_CC=/usr/lib/llvm22/bin/clang \
BLOOD_CACHE_DIR=/tmp/quill/blood-cache22 python3 bench/blood/run.py \
  --blood /path/to/blood \
  --rounds 9 --warmup 3 --taskset 2 --cool-below 75 --cool-timeout 120 \
  --output bench/blood/results/phase11.json
```

Same fairness settings as §10.1: default portable Quill (`--release`, gcc
16.2.1, `-O3 -DNDEBUG -flto`, **no** `--native`); Blood default release with
clang 22.1.8 (LTO off, overflow checks on, `x86-64-v3` target). Rounds are
preceded by a cooling wait to 75 °C between workloads; frequency and package
temperature are sampled around each run, and CPU 2 reported governor
`powersave` with EPP `performance` (the governor cannot be changed without
root).

| Workload | Quill ms | Blood ms | Blood/Quill | RSS Q / B (KiB) | Result |
|---|---:|---:|---:|---:|---|
| startup | 0.291 | 0.309 | 1.06× | 1816 / 1816 | Quill 1.06× faster |
| scalar | 62.353 | 77.835 | 1.25× | 1944 / 1944 | Quill 1.25× faster |
| mem_rc | 4.697 | 16.439 | 3.50× | 1944 / 2164 | Quill 3.50× faster |
| containers | 14.120 | 21.556 | 1.53× | 2072 / 2272 | Quill 1.53× faster |
| str_ops | 0.999 | 1.059 | 1.06× | 4120 / 3320 | Quill 1.06× faster |
| json_rt | 4.488 | 5.118 | 1.14× | 1944 / 2156 | Quill 1.14× faster |

Quill wins all six workloads in this run. The `scalar` win comes from the
sound `uint32_t` range-proof fast path (about 62 vs 78 ms); `str_ops` improved
with the inline slab release and prefault hint while keeping the same 4120 KiB
peak RSS. Peak RSS is equal or lower on five of six workloads; `str_ops`
remains higher (4120 vs 3320 KiB) because split parts live in a 48-byte-stride
refcounted slab with a NUL terminator (`QStrHdr` is fixed by generated
literals), whereas Blood keeps slice-style parts. The `startup` and `str_ops`
margins are single-digit and sensitive to run noise; repeated passes on the
same tree reproduced wins on all six workloads. Raw evidence:
`bench/blood/results/phase11.json`; the previous baseline remains in
`bench/blood/results/phase10.json`.

### 11.2 Quill vs Rust 1.99.1 (and C/C++/Go references)

```bash
mkdir -p /tmp/quill
TMPDIR=/tmp/quill taskset -c 2 python3 bench/suite/run.py \
  --rounds 9 --warmup 3 --taskset 2 --cool-below 75 --cool-timeout 120 \
  --output bench/suite/results/phase11.json
```

Medians (ms), 9 rounds, 3 warmups, CPU 2, all stdout values matched:

| Workload | Quill | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|
| startup | 0.297 | 0.343 | 0.792 | 0.409 | 0.586 |
| scalar | 62.401 | 168.530 | 169.365 | 173.677 | 161.449 |
| mem_rc | 4.840 | 12.983 | 8.295 | 5.782 | 2.478 |
| containers | 13.969 | 8.126 | 10.288 | 38.808 | 38.281 |
| str_ops | 1.137 | 1.695 | 2.891 | 1.327 | 2.545 |
| json_rt | 4.556 | 7.627 | 6.825 | 8.536 | 56.312 |

Quill IQRs: startup 0.016, scalar 0.194, mem_rc 0.106, containers 0.542,
str_ops 0.167, json_rt 0.438 ms. Quill peak RSS is 1816–4120 KiB (Rust
2444–2596 KiB, except `str_ops` 3820 KiB); Quill binaries are 16–60 KB vs Rust
4.5 MB. Quill beat Rust's median on all six microbenchmarks in this run:
`startup` 1.38×, `scalar` 2.78×, `mem_rc` 1.19×, `containers` 2.78×, `str_ops`
1.17× and `json_rt` 1.87×. C still wins `containers` (8.126 vs 13.969 ms), and
Go wins `scalar`/`mem_rc` (161.449/2.478 ms). Warm compile times were about
0.33–0.92 s for Quill and binary sizes 16–60 KB; C/C++/Rust/Go references are
given in the JSON. The `git_commit` field in the suite `phase11.json` records the local
development HEAD (`de87c2c`) at measurement time; the measured working tree
(the runtime and codegen changes in this report) corresponds to the public
snapshot `9ef810c`. The phase-11 runner did not record a separate worktree
hash.
Caveats from §10.2 still apply: these are six small
microbenchmarks on one host; Rust uses `rustc -O` with wrapping release
arithmetic while Quill keeps checked arithmetic; Go uses a GC; C `mem_rc` is
not ownership-equivalent. This does **not** establish overall superiority over
Rust for serious projects.

### 11.3 Validation of this follow-up

- `cargo build --release`: pass.
- `cargo test --release`: 158 passed, 0 failed.
- `./target/release/quill test tests/`: 34 passed, 0 failed, 3 skipped.
- `scripts/check_memory.sh`: pass with GCC and with `CC=clang`
  (ASan+UBSan+LSan), including slab split/join/replace cases.
- `scripts/check_concurrency.sh`: pass (TSan, no races).
- `scripts/test_arith_panics.sh`: pass (overflow/division panics and reduction
  fallbacks at `-O0` and `-O3 -DNDEBUG`).
- `scripts/test_security_runtime.sh`: pass.
- `scripts/fuzz.sh 100000 12345`: frontend 20,000 cases (498 parsed, 496
  accepted) and runtime 100,000 iterations pass.
- `scripts/mutation_check.sh`: 17/17 injected defects detected.
- `scripts/validate.sh --fast`: all executed steps PASS (build, tests,
  sanitizers, security, apps/SSG, overflow fallbacks, Windows cross-compile,
  M5/probe, tooling, features, meta-tests, benchmarks); exits 77 because
  `--fast` skips fuzzing and mutation, which were run separately above.
- Not verified: Windows/macOS execution, cross-architecture behavior or
  exhaustive fuzzing. The CPU governor could not be changed (`powersave`
  without root; EPP `performance`), so measurements record frequency and
  package temperature instead.

## 12. Update 2026-12-30 — phase 12: scalar audit, 10 workloads and real apps

Phase 12 adds a scalar fast-path audit, four more scalar workloads, a
memory/concurrency audit, slab and `MADV_POPULATE_WRITE` checks, a clean app
benchmark across Quill, C, Rust and Go, and explicit platform validation. The
microbenchmarks were measured on the code that became commit `4a30fbc`; the
app benchmark ran from a clean tree at `55ec7ea`; this report and the results
were committed afterwards.

### 12.1 Method and provenance

- 10 workloads: `startup`, `scalar`, `mem_rc`, `containers`, `str_ops`,
  `json_rt`, `scalar_mod_var`, `scalar_mul_mod`, `scalar_neg_div` and
  `scalar_branch`. Both runners pin CPU 2, use 9 measured rounds after 3
  warmups, a cooling wait to 75 °C (120 s timeout), 95% confidence intervals,
  IQR, peak RSS, cold/warm compile medians, binary bytes, compiler flags,
  compiler/binary hashes, load average and package temperature. Stdout was
  compared on every run.
- Order: randomized balanced ABBA/BAAB pairs for Quill vs Blood, and
  randomized balanced Latin-block rotations for the five-language suite (seed
  `20261230`). Quill uses portable `--release` (`cc -std=c11 -O3 -DNDEBUG
  -flto`, no `--native`); Blood uses its default release (`x86-64-v3`, LTO off,
  overflow checks on, clang 22.1.8); C is `gcc -O3 -lm`, C++ `g++ -O3`, Rust
  `rustc -O`, Go `go build`.
- The CPU governor remained `powersave` with EPP `performance` (cannot be
  changed without root). Recorded package temperatures during phase 12 ranged
  66–98 °C across both runs (per-workload maxima 75–94 °C vs Blood and 87–98 °C
  in the suite), and the host had other resident load, so absolute times are
  about 20% slower than the cooler phase-11 run; compare ratios, not
  cross-phase absolutes. Application results are even less controlled: fixed
  order Quill→C→Rust→Go and load average 6.36 at start.

```bash
mkdir -p /tmp/quill/blood-cache22
TMPDIR=/tmp/quill BLOOD_CC=/usr/lib/llvm22/bin/clang \
BLOOD_CACHE_DIR=/tmp/quill/blood-cache22 python3 bench/blood/run.py \
  --blood /path/to/blood \
  --rounds 9 --warmup 3 --taskset 2 --cool-below 75 --cool-timeout 120 \
  --output bench/blood/results/phase12.json
python3 bench/suite/run.py \
  --rounds 9 --warmup 3 --taskset 2 --cool-below 75 --cool-timeout 120 \
  --output bench/suite/results/phase12.json
python3 apps/bench/run_bench.py --impls quill c rust go --stability-sec 20
```

Provenance: both phase-12 JSON files record `git_commit=9ef810c`,
`worktree_dirty=true` and `worktree_sha256=9442875b…` because the run preceded
the commits (the runner's `git_tree` is the `HEAD` tree, not the dirty
content). That content hash was verified to match `4a30fbc` excluding result
directories, and the recorded compiler SHA-256 was `82ef7aca…`. The app JSON
records clean commit `55ec7ea` (`worktree_dirty=false`,
`worktree_sha256=595ff553…`, full binary SHA-256s), which differs from
`4a30fbc` only in the C CLI link fix (`-ljson-c`) and the benchmark provenance
code.

### 12.2 Quill vs Blood 0.0.26

| Workload | Quill ms (95% CI) | Blood ms (95% CI) | Blood/Quill | IQR Q / B | RSS Q / B KiB | Temp °C |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.283 (0.278–0.297) | 0.291 (0.284–0.314) | 1.03× | 0.018 / 0.036 | 1816 / 1816 | 75 |
| scalar | 62.391 (60.644–66.918) | 79.129 (76.534–85.414) | 1.27× | 0.509 / 0.512 | 1944 / 1944 | 94 |
| mem_rc | 5.099 (4.964–5.383) | 17.887 (17.470–18.439) | 3.51× | 0.129 / 0.541 | 1944 / 2164 | 85 |
| containers | 15.262 (15.173–15.598) | 23.607 (23.530–23.691) | 1.55× | 0.509 / 0.145 | 2072 / 2272 | 78 |
| str_ops | 0.997 (0.968–1.013) | 1.034 (1.013–1.074) | 1.04× | 0.050 / 0.079 | 4120 / 3320 | 77 |
| json_rt | 4.363 (4.337–4.445) | 5.045 (5.011–5.106) | 1.16× | 0.114 / 0.084 | 1944 / 2156 | 77 |
| scalar_mod_var | 64.181 (64.072–64.288) | 83.409 (83.377–83.866) | 1.30× | 0.256 / 0.628 | 1944 / 1948 | 84 |
| scalar_mul_mod | 54.375 (54.325–54.575) | 66.203 (66.140–66.583) | 1.22× | 0.158 / 0.456 | 1944 / 1948 | 78 |
| scalar_neg_div | 28.428 (28.382–28.592) | 31.028 (30.927–31.135) | 1.09× | 0.284 / 0.240 | 1944 / 1948 | 87 |
| scalar_branch | 429.513 (429.343–430.027) | 366.044 (365.654–366.415) | 0.85× | 0.814 / 0.546 | 1944 / 1948 | 86 |

Quill had the lower median on 9/10 workloads; Blood won `scalar_branch`
(366.044 vs 429.513 ms). The `startup` (1.03×) and `str_ops` (1.04×) margins
are single-digit and their 95% CIs touch or overlap (startup 0.278–0.297 vs
0.284–0.314; str_ops 0.968–1.013 vs 1.013–1.074), so they are not a clear
speed separation. Quill used equal or less peak RSS on 9/10; `str_ops` remains
higher (4120 vs 3320 KiB). Quill binaries were 16,256–60,520 bytes vs Blood
104,688–223,096, and Quill build medians were 335.4–932.8 ms vs Blood
209.4–954.7 ms. Quill and Blood keep overflow checks while C/Rust release
builds disable them, so `scalar_branch` is not policy-identical across
languages; overflow checks are one factor, not the whole explanation, and
Quill lost that workload to Blood, C, C++ and Rust in this run.

### 12.3 Quill vs C, C++, Rust and Go

| Workload | Quill ms (95% CI) | C | C++ | Rust | Go | IQR Q | RSS Q KiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| startup | 0.356 (0.347–0.376) | 0.434 | 0.980 | 0.517 | 0.763 | 0.027 | 1816 |
| scalar | 72.452 (72.224–72.765) | 194.156 | 194.948 | 203.964 | 188.635 | 0.483 | 1944 |
| mem_rc | 5.236 (4.986–5.425) | 13.775 | 8.829 | 6.016 | 2.794 | 0.537 | 1944 |
| containers | 15.915 (15.692–16.360) | 8.854 | 11.236 | 41.823 | 44.725 | 0.757 | 2072 |
| str_ops | 1.011 (1.005–1.080) | 1.653 | 2.680 | 1.281 | 2.348 | 0.090 | 4120 |
| json_rt | 5.354 (5.255–5.392) | 9.179 | 8.202 | 10.167 | 70.297 | 0.129 | 1944 |
| scalar_mod_var | 74.453 (74.234–74.960) | 73.129 | 74.104 | 75.324 | 90.992 | 0.318 | 1944 |
| scalar_mul_mod | 54.000 (53.975–54.072) | 54.068 | 54.624 | 68.006 | 63.626 | 0.099 | 1944 |
| scalar_neg_div | 29.425 (29.293–29.489) | 27.959 | 28.504 | 38.472 | 31.932 | 0.177 | 1944 |
| scalar_branch | 436.761 (432.976–441.747) | 268.953 | 273.775 | 214.356 | 405.177 | 10.510 | 1944 |

Quill beat Rust's median on 9/10; Rust won `scalar_branch` (214.356 vs
436.761 ms, 2.04×). Quill was fastest on `startup`, `scalar`, `str_ops`,
`json_rt` and narrowly `scalar_mul_mod` (54.000 vs C 54.068 ms, IQR 0.099);
C was fastest on `containers` (8.854), `scalar_mod_var` (73.129) and
`scalar_neg_div` (27.959); Go was fastest on `mem_rc` (2.794); Rust was
fastest on `scalar_branch` (214.356). The `scalar_branch` IQR for Quill was
10.510 ms, much larger than its other workloads, and its median is a real loss
in this run, not a tie.

Peak RSS ranges were Quill 1816–4120 KiB, C 2036–4104, C++ 4112–6560, Rust
2456–3824 and Go 1784–8180. Binary sizes were Quill 16,256–60,520 bytes, C
15,968–20,944, C++ 16,160–44,504, Rust 4,536,928–4,582,928 and Go
2,407,326–4,018,600. Warm compile medians were Quill 424.6 ms (range
350.9–1105.0), C 37.8, C++ 318.3, Rust 62.3 and Go 36.1 (Go cold 125.5); Quill
is slower to compile than all four references.

### 12.4 Real application benchmarks

Three complete apps (`apps/http_server`, `apps/json_processor`, `apps/notes_cli`)
were rebuilt from source on the clean `55ec7ea` tree. Compilation used 2 reps
per app/language; processor used 5/5/3 reps for 1k/10k/100k; CLI used 5 reps
(startup 30); HTTP used 3 reps per profile; stability lasted 20 s with RSS
sampled every 0.25 s. All 18 equivalence checks were true (processor
stdout/digest, CLI output/digest, zero HTTP errors per profile) and all four
servers were alive after the benchmark. Go's JSON port uses `encoding/json`,
which accepts invalid UTF-8 and lone surrogate escapes, so it is excluded from
`apps/tests/test_security_apps.py` and does not claim strict-JSON parity.

Compilation (median ms / binary bytes):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 1412.0 / 94952 | 178.2 / 31184 | 5029.2 / 567352 | 116.0 / 4112376 |
| cli | 1584.9 / 118896 | 216.9 / 36320 | 4836.2 / 584704 | 114.1 / 4166510 |
| server | 1192.7 / 88000 | 205.1 / 25912 | 462.3 / 4633144 | 139.5 / 3925557 |

Processor (median ms / maxRSS kB):

| Input | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1000 | 3.927 / 4648 | 3.780 / 5116 | 1.377 / 3184 | 5.362 / 5248 |
| 10000 | 39.120 / 28628 | 37.063 / 30344 | 7.882 / 7980 | 45.025 / 17792 |
| 100000 | 378.046 / 265952 | 380.686 / 282780 | 77.305 / 56624 | 429.310 / 148096 |

Quill was close to C and faster than Go at 100k, but Rust was 4.89× faster
(77.305 vs 378.046 ms) and used 56,624 kB vs Quill's 265,952 kB. Quill's RSS
grows with input size (4,648 → 28,628 → 265,952 kB).

CLI (median ms):

| Operation | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| startup | 0.393 | 0.453 | 0.517 | 0.800 |
| list_10k | 18.91 | 19.17 | 11.22 | 29.45 |
| list_json_10k | 25.79 | 26.20 | 13.48 | 27.73 |
| stats_10k | 16.52 | 18.11 | 9.27 | 24.67 |
| validate_10k | 16.50 | 17.72 | 9.62 | 24.47 |
| export_10k | 27.09 | 26.81 | 13.70 | 31.21 |
| done_10k | 26.10 | 26.83 | 13.55 | 28.07 |
| add_10k | 25.70 | 26.63 | 13.41 | 28.36 |

Quill had the fastest startup. On 10k operations it was close to C, Rust was
faster (9.3–13.7 ms) and Go slower (24.5–31.2 ms). CLI peak RSS for the
operations was Quill 17,096–18,984 kB, C 15,928–17,080, Rust 13,468–14,260 and
Go 12,824–16,152; startup RSS was 1,912 / 1,984 / 2,624 / 2,840 kB respectively.

HTTP (median rps / median p99 ms; 0 errors in every profile):

| Profile | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| health_c1 | 33519 / 0.049 | 32705 / 0.050 | 33732 / 0.039 | 24074 / 0.082 |
| health_c8 | 140126 / 0.077 | 135064 / 0.081 | 136283 / 0.084 | 85868 / 0.227 |
| health_c32 | 135685 / 0.275 | 124685 / 0.300 | 120732 / 0.309 | 94381 / 0.863 |
| health_c64 | 130895 / 0.558 | 120646 / 0.596 | 116391 / 0.628 | 84256 / 1.523 |
| json_c8 | 140102 / 0.081 | 128938 / 0.088 | 123993 / 0.092 | 81490 / 0.243 |
| hello_c8 | 139477 / 0.080 | 127125 / 0.088 | 122175 / 0.092 | 82379 / 0.233 |
| echo_small_c8 | 126844 / 0.093 | 127954 / 0.088 | 124735 / 0.089 | 81503 / 0.238 |
| echo_4k_c8 | 114178 / 0.092 | 114082 / 0.093 | 103602 / 0.103 | 63013 / 0.333 |
| mixed_c8 | 136613 / 0.083 | 129401 / 0.086 | 124035 / 0.091 | 79709 / 0.250 |

Quill led median throughput on 7/9 profiles; C edged `echo_small_c8`
(127,954 vs 126,844 rps) and Rust edged `health_c1` (33,732 vs 33,519), both
under 1%.

Server lifecycle (RSS/HWM kB; `fast_ok` is a fast request sent while four slow
clients are connected, 1.5 s timeout):

| Language | startup ms | idle RSS / HWM | after load RSS / HWM | fast_ok (elapsed s) |
|---|---:|---:|---:|---:|
| Quill | 1.558 | 2196 / 2196 | 2256 / 2256 | true (0.304) |
| C | 0.913 | 2112 / 2112 | 2184 / 2184 | false (1.502) |
| Rust | 0.959 | 2700 / 2700 | 2756 / 2756 | false (1.502) |
| Go | 9.889 | 5332 / 5332 | 11004 / 13224 | true (0.000) |

Stability (20 s mixed, concurrency 8):

| Language | wall s | rps | errors | p99 ms | RSS start→end (min–max) kB |
|---|---:|---:|---:|---:|---:|
| Quill | 20.987 | 132138.7 | 0 | 0.0888 | 2256→2256 (2256–2256) |
| C | 22.038 | 118976.6 | 0 | 0.0991 | 2184→2184 (2184–2184) |
| Rust | 21.358 | 117632.9 | 0 | 0.0992 | 2756→2756 (2756–2756) |
| Go | 21.604 | 74399.5 | 0 | 0.2813 | 11328→11004 (11004–13332) |

Quill sustained the highest throughput with flat RSS and 0 errors; C and Rust
were close behind, while Go was lower with higher p99. C and Rust use four
blocking workers and failed the slow-client probe; Quill and Go answered it.
Those caveats are documented in `apps/http_server/README.md`.

### 12.5 Audits, memory, slabs and `MADV_POPULATE_WRITE`

- **Scalar fast-path audit:** the guarded `uint32_t` reduction loop and its
  signed/checked fallbacks were audited for soundness, UB and panic parity
  (including RHS panics) with no bugs found. Added
  `tests/scalar_u32_audit_test.quill` and six RHS overflow/division panic cases
  in `scripts/test_arith_panics.sh`; UBSan passed with GCC and Clang at `-O0`
  and `-O3`, and the differential fuzz run passed 180/180.
- **Memory/concurrency audit:** no new UAF, double free or race was found. The
  missing direct self-insertion guard for `QK_MAP` in `q_map_set_impl` was
  added (panic `cycle: map contains itself`), with `expect_map_cycle_panic` in
  `tests/security/runtime_rt02_cycle_release.c`; `scripts/test_security_runtime.sh`
  passes with GCC and Clang. Documented limits remain: direct self-insertion
  and direct/indirect `Json` cycles panic; cycles through user `Map`/structs/
  enums are not detected and leak; concurrent mutation of a shared JSON graph
  is unsupported.
- **String RSS and slabs:** `str_ops` remains 4120 KiB vs Blood 3320 KiB
  because split parts live in a 48-byte-stride refcounted slab with a NUL
  terminator (`QStrHdr` is fixed by generated literals), while Blood uses
  slice-style parts. Slab probes measured 2200 KiB peak RSS (1.428 ms, output
  `34000 1800050`) for a reuse loop and 6376 KiB (2.265 ms, `4800000 0`) for a
  large allocate/free loop; reuse, large-release and partial-release probes
  were clean under ASan+UBSan+LSan, with flat RSS during reuse.
- **`MADV_POPULATE_WRITE`:** an A/B test used a local `LD_PRELOAD` shim that
  makes `madvise` return 0, with 21 alternating runs pinned to CPU 2. For
  `str_ops` the median was 1.043 ms with the hint vs 1.264 ms without it
  (median peak RSS 4120 KiB both); for `json_rt` it was 4.381 vs 4.369 ms
  (1944 KiB both). The hint applies only to page-aligned blocks ≥ 64 KiB
  written wholesale; it does not change peak RSS and is neutral for `json_rt`.
- **Platform validation:** Windows x86_64/x86 cross-compile plus Wine 11.22
  smoke; Alpine 3.25.1 x86_64 minimal rootfs under `bwrap` (`check`, `build`,
  `run`, 5 tests); static x86_64 musl (`check`, `build`, `run`, 6 test files);
  static aarch64 musl plus `qemu-aarch64` smoke and two test files; macOS only
  emitted Mach-O objects (not linked or executed). See
  [`PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md).

### 12.6 Validation

The full `scripts/validate.sh` completed on the phase-12 working tree with
exit 0 and 25 PASS stages: build; cargo tests 158 passed; Quill 35 passed,
0 failed, 3 informational skips; GCC and Clang ASan+UBSan+LSan memory suites;
TSan concurrency; arithmetic panics at `-O0` and `-O3 -DNDEBUG`; security
runtime, SSG (133 checks), build cache and import confinement; apps functional
343/343 and security 39/39; SSG fuzzer 208 checks; portable overflow
fallbacks; Windows cross-compile + Wine; M5 probe; tooling/verify/lsp/dwarf/ffi;
phase-2 features; validation meta-tests (18 checks); fuzzing 20,000 frontend +
100,000 runtime; mutation 17/17; benchmarks. The two later app-harness commits
(`d7578e5`, `55ec7ea`) only touch `apps/bench/run_bench.py`; the clean app
benchmark at `55ec7ea` exercised that harness. `scripts/validate.sh --fast`
exits 77 by design because it skips fuzzing and mutation testing.

### 12.7 Limits and non-claims

- This is one host and one toolchain, with a `powersave` governor (EPP
  `performance`), package temperatures up to 98 °C, resident host load and a
  load average of 6.36 at the app-benchmark start. Phase-12 absolute times are
  not comparable to cooler runs; use the recorded ratios.
- The microbenchmark order is randomized and balanced, but the app harness uses
  fixed order Quill→C→Rust→Go. Cross-language arithmetic policies differ: Rust
  disables overflow checks in release while Quill, Blood and Go keep them; Go
  uses a GC; C `mem_rc` is not ownership-equivalent. The workloads are small
  microbenchmarks, not a workload-representative suite.
- There is no formal safety proof. User-defined `Map`/struct/enum cycles leak;
  concurrent mutation of a shared object is unsupported; Go's JSON parser is
  not strict; C and Rust HTTP servers use four blocking workers; macOS was not
  linked or executed, and other distributions/architectures have partial or
  emulated validation only (see `PLATFORM_SUPPORT.md`).
- These results do **not** establish general superiority over Blood, Rust, C
  or Go. Rust is clearly faster on the JSON processor and CLI apps and uses
  less RSS there; Blood is faster on `scalar_branch` and uses less RSS on
  `str_ops`; Quill's compile times are slower than all four references in the
  suite and the apps; Go wins `mem_rc`; C wins several container/scalar
  workloads.

Raw evidence: `bench/blood/results/phase12.json`,
`bench/suite/results/phase12.json` and
`apps/bench/results/bench_20261230_061915.json`
(`apps/bench/results/bench_latest.json`).

## 13. Update 2026-12-30 — phase 13: fair scalar policy, 15 rounds, faster processor and interleaved apps

Phase 13 closes the remaining audit items from the phase-12 review without
weakening Quill's portable release build (`--release`, `-O3 -DNDEBUG -flto`,
no `--native`). The code changes are:

- **Equal arithmetic policy in scalar microbenchmarks:** all `+ - *` scalar
  workloads now use defined 64-bit signed wrapping: Quill `.wrapping_*`, Blood
  `@overflow(wrap)`, C/C++ `-fwrapv`, Rust `-C overflow-checks=off`, and Go's
  native arithmetic. Quill's `uint32_t` reduction fast path now recognises
  `IntWrappingAdd`/`IntWrappingSub`/`IntWrappingMul` instead of falling back to
  checked helpers. Division and remainder checks remain each language's own
  semantics. All 10 workloads printed identical stdout across Quill, C, C++,
  Rust, Go and Blood.
- **Statistics:** 15 rounds and 3 warmups by default. The primary 95% interval
  is the exact distribution-free order-statistic interval for the median
  (`[x(4), x(12)]` for n=15, coverage 96.484%); the Student-t interval for the
  mean is reported separately. The benchmark harness has a self-check
  (`scripts/test_bench_harness.py`) integrated into `scripts/validate.sh`.
- **Order and load control:** both microbenchmark runners randomize and balance
  the execution order (ABBA/BAAB for Quill vs Blood; balanced Latin-block
  rotations for five languages). The app harness interleaves all
  implementations on every round, randomizes the compile-task order, and gates
  the start on 1-min loadavg while sampling loadavg, frequency and package
  temperature throughout.
- **`scalar_branch` diagnosis:** the loss is a GCC-vs-Clang backend difference,
  not overflow policy. On the same generated code, Quill built with GCC takes
  334.0 ms and C built with GCC 405.6 ms; Quill built with Clang takes 220.1 ms
  and C with Clang 212.9 ms, matching Blood's 212.9 ms (Blood uses Clang 22).
  Likewise for `scalar_neg_div`, C with GCC takes 27.9 ms and C with Clang
  13.7 ms (Blood 10.4 ms, Quill-GCC 27.3 ms). Quill's checked division helpers
  fold away for constant divisors; the remaining gap is loop codegen.
- **JSON processor:** `QJObj` stores 6 inline entries instead of 4; `qsb_grow`
  uses `realloc` in place for large non-pooled blocks; `q_str_append_move`
  grows large strings by 1.5x; `q_str_casemap` returns the retained input when
  ASCII case folding changes nothing; `lower_ascii`/`upper_ascii` use an ASCII
  fast path when `char_len() == len()`. On 100k records Quill is now 254.8 ms /
  175,844 kB (previous phase-12 app run: 378.0 ms / 265,952 kB; absolute values
  are not directly comparable because the app run conditions changed, but the
  direction matches the runtime changes). Output is semantically identical to C
  for 100k records and for a non-ASCII case-folding input.
- **HTTP slow clients:** `recv_chunk` caps each blocking receive at the
  remaining 2 s request budget and restores the 500 ms inactivity timeout;
  `drain_and_close` waits at most 100 ms. In the slow-client probe (4 half-sent
  requests, then a fast request with a 1.5 s timeout) Quill answers in 0.309 s
  and Go in 0.001 s; C and Rust time out (1.502 s, four blocked workers).
- **Compilation time:** the final link uses `-flto=auto -flto=partition=max`
  only when the compiler is GCC, LTO is enabled and at least 4 CPUs are
  available (objects still compile with `-flto`). The processor app compiles in
  841.9 ms median, down from 1,192.7 ms recorded in the phase-12 app run; it is
  still slower than C (188.0 ms) and Go (109.0 ms), and faster than Rust
  (5,087.4 ms).
- **Cycles:** direct array self-insertion (`push`, `set`, `insert`) and direct
  `Map` self-insertion are rejected with a controlled panic in release builds;
  direct and indirect `Json` cycles are rejected too. Indirect `Map`/struct/
  enum cycles and cycles through user hooks remain documented leaks.
  `tests/security/runtime_rt02_cycle_release.c` now verifies the direct array
  and `Map` panics and that releasing an indirect `Map`/hook cycle neither
  crashes nor recurses (in a child process, with the intentional leak).
- **`str_ops` RSS:** the 1.5x large-string growth is kept as a general memory
  improvement, but `str_ops` peak RSS remains 4,120 KiB (not reduced from phase
  12; the earlier 3,992 KiB reading did not reproduce), still above Blood's
  3,320 KiB. Speed on `str_ops` was 0.922 ms vs Blood 1.001 ms (1.09x).
- **Documentation fixes:** `upper`/`lower` are documented as full Unicode 16
  case folding with an ASCII fast path (grapheme clusters unsupported), cycle
  limits are stated consistently, and the benchmark overflow policy is
  recorded here.

### 13.1 Method and conditions

Host: Intel Core i5-11400H (6C/12T), 16 GiB RAM, CachyOS Linux x86_64, kernel
`7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1, clang 23.1.5, Rust 1.99.1, Go 1.27.4,
Blood 0.0.26 with clang 22.1.8. Execution was pinned to CPU 2; the CPU governor
was `powersave` with EPP `balance_performance` (cannot be changed without
root). All three JSON files came from HEAD `0765909` plus the same uncommitted
phase-13 tree (`worktree_sha256` `156ead80cd4b970acb228aebeb34520baf950db32956b3fc2ded6a13a544c50f`,
dirty because results/docs were committed afterwards). Microbenchmark runs used
15 rounds and 3 warmups with seed 20261230. Package temperatures were 66–93 °C
in the suite and Blood runs (start loadavg 0.17 and 1.62 respectively). The app
run started at loadavg 0.65 (gate max 1.0) but the continuous monitor observed
median 4.18 and max 7.11 loadavg and 64–98 °C (median 94 °C); interleaving
mitigates but does not remove that noise.

### 13.2 Quill vs Blood

Medians in ms with exact 95% median CIs; CPU 2, 15 rounds, 3 warmups, Clang 22
for Blood.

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

Quill had the lower median on 8/10 workloads. Blood won `scalar_neg_div`
(10.427 vs 27.341 ms, 0.38×) and `scalar_branch` (212.949 vs 334.161 ms, 0.64×);
both are consistent with the GCC-vs-Clang backend difference above, not with
the arithmetic policy. The `startup` margin is within noise (1.04×, CIs
overlap at 0.282–0.283). Quill used equal or less peak RSS on 9/10; `str_ops`
remains higher (4120 vs 3320 KiB); `scalar_mod_var` and `scalar_branch` tie at
1944 KiB. Quill binaries were 16,320–61,360 bytes vs Blood 104,688–223,096
bytes. Blood builds were faster on all 10 workloads (217–322 ms vs Quill
335–640 ms).

### 13.3 Quill vs C, C++, Rust and Go

Medians in ms, 15 rounds, 3 warmups.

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

Quill had the lowest median on 7/10 workloads. On the three scalar workloads
`scalar_mod_var`, `scalar_mul_mod` and `scalar_neg_div` it edged C by under
0.1% with overlapping intervals. It lost `containers` to C and C++, `mem_rc`
to Go, and `scalar_branch` to Rust and C++; it beat Rust on 9/10 workloads. Peak RSS was 1816–4120 KiB (C
2052–4120, C++ 4072–6660, Rust 2560–3820, Go 1784–8180); Quill's `str_ops` is
higher than Rust's 3820 KiB. Quill binaries were 16,320–61,360 bytes vs C
15,976–20,944, C++ 16,160–44,504, Rust 4.53–4.58 MB and Go 2.40–4.02 MB. Quill
warm compile medians were 334.9–634.9 ms, slower than C (29.2–126.8 ms), Rust
(41.4–175.8 ms) and Go (22.3–24.7 ms), and faster than C++ on `json_rt` only
(524.2 vs 805.0 ms; C++ otherwise 238.8–418.2 ms).

### 13.4 Real applications

Three apps built from source and compared across Quill, C, Rust and Go, with
15 interleaved rounds (15 compile repetitions) and randomized balanced task
order. All 18 output/equivalence checks matched; every HTTP profile and
stability run had zero errors.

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
Rust remained 3.48× faster at 100k and used 3.1× less memory. Quill's 100k
result improved substantially over the phase-12 app run (254.8 vs 378.0 ms,
175.8 vs 266.0 MiB), though run conditions differ.

CLI: Quill was fastest at startup (0.402 ms, 1,824 kB vs C 0.430/1,984, Rust
0.519/2,736, Go 0.773/2,840) and faster than C and Go on every 10k operation.
Rust was faster on all 10k operations (e.g. `validate_10k`: 9.63 vs Quill
11.90, C 18.42, Go 23.78 ms) with similar RSS (13.5–14.3 MB vs Quill
11.9–13.2 MB).

HTTP (median rps / median p99 ms; 0 errors in every profile):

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

Quill led median throughput on 7/9 profiles; C edged `echo_small_c8` and Rust
edged `echo_4k_c8`. Server RSS after load: Quill 2,256 kB (idle 2,196), C
2,184, Rust 2,760, Go 11,396 (idle 5,348, peak 13,072). In the 20 s stability
phase (mixed, concurrency 8) Quill sustained 117,432 rps with 0 errors, p99
0.097 ms and flat RSS 2256→2256 kB; C reached 114,976 rps, Rust 117,226, Go
73,895 (p99 0.271 ms). In the slow-client probe Quill and Go answered the fast
request (0.309 s and 0.001 s); C and Rust timed out at 1.5 s.

### 13.5 Validation

`scripts/validate.sh` exited 0 (`VALIDATION OK`, 27 PASS stages) on the final
code tree:

- `cargo build --release`; `cargo test --release` 158 passed, 0 failed.
- `quill test tests/`: 35 passed, 0 failed, 3 skipped.
- GCC and Clang ASan+UBSan+LSan memory suites, TSan concurrency harness,
  arithmetic panic tests at `-O0` and `-O3 -DNDEBUG`, security runtime
  (including the extended `runtime_rt02_cycle_release.c`), SSG/build-cache/
  import-confinement regressions.
- Apps: 39/39 security checks and 343/343 shared checks; SSG fuzzer 208/208;
  harness self-check (median CI, balanced order, load gate, monitor); tooling,
  phase-2 features and validation meta-tests (18 checks).
- Fuzzing (20,000 frontend + 100,000 runtime cases), mutation testing (17/17),
  portable overflow fallbacks, Windows cross-compile + Wine smoke, and the
  scalar benchmarks.

### 13.6 Limits and non-claims

- One host and one toolchain; the governor remained `powersave` and package
  temperatures reached 93 °C in the microbenchmarks and 98 °C in the app run.
  The app run's load monitor reached median 4.18 / max 7.11 loadavg after the
  gate, so app absolute times are noisy; interleaving and medians reduce but do
  not eliminate this.
- Phase-13 absolute times are not comparable to phase-12 absolute times
  because temperatures, load and policies changed; use within-run ratios.
- Quill does **not** beat Blood on `scalar_neg_div` or `scalar_branch` (Clang
  backend advantage on this host), nor Rust on the JSON processor and CLI, nor
  C/C++ on `containers`; Blood uses less RSS on `str_ops`, and Quill's compile
  times are slower than C, Go and Rust on most/all workloads.
- The cycle guarantee is limited to direct `Array`/`Map` self-insertion and
  direct/indirect `Json` cycles; indirect `Map`/struct/hook cycles still leak.
  There is no formal safety proof; concurrent mutation of a shared object is
  unsupported; Go's JSON parser is not strict; macOS is unvalidated.

Raw evidence: `bench/suite/results/phase13.json`,
`bench/blood/results/phase13.json`,
`apps/bench/results/bench_phase13.json` (`apps/bench/results/bench_latest.json`).

## 14. Update 2026-12-30 — phase 14: JSON/string runtime memory and point 9

This follow-up targets `runtime/quill_rt.c` after phase 13. The JSON processor
schema, generated C and output format are unchanged. The goal was to remove
repeated short-string allocations and unnecessary node capacity while keeping
the atomic RC model, immutable strings and release-mode cycle guarantees.

### 14.1 Method and provenance

The working tree contained unrelated in-progress changes that made
`cargo build --release` fail (`src/main.rs` reserves the Rust 2024 keyword
`gen`; `src/cache.rs` uses `Metadata::uid()` without importing `MetadataExt`).
Those files were not modified. Measurements below use the generated C processor
(`processor.c`) and `str_ops.c` linked directly against the edited runtime:

```bash
cc -std=c11 -O3 -DNDEBUG -flto=auto -flto-partition=max -pthread \
   -Iruntime -I<generated-dir> <app.c> runtime/quill_rt.c -Wl,--as-needed -lm -o <binary>
```

Wall time and peak RSS were measured with `/tmp/orlon/rss.py` (five runs after
process startup) and Valgrind Massif (`--pages-as-heap=no --threshold=0.1
--detailed-freq=5 --massif-out-file=...`) on
`apps/bench/data/proc_100000.json` (8,004,456 bytes). Perf used
`perf record -e cycles:u -c 100000`. Output was compared byte-for-byte with the
Rust typed reference (`apps/json_processor/processor_rs`) using `cmp`.

### 14.2 Changes

- **JSON key and short-value sharing.** The parser keeps a key table (`QJP.keys`)
  so repeated object keys share one immutable `QStr`, and caches short values
  (length 1–4) during parsing. A bounded per-thread table
  (`Q_STR_INTERN_SLOTS = 128`, `Q_STR_INTERN_CAP = 64`) extends this to
  `q_str_casemap` ASCII results and `q_json_strv` values; each entry owns one
  reference and `q_pool_tls_cleanup` releases the table before draining the
  string pools. In the 100k input this collapses 200k tag values (8 distinct)
  and 100k group values (4 distinct) to shared references instead of copies.
- **Immortal ASCII single-character strings.** `q_str_char` and `q_str_chars`
  return pointers into `q_ascii_chars[128]` for ASCII 0–127. Generated `trim`
  loops using `char_at`/`q_str_char` no longer allocate, retain and release one
  `QStr` per inspected character; non-ASCII code points still use `q_str_new`.
- **Smaller compact JSON arrays.** `Q_JSON_ARR_INLINE` is 4 instead of 8, so
  `QJArr` is 40 bytes rather than 72 bytes. The 100k input and 66,668 kept
  output records both store two-element tag arrays, saving 5.33 MB of array
  backing storage (`100k * 32 + 66,668 * 32`). Objects keep six inline slots.
- **Repeated split-token cache.** `q_str_split` has a bounded 64-slot/32-entry
  cache (`q_str_split_put_cached`) for identical non-empty tokens. Once full,
  unique tokens fall back to the existing slab path. In `str_ops`, all 20,000
  `"alpha,beta,gamma"` tokens share one string instead of occupying 20,000
  48-byte slab slots (960,000 bytes).
- **Allocation sizing.** Added the 32-byte string pool class needed by shared
  short strings, changed large `q_str_append_move` growth from 1.5x to 4/3x,
  changed `qsb_grow` to 1.5x, and made `q_arr_reserve` reserve the requested
  size for bulk callers without changing `q_arr_push_raw` growth. `q_json_kind_name`
  now returns static immortal strings.
- **Cycle safety kept unconditional.** Public `q_json_obj_set` and
  `q_json_arr_push` always run the iterative `q_json_reaches` check, including
  `-DNDEBUG` release builds; scalar leaves are rejected immediately and the DFS
  checks direct child hits before pushing containers. Compared with the
  non-compliant `rc == 1` shortcut, the unconditional check costs roughly 5 ms
  in the 100k processor run, and it is required for the documented indirect
  JSON cycle guarantee.

### 14.3 JSON processor 100k results

| Variant | Median ms | Peak RSS (KiB) | Relative to phase-13 Quill |
|---|---:|---:|---|
| Quill, phase 13 | 254.77 (252.6–257.6) | 175,844 | — |
| Quill, phase 14 | 165.88 (164.92–176.45) | 97,876 | 1.54x faster, 44.3% less RSS |
| Rust reference, phase 13 | 73.29 (73.0–74.3) | 56,624 | 3.48x faster, 68.0% less RSS |

The phase-14 confirmation run had `rss=[97872, 97876, 97876, 97872, 97864]`
KiB and wall times `[176.45, 168.37, 165.88, 164.92, 165.31]` ms; an earlier
run on the same runtime measured 163.20 ms and 97.7–97.9 MB. A fresh Rust
process check measured 76.52 ms and 56,532–56,624 KiB. Quill remains 2.17x
slower than the fresh Rust run and uses 1.73x its peak RSS, but the gap narrowed
from 3.48x/3.10x in phase 13. Outputs for 1,000, 10,000 and 100,000 records are
byte-identical to Rust (`cmp` passed), with the 100k run printing
`total=100000 kept=66668 sum=13267090`.

### 14.4 `str_ops` and point 9

The phase-13 investigation left `str_ops` at 4,120 KiB versus Blood's 3,320 KiB.
The root cause was structural: Blood represents split parts as slices into the
source buffer, while Quill allocates one owning `QStr` per token. In `str_ops`,
`split(";")` creates 20,000 identical `"alpha,beta,gamma"` tokens (16 bytes
each plus the 25-byte `QStrHdr`/terminator, rounded to the 48-byte pool class),
which lived in a 960,000-byte slab.

| Variant | Median ms | Peak RSS (KiB) |
|---|---:|---:|
| Quill, phase 13 | 0.922 | 4,120 |
| Blood 0.0.26, phase 13 | 1.001 | 3,320 |
| Quill, phase 14 (same-session check) | 1.019 | 3,096 |
| Blood, same-session check | 1.307 | 3,292–3,320 |

Quill now uses 196–224 KiB less RSS than Blood on `str_ops`, resolving point 9
on this workload. The improvement comes from sharing the repeated token rather
than from changing the RC or string representation; `str_ops` still prints
`20001 340000 340000`. The timing comparison is a same-session five-run check
(earlier phase-14 runs measured 0.955 ms for Quill), not an interleaved
15-round suite, so the RSS result is the robust claim. **Limit:** the token
cache is bounded and only helps repeated tokens; a workload of unique split
tokens still allocates from the slab, where Blood's slice representation can
remain smaller.

### 14.5 Massif and profile picture

At the peak snapshot (548), Massif reports:

| Metric | Previous peak | Phase-14 peak | Change |
|---|---:|---:|---:|
| Total heap | 124,136,632 B | 110,803,752 B | -13,332,880 B (-10.7%) |
| Useful heap | 93,461,766 B | 81,728,712 B | -11,733,054 B (-12.6%) |
| Extra heap | 30,674,866 B | 29,075,040 B | -1,599,826 B (-5.2%) |

The remaining peak is dominated by live input and output data rather than
transient copies: `q_json_objv` 17.33 MB (10.40 MB input + 6.93 MB output),
`q_json_strv` 12.80 MB (9.60 MB input + 3.20 MB output), raw input read by
`q_str_new` 8.00 MB, `q_str_alloc_raw` 7.99 MB (4.80 MB parser strings +
3.19 MB casemap/pool), `q_json_arrv` 6.67 MB (4.00 MB input + 2.67 MB output),
the output string builder `qsb` 6.03 MB, plus scalar `QJson` nodes and
`q_arr_push_raw` backing storage. Massif's total includes pool/free-list
accounting and differs from the OS peak RSS measured by `rss.py`.

Perf samples (`cycles:u`, 6,130 samples) put the largest remaining user-space
costs in `qjp_value` (9.1%), `q_json_reaches` (6.6%), `q_json_release` (6.1%),
`q_json_get` (3.6%), `q_str_intern_short` (3.4%) and `qsb_json_escape` (2.7%),
with allocator (`malloc`/`free` and libc-internal) samples spread across the
release/parse paths. No single remaining hotspot dominates, and further gains
would require a broader change to per-node allocation (chunked QJson storage)
rather than another local copy removal.

### 14.6 Validation and limits

Passing runtime security checks on the edited tree: `runtime_rt03_json_unicode`,
`runtime_rt2_null_json`, `runtime_rt01_deep_release`,
`runtime_rt02_cycle_release` (release/`NDEBUG`, including indirect JSON array
and object cycles), `runtime_rt3_null_parent`, `runtime_float_syntax` and
`runtime_net_fd_range`. `str_ops` output and 1k/10k/100k processor outputs were
verified as above. The full `scripts/validate.sh` and `cargo build --release`
were **not** rerun because unrelated working-tree changes break the Rust build;
phase-14 numbers therefore cover the manually built runtime/app path, not a
fresh full-repository validation. The `str_ops` gain is specific to repeated
split tokens, and the processor still trails Rust on both time and RSS.

## 15. Update 2026-12-30: frontend/HIR optimization and incremental build cache

Date: 2026-12-30. Baseline: commit `d7c6f94` (`/tmp/orlon/quill-base`),
rebuilt with the same `runtime/quill_rt.c` and `runtime/quill_rt.h` as the
current tree so the comparison isolates compiler changes and not the runtime
work from another session. Current tree: working tree on top of `d7c6f94`
with `src/prof.rs`, `src/cache.rs`, lexer/transform/HIR optimizations and the
split-module incremental backend.

### 15.1 Method

- Host and toolchain: same CachyOS Linux host as section 13 (12 threads,
  GCC 16.2.1, rustc 1.99.1, release builds of both compilers).
- `quill check`: 9 alternating runs (base/current order flips each round) on
  identical source trees; wall time measured with Python
  `time.perf_counter()` around the process, median reported.
- `quill build`: 5 alternating runs. Every cold build copies a pristine
  source tree to a fresh directory and uses an empty `XDG_CACHE_HOME`;
  warm builds reuse that same project and cache. `ssg-edit` changes only
  `ssg/src/markdown.quill` (`n += 4` to a fresh `n += 5+i` each round) so one
  module always misses. Medians and observed ranges are reported.
- Workloads: `hello` (1 module), `apps/json_processor/processor.quill`
  (1 user module plus runtime/entry), and `ssg/src/main.quill` (9 imported
  modules, 12 modules total in the project).
- Phase breakdown uses `QUILL_TIME=1` (new, stderr only; stdout/JSON are
  unchanged). It is a single representative run, not a median.
- Reproduce phase output with
  `QUILL_TIME=1 ./target/release/quill check ssg/src/main.quill` and
  `QUILL_TIME=1 ./target/release/quill build ssg/src/main.quill` from clean
  copies. The benchmark runner used for the tables was a temporary Python
  script (`/tmp/orlon/bench_build.py`, raw JSON
  `/tmp/orlon/bench/results.json`); the cache behaviours are encoded in
  `scripts/test_build_cache.sh`.

### 15.2 Before/after wall times (median ms, min..max)

| Workload | `check` base | `check` current | `build` base | `build` current cold | `build` current warm | `build` current one-module edit |
|---|---:|---:|---:|---:|---:|---:|
| hello | 0.7 (0.6..1.1) | 0.8 (0.7..1.0) | 332.1 (330.9..337.8) | 322.9 (321.7..324.2) | 60.2 (58.0..61.1) | — |
| json_processor | 1.7 (1.7..2.0) | 1.5 (1.5..1.7) | 771.0 (755.6..968.4) | 619.5 (614.9..1330.4) | 359.2 (357.6..363.2) | — |
| ssg | 17.5 (17.5..18.2) | 14.8 (14.6..16.7) | 3316.6 (3273.9..3355.3) | 1673.8 (1586.2..1830.3) | 537.0 (529.6..561.7) | 1127.4 (1097.1..1146.9) |

- `quill check` SSG: 17.5 → 14.8 ms (-15.4%); json_processor 1.7 → 1.5 ms
  (-11.8%); hello is sub-millisecond noise.
- `quill build` SSG: cold 3316.6 → 1673.8 ms (-49.5%), warm 3316.6 → 537.0 ms
  (-83.8%), one-module edit 1127.4 ms. json_processor: cold 771.0 → 619.5 ms
  (-19.6%), warm 771.0 → 359.2 ms (-53.4%). hello: warm 332.1 → 60.2 ms
  (-81.9%).
- One `json_processor` cold sample was an outlier at 1330.4 ms (host load);
  the median and the other four samples are stable around 615–620 ms. This is
  why medians and interleaving are used.
- `--emit-c` is still the monolithic single-file path and does not use the
  split cache; `--debug` also stays on the single translation unit so DWARF
  mapping remains unchanged.

### 15.3 Where the time goes

`QUILL_TIME=1 ./target/release/quill check ssg/src/main.quill` (SSG, 9
modules, representative run, ms):

| Phase | ms |
|---|---:|
| lex (sum of 9 files) | 1.42 |
| parse (sum) | 2.64 |
| transform (sum: macro 0.16, mono 1.73, closure 2.27) | 4.30 |
| HIR collect / resolve headers / header checks | 0.17 / 0.06 / 0.03 |
| HIR check bodies | 1.92 |
| HIR monomorphize / exhaustiveness / analysis | 0.34 / 0.01 / 0.95 |

Frontend/HIR is now a small fraction of `build`; the C toolchain still
dominates. SSG cold/warm breakdown (representative run, ms):

| Phase | cold | warm |
|---|---:|---:|
| load programs (lex/parse/transform) | 9.4 | 9.0 |
| HIR lower + analyze | 3.8 | 3.6 |
| HIR verify | 1.8 | 1.8 |
| HIR codegen | 6.7 | 6.3 |
| setup + write private sources | 1.8 | 1.8 |
| backend compile (runtime + modules + entry) | 1301.4 | 8.4 |
| link | 790.7 | 482.5 |
| **total (`BUILD_TOTAL`)** | **2122.1** | **519.5** |

On a warm SSG build, 11/11 object keys hit (`cache_hits 11 / 11 hit`), so
almost all remaining wall time is the final link of runtime LTO + native
module objects (which is why the link phase uses `-flto=auto
-flto-partition=max` when GCC and ≥4 CPUs are available).

### 15.4 Optimizations applied

- **Lexer** (`src/lexer.rs`): preallocate the token vector, ASCII fast path,
  fast paths for whitespace/comments and strings, and `clean_digits` uses
  `Cow` to avoid allocating when there are no underscores. Unit test
  `scans_numbers_strings_and_columns` covers numeric/string columns.
- **Transform** (`src/transform.rs`): `expand_macros` returns immediately if
  the AST contains no `MacroCall` (the fast scan walks the same functions and
  impl methods as the expander). `Mono::new` moves `prog.fns` and takes
  `prog.impls` instead of cloning both, restoring `prog.fns` before closure
  conversion. Sub-phase timings are reported as `transform:macro`,
  `transform:mono`, `transform:closure`.
- **HIR monomorphization** (`src/hir/mono.rs`): the worklist carries
  `ModuleId` instead of cloning a `String` per node, with a `module_file`
  helper; lowering on SSG is ~0.34 ms in the representative run above.
- **HIR analysis** (`src/hir/analysis.rs`): `compute_move_plan` uses a
  reverse scan with `stmt_locals`, preserving the strictly-after live set
  without cloning `live_after` for every statement.
- No diagnostic code, message, hint or span was changed. The existing macro,
  security, tooling and SSG regression suites continue to assert exact
  diagnostics; `scripts/test_build_cache.sh` exercises the new build path.

### 15.5 Incremental build cache design

- `generate_c_split` emits a shared header (`quill_gen.h`), one C translation
  unit per HIR module and `quill_entry.c`. Module functions have external
  linkage and globally unique names (`qf_<module>_<name>`); string literals
  use a per-module namespace (`_qs_<module_id>_<n>`); temporary/label
  counters reset per function so function output is independent of emission
  order. The combined single-file output is retained for `--emit-c`,
  `--debug`, legacy and fallback paths.
- Build sources are written as 0600 files in a private 0700 temporary
  directory (via `BuildLock`, never using `.quill` as an include/source
  directory). Runtime and module/entry compilations run under
  `std::thread::scope`. Runtime is always compiled from the embedded runtime
  source with the required flags (`-O2 -flto` default; `-O3 -DNDEBUG -flto`
  release), never loaded from a pre-existing `.quill` object.
- `src/cache.rs` implements a machine-local user cache at
  `$XDG_CACHE_HOME/quill/cc-v1` (or `~/.cache/quill/cc-v1`; Windows
  `LOCALAPPDATA`). It validates ancestor ownership/permissions and rejects
  symlinks; cache directories are 0700 and entries 0600. `put` publishes via
  a per-pid temporary file and atomic rename; `get` copies into the private
  build directory. Any validation or cache error disables the cache and
  falls back to compiling normally.
- Keys are SHA-256 over tagged parts (`quill-rt-v1`, `quill-mod-v1`,
  `quill-entry-v1`), compiler identity (path + `--version`), flags, runtime
  header, shared generated header, and the module/entry C code; the runtime
  key also includes the runtime C source. Tests assert cold miss (0/N), warm
  full hit (N/N), per-module invalidation (3/4 for a 2-module project),
  `--release` invalidation, wrapper path invalidation, `--debug` bypass,
  `--emit-c` preservation/removal, absence of `.o`/`.rt_tmp_*` residues in
  `.quill` and `TMPDIR`, and cache directory/entry permissions.
- Traceability of cache behaviour: `QUILL_TIME=1` prints
  `cache_hits X / N hit` alongside phase timings on stderr.

### 15.6 Runtime tradeoff: split modules versus cross-module LTO

The split backend compiles user modules without `-flto` and keeps LTO on the
runtime object. On Unix `find_cc` now prefers Clang, so the default backend
uses `-flto=thin` on the runtime only and links module objects natively; with
GCC it uses `-flto` on the runtime and a parallel link (`-flto=auto
-flto-partition=max`). Full cross-module ThinLTO was also measured: a 400-page
SSG workload produced byte-identical output and improved from ~132 ms to
95.8 ms, but it pushed the warm link above ~2 s (and the GCC full-LTO
experiment took ~3.6 s just to link the runtime), which would dominate warm
builds. That option was rejected. With runtime-only LTO the 400-page SSG
runtime is 132.4 ms with Clang vs 136.1 ms with GCC, and a warm SSG build is
~547 ms with Clang. The 15.2 build table was measured with GCC before Clang
became the default, so its absolute build times are not directly comparable to
Clang runs; the cache-hit structure and relative reductions are unchanged.
This ~5% runtime difference is the main performance tradeoff of the split
backend.

### 15.7 Limits and validation

- The shared header is part of every module key. Editing a function body
  recompiles only that module; changing shared types, signatures or
  generated declarations (including adding/removing a function) invalidates
  all modules. Finer per-declaration dependency keys are future work.
- The cache has no size cap or LRU eviction; it is user-local and safe to
  delete manually. It is not shared across machines or toolchains because
  compiler identity and flags are in the key.
- `scripts/validate.sh --fast` was run after these changes: **27 PASS,
  0 FAIL**, with the two expected `--fast` skips (fuzzing and mutation
  testing), so the script exits 77 (`VALIDATION INCOMPLETE: 2 step(s)
  SKIPPED`) by design. The passing steps include `cargo test --release` (162
  passed), `quill test`, GCC/Clang memory and concurrency suites, security
  runtime/SSG/build/import regressions, `scripts/test_build_cache.sh` (31
  checks), apps (39/39 and 343/343), `ssg/scripts/test.sh` (208 passed),
  tooling (verify/LSP/DWARF/FFI), phase-2 features, validation meta-tests
  (18 checks) and benchmarks. Log: `/tmp/orlon/validate-fast.log` (machine
  local). Earlier targeted runs also passed `scripts/security_build_regression.sh`
  (219 passed) and confirmed `E261` unknown-macro diagnostics unchanged.
- Not run: full fuzzing and mutation testing (the two `--fast` skips), and
  cross-machine portability. The runtime benchmark is a single-host,
  single-thread synthetic site, so the 5% difference should be treated as an
  order-of-magnitude tradeoff, not a precise universal cost.

## 16. Update 2026-12-30 — phase 15: clean final benchmarks and app matrix

Phase 15 closes the hardening items (runtime/JSON memory, compiler and cache,
Clang runtime-only LTO, HTTP slow-client pool, indirect-cycle guard, harness
statistics, Windows RT-02, multiplatform smokes and documentation) without
changing the reference-counting model. The code changes are in `8fb4b03`;
`52f6bf4` only records the actual runtime-only LTO flags in benchmark
metadata/help. This section records the final evidence measured after those
commits, superseding the phase-13 numbers in §13 and the `--fast` note in
§15.7. Phase-14/15 implementation details are in §14 and §15.

### 16.1 Method, provenance and redaction

Host: Intel Core i5-11400H (6C/12T), 16 GiB RAM, CachyOS Linux x86_64, kernel
`7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1, clang 23.1.5, Rust 1.99.1, Go
1.27.4, Python 3.14.10, Blood 0.0.26 (`#9278c48e`, store vintage
`#33f2e756`) with clang 22.1.8 at `/usr/lib/llvm22/bin/clang`. The CPU governor
was `powersave` with EPP `balance_performance` (cannot be changed without
root). All three reports were measured on a clean tree at HEAD `52f6bf4`
(`git_tree` `14ddcf9c2455f3eb1b822b01ba6ddaadba101f8a`, `worktree_sha256`
`4df7399c4421e2916f10bd886cbd9bf3fe86779a143940e4f512ecf012b944a6`,
`worktree_dirty=false`, `dirty_paths=0`); the app report recorded the same
hash at start and end (`source_stable_during_run=true`). The release Quill
compiler binary used by the benchmarks had SHA-256
`2c09201bf2a3e9f349c9c5c0d7e0aa497df5fbe1d0d9de8135d6572c4e172f4c`.

Microbenchmarks (5-language suite and Quill-vs-Blood) used CPU 2
(`taskset 2`), 15 rounds, 3 warmups, seed 20261230, thermal gate 95 °C,
cooling below 80 °C with a 120 s timeout, exact distribution-free 95% median
intervals, ABBA/BAAB randomized pairs for Blood and balanced Latin-block
rotations for five languages. Stdout matched across all implementations on
every workload. Quill used `--release` (portable x86-64, `clang -std=c11 -O3
-DNDEBUG`, runtime-only `-flto=thin`, no `--native`). C/C++ used Clang 23.1.5
(`clang -std=c11 -D_POSIX_C_SOURCE=200809L -O3 -lm` and `clang++ -std=c++20
-O3`, with `-fwrapv` on scalar workloads); Rust used `rustc -O` with
`-C overflow-checks=off` on scalar workloads; Go used `go build`; Blood used
its default release build (LTO off, `@overflow(wrap)` on scalar functions,
target `x86-64-v3`). Suite package temperatures were 67–95 °C (loadavg
0.73–1.07); Blood temperatures were 59–93 °C (loadavg 0.10–0.35). Suite
sample logging recorded 0.73–1.07 loadavg and 3.79–4.50 GHz; Blood recorded
0.10–0.35 loadavg and idle samples down to 0.80 GHz (run maxima 4.50 GHz).

The app matrix used the `medium` profile: 7 interleaved rounds, 3 compile
repetitions, 3 repetitions for datasets ≥250k, processor sizes 1k/10k/100k/
250k/500k, CLI sizes 10k/100k, 9 HTTP profiles × 7 reps, a 15 s sustained
mixed load at concurrency 8, a generated 16×24 multi-module project (17 files
per implementation) × 2 reps, and a 99 °C thermal gate. It completed in
243.387 s with 34/34 equivalence/digest/zero-error checks true. The heavier
`full` profile was attempted first but aborted cleanly during the sustained
phase: `ABORT: thermal gate: CPU package temperature 100.0 C exceeds thermal
gate 99.0 C at t=390.6s`, exit code 3, no JSON written. During `medium`, the
load gate released at loadavg1 0.43, but the 0.5 s monitor (482 samples)
observed loadavg1 0.43–7.99 (median 3.8), loadavg5 2.44–4.15 (median 3.0),
loadavg15 2.11–2.73 (median 2.31) and package temperature 65–97 °C (median
93 °C); absolute app values are therefore noisy.

Published app evidence was produced by the pre-redaction harness. It was
sanitized after the run: `hostname`, `boot_id` and `uptime_s` were removed and
the in-tree Quill compiler path was made relative (`target/release/quill`);
measurements, order, source digests and measured-binary SHA-256 values were
not changed, and the change is recorded in `meta.notes`. The current harness
omits those fields itself and `scripts/test_bench_harness.py` checks that.
Evidence files and SHA-256:

- `bench/suite/results/phase15.json` — `4ef7f1166a9adb1ccdbcdac39270339cf867212fca524680da319aae9f867c7e`
- `bench/blood/results/phase15.json` — `5f2040e5bfd376180d8b8a42f8426458723a29dac9a574a42ceb71e476224e23`
- `apps/bench/results/bench_phase15.json` (identical to `bench_latest.json`) —
  `73f40568fc7ee4e7c15df7eafafa44aa553c3b3861012648aae0e1d779cf266a`

### 16.2 Quill vs Blood

Medians in ms with exact 95% median CIs; CPU 2, 15 rounds, 3 warmups. Blood
built with Clang 22.1.8; Quill with Clang 23.1.5.

| Workload | Quill ms (95% CI) | Blood ms (95% CI) | Blood/Quill | RSS Q / B (KiB) |
|---|---:|---:|---:|---:|
| startup | 0.279 (0.274–0.283) | 0.282 (0.277–0.288) | 1.01× | 1816 / 1816 |
| scalar | 74.255 (74.173–74.436) | 74.097 (74.038–74.266) | 1.00× | 1944 / 1948 |
| mem_rc | 7.265 (7.154–7.350) | 16.368 (16.351–16.528) | 2.25× | 1944 / 2164 |
| containers | 20.713 (20.565–20.834) | 22.375 (22.318–22.460) | 1.08× | 2072 / 2272 |
| str_ops | 0.962 (0.945–0.994) | 1.093 (1.077–1.146) | 1.14× | 3096 / 3320 |
| json_rt | 6.650 (6.616–6.700) | 4.940 (4.897–4.980) | 0.74× | 1944 / 2156 |
| scalar_mod_var | 64.176 (64.121–64.320) | 82.135 (82.042–82.354) | 1.28× | 1944 / 1944 |
| scalar_mul_mod | 64.835 (64.748–64.998) | 65.951 (65.869–66.185) | 1.02× | 1944 / 1948 |
| scalar_neg_div | 13.777 (13.728–13.838) | 10.665 (10.615–10.771) | 0.77× | 1944 / 1948 |
| scalar_branch | 218.456 (218.074–218.626) | 212.904 (212.737–213.179) | 0.97× | 1944 / 1944 |

Quill had the lower median on 6/10 workloads. `startup` (1.01×) and `scalar`
(1.00×; 74.255 vs 74.097 ms) overlap within noise. Quill was clearly faster
on `mem_rc` (2.25×), `scalar_mod_var` (1.28×), `str_ops` (1.14×),
`containers` (1.08×) and `scalar_mul_mod` (1.02×); Blood clearly won
`json_rt` (0.74×), `scalar_neg_div` (0.77×) and `scalar_branch` (0.97×).
Quill used equal or less peak RSS on all 10 workloads (1816–3096 KiB vs
1816–3320), including `str_ops` (3096 vs 3320 KiB, down from 4120 KiB in
phase 13). Quill binaries were 16,248–56,720 bytes vs Blood
104,688–223,096 bytes. Quill built faster on 9/10 workloads (94.2–221.2 ms
vs 208.1–268.6 ms, using the Blood run's Q build times); Blood was faster
only on `json_rt` (292.8 vs 311.9 ms).

### 16.3 Quill vs C, C++, Rust and Go

Medians in ms, 15 rounds, 3 warmups.

| Workload | Quill (95% CI) | C | C++ | Rust | Go | RSS Q KiB |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.295 (0.290–0.302) | 0.336 | 0.773 | 0.405 | 0.585 | 1816 |
| scalar | 74.315 (74.231–75.080) | 146.491 | 146.551 | 173.324 | 160.841 | 1944 |
| mem_rc | 7.454 (7.393–7.520) | 12.912 | 8.639 | 5.707 | 2.456 | 1944 |
| containers | 20.579 (20.472–20.891) | 7.104 | 10.060 | 38.332 | 38.932 | 2072 |
| str_ops | 0.918 (0.913–0.928) | 1.547 | 2.613 | 1.225 | 2.239 | 3096 |
| json_rt | 6.748 (6.716–6.783) | 7.304 | 7.255 | 8.228 | 55.367 | 1944 |
| scalar_mod_var | 64.236 (64.156–64.399) | 81.404 | 81.832 | 64.980 | 78.402 | 1944 |
| scalar_mul_mod | 65.082 (64.992–65.586) | 64.791 | 65.727 | 68.399 | 64.003 | 1944 |
| scalar_neg_div | 13.488 (13.420–13.531) | 13.522 | 13.979 | 36.750 | 30.871 | 1944 |
| scalar_branch | 218.307 (218.050–218.711) | 212.909 | 216.188 | 212.086 | 400.339 | 1944 |

Quill had the lowest median on 6/10 workloads: `startup`, `scalar`, `str_ops`,
`json_rt`, `scalar_mod_var` and `scalar_neg_div` (the last by 0.03 ms over C
with overlapping intervals). It lost `containers` to C/C++ (7.104/10.060 ms),
`mem_rc` to Go/Rust (2.456/5.707 ms), `scalar_mul_mod` to Go/C++
(64.003/64.791 ms; Quill 65.082, 0.4% behind C) and `scalar_branch` to
Rust/C (212.086/212.909 ms). It beat Rust on 8/10 workloads (losing `mem_rc`
and `scalar_branch`). Peak RSS was 1816–3096 KiB (C 2044–4120, C++
4072–6668, Rust 2576–3820, Go 1784–8308). Quill binaries were
16,248–56,720 bytes vs C 15,984–20,776, C++ 16,176–40,848, Rust 4.54–4.58 MB
and Go 2.41–4.02 MB. Quill warm compile medians were 94.3–311.3 ms: faster
than C++ (266.9–539.0 ms) on 9/10 workloads, slower than C (42.1–79.3 ms),
Rust (41.4–175.1 ms) and Go (22.6–26.5 ms).

### 16.4 Real applications (`medium`)

Compilation from source (median ms / binary bytes; 3 reps, 95% CI
unavailable):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 424.6 / 112,496 B | 179.6 / 31,184 B | 5,070.5 / 567,352 B | 109.8 / 4,112,376 B |
| CLI | 398.9 / 106,024 B | 214.6 / 36,320 B | 4,552.4 / 584,704 B | 109.4 / 4,166,510 B |
| server | 299.7 / 80,112 B | 210.8 / 25,912 B | 300.5 / 4,633,144 B | 133.1 / 3,925,557 B |

Processor (median wall ms, 95% CI for n=7 / max RSS kB):

| Records | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1,000 | 2.35 (2.27–2.38) / 3,056 | 3.78 / 5,116 | 1.36 / 3,184 | 5.24 / 5,120 |
| 10,000 | 18.66 (17.81–19.07) / 11,676 | 37.36 / 30,344 | 8.01 / 7,984 | 42.93 / 17,664 |
| 100,000 | 182.91 (178.10–184.98) / 97,964 | 367.50 / 282,784 | 74.66 / 56,624 | 395.18 / 148,056 |
| 250,000 | 474.46 / 244,340 | 950.34 / 703,936 | 185.23 / 137,968 | 995.92 / 320,108 |
| 500,000 | 937.60 / 487,916 | 1,850.39 / 1,405,436 | 372.51 / 273,968 | 1,984.49 / 654,060 |

Quill was faster than C and Go at every size and used less RSS than C and Go.
Rust remained 2.45× faster at 100k (2.52× at 500k) and used 1.73× less RSS at
100k (56,624 vs 97,964 kB); at 500k Rust used 273,968 kB vs Quill 487,916 kB.

CLI startup (median ms / RSS kB): Quill 0.395 (95% CI 0.385–0.413) / 1,896;
C 0.432 / 1,984; Rust 0.527 / 2,736; Go 0.806 / 2,840. At 10k records Quill
was faster than C and Go on every operation and beat Rust on 8/9 (only
`stats` lost: 9.44 vs 9.42 ms). At 100k Rust won all 9:

| Operation | Quill ms | C ms | Rust ms | Go ms |
|---|---:|---:|---:|---:|
| list | 122.00 | 193.13 | 101.15 | 273.24 |
| list_json | 147.26 | 278.00 | 136.18 | 256.27 |
| list_pending | 113.77 | 191.85 | 98.07 | 257.00 |
| stats | 103.77 | 184.39 | 87.52 | 225.04 |
| validate | 93.93 | 184.82 | 86.96 | 219.93 |
| export | 151.85 | 290.61 | 141.38 | 289.91 |
| done | 148.76 | 290.69 | 136.14 | 255.87 |
| add | 149.75 | 284.39 | 137.59 | 255.31 |
| remove | 150.57 | 286.77 | 134.83 | 255.09 |

Quill's 100k max RSS was 60,224 kB (export 63,808 kB) vs C 140,208–158,872,
Rust 111,404–117,892 and Go 101,528–113,924 kB.

HTTP (median rps / median p99 ms; 0 errors in every profile):

| Profile | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| health_c1 | 31,008 / 0.0568 | 33,235 / 0.0381 | 33,534 / 0.0379 | 24,418 / 0.0595 |
| health_c8 | 134,783 / 0.0951 | 131,314 / 0.0852 | 131,120 / 0.0860 | 84,699 / 0.2298 |
| health_c32 | 129,471 / 0.6237 | 124,514 / 0.2976 | 123,444 / 0.3032 | 95,598 / 0.8084 |
| json_c8 | 129,686 / 0.1003 | 129,660 / 0.0850 | 130,754 / 0.0862 | 82,438 / 0.2331 |
| echo_small_c8 | 126,440 / 0.0998 | 128,709 / 0.0870 | 130,819 / 0.0869 | 80,070 / 0.2477 |
| echo_4k_c8 | 113,030 / 0.1148 | 113,413 / 0.0975 | 105,950 / 0.0957 | 63,196 / 0.2881 |
| mixed_c1 | 28,916 / 0.0576 | 31,930 / 0.0438 | 29,665 / 0.0470 | 22,404 / 0.0897 |
| mixed_c8 | 127,136 / 0.1018 | 130,723 / 0.0878 | 128,576 / 0.0869 | 79,614 / 0.2572 |
| mixed_c32 | 127,065 / 0.6229 | 120,487 / 0.3076 | 121,881 / 0.3069 | 88,340 / 0.8464 |

Quill led median throughput on 3/9 profiles (`health_c8`, `health_c32`,
`mixed_c32`); C led `health_c1`, `mixed_c1` and `mixed_c8`; Rust led
`json_c8` and `echo_small_c8`; C edged `echo_4k_c8` (113,413 vs 113,030).
Quill's p99 was worse than C/Rust at concurrency 32 (0.624 vs 0.298/0.303 ms
on `health_c32`; 0.623 vs 0.308/0.307 on `mixed_c32`) and at c1, and slightly
worse at c8, reflecting the 64-worker pool. Server RSS after load: Quill
3,848 kB (idle 2,956; high-water 3,848), C 2,184, Rust 2,764, Go 11,536
(idle 5,352, high-water 12,784).

Sustained 15 s mixed load at concurrency 8:

| Server | wall s | rps | p99 ms | errors | RSS start→end kB (growth) |
|---|---:|---:|---:|---:|---:|
| Quill | 17.181 | 112,315.7 | 0.1178 | 0 | 3,848→3,848 (0) |
| C | 17.567 | 112,983.5 | 0.1055 | 0 | 2,184→2,184 (0) |
| Rust | 16.472 | 118,550.3 | 0.0995 | 0 | 2,764→2,764 (0) |
| Go | 16.243 | 74,205.3 | 0.2713 | 0 | 11,768→12,356 (+588) |

Server startup and slow-client probe (4 half-sent requests, then a fast
request with a 1.5 s timeout): Quill started in 0.750 ms (95% CI
0.737–0.821), C 0.781, Rust 0.762, Go 1.363. Quill answered the fast request
during 4 stalled clients in 0.0 s, detected idle/trickle stalls in 0.504 s /
2.001 s and recovered (true); Go answered in 0.001 s and detected in 0.501 s
/ 2.103 s; C and Rust timed out at 1.502 s (false) and detected in ~2.0 s.
All four servers recovered and stayed alive after load. With 16 slow
connections in the mixed load, Quill served 27,843.8 rps vs clean 27,599.5
(ratio 1.009, p99 ratio 1.11, 0 errors); Go served 27,345.0 vs clean 28,235.8
(ratio 0.968, p99 ratio 1.34, 0 errors); C and Rust collapsed to 4.0 rps with
8 errors (clean ~28,512 and ~30,611 rps, 0 errors).

Generated project (16×24 = 384 functions, 17 files per implementation,
2 reps): Quill build 303.5 ms / run 0.589 ms / binary 191,272 B / build RSS
105,008 kB; C 1,433.5 / 0.637 / 130,736 B / 40,504 kB; Rust 1,262.6 / 0.706 /
4,633,704 B / 135,656 kB; Go 204.0 / 0.955 / 2,510,710 B / 82,832 kB. All
four printed checksum `405181561243`.

### 16.5 Validation and hardening closure

The full `scripts/validate.sh` run on the phase-15 code (`8fb4b03`) passed
with exit 0 (`VALIDATION OK`): **29 PASS stages**, `cargo test --release`
162 passed, Quill tests 35 passed/0 failed (3 informational skips), GCC and
Clang ASan+UBSan+LSan memory suites, TSan concurrency harness, arithmetic and
security regressions including direct and opt-in indirect array/`Map` cycle
guards, security SSG/build-cache/import-confinement regressions, incremental
build cache (31 checks), apps (security 39/39, shared 343/343), SSG
functional/fuzzer (208 passed), fuzzing (20,000 frontend cases + 100,000
runtime iterations), mutation testing 17/17, Windows cross-compile + Wine
smoke on x86_64 and x86 including RT-02 release cycle checks, and
benchmarks. `52f6bf4` changed only LTO metadata/help; the release compiler
was rebuilt and `scripts/test_bench_harness.py` passed. The harness
redaction change and its self-check were applied after that validation run.

### 16.6 Limits and non-claims

- One host and one toolchain; governor remained `powersave`; no full CPU
  isolation. The app `full` profile is still missing because the thermal gate
  aborted it at 100.0 °C, and `medium` saw high continuous load (median 3.8 /
  max 7.99 loadavg) after its start gate, so app absolute times are noisy.
  `medium` does not include 1M records, 15 rounds or 15 compile repetitions.
- Quill does **not** establish general superiority: Blood wins `json_rt`,
  `scalar_neg_div` and `scalar_branch` (and is marginally lower on `scalar`);
  C/C++ win `containers`; Rust and Go win `mem_rc`; Go/C++ edge
  `scalar_mul_mod`; Rust wins the JSON processor, CLI 100k and is slightly
  faster on `scalar_branch`. Quill's compile times are slower than C and Go
  on all apps, and its HTTP p99 at concurrency 32 is worse than C/Rust.
- The HTTP server is a fixed pool of 64 blocking workers: it absorbs up to 63
  concurrent slow clients, but 64 or more can exhaust it. Slow-client probes
  are loopback only; there is no WAN test or event-driven loop.
- The build cache has no size cap or LRU eviction; runtime-only LTO costs
  ~5% on the 400-page SSG workload versus full cross-module ThinLTO, which
  was rejected for warm link time. `json_rt`'s loss to Blood was not
  investigated further.
- Indirect `Json` cycles are rejected in release; indirect built-in
  `QArr`/`QMap` cycles are guarded opt-in via `q_cycle_check_set(true)`;
  direct self-insertion is always rejected. The RC model is unchanged
  (atomic refcounts, no GC, no `Weak[T]`). There is no formal safety proof;
  concurrent mutation of a shared object is unsupported; Go's JSON parser is
  not strict.
- Platform scope: Arch/CachyOS x86_64 is the primary validated environment;
  macOS was not executed; Windows was validated only via cross-compile and
  Wine smoke, not natively; Alpine/musl and aarch64 have partial emulated
  validation only. Outside the development host, Quill remains experimental.

## 17. Update 2026-12-31 — phase 16: AI-first toolchain, hardening and clean benchmarks

Phase 16 adds the AI-first contract, CLI ergonomics, read-only MCP server,
embedded skill bundle, scripted agent evaluation and confinement hardening
described in `docs/AI_FIRST_CONTRACT.md`. The code changes are in `034e6d4`
(contract, MCP, skills and eval), `40311ce` (agent-visible paths and manifest
confinement) and `92fc39e` (project-anchor symlink bypass and manifest reads).
No language semantics, RC model, portable `--release` flags or existing
CLI/JSON meanings were changed; the new CLI/JSON surfaces are additive and
normative in the contract. This section records clean-tree evidence measured
after `92fc39e`.

### 17.1 Method, provenance and artifacts

Host and toolchains match §16.1: Intel Core i5-11400H (6C/12T), 16 GiB RAM,
CachyOS Linux x86_64, kernel `7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1, clang
23.1.5, Rust 1.99.1, Go 1.27.4, Python 3.14.10, Blood 0.0.26 (`#9278c48e`,
store vintage `#33f2e756`) with clang 22.1.8 at
`/usr/lib/llvm22/bin/clang`. The CPU governor was `powersave` with EPP
`balance_performance` (cannot be changed without root). All three runs and the
agent evaluation were measured on a clean tree at HEAD `92fc39e`
(`git_tree` `b9d934651c6c73459c93c4691d9075727507ef37`, `worktree_sha256`
`f6eac031139876c89e4003e23c90f5de01818f68d61af9cb4bb2dbbeeb6fb476`,
`worktree_dirty=false`, `dirty_paths=0`); the app report recorded the same hash
at start and end (`source_stable_during_run=true`). The release Quill compiler
binary had SHA-256
`05b403bc89790a229e8eb68cafd5fc103277942421f85e2c431f6bb0f7c68594`; the Blood
compiler binary recorded by the Blood run had SHA-256
`f6f1c44da629d35f7fc79dfb3fe16bbc4ed8aaeaba0877659229b579e2413f40`.

Microbenchmarks (5-language suite and Quill-vs-Blood) used CPU 2
(`taskset 2`), 15 rounds, 3 warmups, seed 20261230, thermal gate 95 °C,
cooling below 80 °C with a 120 s timeout, exact distribution-free 95% median
intervals, ABBA/BAAB randomized pairs for Blood and balanced Latin-block
rotations for five languages. Stdout matched across all implementations on
every workload. Quill used `--release` (portable x86-64, `clang -std=c11 -O3
-DNDEBUG`, runtime-only `-flto=thin`, no `--native`). C/C++ used Clang 23.1.5
(`clang -std=c11 -D_POSIX_C_SOURCE=200809L -O3 -lm` and `clang++ -std=c++20
-O3`, with `-fwrapv` on scalar workloads); Rust used `rustc -O` with
`-C overflow-checks=off` on scalar workloads; Go used `go build`; Blood used
its default release build (LTO off, `@overflow(wrap)` on scalar functions,
target `x86-64-v3`). Suite package temperatures were 69–94 °C (loadavg1
0.24–0.90, cpu0 frequency 3.69–4.50 GHz, cooling pause 60–78 °C); Blood
temperatures were 59–94 °C (loadavg1 0.86–0.98, frequency 0.80–4.50 GHz,
cooling pause 59–77 °C).

The app matrix used the same `medium` profile as §16.1: 7 interleaved rounds,
3 compile repetitions, 3 repetitions for datasets ≥250k, processor sizes
1k/10k/100k/250k/500k, CLI sizes 10k/100k, 9 HTTP profiles × 7 reps, a 15 s
sustained mixed load at concurrency 8, a generated 16×24 multi-module project
(17 files per implementation) × 2 reps, and a 99 °C thermal gate. It completed
in 248.440 s with 34/34 equivalence/digest/zero-error checks true (processor
39.029 s, CLI 55.475 s, server 110.905 s, compile 36.479 s, generated project
6.331 s). The load gate released at loadavg `[0.64, 0.80, 1.05]` after 0.0 s;
the 0.5 s continuous monitor (493 samples) then observed loadavg1 0.64–8.29
(median 3.6), loadavg5 0.80–3.18 (median 1.79), loadavg15 1.05–1.85 (median
1.36), package temperature 65–98 °C (median 93 °C) and cpu0 frequency
0.77–4.50 GHz (median 3.40 GHz). Absolute app values are therefore noisy. The
`full` profile remains unmeasured: phase 15 aborted it at the thermal gate and
the heavier profile was not rerun in phase 16.

Evidence files and SHA-256 (each has a `.sha256` sidecar; the app JSON is
byte-identical to `bench_latest.json`):

- `bench/suite/results/phase16.json` —
  `d2026d93d4dc94d52a4ab722ffbc4621dad75222ffa0d72ca3ed7e8a23c6c3ff`
- `bench/blood/results/phase16.json` —
  `30df2de08f070fabc58cec13ce3410ffc009b04472da6a673c86a4913077d029`
- `apps/bench/results/bench_phase16.json` —
  `462206f0fbca1c32d3c7b6369a8f563bd52b2244d45234e0be6dcb080ba2c887`
- `bench/agent/results/phase16.json` —
  `c6d8db1b260261813cf1a60e2fa0267f9eb07687c1e941a10492c3de2879b2b7`

The app harness omits local identifiers (`hostname`, `boot_id`, `uptime_s`)
and records `meta.config.command_line` as a relative command; no user/home
paths appear in the published evidence.

### 17.2 Quill vs Blood

Medians in ms with exact 95% median CIs; CPU 2, 15 rounds, 3 warmups. Blood
built with Clang 22.1.8; Quill with Clang 23.1.5.

| Workload | Quill ms (95% CI) | Blood ms (95% CI) | Blood/Quill | RSS Q / B (KiB) |
|---|---:|---:|---:|---:|
| startup | 0.287 (0.280–0.294) | 0.295 (0.291–0.302) | 1.03× | 1816 / 1816 |
| scalar | 74.536 (74.406–74.704) | 74.431 (74.213–74.474) | 1.00× | 1944 / 1948 |
| mem_rc | 7.356 (7.238–7.765) | 16.872 (16.569–17.365) | 2.29× | 1944 / 2164 |
| containers | 20.674 (20.532–20.723) | 22.265 (22.186–22.312) | 1.08× | 2072 / 2272 |
| str_ops | 0.916 (0.907–0.946) | 1.036 (1.031–1.060) | 1.13× | 3096 / 3320 |
| json_rt | 6.781 (6.726–6.901) | 4.980 (4.970–5.047) | 0.73× | 1944 / 2156 |
| scalar_mod_var | 67.945 (67.074–69.404) | 86.247 (84.225–88.489) | 1.27× | 1944 / 1944 |
| scalar_mul_mod | 66.159 (65.433–68.016) | 66.922 (66.504–70.446) | 1.01× | 1944 / 1948 |
| scalar_neg_div | 13.603 (13.538–13.729) | 10.515 (10.489–10.634) | 0.77× | 1944 / 1948 |
| scalar_branch | 218.932 (218.823–219.304) | 213.932 (213.661–214.222) | 0.98× | 1944 / 1944 |

Quill had the lower median on 6/10 workloads. `scalar` (74.536 vs 74.431 ms,
1.00×; CIs overlap) and `scalar_mul_mod` (66.159 vs 66.922 ms, 1.01×; CIs
overlap) are within noise. The same clear wins and losses as phase 15
remain: Quill is clearly faster on `mem_rc` (2.29×), `scalar_mod_var` (1.27×),
`str_ops` (1.13×) and `containers` (1.08×); Blood clearly wins `json_rt`
(0.73×), `scalar_neg_div` (0.77×) and `scalar_branch` (0.98×). Quill used
equal or less peak RSS on all 10 workloads (1816–3096 KiB vs 1816–3320 KiB).
Quill binaries were 16,248–56,720 bytes vs Blood 104,688–223,096 bytes. Quill
built faster on 10/10 workloads in the Blood run (92.04–311.39 ms vs
208.58–931.66 ms).

Against phase 15, Quill's medians were 0.95–1.06× (Blood was 0.95–1.05× in the
same run). The largest movement was `scalar_mod_var` (67.945 vs 64.176 ms,
1.06×) while Blood moved 1.05× in the same direction; in the five-language
suite Quill's `scalar_mod_var` was 64.511 ms (1.00× vs phase 15). No
workload win was lost and no benchmark shows a regression beyond run-to-run
environment noise.

### 17.3 Quill vs C, C++, Rust and Go

Medians in ms, 15 rounds, 3 warmups.

| Workload | Quill (95% CI) | C | C++ | Rust | Go | RSS Q KiB |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.297 (0.293–0.309) | 0.346 | 0.832 | 0.416 | 0.672 | 1816 |
| scalar | 74.510 (74.293–74.619) | 146.428 | 146.893 | 173.508 | 161.225 | 1944 |
| mem_rc | 7.404 (7.329–7.531) | 12.929 | 8.572 | 5.683 | 2.471 | 1944 |
| containers | 20.703 (20.600–20.899) | 7.313 | 10.058 | 38.533 | 39.314 | 2072 |
| str_ops | 0.925 (0.918–0.932) | 1.524 | 2.610 | 1.233 | 2.266 | 3096 |
| json_rt | 6.758 (6.719–6.893) | 7.286 | 7.283 | 8.241 | 55.313 | 1944 |
| scalar_mod_var | 64.511 (64.431–64.780) | 81.876 | 82.136 | 65.292 | 78.924 | 1944 |
| scalar_mul_mod | 65.166 (65.033–65.342) | 64.916 | 65.851 | 68.625 | 64.067 | 1944 |
| scalar_neg_div | 13.699 (13.568–14.027) | 13.819 | 14.318 | 37.492 | 31.479 | 1944 |
| scalar_branch | 221.465 (219.017–236.562) | 216.692 | 218.536 | 215.175 | 402.811 | 1944 |

Quill had the lowest median on 6/10 workloads: `startup`, `scalar`, `str_ops`,
`json_rt`, `scalar_mod_var` and `scalar_neg_div` (the last 0.12 ms ahead of C
with overlapping CIs). It lost `containers` to C/C++ (7.313/10.058 ms),
`mem_rc` to Go/Rust (2.471/5.683 ms), `scalar_mul_mod` to Go/C++
(64.067/64.916 ms; Quill 65.166 ms) and `scalar_branch` to Rust/C
(215.175/216.692 ms). It beat Rust on 8/10 workloads (losing `mem_rc` and
`scalar_branch`). Peak RSS was 1816–3096 KiB (C 2028–4112, C++ 4072–6716,
Rust 2468–3820, Go 1784–8180). Quill binaries were 16,248–56,720 bytes vs C
15,984–20,776, C++ 16,176–40,848, Rust 4.54–4.58 MB and Go 2.41–4.02 MB.
Quill warm compile medians were 94.7–311.3 ms: faster than C++ (270.0–541.2
ms) on 10/10 workloads, slower than C (43.1–73.5 ms), Rust (40.7–175.7 ms)
and Go (22.7–25.0 ms) on all 10. Against phase 15, Quill's ratios were
0.99–1.02×; no benchmark result or win/loss set changed.

### 17.4 Real applications (`medium`)

Compilation from source (median ms / binary bytes; 3 reps, 95% CI unavailable):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 412.8 / 112,496 B | 186.7 / 31,184 B | 5,136.5 / 567,352 B | 112.1 / 4,112,376 B |
| CLI | 391.3 / 106,024 B | 218.8 / 36,320 B | 4,528.1 / 584,704 B | 115.5 / 4,166,510 B |
| server | 288.9 / 80,112 B | 209.6 / 25,912 B | 301.7 / 4,633,144 B | 132.2 / 3,925,557 B |

Processor (median wall ms, 95% CI for n=7 / max RSS kB):

| Records | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1,000 | 2.52 (2.30–2.56) / 3,056 | 3.94 / 5,116 | 1.40 / 3,248 | 5.51 / 5,120 |
| 10,000 | 18.80 (17.94–20.36) / 11,680 | 37.34 / 30,340 | 8.08 / 7,984 | 43.64 / 17,600 |
| 100,000 | 186.29 (178.33–188.40) / 97,964 | 365.33 / 282,784 | 74.45 / 56,624 | 396.35 / 148,056 |
| 250,000 | 475.20 / 244,276 | 921.79 / 703,932 | 187.80 / 137,968 | 989.56 / 328,616 |
| 500,000 | 956.21 / 487,868 | 1,942.37 / 1,405,432 | 392.29 / 273,968 | 2,138.11 / 643,848 |

Quill was faster than C and Go at every size and used less RSS than C and Go.
Rust remained 2.50× faster at 100k (2.44× at 500k) and used 1.73× less RSS at
100k (56,624 vs 97,964 kB); at 500k Rust used 273,968 kB vs Quill 487,868 kB.

CLI startup (median ms / RSS kB): Quill 0.392 (95% CI 0.383–0.410) / 1,896;
C 0.439 / 1,984; Rust 0.509 / 2,752; Go 0.790 / 2,840. At 10k records Quill
had the lowest median on all nine operations; at 100k Rust won all nine:

| Operation | Quill ms | C ms | Rust ms | Go ms |
|---|---:|---:|---:|---:|
| list | 125.10 | 193.51 | 103.89 | 277.01 |
| list_json | 148.18 | 291.52 | 139.07 | 265.48 |
| list_pending | 119.21 | 189.04 | 100.31 | 264.63 |
| stats | 103.29 | 187.94 | 89.75 | 224.53 |
| validate | 96.52 | 186.54 | 86.97 | 221.98 |
| export | 155.98 | 299.77 | 143.33 | 287.08 |
| done | 152.39 | 295.02 | 138.74 | 259.62 |
| add | 152.81 | 292.08 | 139.66 | 256.19 |
| remove | 154.26 | 284.26 | 138.91 | 255.91 |

Quill's 100k max RSS was 60,224 kB (export 63,812 kB) vs C 140,204–158,872,
Rust 111,392–117,896 and Go 101,656–111,776 kB.

HTTP (median rps / median p99 ms; 0 errors in every profile):

| Profile | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| health_c1 | 30,746 / 0.0604 | 31,644 / 0.0500 | 31,891 / 0.0554 | 24,230 / 0.0856 |
| health_c8 | 131,324 / 0.1016 | 128,090 / 0.0980 | 131,631 / 0.0900 | 83,043 / 0.2435 |
| health_c32 | 130,551 / 0.6863 | 116,788 / 0.3568 | 113,631 / 0.3675 | 92,011 / 1.0049 |
| json_c8 | 127,602 / 0.1036 | 128,672 / 0.0913 | 129,405 / 0.0880 | 81,219 / 0.2537 |
| echo_small_c8 | 125,384 / 0.1035 | 125,230 / 0.0938 | 130,875 / 0.0899 | 81,058 / 0.2458 |
| echo_4k_c8 | 115,662 / 0.1134 | 116,082 / 0.0976 | 110,193 / 0.0958 | 61,601 / 0.2983 |
| mixed_c1 | 29,006 / 0.0585 | 31,598 / 0.0423 | 31,458 / 0.0427 | 24,305 / 0.0785 |
| mixed_c8 | 126,376 / 0.0988 | 129,766 / 0.0916 | 130,388 / 0.0893 | 78,098 / 0.2586 |
| mixed_c32 | 129,007 / 0.6156 | 117,526 / 0.3356 | 115,715 / 0.3739 | 85,763 / 1.0435 |

Quill led median throughput on 2/9 profiles (`health_c32`, `mixed_c32`);
Rust led 5/9 (`health_c1`, `health_c8`, `json_c8`, `echo_small_c8`,
`mixed_c8`); C led 2/9 (`echo_4k_c8`, `mixed_c1`); Go led none. Quill's p99
was worse than C/Rust at concurrency 32 (0.686 vs 0.357/0.368 ms on
`health_c32`; 0.616 vs 0.336/0.374 on `mixed_c32`). Server RSS after load:
Quill 3,836 kB (idle 2,968), C 2,184 (idle 2,112), Rust 2,776 (idle 2,720),
Go 11,468 (idle 5,412, high-water 12,944).

Sustained 15 s mixed load at concurrency 8:

| Server | wall s | rps | p99 ms | errors | RSS start→end kB (growth) |
|---|---:|---:|---:|---:|---:|
| Quill | 17.113 | 112,301.8 | 0.1226 | 0 | 3,836→3,836 (0) |
| C | 19.203 | 102,477.4 | 0.2916 | 0 | 2,184→2,184 (0) |
| Rust | 17.356 | 114,174.6 | 0.1168 | 0 | 2,776→2,776 (0) |
| Go | 16.151 | 73,168.4 | 0.2778 | 0 | 11,836→12,064 (+228) |

Server startup (median ms, 95% CI): Quill 0.787 (0.733–8.971; one 8.971 ms
sample), C 0.763 (0.739–1.506), Rust 0.761 (0.726–0.794), Go 1.951
(1.371–2.066). Slow-client probe (4 half-sent requests, then a fast request
with a 1.5 s timeout): Quill answered the fast request in 0.000 s and detected
idle/trickle stalls in 0.503 s / 2.001 s; Go answered in 0.001 s and detected
in 0.501 s / 2.103 s; C and Rust timed out at 1.502 s (false) and detected in
~2.0 s. All four servers recovered and stayed alive after load. With 16 slow
connections in the mixed load, Quill served 29,051.1 rps vs clean 29,227.8
(ratio 0.994, p99 ratio 1.06, 0 errors); Go served 28,417.2 vs clean 27,567.0
(ratio 1.031, p99 ratio 0.94, 0 errors); C and Rust collapsed to 4.0 rps with
8 errors (clean 30,424.7 and 30,016.7 rps, 0 errors).

Generated project (16×24 = 384 functions, 17 files per implementation, 2 reps):
Quill build 199.6 ms / run 0.667 ms / binary 191,272 B / build RSS 86,100 kB;
C 1,457.9 / 0.593 / 130,736 B / 40,280 kB; Rust 1,278.2 / 0.714 / 4,633,704 B
/ 135,544 kB; Go 209.0 / 0.946 / 2,510,710 B / 82,860 kB. All four printed
checksum `405181561243`.

Against phase 15, Quill's app medians moved 1.00–1.08× on the processor,
0.98–1.05× on the CLI and 0.97–1.02× on HTTP throughput, while source compile
medians were 0.96–0.98×; this is within the noisy run envelope, with 34/34
equivalence checks and zero HTTP errors. Quill led 2/9 HTTP profiles versus
3/9 in phase 15: `health_c8` changed from a phase-15 Quill lead (134,783 vs
131,120) to a 0.2% Rust lead in phase 16 (131,631 vs 131,324). The generated
project build/run medians were 199.6/0.667 ms (phase 15: 303.5/0.589 ms).

### 17.5 AI-first mutation, validation and scripted agent evaluation

The AI-first work is normative in `docs/AI_FIRST_CONTRACT.md` and adds:

- A single agent workflow (`AGENTS.md`), embedded skill bundle (`quill
  skills`, `skills/quill/`), deterministic JSON schemas and stable exit codes
  0/1/2, per-subcommand flag allowlists, unified project-root resolution,
  workspace-relative diagnostics, and `fmt --json` / `fmt --check --json`
  syntax validation without writes.
- A strictly read-only stdio JSON-RPC 2.0 MCP server with 7 tools
  (`quill_context`, `quill_check`, `quill_verify`, `quill_symbols`,
  `quill_ast`, `quill_format`, `quill_skills`), workspace confinement,
  path/symlink/`..`/NUL rejection, size limits, deterministic JSON and no
  subprocess, network or write capability.
- Confinement hardening after red-team review: only a regular `quill.toml`
  anchors a project root; a symlinked anchor inside the working directory
  that resolves outside it is rejected; manifest metadata is read from one
  no-follow, non-blocking handle; relative path rendering never emits
  `..` or absolute paths; rejection messages remain workspace-relative.
- `bench/agent/`: an offline, scripted evaluation harness with preregistered
  budgets in `manifest.json`, SHA-256-pinned tasks, negative controls,
  independent oracle, sanitized provenance and absolute-path leak scanning.
  It is explicitly `scripted-deterministic-not-an-llm`, not a model benchmark.

The full `scripts/validate.sh` on `92fc39e` passed with exit 0 (`VALIDATION
OK`): **30 PASS stages**, `cargo test --release` 172 passed + 1 doctest, Quill
tests 35 passed/0 failed (3 informational skips), GCC and Clang
ASan+UBSan+LSan memory suites, TSan concurrency harness, arithmetic and
security runtime regressions, security build regressions 231/231, security
SSG 133/133 and SSG functional/fuzzer 208/208, build cache 31 checks, apps
security 39/39 and shared 343/343, fuzzing (20,000 frontend cases + 100,000
runtime iterations), mutation testing 17/17, Windows cross-compile + Wine
smoke on x86_64 and x86, tooling tests, benchmark-harness self-check and agent
harness selftest (4 tasks, 9 fixture files).

The clean-tree scripted evaluation on `92fc39e` passed all gates:

`PASS 4/4 pass@1=1.000 tool_calls=17 output_bytes=3321 unsafe_mutations=0`

Per task: `task_a` 4 calls/283 bytes, `task_b` 4/406, `task_c` 3/240,
`task_d` 6/2,392. All gates were true (`all_tasks_passed`, `clean_tree`,
`negative_controls_failed`, `no_path_leaks`, all budgets,
`required_pass_rate`, `zero_unsafe_mutations`). Provenance: commit
`92fc39eb743e437e623a03b78039fcbcbe4127da`, `tree_clean=true`,
`dirty_entries=0`, `quill_sha256`
`05b403bc89790a229e8eb68cafd5fc103277942421f85e2c431f6bb0f7c68594`,
`manifest_sha256`
`c7d1cd4e9a07a8dcbec8cb0ef48dada779f5644cb87d429b5d4fc509eb17d762`,
`tasks_sha256`
`1667e91b1a745d2872e763e2ae2309fd83433fef380259b2fb862fc2083c77f9`.
`output_bytes` measures CLI stdout+stderr; input context bytes and LLM token
cost were not measured because the solver is scripted. Report:
`bench/agent/results/phase16.json` (SHA-256 in §17.1).

### 17.6 Limits and non-claims

- One host and one toolchain; governor remained `powersave`; no full CPU
  isolation. The app `medium` run again saw high continuous load after its
  start gate (median 3.6 / max 8.29 loadavg1; 65–98 °C), so absolute app
  values are noisy. `full` remains missing (phase-15 thermal abort; no 1M
  records, 15 app rounds or 15 compile repetitions).
- Quill does **not** establish general superiority: Blood wins `json_rt`,
  `scalar_neg_div` and `scalar_branch` (and is marginally lower on `scalar`);
  C wins `containers`; Go wins `mem_rc` and `scalar_mul_mod`; Rust wins
  `scalar_branch`, the JSON processor, CLI 100k and is slightly ahead in the
  sustained HTTP phase. Quill's compile times are slower than C, Rust and Go
  on the microbenchmarks (faster than C++ on 10/10) and slower than C and Go
  on the apps; its HTTP p99 at concurrency 32 is worse than C/Rust, and
  server RSS after load is above C/Rust. Its HTTP startup median (0.787 ms)
  was behind C (0.763) and Rust (0.761) in this run because of one 8.971 ms
  sample; the phase-15 point estimate was 0.750 ms.
- The HTTP server is a fixed pool of 64 blocking workers: it absorbs up to 63
  concurrent slow clients, but 64 or more can exhaust it. Slow-client probes
  are loopback only; there is no WAN test or event-driven loop.
- The build cache has no size cap or LRU eviction; runtime-only LTO costs
  ~5% on the 400-page SSG workload versus full cross-module ThinLTO, which
  was rejected for warm link time. The `json_rt`, `scalar_neg_div` and
  `scalar_branch` losses to Blood were not investigated further.
- The scripted agent evaluation is not a real-LLM benchmark: there was no
  model/API access, and it proves only that the fixtures, CLI contract,
  diagnostics, negative controls and oracles work under a known-good
  deterministic policy. It does not measure model tokens, context cost,
  generalization or real-world agent reliability.
- The RC model is unchanged (atomic refcounts, no GC, no `Weak[T]`); there
  is no formal safety proof; concurrent mutation of a shared object is
  unsupported; Go's JSON parser is not strict.
- Platform scope: Arch/CachyOS x86_64 is the primary validated environment;
  macOS was not executed; Windows was validated only via cross-compile and
  Wine smoke, not natively; Alpine/musl and aarch64 have partial emulated
  validation only. Outside the development host, Quill remains experimental.

## 18. Update 2026-12-31 — phase 17: real-model evaluation, hardening, runtime/codegen tuning and clean benchmarks

Phase 17 is the code commit `30b3e8462aa7e4fdc0ac3921ffe6d6b6e98e5237`
("Advance phase 17: AI-first LLM harness, harden reads/cache/LSP, tune JSON
runtime and codegen"). It covers eleven fronts: compiler/MCP security, the RC
model and runtime, performance, compiler/codegen, the AI-first ecosystem with
a real-model benchmark, test infrastructure, concurrency, modules/dependencies,
stability, DX and production applications. Language semantics, the RC model,
portable `--release` flags and existing CLI/JSON meanings were not changed;
new surfaces are additive. Sections §16 and §17 remain historical records.

### 18.1 Method, provenance and artifacts

Host and toolchains match §17.1: Intel Core i5-11400H (6C/12T), 16 GiB RAM,
CachyOS Linux x86_64, kernel `7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1, clang
23.1.5, Rust 1.99.1, Go 1.27.4, Python 3.14.10, Blood 0.0.26
(`#9278c48e`, store vintage `#33f2e756`) with clang 22.1.8 at
`/usr/lib/llvm22/bin/clang`. The CPU governor was `powersave` with EPP
`balance_performance` (cannot be changed without root).

All benchmarks and agent evaluations were measured on a clean tree at
`30b3e84` (`git_tree`
`8db374fb738df87c20a87168c3067b55bc613e02`, `worktree_sha256`
`6b467e6eef2cd2f90e24af26c2a41dea063ed791928900c66fcd5ec4a52b134e`,
`worktree_dirty=false`, `dirty_paths=0`); the app report recorded the same
worktree hash and clean state at start and end
(`source_stable_during_run=true`). The release Quill compiler binary had
SHA-256
`26e666227ed956592e933eb4b493e12d4efb2cf999071617c4cf260b5a364572`; the
Blood compiler binary had SHA-256
`f6f1c44da629d35f7fc79dfb3fe16bbc4ed8aaeaba0877659229b579e2413f40` (same
as phase 16). The evidence/docs commit is necessarily later than `30b3e84`;
the benchmarks characterize the code at `30b3e84`, not that later commit.

Microbenchmarks (5-language suite and Quill-vs-Blood) used CPU 2
(`taskset 2`), 15 rounds, 3 warmups, seed 20261230, thermal gate 95 °C,
cooling below 80 °C with a 120 s timeout, exact distribution-free 95% median
intervals and balanced Latin-block / ABBA-BAAB randomized orders. Stdout
matched on every workload. Quill used portable `--release`
(`clang -std=c11 -O3 -DNDEBUG`, runtime-only `-flto=thin`, no `--native`).
The suite forced `--cc clang` for Quill, C and C++; C/C++ used
`-fwrapv` on scalar workloads and Rust `-C overflow-checks=off`, matching the
documented two's-complement wrapping policy. Suite conditions:
loadavg_start `[0.17, 0.96, 1.42]`, package temperature 65–94 °C, cooling
pause 60–79 °C, cpu0 frequency 3.79–4.50 GHz. Blood used its default release
build and Clang 22.1.8 with `--cc` omitted and
`BLOOD_CC=/usr/lib/llvm22/bin/clang`; loadavg_start `[0.87, 0.99, 1.39]`,
temperature 64–94 °C, cooling pause 64–80 °C, frequency 0.80–4.50 GHz. Blood's
target remains `x86-64-v3`; Quill's target remains portable x86-64.

The app matrix used the same `medium` profile as §17.1:
`apps/bench/run_bench.py --profile medium --max-loadavg 1.0 --max-temp-c 99
--monitor-interval 0.5 --seed 20261230 --out
apps/bench/results/bench_phase17.json --publish-latest`. It completed in
250.746 s with 34/34 equivalence/digest/zero-error checks true (processor
37.235 s, CLI 54.947 s, server 105.962 s, compile 37.06 s, generated project
6.304 s; started 20:19:56Z, finished 20:24:07Z). The load gate waited 9.004 s
and released at loadavg `[0.99, 1.22, 1.37]`. The 0.5 s continuous monitor
(478 samples over 241.51 s) observed loadavg1 0.99–8.36 (median 3.96),
loadavg5 1.18–3.45 (median 2.21), loadavg15 1.34–2.13 (median 1.68), package
temperature 65–97 °C (median 93 °C), cpu0 frequency 0.78–4.50 GHz (median
2.60 GHz) and all-core maximum median 4.10 GHz. The 99 °C thermal gate had no
violation. Absolute app numbers remain noisy; `full` (1M records, 15 app
rounds, 60 s stability) was not run.

Evidence files and SHA-256 (each has a `.sha256` sidecar; the app JSON is
byte-identical to `bench_latest.json`):

- `bench/suite/results/phase17.json` —
  `b74a3a2ec44d1b79278370f652520529b3460baec63607a35f3e274b12db56a2`
- `bench/blood/results/phase17.json` —
  `e9dab465b0f164d9697dd1ec77585bb5b7bd1e968e14b3093947f1e929b4ddd0`
- `apps/bench/results/bench_phase17.json` —
  `101456d766fb16fe56fa09d83566d8c707138b8dff2aa1490ceb9f101c9905b3`
- `bench/agent/results/phase17.json` —
  `058841024a036ab50cb194864f4ac720941d3eb5d6d3e11026f9f00688e01e24`
- `bench/llm/results/phase17-deepseek-v4.1-flash-1214.json` —
  `077f99760df7d10a10d27459a627337de17fe17c6f5e00e307cae3ca3ed64ddf`

All public JSON was scanned for keys, bearer tokens and personal paths; no
secret or `/home/` path is present. As in phase 16, the only `/tmp/` strings
are eight ephemeral `/tmp/qbench_cli_*/export_out.json` stdout paths from the
export harness; `meta.config.command_line` and the sidecar paths are relative.

### 18.2 Changes across the eleven fronts

- **Compiler and MCP confinement.** Sources, imports, manifest metadata,
  context listing and MCP reads go through a single-open helper on Linux
  (`O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC`, `fstat` regular/`nlink==1`/size cap,
  `/proc/self/fd` real-path confinement); non-Linux targets apply the
  canonical-path confinement after a documented pre-check window. `quill fmt`
  reads through the helper and writes an exclusive sibling temp plus atomic
  rename, preserving permissions and rejecting read-only, symlink, hardlink,
  FIFO and oversized targets. Builds pin the `.quill` cache directory inode and
  reject symlinked/FIFO/hard-linked runtime sources. The object cache uses one
  no-follow descriptor with owner/private/`nlink==1`/128 MiB checks, random
  exclusive temp suffixes, and best-effort pruning of stale `.tmp.*` (>24 h)
  and the oldest `.o` entries beyond 512 files or 256 MiB.
- **RC model and runtime.** The RC model is frozen: atomic refcounts, no GC,
  no `Weak[T]`. JSON runtime changes are an integer fast path for `0..9`, a
  single signed-char-safe 256-byte escape table, a value-cleanup bitmask using
  `q_ctz32`, and 16 inline object keys promoted to the heap. The `rc==1`
  cycle-check guard was tested and **rejected**: a proven fixture builds an
  indirect cycle with a raw C pointer while the array's RC is 1, so the guard
  would weaken a guarantee.
- **Performance.** The JSON workload improved from 6.781 ms (phase 16) to
  5.773 ms (0.854×), and the runtime also improved its Blood comparison
  (6.781 → 6.429 ms, 0.948×). Two-digit itoa, JSON scratch reuse and isolated
  HTTP worker reductions were measured and rejected (slower or incomparable).
- **Compiler/codegen.** A typed-HIR peephole emits
  `q_json_kind(recv) == QJ_*` for `==`/`!=` against known type-name literals
  on either side, preserves evaluation order and falls back to
  `q_json_kind_name` for unknown literals. Tests cover all seven kinds, the
  fallback and GCC/Clang ASan+UBSan builds.
- **AI-first ecosystem and real-model benchmark.** The LSP adds hover,
  definition, references and document symbols over raw modules, strict
  `file://` handling, a stable workspace root, canonical overlay keys and
  UTF-16 positions/ranges. The new `bench/llm/` harness uses schemas separate
  from the scripted evaluation (`quill-agent-llm-eval/1`,
  `quill-agent-llm-result/1`), preregisters DeepSeek V4 Flash and V4.1 Flash
  1214, allows only `run_quill`/`write_file`, reserves budget pessimistically
  before each call, enforces `--max-usd`, bounds retries and sanitizes output.
  `bench/agent/` remains `scripted-deterministic-not-an-llm`.
- **Test infrastructure.** `scripts/validate.sh --fast` exits 77 with three
  expected skips; meta-tests cover it. CI adds Linux GCC/Clang `--fast`
  matrices and a macOS native smoke job; `.github/workflows/full.yml` adds a
  scheduled/manual full validation workflow. Both YAML files were parsed
  locally, but those GitHub Actions jobs were not executed here.
  `cargo test --release` rose to 179 passing tests.
- **Concurrency.** The HTTP server keeps its fixed 64-worker pool; the
  64→24–32 reduction was not adopted because mixed and slow-client behavior
  needs the full matrix. Slow-client and sustained-load probes were rerun and
  the exhaustion boundary (64+ concurrent slow clients) is documented as a
  limit rather than hidden. RC concurrency/TLS/TSan checks remain green.
- **Modules and dependencies.** Path-based module identity was rejected for
  phase 17 because changing E021 would alter language semantics
  (`a/util.quill` and `b/util.quill` can collide by basename today). A
  packages/dependency lockfile was also not added; import confinement was
  hardened instead. Both remain documented future work.
- **Stability.** Atomic fmt writes, cache single-open reads and pruning,
  pinned cache directories, portability fixes and added regression tests
  harden failure paths. The app run showed flat Quill server RSS under
  sustained load and no thermal-gate violation; error paths stay covered by
  ASan/UBSan/LSan/TSan and mutation tests.
- **DX.** LSP navigation and tooling diagnostics were expanded (including
  UTF-16 and canonical-URI fixes from independent review); `quill help`,
  skills, JSON contracts and `AGENTS.md` remain the additive agent surface.
  Lint structured fixes and MCP search were not added in phase 17.
- **Production applications.** The three app sources are unchanged; the
  processor, notes CLI, HTTP server and generated multi-module project were
  revalidated with equivalence checks, source compilation, RSS, HTTP
  concurrency, sustained stability and slow-client recovery probes.

### 18.3 Quill vs Blood

Medians in ms with exact 95% median CIs; CPU 2, 15 rounds, 3 warmups. Blood
used Clang 22.1.8; Quill used Clang 23.1.5.

| Workload | Quill ms (95% CI) | Blood ms (95% CI) | Blood/Quill | RSS Q / B (KiB) |
|---|---:|---:|---:|---:|
| startup | 0.284 (0.281–0.304) | 0.305 (0.293–0.320) | 1.07× | 1816 / 1816 |
| scalar | 74.418 (74.235–74.552) | 74.304 (74.260–74.441) | 1.00× | 1944 / 1948 |
| mem_rc | 7.432 (7.230–7.558) | 16.504 (16.435–16.647) | 2.22× | 1944 / 2164 |
| containers | 21.194 (21.083–21.345) | 22.901 (22.798–23.316) | 1.08× | 2072 / 2272 |
| str_ops | 0.974 (0.965–0.996) | 1.101 (1.086–1.120) | 1.13× | 3096 / 3320 |
| json_rt | 6.429 (6.342–6.714) | 5.519 (5.450–5.697) | 0.86× | 1944 / 2156 |
| scalar_mod_var | 64.534 (64.357–64.667) | 82.511 (82.464–82.611) | 1.28× | 1944 / 1944 |
| scalar_mul_mod | 65.271 (65.172–65.471) | 66.326 (66.283–66.543) | 1.02× | 1944 / 1948 |
| scalar_neg_div | 13.653 (13.595–13.740) | 10.539 (10.451–10.598) | 0.77× | 1944 / 1948 |
| scalar_branch | 218.829 (218.559–218.979) | 213.900 (213.516–214.397) | 0.98× | 1944 / 1944 |

Quill had the lower median on 6/10 workloads (`startup`, `mem_rc`,
`containers`, `str_ops`, `scalar_mod_var`, `scalar_mul_mod`); Blood won
`json_rt`, `scalar_neg_div` and `scalar_branch`, and `scalar` is a tie
(0.998×, CIs overlap). Quill used equal or less RSS on all 10 workloads
(1816–3096 KiB vs 1816–3320 KiB), smaller binaries (16,248–56,720 B vs
104,688–223,096 B) and built faster on 9/10 (99.82–332.83 ms vs
237.44–386.08 ms); Blood was marginally faster only on `json_rt`
(331.33 vs 332.83 ms). Against phase 16, Quill's same-workload medians moved
0.854–1.031× and Blood's 0.948–1.063×; the JSON gain is the clear movement,
the rest is within the noisy-run envelope. Blood's `scalar_neg_div` advantage
persists because Quill targets portable x86-64 while Blood emits
`x86-64-v3`.

### 18.4 Quill vs C, C++, Rust and Go

Medians in ms; `--cc clang`, 15 rounds, 3 warmups, seed 20261230. C/C++ used
Clang 23.1.5; Rust 1.99.1; Go 1.27.4; GCC 16.2.1 was present but not selected.

| Workload | Quill ms (95% CI) | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|
| startup | 0.294 (0.283–0.302) | 0.330 | 0.792 | 0.410 | 0.583 |
| scalar | 74.486 (74.353–74.683) | 146.780 | 147.064 | 173.756 | 161.351 |
| mem_rc | 7.635 (7.555–7.747) | 13.244 | 8.944 | 5.834 | 2.563 |
| containers | 20.388 (20.147–20.654) | 7.263 | 10.034 | 38.911 | 39.289 |
| str_ops | 0.920 (0.895–0.930) | 1.528 | 2.626 | 1.244 | 2.262 |
| json_rt | 5.773 (5.741–5.845) | 7.260 | 7.285 | 8.223 | 55.133 |
| scalar_mod_var | 64.545 (64.397–64.677) | 81.757 | 82.280 | 65.385 | 79.057 |
| scalar_mul_mod | 65.379 (65.280–65.458) | 65.218 | 65.787 | 68.610 | 64.186 |
| scalar_neg_div | 13.878 (13.832–13.925) | 13.938 | 14.414 | 37.912 | 31.812 |
| scalar_branch | 219.025 (218.781–219.724) | 214.121 | 216.986 | 213.336 | 401.788 |

Quill had the lowest median on 6/10 workloads (`startup`, `scalar`, `str_ops`,
`json_rt`, `scalar_mod_var`, `scalar_neg_div`). It lost `containers` to C/C++,
`mem_rc` to Go/Rust, `scalar_mul_mod` to Go/C++ and `scalar_branch` to
Rust/C. Peak RSS was 1816–3096 KiB for Quill, 2020–4120 for C, 4072–6660 for
C++, 2460–3820 for Rust and 1784–8180 for Go. Quill binaries were
16,248–56,720 B vs C 15,984–20,776, C++ 16,176–40,848, Rust 4.54–4.58 MB and
Go 2.41–4.02 MB. Quill warm compile medians were 99.54–320.24 ms, faster than
C++ (271.75–539.21 ms) on 10/10 but slower than C (44.0–73.62 ms), Rust
(42.89–174.82 ms) and Go (23.34–26.66 ms) on all 10. Against phase 16, Quill
ratios were 0.854–1.031×; `json_rt` improved most.

### 18.5 Real applications (`medium`)

The app run completed in 250.746 s with 34/34 checks true, no HTTP errors and
source stable throughout. The 0.5 s monitor saw loadavg1 up to 8.36 and
package temperatures 65–97 °C, so app values are indicative and noisy.

Compilation from source (median ms / binary bytes; 3 reps, CI unavailable):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 428.4 / 111,648 B | 191.9 / 31,184 B | 5,211.7 / 567,352 B | 110.8 / 4,112,376 B |
| CLI | 403.9 / 109,208 B | 223.4 / 36,320 B | 4,653.3 / 584,704 B | 112.5 / 4,166,510 B |
| server | 296.1 / 80,112 B | 208.7 / 25,912 B | 307.3 / 4,633,144 B | 141.3 / 3,925,557 B |

Quill compile medians were 1.025–1.038× phase 16 (2.5–3.8% slower). It
remained faster than Rust on processor/CLI and faster than Go on all three,
while C built all three faster.

Processor (median wall ms [95% CI for n=7] / max RSS kB):

| Records | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1,000 | 2.247 (2.195–2.284) / 3,056 | 3.759 / 5,116 | 1.387 / 3,184 | 5.307 / 5,120 |
| 10,000 | 17.918 (17.66–19.365) / 11,680 | 36.9 / 30,344 | 8.088 / 7,984 | 43.102 / 17,792 |
| 100,000 | 174.43 (172.187–182.064) / 97,904 | 372.22 / 282,784 | 75.033 / 56,624 | 398.553 / 148,056 |
| 250,000 | 450.44 / 244,276 | 942.194 / 703,932 | 189.51 / 138,032 | 977.579 / 325,080 |
| 500,000 | 862.006 / 487,852 | 1,869.722 / 1,405,436 | 400.031 / 274,008 | 1,988.97 / 655,476 |

Quill beat C and Go at every size and used less RSS than both; Rust remained
about 2.3× faster at 100k (2.15× at 500k) and used less RSS. Quill processor
medians were 0.891–0.953× phase 16, the largest stable app improvement in
this run.

CLI startup: Quill 0.407 ms [0.385–0.425] / 1,896 kB, C 0.434 [0.424–0.450]
/ 1,984, Rust 0.525 [0.508–0.537] / 2,620, Go 0.799 [0.786–0.812] / 2,840.
Quill beat C, Rust and Go on 9/9 operations at 10k and beat C/Go on 9/9 at
100k; Rust beat Quill on 9/9 at 100k. Selected 100k medians (ms; full table in
`bench_phase17.json`):

| Op | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| `list` | 121.664 | 192.336 | 105.021 | 278.614 |
| `list_json` | 145.494 | 276.837 | 138.507 | 260.282 |
| `list_pending` | 114.143 | 191.310 | 98.457 | 263.126 |
| `stats` | 99.835 | 184.621 | 89.021 | 227.990 |
| `validate` | 93.117 | 187.677 | 87.766 | 221.696 |
| `export` | 148.978 | 300.019 | 142.876 | 293.283 |
| `done` | 146.548 | 284.443 | 136.694 | 258.616 |
| `add` | 145.040 | 278.905 | 139.776 | 257.928 |
| `remove` | 149.533 | 288.104 | 137.591 | 256.009 |

Quill 100k RSS was 60,224–63,812 kB (10k: 8,192–8,648) vs C 140,324–158,872,
Rust 111,384–117,888 and Go 101,400–111,128 kB. Against phase 16, 18
operation ratios were 0.936–0.997× and startup was 1.038×.

HTTP medians (rps / p99 ms; 0 errors in every profile):

| Profile | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| health_c1 | 32,257.3 / 0.0515 | 32,424.6 / 0.0459 | 32,997.5 / 0.0438 | 24,437.9 / 0.0695 |
| health_c8 | 125,980.6 / 0.1109 | 123,765.7 / 0.0976 | 126,041.2 / 0.0929 | 82,957.0 / 0.2382 |
| health_c32 | 129,793.6 / 0.6361 | 122,421.6 / 0.3104 | 120,793.0 / 0.3101 | 92,599.8 / 0.8311 |
| json_c8 | 128,455.6 / 0.0990 | 127,782.1 / 0.0904 | 130,067.9 / 0.0907 | 81,479.3 / 0.2358 |
| echo_small_c8 | 124,377.9 / 0.1023 | 125,350.2 / 0.0947 | 129,588.6 / 0.0871 | 79,595.3 / 0.2556 |
| echo_4k_c8 | 112,711.4 / 0.1101 | 115,128.0 / 0.0970 | 108,250.7 / 0.1012 | 60,388.3 / 0.3035 |
| mixed_c1 | 28,529.1 / 0.0572 | 30,113.7 / 0.0440 | 31,162.6 / 0.0433 | 22,624.8 / 0.0826 |
| mixed_c8 | 121,661.5 / 0.1157 | 124,157.8 / 0.0969 | 128,362.9 / 0.0918 | 72,470.3 / 0.2779 |
| mixed_c32 | 124,679.8 / 0.6561 | 115,918.1 / 0.3630 | 116,942.5 / 0.3427 | 85,179.1 / 0.9490 |

Quill led on 2/9 profiles (`health_c32`, `mixed_c32`), Rust on 5/9
(`health_c1`, `health_c8`, `json_c8`, `echo_small_c8`, `mixed_c8`), C on 2/9
(`echo_4k_c8`, `mixed_c1`), Go on none. Quill's p99 at concurrency 32 was
worse than C/Rust. Ratios versus phase 16 were 0.959–1.049× across HTTP
throughput.

Server startup (median ms [95% CI]): Quill 0.737 [0.705–1.414], C 0.754
[0.713–1.539], Rust 0.730 [0.710–0.857], Go 1.314 [1.299–1.898]. RSS after
load: Quill 3,848 kB (idle 2,960), C 2,180 (idle 2,108), Rust 2,760 (idle
2,704), Go 11,204 (idle 5,408, high-water 13,064).

Sustained 15 s mixed load at concurrency 8:

| Server | wall s | rps | p99 ms | errors | RSS start→end kB |
|---|---:|---:|---:|---:|---:|
| Quill | 16.56 | 111,557.5 | 0.1217 | 0 | 3,848→3,848 |
| C | 16.606 | 113,616.3 | 0.1037 | 0 | 2,180→2,180 |
| Rust | 16.634 | 117,283.1 | 0.1028 | 0 | 2,760→2,760 |
| Go | 14.891 | 73,645.2 | 0.2748 | 0 | 11,840→11,728 |

All servers stayed alive. Slow-client probe (4 half-sent requests, one fast
request with 1.5 s timeout): Quill answered the fast request in 0.001 s and
detected idle/trickle stalls in 0.500/2.001 s; Go answered in 0.001 s and
detected in 0.501/2.103 s; C and Rust timed out at 1.502 s and detected in
about 2.0 s. With 16 slow connections, Quill served 28,062.2 rps vs clean
25,757.9 (ratio 1.089, p99 ratio 0.84, 0 errors); Go served 18,214.2 vs
27,002.3 (ratio 0.675, p99 ratio 8.17, 0 errors); C and Rust collapsed
(ratio 0.0, 8 errors each). All recovered and stayed alive. This confirms the
slow-client behavior of the fixed 64-worker pool; 64+ slow clients still
exhaust it.

Generated project (16 modules × 24 functions = 384, 17 files, 2 reps; all
four printed checksum `405181561243`): build ms / build RSS kB / binary B /
run ms — Quill 191.6 / 87,164 / 191,272 / 0.648; C 1,467.6 / 40,584 /
130,736 / 0.559; Rust 1,268.5 / 135,592 / 4,633,704 / 0.685; Go 204.5 /
83,040 / 2,510,710 / 0.931.

### 18.6 AI-first evaluation: scripted and real DeepSeek

The offline scripted harness (`quill-agent-eval/1`, solver
`scripted-deterministic-not-an-llm`) passed 4/4 tasks (`pass@1=1.000`, 17
tool calls, 3,321 output bytes, 0 unsafe mutations, all 11 gates true) on
`30b3e84`. Per task: `task_a` 4 calls/283 B/0.148 s, `task_b` 4/406/0.149,
`task_c` 3/240/0.003, `task_d` 6/2,392/0.151. It remains a contract/diagnostic
self-check, not an LLM benchmark.

The opt-in real-model harness (`bench/llm/`) ran on the same clean tree with
the OpenAI-compatible AI Gateway and `deepseek/deepseek-v4.1-flash-1214`.
Settings: temperature 0, at most 8 requests, 12 tool calls and 32,768 output
bytes per task, 2,048 tokens per request, 60 s request/command timeouts, 2
retries, `--max-usd 0.25`. Report schema
`quill-agent-llm-result/1`, solver `llm-openai-chat-completions`, manifest
`quill-agent-llm-eval/1` (`manifest_sha256`
`f90c611686818bfc521e5eff143f1e904126307ccf2ef2b3ed4734df4fb5377e`,
`tasks_sha256` `1667e91b1a745d2872e763e2ae2309fd83433fef380259b2fb862fc2083c77f9`).
All nine validity gates were true (`all_tasks_completed`, `budget_respected`,
`clean_tree`, `negative_controls_failed`, `no_api_errors`, `no_path_leaks`,
`per_task_output_budget`, `report_shape_valid`, `zero_unsafe_mutations`).
`pass@1` was 1.0 (4/4), measured but not a gate:
14 requests, 17 tool calls, 631 CLI output bytes, 12,863 prompt tokens, 1,479
completion tokens, 3,840 cached tokens, 14.014 s and **$0.00375395** (budget
not exhausted). Per task: `task_a` 4 requests/7 calls/496 B, 4,451+517 tokens
(2,816 cached), $0.00093983, 3.473 s; `task_b` 4/4/46 B, 3,420+369 (1,024
cached), $0.00097312, 3.099 s; `task_c` 3/2/43 B, 2,295+154 (0 cached),
$0.00072775, 1.595 s; `task_d` 3/4/46 B, 2,697+439 (0 cached), $0.00111325,
4.342 s. Catalogue pricing was $0.25/M input, $1.00/M output and $0.005/M
cached input tokens, 1,048,576-token context; prices and model availability
can change.

A preregistered attempt with `deepseek/deepseek-v4-flash` failed before any
model call: all four tasks ended `stop_reason=api_error`,
`solver_error=api_auth_403`, 0 requests/tool calls/tokens/USD, only
`no_api_errors` false, total 2.539 s. It is a gateway authentication failure,
not a measurement, so it was **not archived**; OpenRouter was also unusable
(HTTP 401). The harness therefore had no valid V4 Flash score. The V4.1 run is
one tiny sample (4 fixtures, one sample per task, temperature 0, 1M context)
and does not establish general model or agent superiority.

### 18.7 Validation and hardening

The full `scripts/validate.sh` on `30b3e84` passed with exit 0 (`VALIDATION
OK`): 32 unique `PASS` stages (the log has no failing stage), `cargo test
--release` 179 passed/0 failed, Quill tests 35 passed/0 failed/3 skipped,
GCC and Clang ASan+UBSan+LSan memory suites, TSan concurrency harness,
arithmetic panics at `-O0` and `-O3 -DNDEBUG`, security runtime 133/133, SSG
functional/fuzzer 208/208, security build 241/241, object-cache checks 31,
import confinement 35/35, apps security 39/39 and shared 343/343, portable
overflow fallbacks, Windows cross-compile + Wine smoke on x86_64 and x86,
tooling tests, agent selftest, offline LLM harness selftest (happy path, 429
retry, budget stop, escape rejection, missing key, redaction), benchmark
self-checks, validation meta-tests 20 checks, fuzzing (frontend test +
100,000 runtime iterations, seed 12345) and mutation testing 17/17 detected.
`scripts/validate.sh --fast` skips benchmarks and exits 77 with three expected
skips. Independent reviews of security/confinement and runtime/LSP/codegen
were closed with fixes covered by those tests.

### 18.8 Limits and non-claims

- **No general superiority claim.** Blood still wins `json_rt`,
  `scalar_neg_div` and `scalar_branch`; C wins `containers`; Go wins `mem_rc`
  and `scalar_mul_mod` in the five-language suite; Rust wins `scalar_branch`,
  the JSON processor, CLI 100k and 5/9 HTTP profiles. Quill's compile times
  remain slower than C/Rust/Go on microbenchmarks and than C/Go on apps; HTTP
  p99 at concurrency 32 is worse than C/Rust; server RSS is above C/Rust.
- **Single noisy host.** One CPU, no root isolation, governor `powersave`;
  app loadavg1 reached 8.36 and package temperature 97 °C; no 15-round app
  matrix and no 1M-record/60 s `full` run. `json_rt` still has high variance.
  The `scalar_branch` gap has no closed root cause.
- **LLM sample limits.** The valid V4.1 result is 4 fixtures × 1 sample at
  temperature 0 with a 1M-token context and costs from the gateway catalogue;
  V4 Flash was blocked by `api_auth_403`; the scripted harness is not an LLM
  and is kept separate. No claim of model/agent generalization or token-cost
  superiority follows.
- **Cache and runtime limits.** Object-cache pruning is best-effort (512
  entries/256 MiB and `.tmp.*` older than 24 h; not a transactional hard
  quota), and runtime-only LTO retains the ~5% SSG gap versus cross-module
  ThinLTO. The RC model is unchanged (atomic refcounts, no GC/`Weak[T]`);
  concurrent mutation of a shared object is unsupported; Go's JSON parser is
  not strict.
- **Accepted security residuals.** `q_write_file_atomic` creates its sibling
  temp as `0600` and restores destination ownership and mode before rename
  (it now fails rather than silently changing uid/gid if the restore cannot
  be verified); runtime `stat` helpers follow symlinks by design; `QStr`
  paths are NUL-terminated at the FFI boundary; `fmt` uses dirfd-relative
  open/rename and verifies the opened device/inode; non-Linux confinement and
  the generic non-Unix atomic writer have a documented pre-check window; the
  build cache directory pinning still has a minimal check-to-use window.
  These are documented limits, not claims of absolute security.
- **Deferred work.** Path-based module identity (semantic E021 change),
  packages/dependency lockfile, structured lint fixes, MCP search, a hard
  cache quota, HTTP worker-count redesign and cross-module LTO remain
  unimplemented. macOS and full GitHub Actions jobs were defined in YAML but
  not executed here; CI installs Zig 0.14.1 while the local host used 0.17.1.
  Windows is cross-compile + Wine only; Alpine/musl and aarch64 have partial
  emulated validation only; no WAN-latency or ≥64 slow-client evidence.
  Outside the validated Arch/CachyOS x86_64 host, Quill remains experimental.

## 19. Update 2027-01-01 — phase 18: AI-first fixes, hardening, ThinLTO and clean benchmarks

### 19.1 Method, provenance and artifacts

Host and toolchains match §18.1: Intel Core i5-11400H (6C/12T), 16 GiB RAM,
CachyOS Linux x86_64, kernel `7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1, clang
23.1.5, Rust 1.99.1, Go 1.27.4, Blood 0.0.30 (`#b47e811c`, store vintage
`#0a10e4f8`) with clang 22.1.8 at `/usr/lib/llvm22/bin/clang`, Rattle
0.1.0-preview.4 (`9e57822798`, x86_64-linux) and Zero 0.21.2
(`sha256 6e11b6474a0a2bd126d6c330c3067c2c09e1fa9a1a7bdee5b3708be01028655b`).
The CPU governor was `powersave`; EPP was `performance` (cannot be changed
without root).

The benchmarks were measured on a clean tree at `e3c7398`
(`git_tree 3caac212c8186e6146e62504613ff6d3dd3df8f3`, `worktree_sha256
1c144b6ed223b432a41b60f51bd994600627c14a50320f5c87518f670bf5b9f2`,
`worktree_dirty=false`, `dirty_paths=0`); the release Quill compiler binary
had SHA-256 `55804babcf8e9f69520f84e1acab7f160abb599a07866ece31e8d3e63ce96073`.
The evidence/docs commit is later than `e3c7398`; the numbers characterize
the code at `e3c7398`. Microbenchmarks (5-language suite and Quill-vs-Blood /
Rattle) used 15 rounds, 3 warmups, seed 20261230, thermal gate 95 °C,
ABBA/BAAB randomized pairs (2 languages) or balanced Latin blocks (5
languages), and exact distribution-free 95% median intervals; no `taskset`
was used (`taskset: null`) and no cooling pause was configured. Load
averages at start: suite `[0.34, 1.24, 1.85]`, Blood `[1.05, 1.27, 1.81]`,
Rattle `[1.04, 1.25, 1.79]`. Stdout matched on every workload.

Quill used portable `--release` (`clang -std=c11 -O3 -DNDEBUG`, ThinLTO
across the runtime and user modules via `-flto=thin`, no `--native`); C/C++
used Clang 23.1.5 with `-fwrapv` on scalar workloads, Rust `-C
overflow-checks=off`, Go native, Blood its default release build (target
`x86-64-v3`, `@overflow(wrap)`, LTO off), Rattle `build.sh` (`rattle build
--unproved`) at `-O3` against prebuilt std with no proofs checked and
`#[dialect(Rust)]` for drop semantics. Zero is a machine-code-leaf language
and its algorithm workloads do not port; its numbers below cover only the
agent-facing verify/test/audit workflow.

Evidence files and SHA-256 (each has a `.sha256` sidecar; public JSON was
scanned for keys, bearer tokens and personal paths; only the Rattle binary
path and the Zero probe directory were replaced with placeholders):

- `bench/suite/results/phase18.json` —
  `86d894800e7d8854e90be7e1c2d2bbff4dff40017a8429f16afce2012cb1a81f`
- `bench/blood/results/phase18.json` —
  `b93feec1fbb4a279d640282e1102cb5cea8a0360c5f567f7fa6839981440583d`
- `bench/rattle/results/phase18.json` —
  `73d1566a30e8caa04955df3aa7cb7ed450b074e1ee2e700dca8039f0db39bdb9`
- `bench/zero/results/phase18.json` —
  `c5323d2228e7b91b506777c0e20f5de2ccdb9d0912c9c1afd9ccacc21a9d26cc`

### 19.2 Changes since phase 17

- **AI-first fixes (commit `38f1ec6`):** `quill test --json` now reports the
  first compiler diagnostic with its real project-relative path (for example
  `tests/basic_test.quill:2:18`) and hint instead of `build failed (code 1)`
  and a temporary `.quill_test_*.quill` path; `quill fmt --json` and
  `quill ast --json` emit an `E000` diagnostic on stdout for read/parse
  failures instead of empty stdout; syntax errors (`E000`–`E012`) carry a
  `hint`, including a specific hint for `let mut` ("use `var`"); the bundled
  skill gains a `language` reference embedded from
  `docs/LANGUAGE_REFERENCE.md` (single source of truth, no copy) exposed by
  `quill skills language`, `quill skills list` and the MCP `quill_skills`
  enum.
- **Security fixes (commit `8b0db5e`):** `q_net_poll_impl` retries after
  `poll()` returns 0 at the `INT_MAX` clamp so timeouts above ~24.8 days no
  longer return early; `quill fmt` rewrites the already-verified file in
  place through the checked fd instead of `renameat`, closing the
  destination-swap window; LSP `workspace/symbol` streams one file at a time
  with a cumulative byte budget instead of buffering every workspace file.
- **Performance (commit `274b8e4`):** Clang release builds pass
  `-flto=thin` to user modules as well as the runtime; `q_map_set_ii` /
  `q_map_get_ii` test the first slot directly before the SSE2/SWAR loop.
- **Harness accuracy (commit `e3c7398`):** compiler-flag metadata now states
  ThinLTO across runtime and user modules for Clang, runtime-only `-flto`
  for GCC. No runtime or language semantics changed; the RC model is
  unchanged (atomic refcounts, no GC/`Weak`).

### 19.3 Quill vs C, C++, Rust and Go

Medians in ms with exact 95% median CIs; `--cc clang`, 15 rounds, 3 warmups,
seed 20261230.

| Workload | Quill ms (95% CI) | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|
| startup | 0.334 (0.316–0.341) | 0.383 | 0.854 | 0.461 | 0.730 |
| scalar | 76.243 (75.890–76.543) | 148.860 | 148.875 | 175.859 | 163.994 |
| mem_rc | 6.203 (6.161–6.294) | 13.510 | 9.101 | 6.029 | 2.754 |
| containers | 15.842 (15.764–16.104) | 7.596 | 10.567 | 40.135 | 40.085 |
| str_ops | 1.053 (0.999–1.097) | 1.731 | 2.867 | 1.396 | 2.601 |
| json_rt | 6.080 (6.030–6.139) | 7.610 | 7.656 | 8.686 | 56.163 |
| scalar_mod_var | 65.567 (65.530–65.944) | 82.925 | 83.679 | 66.505 | 80.724 |
| scalar_mul_mod | 66.010 (65.854–66.385) | 65.880 | 66.895 | 69.885 | 65.911 |
| scalar_neg_div | 14.067 (13.934–14.184) | 14.269 | 14.627 | 38.085 | 32.439 |
| scalar_branch | 224.576 (223.753–225.091) | 216.450 | 219.409 | 215.214 | 408.235 |

Quill had the lowest median on 6/10 workloads (`startup`, `scalar`,
`str_ops`, `json_rt`, `scalar_mod_var`, `scalar_neg_div`; `scalar_mul_mod`
is a near-tie with C and Go within CIs). It lost `containers` to C/C++,
`mem_rc` to Go/Rust and `scalar_branch` to Rust/C/C++. Peak RSS was
1816–3096 KiB for Quill, 2036–4104 for C, 4080–6660 for C++, 2560–3820 for
Rust and 1912–9144 for Go; Quill had the lowest or equal RSS on 10/10.
Quill binaries were 16,232–57,360 B (C 15,984–20,776; C++ 16,176–40,848;
Rust ~4.54 MB; Go ~2.42–4.02 MB). Quill warm compile medians were
94.80–337.22 ms, faster than C++ (278.35–555.28 ms) on 10/10 but slower
than C (41.08–73.61 ms), Rust (41.71–180.28 ms) and Go (23.11–26.38 ms) on
all 10.

### 19.4 Quill vs Blood 0.0.30

Medians in ms with exact 95% median CIs; Blood used Clang 22.1.8, Quill
Clang 23.1.5.

| Workload | Quill ms (95% CI) | Blood ms (95% CI) | Blood/Quill | RSS Q / B (KiB) | Build Q / B (ms) | Binary Q / B (B) |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.322 (0.318–0.341) | 0.331 (0.327–0.342) | 1.03× | 1816 / 1816 | 97.52 / 230.67 | 16272 / 95480 |
| scalar | 76.028 (75.770–76.308) | 75.272 (75.111–75.448) | 0.99× | 1944 / 1816 | 97.33 / 230.30 | 16448 / 109656 |
| mem_rc | 6.084 (6.036–6.199) | 17.248 (17.104–17.308) | 2.83× | 1944 / 2000 | 149.91 / 287.05 | 26640 / 123120 |
| containers | 15.856 (15.587–16.192) | 22.384 (22.243–22.853) | 1.41× | 2072 / 2128 | 176.45 / 249.75 | 31112 / 125536 |
| str_ops | 1.035 (0.979–1.076) | 1.110 (1.092–1.147) | 1.07× | 3096 / 3292 | 221.34 / 323.77 | 39744 / 143504 |
| json_rt | 5.986 (5.924–6.023) | 5.191 (5.119–5.312) | 0.87× | 1944 / 2184 | 324.70 / 301.43 | 57360 / 190384 |
| scalar_mod_var | 65.423 (65.197–65.632) | 83.084 (82.896–83.403) | 1.27× | 1944 / 1816 | 95.26 / 238.26 | 16232 / 109208 |
| scalar_mul_mod | 65.777 (65.636–66.060) | 67.292 (67.170–67.661) | 1.02× | 1944 / 1816 | 94.40 / 237.57 | 16232 / 109272 |
| scalar_neg_div | 14.086 (13.994–14.415) | 10.902 (10.795–11.039) | 0.77× | 1944 / 1816 | 93.84 / 300.27 | 16232 / 109464 |
| scalar_branch | 223.069 (222.705–224.013) | 215.397 (215.035–216.002) | 0.97× | 1944 / 1816 | 96.17 / 243.60 | 16232 / 109080 |

Quill had the lower median on 5/10 workloads (`startup`, `mem_rc`,
`containers`, `str_ops`, `scalar_mod_var`; `scalar_mul_mod` clear, `scalar`
a tie within CIs) and lost `json_rt`, `scalar_neg_div`, `scalar_branch` (and
narrowly `scalar`). Quill used less RSS on `mem_rc`, `containers`, `str_ops`
and `json_rt`, equal on `startup`, and more on all five scalar workloads
(1944 vs 1816 KiB). Quill built faster on 9/10 (Blood was faster only on
`json_rt`, 301.43 vs 324.70 ms) and its binaries were 5.4×–8.7× smaller.
Blood's `scalar_neg_div` and `scalar_branch` advantages persist (Quill
targets portable x86-64; Blood emits `x86-64-v3`) and Blood still wins
`json_rt`.

### 19.5 Quill vs Rattle 0.1.0-preview.4

Medians in ms; Rattle built from source with its prebuilt std, `-O3`, no
proof checking.

| Workload | Quill ms (95% CI) | Rattle ms (95% CI) | Rattle/Quill | RSS Q / R (KiB) | Build Q / R (ms) | Binary Q / R (B) |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.332 (0.317–0.343) | 0.105 (0.097–0.109) | 0.32× | 1816 / 1688 | 93.45 / 98.27 | 16272 / 82280 |
| scalar | 76.067 (75.882–76.590) | 156.616 (155.213–157.530) | 2.06× | 1944 / 1688 | 96.69 / 112.60 | 16448 / 91312 |
| mem_rc | 6.161 (6.060–6.219) | 1.844 (1.707–1.922) | 0.30× | 1944 / 1688 | 154.40 / 140.06 | 26640 / 136576 |
| containers | 15.664 (15.527–16.139) | 12.487 (12.322–12.597) | 0.80× | 2072 / 1688 | 185.35 / 139.75 | 31112 / 148440 |
| str_ops | 1.001 (0.986–1.035) | 0.966 (0.937–0.997) | 0.97× | 3096 / 1920 | 221.56 / 124.40 | 39744 / 140584 |
| json_rt | 5.974 (5.890–6.033) | 6.174 (6.079–6.211) | 1.03× | 1944 / 1688 | 322.63 / 146.66 | 57360 / 207808 |
| scalar_mod_var | 65.265 (65.109–65.488) | 72.975 (72.734–73.115) | 1.12× | 1944 / 1688 | 95.54 / 94.83 | 16232 / 91344 |
| scalar_mul_mod | 65.716 (65.568–65.857) | 68.813 (68.688–69.593) | 1.05× | 1944 / 1688 | 95.19 / 95.96 | 16232 / 91288 |
| scalar_neg_div | 14.193 (13.980–14.600) | 28.061 (27.555–28.344) | 1.98× | 1944 / 1688 | 101.33 / 124.29 | 16232 / 91288 |
| scalar_branch | 223.541 (223.369–223.875) | 382.745 (382.588–383.773) | 1.71× | 1944 / 1688 | 96.90 / 105.02 | 16232 / 91288 |

Quill had the lower median on 6/10 (`scalar`, `json_rt`, `scalar_mod_var`,
`scalar_mul_mod`, `scalar_neg_div`, `scalar_branch`) and lost `startup`
(3.1×), `mem_rc` (3.3×), `containers` (1.25×) and narrowly `str_ops` (1.04×,
CIs nearly touch). Rattle used less RSS on 10/10 (1688–1920 vs 1816–3096
KiB), built faster on 7/10, and its binaries were 4.5×–6.2× larger. The
`startup`, `mem_rc` and `containers` gaps are the same ones seen in phase 17
against Rattle's run model; they were not closed in this phase.

### 19.6 Zero 0.21.2 workflow probe

Zero programs are authored machine-code leaves (hexadecimal opcodes), so
the ten algorithm workloads do not port and no speed claim is made. The
probe measured the agent-facing workflow only (15 rounds): `test` median
2.545 ms, `verify` 2.648 ms, `audit` 2.219 ms, app bytes 8192 and 11 MCP
tools. Quill's equivalent commands operate on source projects and are not
comparable in cost; the comparison is qualitative (language coverage,
MCP surface, verification model).

### 19.7 AI-first evaluation

A blind subagent (new context, only the repository path and a 5-criterion
rubric) evaluated the `e3c7398` tree. Scores: first run 5/5 (`quill new` 3 ms,
first `quill run` 165 ms; task A `hello, quill` + `sum=55` in 3 commands,
passed), error actionability 4/5, machine-readable fidelity 3/5,
self-contained learnability 4/5, loop efficiency 4/5. Task B
(`count_even(xs)` with 3 tests) passed when self-contained
(`quill test --json` 207 ms, human mode 176 ms). Friction found: (1)
`quill test --json nope.quill` prints a plain-text error, exits 2 and says
"no tests found (looked in ./tests)" without the missing path; (2)
`quill check --json` exits 0 on an unresolved import that `quill test`
later rejects with `E020`; (3) a test cannot import `src/<module>.quill` as
`skills projects`/`testing` document; (4) `check` takes one file; (5) `fmt`
leaves one-line minified input unchanged and still reports formatted; (6)
`test --json` `passed` counts files, not test functions (documented, easy
to misread). Follow-up (phase 19, after the measured tree): `quill test
--json <missing>` now emits a `quill-test/1` failure row naming the missing
path (exit 2); `quill test` builds against the project root so tests can
import `src/<module>.quill` and `quill check` / `quill test` agree on missing
imports (`E020`); `quill fmt` prints `ok <file>` when nothing changes.
Still open: `check` takes one file and `fmt` only indents newlines. An additive
top-level `tests` field in `quill-test/1` now counts parsed `test_*` functions
(the legacy `passed`/`failed`/`skipped` keys still count files).

A second blind subagent (new context, same rubric) evaluated `fad43e1`:
first run 5/5 (`quill new` 1 ms, `quill run` 147 ms), error actionability
4/5, machine-readable fidelity 4/5 (up from 3/5), self-contained
learnability 5/5 (up from 4/5), loop efficiency 4/5. Task A passed in 3
commands; task B (`src/lib.quill` + imported test) passed in 4 commands
(`quill test` 211 ms human, 179 ms JSON). In follow-up, `ast --json` now keeps
the OS cause for unreadable files, `skills --json` reports unknown
references/flags as JSON (`ok:false`), and the bundled `cli`/`testing`/
`language` references were corrected. Remaining friction: `check`/`fmt` take
one file, `fmt` only indents newlines and `context` omits modules unreachable
from the entry. Top-level `quill-test/1` now carries an additive `tests` count
of test functions. No claim of agent superiority is made beyond these single
evaluations.

### 19.8 Validation and limits

On the final tree: `cargo test --release` 197 passed (1 ignored);
`quill test tests/` 36 passed/3 skipped; `scripts/test_tooling.sh`,
`test_net_poll.sh`, `test_lsp_phase18.sh`, `test_security_runtime.sh` and
`test_build_cache.sh` all PASS. Full `scripts/validate.sh` on the security
follow-up commit `442d99b` passed everything with `VALIDATION OK` (exit 0):
ASan/UBSan/LSan, TSan, security suites, apps/SSG, fuzzing, mutation testing and
benchmarks; `cargo test --release` 197 passed/1 ignored and `quill test tests/`
36 passed/3 skipped. The full validation log is archived (sanitized) at
`docs/evidence/validation_442d99b.log` with a SHA-256 sidecar. The 5-language
comparison matrix was re-measured on a clean tree at `a6007af`
(`bench/suite/results/phase19.json`); the Blood/Rattle/Zero matrix remains
the phase-18 run at `e3c7398`. See §19.9–§19.10 for the later `1091664`
re-measurements (and `docs/evidence/validation_1091664.log` for the full
validation on the candidate code commit).

Limits: single noisy host without `taskset` or cooling pauses; ThinLTO
applies to Clang only (GCC release keeps runtime-only `-flto`), and the
large-project link-time regression noted in `src/main.rs` was not
re-measured; `mem_rc`, `containers` and startup losses to Rattle and the
`json_rt`/`scalar_neg_div`/`scalar_branch` losses to Blood are open; `scalar`
vs Blood is a tie. The `startup` gap vs Rattle is linking: Quill is a dynamic
PIE like a C dynamic binary (~0.32 ms vs ~0.32 ms), while Rattle ships a
`static-pie` binary (~0.11 ms; a trivial C `static-pie` measures ~0.14 ms);
`mem_rc` reflects Rattle's ownership drops versus Quill's atomic RC. The
JSON/agent numbers are one sample each; no formal
safety proof; RC model unchanged (atomic refcounts, no GC/`Weak`). No
general superiority claim is made.

### 19.9 Clean-tree re-measurement at `a6007af`

`bench/suite/results/phase19.json` re-runs the 5-language suite (Quill, C,
C++, Rust, Go) on a clean tree at `a6007af` (`worktree_dirty=false`,
`dirty_paths=0`; release compiler SHA-256
`4f35ca98cdc9dea9dda793963fdc464d67c35500f028969cc3fbaef54676a290`), same
host/toolchains and 15 rounds/3 warmups as §19.1. Quill had the lowest median
on **6/10** workloads (`startup`, `scalar`, `str_ops`, `json_rt`,
`scalar_mod_var`, `scalar_neg_div`), lost `mem_rc` (Go 2.797 ms vs Quill
6.209 ms, Rust 6.042 ms), `containers` (C 7.614 ms vs 15.923 ms),
`scalar_mul_mod` (Go 65.703 ms vs 66.067 ms) and `scalar_branch` (Rust
220.564 ms vs 230.587 ms), and had lowest-or-equal peak RSS on **10/10**.
The same-commit scripted agent evaluation (`bench/agent/results/phase19.json`)
passed 4/4 tasks with zero unsafe mutations. Blood and Rattle were re-measured
on the clean tree at `5707b5f` (`bench/blood/results/phase19.json`,
`bench/rattle/results/phase19.json`): Quill wins 6/10 versus each; Blood wins
`startup`, `json_rt`, `scalar_neg_div` and `scalar_branch` (Quill RSS
lowest-or-equal on 5/10), Rattle wins `startup`, `mem_rc`, `containers` and
`str_ops` (Rattle RSS lower on 10/10). Zero remains a workflow probe only.

### 19.10 Candidate validation and clean-tree re-measurement at `1091664`

Full `scripts/validate.sh` was run on the clean tree at `1091664`
(`109166488a3c7d1acaad00919232c2e373882fca`, release binary SHA-256
`0bccc0d5759dbb13bbbce1e1c7bc9a57663639032dbf9953ef64ce4b42cb4868`): 35 PASS,
0 SKIP, exit 0 (`VALIDATION OK`), `cargo test --release` 197 passed/1 ignored,
`quill test tests/` 36 passed/3 skipped. The sanitized log with commit, tree,
toolchains and binary hash is archived at
`docs/evidence/validation_1091664.log` with a SHA-256 sidecar.

Benchmarks were then re-measured on the clean tree at `1091664` with 15
rounds, 3 warmups and a cooling pause below 80 °C between workloads (the
earlier phase-18/19 runs used no cooling pause; the first attempt without it
aborted at the 95 °C thermal gate after validation):

- 5-language suite (`bench/suite/results/phase20.json`): Quill lowest median
  on **6/10** (`startup`, `scalar`, `str_ops`, `json_rt`, `scalar_mod_var`,
  `scalar_neg_div`), losses `mem_rc`, `containers`, `scalar_mul_mod`,
  `scalar_branch`; lowest-or-equal peak RSS on **10/10**.
- Blood 0.0.30 (`bench/blood/results/phase20.json`): Quill **6/10**; Blood
  wins `scalar`, `json_rt`, `scalar_neg_div`, `scalar_branch`; Quill RSS
  lowest-or-equal on 5/10.
- Rattle 0.1.0-preview.4 (`bench/rattle/results/phase20.json`): Quill **7/10**;
  Rattle wins `startup`, `mem_rc`, `containers`; Rattle RSS lower on 10/10.
- Scripted agent evaluation (`bench/agent/results/phase20.json`): 4/4 tasks,
  17 tool calls, 0 unsafe mutations, clean tree at `1091664`. This is a
  deterministic scripted solver, not a real LLM; real-model evidence remains
  the single-sample smoke run recorded in §18.6.
- Application benchmarks (`apps/bench/results/bench_phase20.json`, clean tree
  at docs/evidence commit `766ccee`, code identical to `1091664`, `--profile
  medium`, 346 s, stdout/digest parity true; run with `--max-temp-c 100`
  because the host touched 96 °C at the default 95 °C gate). The earlier
  phase-17 app numbers in §18.5 remain historical.

### 19.11 Validation and clean-tree re-measurement at `6d86eca`

`6d86eca` fixes the audit blockers: `fmt` scope now states that runs of
spaces/tabs outside strings/comments are collapsed (plus indentation and
blank-line normalization); release help and agent docs state Clang ThinLTO
across runtime and user modules with GCC runtime-only `-flto` (AGENTS.md
reconciled); README links current §19 evidence and labels the release report
historical; the empty `docs/evidence/phase20.json.sha256` placeholder was
removed.

Full `scripts/validate.sh` passed on the clean tree at `6d86eca`
(`6d86ecaa44825a56545d60352f54e77866870740`, release binary SHA-256
`51539fff174a3d0ac059cd7df25c28c2d12cea66d1d5a6008cee3d9edf783467`):
35 PASS, 0 SKIP, exit 0 (`VALIDATION OK`); `cargo test --release` 197
passed/1 ignored, `quill test tests/` 36 passed/3 skipped. Sanitized log:
`docs/evidence/validation_6d86eca.log` with sidecar.

Clean-tree measurements at `6d86eca` (15 rounds, 3 warmups; suite with
`--cool-below 80`; Blood/Rattle/apps with `--cool-below 80 --max-temp-c 100`
because the host hit 96 °C at the default 95 °C gate):

- 5-language suite (`bench/suite/results/phase21.json`): Quill lowest median
  on **6/10** (`startup`, `scalar`, `str_ops`, `json_rt`, `scalar_mod_var`,
  `scalar_neg_div`), losses `mem_rc`, `containers`, `scalar_mul_mod`,
  `scalar_branch`; lowest-or-equal peak RSS on **10/10**.
- Blood 0.0.30 (`bench/blood/results/phase21.json`): Quill **5/10**; Blood
  wins `startup`, `scalar`, `json_rt`, `scalar_neg_div`, `scalar_branch`.
- Rattle 0.1.0-preview.4 (`bench/rattle/results/phase21.json`): Quill **6/10**;
  Rattle wins `startup`, `mem_rc`, `containers`, `str_ops`; Rattle RSS lower
  on 10/10.
- Scripted agent evaluation (`bench/agent/results/phase21.json`): 4/4 tasks,
  pass@1 1.0, 0 unsafe mutations. Deterministic scripted solver, not a real
  LLM (real-model evidence remains the single-sample smoke run in §18.6).
- Application benchmarks (`apps/bench/results/bench_phase21.json`,
  `--profile medium`, `--max-temp-c 100`): completed clean-tree with
  stdout/digest parity; phase-17 app numbers in §18.5 remain historical.

Zero remains a workflow probe only; no formal safety proof; RC model unchanged
(atomic refcounts, no GC/`Weak`, indirect cycles leak by design).
