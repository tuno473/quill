# Real-application benchmark matrix (`apps/bench/run_bench.py`)

`apps/bench/run_bench.py` measures the four real applications under `apps/`
(Quill, C, Rust, Go) with prebuilt binaries and emits a self-describing JSON
report. It does not add or commit any binaries; the generated multi-module
project is built only in temporary directories.

## Profiles

Select with `--profile quick|medium|full` (default `full`); `--quick` remains an
alias for `--profile quick`. Every profile value can be overridden individually.

| Knob | quick | medium | full |
|---|---|---|---|
| `--rounds` (interleaved, per implementation) | 1 | 7 | 15 |
| `--compile-reps` (source builds) | 1 | 3 | 15 |
| `--large-reps` (datasets / CLI > 100k records) | 1 | 3 | 5 |
| `--proc-sizes` (processor JSON records) | 1k, 10k, 100k, 250k | 1k, 10k, 100k, 250k, 500k | + 1M |
| `--cli-sizes` (notes CLI records) | 10k, 100k | 10k, 100k | 10k, 100k |
| HTTP profiles | 9 (1 rep each) | 9 (7 reps each) | 12 (15 reps each) |
| `--stability-sec` (sustained mixed load per server) | 0 | 15 | 60 |
| `--project-modules` × `--project-functions` | 8 × 12 | 16 × 24 | 32 × 32 |
| `--project-reps` | 1 | 2 | 3 |

`HTTP_PROFILES` adds a mixed (health + JSON + hello + echo_small) concurrency
ramp at 1/8/32/64 alongside the health 1/8/32/64 ramp, individual JSON/echo/hello
scenarios, and echo_4k. `--stability-scenario` and `--stability-concurrency`
control the sustained phase (default `mixed`, concurrency 8).

New options: `--profile`, `--large-reps`, `--proc-sizes`, `--cli-sizes`,
`--stability-scenario`, `--stability-concurrency`, `--project-modules`,
`--project-functions`, `--project-reps`, `--skip-project`, `--no-publish-latest`.
`--out PATH` writes the report there and **does not** update the tracked
`apps/bench/results/bench_latest.json` unless `--publish-latest` is also passed.

## Workloads

- **Processor**: semantic JSON output (stdout + canonical digest) is checked at
  every configured size. The canonical digest is computed once per
  implementation/size; later reps compare the raw file sha256 first and only
  re-parse if byte order changed.
- **Notes CLI**: 9 operations per dataset size (`list`, `list_json`,
  `list_pending`, `stats`, `validate`, `export`, `done`, `add`, `remove`) plus
  no-argument startup. Mutating ops run on per-implementation copies.
- **HTTP server**: startup, idle/peak/slow-client probes, health and mixed
  concurrency ramps, and sustained mixed load with `/proc` RSS sampling.
- **Source compile**: each app built in fresh temp dirs, random balanced order,
  recording median build time, binary bytes and sha256.
- **Generated project**: deterministic multi-module, multi-function project
  emitted in all four languages (Quill modules, C translation units, Rust
  modules, Go files), built with each native toolchain and run once per rep.
  The same LCG checksum is asserted across implementations. This exercises
  compile scaling and cold binary startup on a larger source tree without
  committing generated artifacts.

Missing processor/CLI datasets are generated in streaming form to
`apps/bench/data/` (gitignored), matching `apps/bench/gen_data.py`.

## Traceability in every report

`meta` records: schema, UTC start/finish timestamps, local timestamp, duration,
phase timeline, git commit/tree/describe/branch/commit subject+date, dirty flag
and full dirty-path list, worktree sha256 at start and end plus stability flag,
full CLI/config, interpreter/compiler versions and binary paths/hashes
(quill, cc, gcc, clang, rustc, cargo, go, python), source-file manifests with
sha256/bytes for every app/implementation, measured binary hashes (prebuilt apps,
harness helpers, toolchains), input dataset hashes, harness source hashes,
per-phase execution-order plans for every round/task, load gate result, thermal
gate threshold, and a continuous monitor series of loadavg(1/5/15), CPU
frequency (cpu0 and all-core min/max) and package temperature, plus governor at
start/end. Reports are written atomically with `fsync` (file + directory), a
`.sha256` sidecar, and `meta.durability` metadata. If any monitor sample exceeds
`--max-temp-c` (default 95 °C, `BENCH_MAX_TEMP_C`, <=0 disables), the harness
aborts with exit code 3 and does not write the report; `meta.monitor` records
`thermal_gate_c` and `thermal_violation`. Local host identifiers
(`hostname`, `boot_id`, `uptime_s`) are not recorded, and paths inside the
repository are stored relative to the repository root.

## Observed results — phase 15 clean `medium` run

