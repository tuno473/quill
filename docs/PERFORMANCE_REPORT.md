# Quill Performance Report — v0.1.0 (Experimental Release)

Date: 2026-12-27. Branch `exp/concurrency-runtime`, measurements taken at `e4d83d3`
(runtime and compiler source unchanged since `11d40be`; later commits are
benchmark runner, validation script, CI and docs changes).

## 1. Environment

| Item | Value |
|---|---|
| Host | CachyOS Linux x86_64, kernel 7.3.5 |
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
    --output <tmp>/rc_perf/rc_overhead.json
```

Native references are built by the script with `gcc -O3`, `g++ -O3`, `rustc -O`
and `go build` as available. The raw JSON for the recorded run is
`<tmp>/rc_perf/rc_overhead_1.json` (machine-local artifact of this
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

## 5. Cross-language suite (`bench/suite/run.py`)

Run on 2026-12-27 against the `e4d83d3` release compiler (exit 0; all six
workloads built for Quill, C, C++, Rust and Go; stdout values matched across
languages and all runs were stable). Command and raw output are machine-local
artifacts under `<tmp>/perf_research/`:

```bash
TMPDIR=<tmp>/perf_research/tmp python3 bench/suite/run.py \
  --output <tmp>/perf_research/phase9.json --rounds 7 --warmup 2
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
`<tmp>/perf_research/ssg_bench.log` and `ssg_results.tsv` (machine-local;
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

Benchmark snapshots under `bench/suite/results/` and `apps/bench/results/` are
historical; raw machine-specific outputs are excluded from this public copy
and are not refreshed by this RC. The interleaved numbers in section 3 are
the reproducible comparison used for this report.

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
  time on other CPUs, and the proposed glibc single-threaded fast path
  (prototype only, not applied). Hosted GitHub Actions execution is not a
  release requirement and was not run (no remote configured; local Zig 0.14.1
  cross-script check passed with and without Wine).
- Skipped: attempting a refcount redesign or applying the prototype fast-path
  in this release.
