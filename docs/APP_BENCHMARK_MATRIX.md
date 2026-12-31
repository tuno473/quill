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

## Observed results — phase 17 clean `medium` run

Published evidence: `apps/bench/results/bench_phase17.json` (identical to
`bench_latest.json`), SHA-256
`101456d766fb16fe56fa09d83566d8c707138b8dff2aa1490ceb9f101c9905b3`, with
`.sha256` sidecars. It was measured on a clean tree at code HEAD `30b3e84`
(`git_tree` `8db374fb738df87c20a87168c3067b55bc613e02`, `worktree_dirty=false`,
`dirty_paths=0`, `worktree_sha256`
`6b467e6eef2cd2f90e24af26c2a41dea063ed791928900c66fcd5ec4a52b134e`,
`source_stable_during_run=true`). The release Quill compiler had SHA-256
`26e666227ed956592e933eb4b493e12d4efb2cf999071617c4cf260b5a364572`. The
harness used the same development host and toolchains as phase 16 (Intel Core
i5-11400H, CachyOS x86_64, kernel `7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1,
Rust 1.99.1, Go 1.27.4) with Quill `--release` built by Clang 23.1.5 (portable
`-O3 -DNDEBUG`, no `--native`). The evidence/docs commit is later than
`30b3e84`; these numbers characterize `30b3e84`.

- **`medium` profile** (7 interleaved rounds, 3 compile reps, 3 reps for
  ≥250k, 1k–500k processor, 10k/100k CLI, 9 HTTP profiles × 7 reps, 15 s
  stability, 16×24 project × 2): completed in **250.746 s** (processor
  37.235 s, CLI 54.947 s, server 105.962 s, compile 37.06 s, project 6.304 s;
  20:19:56Z–20:24:07Z). All **34/34** equivalence/digest/zero-error checks
  matched and all servers were alive after load.
- **Host conditions:** the load gate waited 9.004 s and released at loadavg
  `[0.99, 1.22, 1.37]`; the 0.5 s monitor (478 samples over 241.51 s) observed
  loadavg1 0.99–8.36 (median 3.96), loadavg5 1.18–3.45 (median 2.21),
  loadavg15 1.34–2.13 (median 1.68), package temperature 65–97 °C (median
  93 °C), cpu0 frequency 0.78–4.50 GHz (median 2.60 GHz) and all-core maximum
  median 4.10 GHz; governor `powersave`. The 99 °C thermal gate had no
  violation. Values are noisy; interleaving and medians do not remove host
  variance.
- **`full` profile** remains unmeasured: no 1M records, 15 app rounds or 60 s
  stability; phase 15 aborted `full` at the thermal gate and it was not rerun.

Compilation from source (median ms / binary bytes; 3 reps, CI unavailable):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 428.4 / 111,648 B | 191.9 / 31,184 B | 5,211.7 / 567,352 B | 110.8 / 4,112,376 B |
| CLI | 403.9 / 109,208 B | 223.4 / 36,320 B | 4,653.3 / 584,704 B | 112.5 / 4,166,510 B |
| server | 296.1 / 80,112 B | 208.7 / 25,912 B | 307.3 / 4,633,144 B | 141.3 / 3,925,557 B |

Quill compile medians were 1.025–1.038× phase 16 (2.5–3.8% slower); it
remained faster than Rust on processor/CLI and than Go on all three, slower
than C on all three.

Processor (median wall ms, 95% CI for n=7 / max RSS kB):

| Records | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| 1,000 | 2.247 (2.195–2.284) / 3,056 | 3.759 / 5,116 | 1.387 / 3,184 | 5.307 / 5,120 |
| 10,000 | 17.918 (17.66–19.365) / 11,680 | 36.9 / 30,344 | 8.088 / 7,984 | 43.102 / 17,792 |
| 100,000 | 174.43 (172.187–182.064) / 97,904 | 372.22 / 282,784 | 75.033 / 56,624 | 398.553 / 148,056 |
| 250,000 | 450.44 / 244,276 | 942.194 / 703,932 | 189.51 / 138,032 | 977.579 / 325,080 |
| 500,000 | 862.006 / 487,852 | 1,869.722 / 1,405,436 | 400.031 / 274,008 | 1,988.97 / 655,476 |

Quill beat C and Go at every size and used less RSS than both. Rust was about
2.3× faster at 100k (2.15× at 500k) and used less RSS. Quill processor medians
were 0.891–0.953× phase 16.

CLI startup: Quill 0.407 ms / 1,896 kB (95% CI 0.385–0.425), C 0.434 / 1,984,
Rust 0.525 / 2,620, Go 0.799 / 2,840. Quill beat C, Rust and Go on all nine
operations at 10k and beat C/Go on all nine at 100k; Rust won all nine at
100k. Selected 100k medians (ms; full table in `bench_phase17.json`):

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

Quill led on 2/9 profiles (`health_c32`, `mixed_c32`); Rust led 5/9
(`health_c1`, `health_c8`, `json_c8`, `echo_small_c8`, `mixed_c8`); C led 2/9
(`echo_4k_c8`, `mixed_c1`); Go led none. Quill's p99 at concurrency 32 was
worse than C/Rust. HTTP throughput ratios versus phase 16 were 0.959–1.049×.

Server startup (median ms, 95% CI): Quill 0.737 (0.705–1.414), C 0.754
(0.713–1.539), Rust 0.730 (0.710–0.857), Go 1.314 (1.299–1.898). RSS after
load: Quill 3,848 kB (idle 2,960), C 2,180 (idle 2,108), Rust 2,760 (idle
2,704), Go 11,204 (idle 5,408, high-water 13,064).

Sustained 15 s mixed load at concurrency 8:

| Server | wall s | rps | p99 ms | errors | RSS start→end kB (growth) |
|---|---:|---:|---:|---:|---:|
| Quill | 16.56 | 111,557.5 | 0.1217 | 0 | 3,848→3,848 (0) |
| C | 16.606 | 113,616.3 | 0.1037 | 0 | 2,180→2,180 (0) |
| Rust | 16.634 | 117,283.1 | 0.1028 | 0 | 2,760→2,760 (0) |
| Go | 14.891 | 73,645.2 | 0.2748 | 0 | 11,840→11,728 (−112) |

Slow-client probe (4 half-sent requests, then one fast request with a 1.5 s
timeout): Quill answered the fast request in 0.001 s and detected idle/trickle
stalls in 0.500/2.001 s; Go answered in 0.001 s and detected in 0.501/2.103 s;
C and Rust timed out at 1.502 s and detected in about 2.0 s. With 16 slow
connections in mixed load, Quill served 28,062.2 rps vs clean 25,757.9 (ratio
1.089, p99 ratio 0.84, 0 errors); Go served 18,214.2 vs 27,002.3 (ratio 0.675,
p99 ratio 8.17, 0 errors); C and Rust collapsed to ratio 0.0 with 8 errors
each. All recovered and stayed alive. The 64-worker pool still exhausts at
64+ slow clients.

Generated project (16×24 = 384 functions, 17 files per implementation, 2
reps; all four printed `405181561243`): build/run/binary/build RSS — Quill
191.6 ms / 0.648 ms / 191,272 B / 87,164 kB; C 1,467.6 / 0.559 / 130,736 B /
40,584 kB; Rust 1,268.5 / 0.685 / 4,633,704 B / 135,592 kB; Go 204.5 / 0.931
/ 2,510,710 B / 83,040 kB.

Limits: one noisy host and no CPU isolation (`powersave`), `full` missing,
the continuous monitor enforces `--max-temp-c` on samples rather than as a
hardware interrupt, and slow-client probes are loopback only. The published
app JSON omits local identifiers (`hostname`, `boot_id`, `uptime_s`),
records `meta.config.command_line` relative, and retains only the ephemeral
`/tmp/qbench_cli_*` stdout strings from the export harness (the same
category of ephemeral stdout as phases 15 and 16); there are no `/home/` paths.

## Observed results — phase 16 clean `medium` run (historical)

Phase-16 results (superseded by phase 17 above). Published evidence:
`apps/bench/results/bench_phase16.json` (identical to
`bench_latest.json`), SHA-256
`462206f0fbca1c32d3c7b6369a8f563bd52b2244d45234e0be6dcb080ba2c887`, with
`.sha256` sidecars. It was measured on a clean tree at HEAD `92fc39e`
(`git_tree` `b9d934651c6c73459c93c4691d9075727507ef37`, `worktree_dirty=false`,
`worktree_sha256`
`f6eac031139876c89e4003e23c90f5de01818f68d61af9cb4bb2dbbeeb6fb476`,
`source_stable_during_run=true`). The harness used C/Go/Rust toolchains on the
development host (Intel Core i5-11400H, CachyOS x86_64, kernel
`7.3.10-2-ai-hw`, glibc 2.44, gcc 16.2.1, Rust 1.99.1, Go 1.27.4) with Quill
`--release` built by Clang 23.1.5 (portable `-O3 -DNDEBUG`, no `--native`).

- **`medium` profile** (7 interleaved rounds, 3 compile reps, 3 reps for
  ≥250k, 1k–500k processor, 10k/100k CLI, 9 HTTP profiles × 7 reps, 15 s
  stability, 16×24 project × 2): completed in **248.440 s** (processor
  39.029 s, CLI 55.475 s, server 110.905 s, compile 36.479 s, project
  6.331 s). All **34/34** equivalence/digest/zero-error checks matched, and all
  servers were alive after load.
- **Host conditions:** the load gate released at loadavg `[0.64, 0.80, 1.05]`
  after 0.0 s; the 0.5 s continuous monitor (493 samples) then observed
  loadavg1 0.64–8.29 (median 3.6), loadavg5 0.80–3.18 (median 1.79),
  loadavg15 1.05–1.85 (median 1.36), package temperature 65–98 °C (median
  93 °C), cpu0 frequency 0.77–4.50 GHz (median 3.40 GHz) and governor
  `powersave`. Absolute values are noisy; interleaving and medians mitigate
  but do not remove this.
- **`full` profile** remains unmeasured: phase 15 aborted it cleanly at the
  99 °C gate (`CPU package temperature 100.0 C exceeds thermal gate 99.0 C`,
  exit 3, no JSON written) and the heavier profile (1M records, 15 rounds/reps,
  60 s stability) was not rerun. `medium` does not include those.

Compilation from source (median ms / binary bytes; 3 reps, CI unavailable):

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

CLI startup: Quill 0.392 ms / 1,896 kB (95% CI 0.383–0.410), C 0.439 / 1,984,
Rust 0.509 / 2,752, Go 0.790 / 2,840. Quill beat C and Go on all nine
operations at both 10k and 100k and beat Rust on all nine at 10k; Rust won all
nine at 100k. Selected 100k medians (ms; full table in `bench_phase16.json`):

| Op | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| `list` | 125.10 | 193.51 | 103.89 | 277.01 |
| `list_json` | 148.18 | 291.52 | 139.07 | 265.48 |
| `list_pending` | 119.21 | 189.04 | 100.31 | 264.63 |
| `stats` | 103.29 | 187.94 | 89.75 | 224.53 |
| `validate` | 96.52 | 186.54 | 86.97 | 221.98 |
| `export` | 155.98 | 299.77 | 143.33 | 287.08 |
| `done` | 152.39 | 295.02 | 138.74 | 259.62 |
| `add` | 152.81 | 292.08 | 139.66 | 256.19 |
| `remove` | 154.26 | 284.26 | 138.91 | 255.91 |

Quill 100k RSS was 60,224 kB (export 63,812) vs C 140,204–158,872, Rust
111,392–117,896 and Go 101,656–111,776 kB.

HTTP medians (rps / p99 ms; 0 errors in every profile):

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

Quill led on 2/9 profiles (`health_c32`, `mixed_c32`); Rust led 5/9
(`health_c1`, `health_c8`, `json_c8`, `echo_small_c8`, `mixed_c8`); C led 2/9
(`echo_4k_c8`, `mixed_c1`); Go led none. Quill's p99 at concurrency 32 was
worse than C/Rust (0.686 vs 0.357/0.368 ms on `health_c32`; 0.616 vs
0.336/0.374 on `mixed_c32`). Server RSS after load: Quill 3,836 kB (idle
2,968), C 2,184 (idle 2,112), Rust 2,776 (idle 2,720), Go 11,468 (idle 5,412,
high-water 12,944).

Sustained 15 s mixed load at concurrency 8:

| Server | wall s | rps | p99 ms | errors | RSS start→end kB (growth) |
|---|---:|---:|---:|---:|---:|
| Quill | 17.113 | 112,301.8 | 0.1226 | 0 | 3,836→3,836 (0) |
| C | 19.203 | 102,477.4 | 0.2916 | 0 | 2,184→2,184 (0) |
| Rust | 17.356 | 114,174.6 | 0.1168 | 0 | 2,776→2,776 (0) |
| Go | 16.151 | 73,168.4 | 0.2778 | 0 | 11,836→12,064 (+228) |

Server startup (median ms, 95% CI): Quill 0.787 (0.733–8.971; one 8.971 ms
sample), C 0.763 (0.739–1.506), Rust 0.761 (0.726–0.794), Go 1.951
(1.371–2.066). Slow-client probe (4 half-sent requests, then one fast request
with a 1.5 s timeout): Quill answered the fast request in 0.000 s and detected
idle/trickle stalls in 0.503 s / 2.001 s; Go answered in 0.001 s and detected
in 0.501 s / 2.103 s; C and Rust timed out at 1.502 s and detected in ~2.0 s;
all recovered and stayed alive. With 16 slow connections in the mixed load,
Quill served 29,051.1 rps vs clean 29,227.8 (ratio 0.994, p99 ratio 1.06,
0 errors); Go served 28,417.2 vs clean 27,567.0 (ratio 1.031, p99 ratio 0.94,
0 errors); C and Rust collapsed to 4.0 rps with 8 errors (clean 30,424.7 and
30,016.7 rps, 0 errors).

Generated project (16×24 = 384 functions, 17 files per implementation, 2 reps):
build/run/binary/build RSS — Quill 199.6 ms / 0.667 ms / 191,272 B / 86,100
kB; C 1,457.9 / 0.593 / 130,736 B / 40,280 kB; Rust 1,278.2 / 0.714 /
4,633,704 B / 135,544 kB; Go 209.0 / 0.946 / 2,510,710 B / 82,860 kB. All four
printed checksum `405181561243`.

Against phase 15, Quill's app medians moved 1.00–1.08× on the processor,
0.98–1.05× on the CLI and 0.97–1.02× on HTTP throughput, while source compile
medians were 0.96–0.98×; this is within the noisy run envelope, with 34/34
equivalence checks and zero HTTP errors. Quill led 2/9 HTTP profiles versus
3/9 in phase 15 (`health_c8` flipped to a 0.2% Rust lead, 131,631 vs 131,324).
The generated project build/run medians were 199.6/0.667 ms (phase 15:
303.5/0.589 ms).

Limits: the same as phase 15 — the load gate cannot isolate the host
(`powersave`, no pinning/root), the `full` profile is missing (thermal gate),
the continuous monitor enforces `--max-temp-c` on samples rather than as a
hardware interrupt, and the 64-worker pool can be exhausted by 64+ concurrent
slow clients; slow-client probes are loopback only. The published phase-16 app
JSON was produced by the current harness: local identifiers (`hostname`,
`boot_id`, `uptime_s`) are omitted and `meta.config.command_line` is relative;
the legacy stdout of the export test still contains an ephemeral
`/tmp/quill/qbench_cli_*` input directory from the harness, as in phase 15.

## Observed results — phase 15 clean `medium` run (historical)

Phase-15 results (superseded by phase 16 above). Published evidence:
`apps/bench/results/bench_phase15.json` (identical to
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