Published evidence: `apps/bench/results/bench_phase15.json` (identical to
`bench_latest.json`), SHA-256
`73f40568fc7ee4e7c15df7eafafa44aa553c3b3861012648aae0e1d779cf266a`, with
`.sha256` sidecars. It was measured on a clean tree at HEAD `52f6bf4`
(`worktree_dirty=false`, `worktree_sha256`
`4df7399c4421e2916f10bd886cbd9bf3fe86779a143940e4f512ecf012b944a6`,
`source_stable_during_run=true`). The harness used C/Go/Rust toolchains on the
development host (Intel Core i5-11400H, CachyOS x86_64, gcc 16.2.1, Rust
1.99.1, Go 1.27.4) with Quill `--release` built by Clang 23.1.5.

- **`medium` profile** (7 rounds, 3 compile reps, 3 reps for ≥250k, 1k–500k
  processor, 10k/100k CLI, 9 HTTP profiles × 7 reps, 15 s stability, 16×24
  project × 2): completed in **243.387 s** (processor 37.267 s, CLI 54.7 s,
  server 108.448 s, compile 36.296 s, project 6.447 s). All **34/34**
  equivalence/digest/zero-error checks matched, and all servers were alive
  after load.
- **`full` profile** was attempted first and aborted cleanly during the
  sustained phase at the 99 °C gate: `CPU package temperature 100.0 C exceeds
  thermal gate 99.0 C at t=390.6s`, exit code 3, no JSON written. `full` is
  therefore still missing (it would add 1M records, 15 rounds/reps and 60 s
  stability). `medium` does not include those.
- **Host conditions:** the load gate released at loadavg1 0.43; the 0.5 s
  continuous monitor (482 samples) then observed loadavg1 0.43–7.99 (median
  3.8), loadavg5 2.44–4.15 (median 3.0), loadavg15 2.11–2.73 (median 2.31),
  package temperature 65–97 °C (median 93 °C) and governor `powersave`.
  Absolute values are noisy; interleaving and medians mitigate but do not
  remove this.

Compilation from source (median ms / binary bytes; 3 reps, CI unavailable):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 424.6 / 112,496 B | 179.6 / 31,184 B | 5,070.5 / 567,352 B | 109.8 / 4,112,376 B |
| CLI | 398.9 / 106,024 B | 214.6 / 36,320 B | 4,552.4 / 584,704 B | 109.4 / 4,166,510 B |
| server | 299.7 / 80,112 B | 210.8 / 25,912 B | 300.5 / 4,633,144 B | 133.1 / 3,925,557 B |

Processor (median wall ms / max RSS kB):

| Records | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1,000 | 2.35 / 3,056 | 3.78 / 5,116 | 1.36 / 3,184 | 5.24 / 5,120 |
| 10,000 | 18.66 / 11,676 | 37.36 / 30,344 | 8.01 / 7,984 | 42.93 / 17,664 |
| 100,000 | 182.91 / 97,964 | 367.50 / 282,784 | 74.66 / 56,624 | 395.18 / 148,056 |
| 250,000 | 474.46 / 244,340 | 950.34 / 703,936 | 185.23 / 137,968 | 995.92 / 320,108 |
| 500,000 | 937.60 / 487,916 | 1,850.39 / 1,405,436 | 372.51 / 273,968 | 1,984.49 / 654,060 |

CLI startup: Quill 0.395 ms / 1,896 kB (95% CI 0.385–0.413), C 0.432 / 1,984,
Rust 0.527 / 2,736, Go 0.806 / 2,840. Quill beat C and Go on every 10k
operation and beat Rust on 8/9 (only `stats` lost, 9.44 vs 9.42 ms); Rust won
all nine 100k operations. Selected 100k medians (ms; full table in
`bench_phase15.json`):

| Op | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| `list` | 122.00 | 193.13 | 101.15 | 273.24 |
| `list_json` | 147.26 | 278.00 | 136.18 | 256.27 |
| `list_pending` | 113.77 | 191.85 | 98.07 | 257.00 |
| `stats` | 103.77 | 184.39 | 87.52 | 225.04 |
| `validate` | 93.93 | 184.82 | 86.96 | 219.93 |
| `export` | 151.85 | 290.61 | 141.38 | 289.91 |
| `done` | 148.76 | 290.69 | 136.14 | 255.87 |
| `add` | 149.75 | 284.39 | 137.59 | 255.31 |
| `remove` | 150.57 | 286.77 | 134.83 | 255.09 |

Quill 100k RSS was 60,224 kB (export 63,808) vs C 140,208–158,872, Rust
111,404–117,892 and Go 101,528–113,924 kB.

HTTP medians (rps / p99 ms; 0 errors in every profile):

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

Quill led on 3/9 profiles (`health_c8`, `health_c32`, `mixed_c32`); C led
`health_c1`, `mixed_c1`, `mixed_c8`; Rust led `json_c8`, `echo_small_c8`; C
edged `echo_4k_c8` (113,413 vs 113,030). Quill's p99 at concurrency 32 was
about 2× C/Rust (0.624 vs 0.298/0.303 ms on `health_c32`). Server RSS after
load: Quill 3,848 kB (idle 2,956, high-water 3,848), C 2,184, Rust 2,764, Go
11,536 (idle 5,352, high-water 12,784).

