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
`thermal_gate_c` and `thermal_violation`.

## Observed timings and results (this host: i5-11400H, 12 logical CPUs, 15.7 GiB, other agents active)

- `--profile quick --stability-sec 10`: 111.5 s total (processor 6.4 s, CLI 9.7 s,
  server 79.3 s including 4×10 s stability, compile 13.5 s, generated project 1.3 s).
  Default quick (`--stability-sec 0`) removes ~40 s of stability and is roughly
  70 s (estimate; not separately run).
- `--profile medium` (default stability 15 s, 7 rounds, 16×24 project, 2 reps):
  247.0 s total (processor 37.4 s, CLI 54.8 s, server 108.4 s, compile 37.9 s,
  generated project 6.7 s). All 34 equivalence checks matched (processor sizes
  1k–500k stdout+semantic digest, 9 CLI ops at 10k and 100k, HTTP profiles and
  stability zero errors, generated-project stdout).
- `--profile full`: not run in this task; expect tens of minutes because every
  HTTP profile repeats 15 rounds and processor runs include 500k/1M with 5 reps.

Selected medium medians (ms; 7 reps for sizes ≤ 100k, 3 reps for 250k/500k so
the exact 95% median CI is null there):

| Processor size | quill | c | rust | go |
|---|---:|---:|---:|---:|
| 10k | 18.81 | 37.77 | 7.98 | 42.55 |
| 100k | 183.09 | 367.05 | 74.87 | 395.72 |
| 250k | 471.02 | 926.27 | 183.22 | 993.10 |
| 500k | 919.63 | 1851.49 | 375.52 | 2020.03 |

Selected medium CLI 100k medians (ms):

| Op | quill | c | rust | go |
|---|---:|---:|---:|---:|
| `list` | 121.51 | 195.80 | 104.03 | 271.41 |
| `list --json` | 143.79 | 282.78 | 137.06 | 255.16 |
| `stats` | 102.96 | 187.67 | 88.82 | 233.24 |
| `validate` | 93.75 | 185.00 | 88.90 | 221.87 |
| `export` | 150.72 | 292.81 | 139.72 | 288.52 |
| `done` | 146.61 | 282.46 | 135.54 | 258.04 |
| `add` | 153.74 | 288.76 | 136.53 | 256.42 |
| `remove` | 149.64 | 286.35 | 137.94 | 254.37 |

Medium HTTP medians (rps): health c1 32.4k/33.9k/33.7k/25.3k,
health c8 129k/131k/130k/85k, health c32 133k/126k/123k/95k,
mixed c1 27.8k/31.6k/31.5k/24.0k, mixed c8 127k/127k/132k/79k,
mixed c32 128k/119k/124k/88k (quill/c/rust/go). Sustained 15 s mixed c8:
wall 17.3/17.0/16.9/16.2 s, 111k/113k/118k/74k rps, 0 errors, RSS growth
0/0/0/+488 kB. Medium generated project (16×24 = 384 functions, 17 files per
impl): build 445/1436/1267/202 ms and run 0.66/0.60/0.70/0.89 ms with common
stdout checksum `405181561243`.

Evidence from the diagnostic runs is stored outside the repo in
`/tmp/orlon/app_bench_diag/app_bench_quick.json` and `app_bench_medium.json`
(each with `.sha256` sidecar, validated with
`/tmp/orlon/app_bench_diag/validate_bench.py`). They were run with
`--max-loadavg 0` because the shared host was busy; loadavg1 during medium
ranged 0.69–7.56 (median 3.87), package temperature 68–98 °C (median 94 °C),
and `worktree_dirty=true` with `source_stable_during_run=false` (other agents
were editing files). Treat these numbers as diagnostic, not publishable
baselines, while the tree is dirty and the host loaded.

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
