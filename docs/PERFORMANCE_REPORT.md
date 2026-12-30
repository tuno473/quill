# Quill Performance Report — v0.1.0 (Experimental Release)

Date: 2026-12-30. Public `main` snapshot: `9ef810c` (sections 10–11 were
published there; the new scalar apps/benchmark evidence is in the current
working tree). Sections 1–7 are kept as the historical 2026-12-27 report
measured at `e4d83d3`; sections 10–11 record the 2026-12-29 snapshot and its
2026-12-30 follow-up.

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
  --blood /tmp/orlon/blood-home/toolchains/v0.0.26/blood \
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
  --blood /tmp/orlon/blood-home/toolchains/v0.0.26/blood \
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
given in the JSON. The `git_commit` field in `phase11.json` records the local
development HEAD (`de87c2c`) at measurement time; the measured working tree
(the runtime and codegen changes in this report) corresponds to the public
snapshot `9ef810c`.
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