Sustained 15 s mixed load at concurrency 8:

| Server | wall s | rps | p99 ms | errors | RSS start→end kB (growth) |
|---|---:|---:|---:|---:|---:|
| Quill | 17.181 | 112,315.7 | 0.1178 | 0 | 3,848→3,848 (0) |
| C | 17.567 | 112,983.5 | 0.1055 | 0 | 2,184→2,184 (0) |
| Rust | 16.472 | 118,550.3 | 0.0995 | 0 | 2,764→2,764 (0) |
| Go | 16.243 | 74,205.3 | 0.2713 | 0 | 11,768→12,356 (+588) |

Server startup (median ms): Quill 0.750 (95% CI 0.737–0.821), C 0.781, Rust
0.762, Go 1.363. Slow-client probe (4 half-sent requests, then one fast request
with a 1.5 s timeout): Quill answered in 0.0 s (idle/trickle detection 0.504 /
2.001 s, recovered); Go answered in 0.001 s (0.501 / 2.103 s); C and Rust
timed out at 1.502 s (false) and detected in ~2.0 s; all recovered and stayed
alive. With 16 slow connections in the mixed load, Quill served 27,843.8 rps
vs clean 27,599.5 (p99 ratio 1.11, 0 errors), Go 27,345.0 vs clean 28,235.8
(p99 ratio 1.34, 0 errors), while C and Rust dropped to 4.0 rps with 8 errors.

Generated project (16×24 = 384 functions, 17 files per implementation, 2 reps):
build/run/binary/build RSS — Quill 303.5 ms / 0.589 ms / 191,272 B /
105,008 kB; C 1,433.5 / 0.637 / 130,736 B / 40,504 kB; Rust 1,262.6 / 0.706 /
4,633,704 B / 135,656 kB; Go 204.0 / 0.955 / 2,510,710 B / 82,832 kB. All
printed checksum `405181561243`.

The published app JSON was produced by the pre-redaction harness and sanitized
after the run (removed `hostname`, `boot_id`, `uptime_s`; made the Quill path
relative); measurements, order, source digests and binary SHA-256 values were
unchanged, and the change is recorded in `meta.notes`. The current harness
omits those fields itself and `scripts/test_bench_harness.py` checks this.

Limits: the sustained phase computes `total = rps_est * stability_sec` clamped
to `[2000, 5000000]`; at >83k rps a nominal 60 s full-profile phase can finish
earlier than 60 s (actual `wall_s`/`time_ratio` are recorded). The loadgen
keeps all latency samples in memory (5M ≈ 40 MB), which motivated the cap. The
load gate cannot isolate the host (governor `powersave`, no pinning/root).
`EnvMonitor` samples continuously at `--monitor-interval` (default 1 s) and
enforces `--max-temp-c`: it checks temperature at startup, aborts the phase when
a sample exceeds the gate, and the main loop re-checks after every phase, so a
hot run exits 3 without producing a JSON report. The gate is sampled, not a
hardware throttle interrupt, so a short spike between samples can be missed.
The Quill server uses a fixed pool of 64 blocking workers, so 64 or more
concurrent slow clients can still exhaust it; the slow-client probes are
loopback only.

## Shared microbenchmark harnesses (`bench/suite/run.py`, `bench/blood/run.py`)

Both shared harnesses now record `selected_compilers`/`compiler_flags` (a single
`--cc` selection applies to Quill and C/C++, with Clang preferred on Unix as in
`quill`'s `find_cc`), paired-bootstrap statistics alongside exact median CIs,
randomized balanced execution order, thermal gate (`--max-temp-c`, default
95 °C, exit 3), and before/after telemetry (1-min loadavg, cpu0 frequency,
package temperature). `bench/blood/run.py` reuses the suite's helpers and
records the same metadata. Remaining gaps in these two harnesses:

- `source_state()` records commit/tree, `worktree_sha256`, dirty bool and dirty
  count at start only; there is no branch/commit-date, dirty-path list or
  end-of-run rehash/`source_stable`.
- telemetry is sampled around compile/warmup/rounds as before/after points and
  summarized min/median/max; there is no continuous series, raw samples,
  loadavg 5/15 or all-core frequency.
- no finished timestamp/duration or phase timeline; no full config/argv dump;
  no hostname/boot_id.
- hashes cover the Quill compiler and compiled workload binaries, but not
  toolchain binary hashes, dataset hashes or individual workload source hashes
  (only indirectly through the worktree hash).
- report writes are plain `open(..., "w")` + `json.dump`: no atomic replace,
  fsync, sidecar sha256 or durability metadata.
- compile order is sequential in workload order and not randomized/recorded;
  the thermal gate is sampled, not continuous.
