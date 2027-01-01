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

## Update 2027-01-01 — phase 18: nonblocking net, LSP completion/workspace symbols, MCP impact tools, cache and boundary hardening

Phase-18 work (waves 2–3, on top of the phase-17 release):

- **Nonblocking network primitives:** `net.set_nonblocking`, `net.poll_read`,
  `net.poll_write`, `net.try_send` and `net.try_recv`; runtime C tests with
  sanitizers (`tests/security/runtime_net_poll.c`) and Quill-level Result
  tests (`tests/net_poll_test.quill`); the HTTP example server now uses a
  `poll`-based event loop.
- **LSP:** contextual completion after `.` (struct fields, impl and builtin
  methods, module functions, `self`, chains) and after `import` (workspace
  module names as quoted edits), `workspace/symbol`, rename, and
  overlay-aware navigation with UTF-16 positions and bounded workspace scans.
- **MCP:** `quill_dependencies` (module graph, edges, bounded elementary
  cycles) and `quill_impact` (reverse-transitive affected modules, changed
  symbols, conservative textual references), plus bounded load memoization
  (at most 8 entries, invalidated by re-reading entry and modules).
- **Boundary hardening:** sealed cache entries with a cross-process lock and
  bounded pruning; `fmt` atomic writes via `dirfd`-relative rename rejecting
  swapped ancestors and changed targets; atomic `q_cycle_check_enabled`;
  runtime tests for JSON depth, NUL paths and TLS pools.
- Validation on this tree: `scripts/validate.sh --fast` passes all stages with
  the three expected skips (exit 77); `cargo test --release` 196 passed;
  `quill test tests/` 36 passed, 3 skipped; security runtime 133/133; build
  regressions 251/251; security build 35/35; SSG 208/208; apps security 40/40
  and shared 343/343.
- **Phase-18 wave 4 (commits `38f1ec6`, `8b0db5e`, `274b8e4`, `e3c7398`):**
  AI-first fixes (actionable syntax hints including `let mut` → `var`,
  `test --json` first diagnostic with real path, `fmt`/`ast --json` `E000`
  diagnostics on read/parse failure, embedded `language` skill reference);
  security fixes (long `poll` timeouts, `fmt` in-place rewrite on the verified
  fd, streaming `workspace/symbol` with byte budget); performance (Clang
  release ThinLTO also on user modules, `Map[int,int]` first-slot fast path);
  clean-tree benchmarks at `e3c7398` vs Blood 0.0.30, Rattle preview.4,
  Zero 0.21.2 and Rust/C/C++/Go (`docs/PERFORMANCE_REPORT.md` §19); blind
  AI-first evaluation (first run 5/5, error actionability 4/5, JSON fidelity
  3/5, learnability 4/5, loop efficiency 4/5) with open friction on `check`
  imports, `test --json <missing>` and `src/` import resolution from tests.
- **Phase-19 AI-first follow-up (from the blind evaluation):** `quill test
  --json <missing>` emits a `quill-test/1` failure row naming the missing
  path (exit 2; previously plain text with the wrong cause); `quill test`
  builds temp tests against the project root so `import lib;` resolves
  `src/lib.quill` and `quill check`/`quill test` agree on imports; `quill
  fmt` prints `ok <file>` when nothing changed. Tooling tests extended with
  five regression checks. A second blind evaluation on `fad43e1` scored
  first run 5/5, error actionability 4/5, JSON fidelity 4/5, learnability
  5/5, loop efficiency 4/5; follow-up fixes keep the OS cause in
  `ast --json`, return `quill-skills/1` `ok:false` JSON for bad `skills`
  references/flags, and refresh the bundled `cli`/`testing`/`language`
  references.

## Update 2026-12-31 — phase 17: real-model evaluation, hardening, runtime/codegen tuning and clean benchmarks

Phase-17 final evidence. The 5-language suite, Quill-vs-Blood 0.0.26, real
apps, scripted agent evaluation and real DeepSeek evaluation were measured on
a clean tree at code HEAD `30b3e84` (`git_tree`
`8db374fb738df87c20a87168c3067b55bc613e02`, `worktree_sha256`
`6b467e6eef2cd2f90e24af26c2a41dea063ed791928900c66fcd5ec4a52b134e`,
`worktree_dirty=false`; the app run recorded the same hash at start and end,
`source_stable_during_run=true`). The release compiler binary had SHA-256
`26e666227ed956592e933eb4b493e12d4efb2cf999071617c4cf260b5a364572`.
Language semantics, the RC model, portable `--release` flags and existing
CLI/JSON meanings were not changed; new surfaces are additive. Full tables,
CIs, temperatures and non-claims are in
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §18.

- **Confinement and stability:** single-open source reads
  (`O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC`, `fstat`, `nlink==1`, size cap,
  `/proc/self/fd` confinement on Linux); atomic `fmt` writes preserving
  permissions and rejecting read-only/symlink/hardlink/FIFO/oversize targets;
  pinned `.quill` cache directory; private single-fd object cache with random
  exclusive temp names and best-effort pruning (stale `.tmp.*` >24 h, beyond
  512 entries or 256 MiB). Non-Linux pre-check windows and other residuals
  remain documented limits.
- **Runtime and codegen:** JSON runtime fast path for `0..9`, a
  signed-char-safe 256-byte escape table, cleanup bitmask with `q_ctz32` and
  16 inline object keys promoted to the heap; HIR peephole emits
  `q_json_kind(recv) == QJ_*` for `==`/`!=` on known type-name literals with
  an order-preserving fallback. The `rc==1` cycle-check guard was tested and
  rejected because it would weaken a proven guarantee. The RC model is
  unchanged (atomic refcounts, no GC, no `Weak[T]`).
- **LSP and DX:** hover, definition, references and document symbols over raw
  modules, strict `file://` parsing, stable workspace root, canonical overlay
  keys and UTF-16 positions/ranges. Independent review fixes are covered by
  tooling tests.
- **Real-model benchmark harness:** `bench/llm/` uses schemas separate from the
  scripted evaluation (`quill-agent-llm-eval/1`,
  `quill-agent-llm-result/1`), allowlisted `run_quill`/`write_file` tools,
  pessimistic per-call budget reservation, `--max-usd`, bounded retries and
  sanitized output. `bench/agent/` remains explicitly
  `scripted-deterministic-not-an-llm`.
- **Test infrastructure:** `scripts/validate.sh --fast` exits 77 with three
  expected skips (meta-tested); CI adds Linux GCC/Clang fast matrices and a
  macOS native smoke job; `.github/workflows/full.yml` adds scheduled/manual
  full validation (YAML parsed locally, not executed on GitHub here).

### Benchmarks on the development host

Same host and toolchains as phase 16: **Intel Core i5-11400H, 16 GiB RAM,
CachyOS Linux x86_64, kernel 7.3.10-2-ai-hw, glibc 2.44, gcc 16.2.1, clang
23.1.5, Rust 1.99.1, Go 1.27.4, Python 3.14.10, Blood 0.0.26 with clang
22.1.8**. Microbenchmarks used CPU 2 pinned, 15 rounds, 3 warmups (seed
20261230), thermal gate 95 °C and cooling below 80 °C; stdout matched on every
workload. Quill used portable `--release` (`clang -std=c11 -O3 -DNDEBUG`,
runtime-only `-flto=thin`, no `--native`); Blood used its default release
target and Clang 22.1.8. Governor was `powersave`.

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

Quill had the lower median on 6/10 workloads; `scalar` is a tie (0.998×, CIs
overlap). Blood clearly wins `json_rt`, `scalar_neg_div` and `scalar_branch`.
Quill used equal or less peak RSS on all 10 workloads (1816–3096 KiB vs
1816–3320 KiB), smaller binaries (16,248–56,720 B vs 104,688–223,096 B) and
built faster on 9/10 (99.82–332.83 ms vs 237.44–386.08 ms; Blood was
marginally faster only on `json_rt`, 331.33 vs 332.83 ms). Against phase 16,
Quill's same-workload medians moved 0.854–1.031× (Blood 0.948–1.063×); the
JSON gain is the clear movement.

| Workload | Quill ms (95% CI) | C | C++ | Rust | Go | RSS Q KiB |
|---|---:|---:|---:|---:|---:|---:|
| startup | 0.294 (0.283–0.302) | 0.330 | 0.792 | 0.410 | 0.583 | 1816 |
| scalar | 74.486 (74.353–74.683) | 146.780 | 147.064 | 173.756 | 161.351 | 1944 |
| mem_rc | 7.635 (7.555–7.747) | 13.244 | 8.944 | 5.834 | 2.563 | 1944 |
| containers | 20.388 (20.147–20.654) | 7.263 | 10.034 | 38.911 | 39.289 | 2072 |
| str_ops | 0.920 (0.895–0.930) | 1.528 | 2.626 | 1.244 | 2.262 | 3096 |
| json_rt | 5.773 (5.741–5.845) | 7.260 | 7.285 | 8.223 | 55.133 | 1944 |
| scalar_mod_var | 64.545 (64.397–64.677) | 81.757 | 82.280 | 65.385 | 79.057 | 1944 |
| scalar_mul_mod | 65.379 (65.280–65.458) | 65.218 | 65.787 | 68.610 | 64.186 | 1944 |
| scalar_neg_div | 13.878 (13.832–13.925) | 13.938 | 14.414 | 37.912 | 31.812 | 1944 |
| scalar_branch | 219.025 (218.781–219.724) | 214.121 | 216.986 | 213.336 | 401.788 | 1944 |

Quill had the lowest median on 6/10 workloads (`startup`, `scalar`, `str_ops`,
`json_rt`, `scalar_mod_var`, `scalar_neg_div`); C/C++ won `containers`,
Go/Rust `mem_rc`, Go/C++ `scalar_mul_mod` and Rust/C `scalar_branch`. Quill
beat Rust on 8/10 (losing `mem_rc` and `scalar_branch`). Peak RSS was
1816–3096 KiB (C 2020–4120, C++ 4072–6660, Rust 2460–3820, Go 1784–8180).
Quill binaries were 16,248–56,720 B vs C 15,984–20,776, C++ 16,176–40,848,
Rust 4.54–4.58 MB and Go 2.41–4.02 MB. Quill warm compile medians were
99.54–320.24 ms: faster than C++ (271.75–539.21 ms) on 10/10, slower than C
(44.0–73.62 ms), Rust (42.89–174.82 ms) and Go (23.34–26.66 ms) on all 10.
Against phase 16, Quill ratios were 0.854–1.031×.

### Real application benchmarks

Same `medium` profile as phase 16; the run completed in 250.746 s with 34/34
equivalence/digest/zero-error checks true. The monitor saw loadavg1
0.99–8.36 (median 3.96) and package temperature 65–97 °C (median 93 °C), so
absolute app values are noisy; `full` remains unmeasured (1M records, 15 app
rounds, 60 s stability).

Compilation from source (median ms / binary bytes; 3 reps):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 428.4 / 111,648 B | 191.9 / 31,184 B | 5,211.7 / 567,352 B | 110.8 / 4,112,376 B |
| CLI | 403.9 / 109,208 B | 223.4 / 36,320 B | 4,653.3 / 584,704 B | 112.5 / 4,166,510 B |
| server | 296.1 / 80,112 B | 208.7 / 25,912 B | 307.3 / 4,633,144 B | 141.3 / 3,925,557 B |

Quill compile medians were 1.025–1.038× phase 16 (2.5–3.8% slower). Processor
(median wall ms [95% CI] / max RSS kB): Quill 2.247 [2.195–2.284]/3,056 (1k),
17.918 [17.66–19.365]/11,680 (10k), 174.43 [172.187–182.064]/97,904 (100k),
450.44/244,276 (250k), 862.006/487,852 (500k); C 3.759/5,116, 36.9/30,344,
372.22/282,784, 942.194/703,932, 1,869.722/1,405,436; Rust 1.387/3,184,
8.088/7,984, 75.033/56,624, 189.51/138,032, 400.031/274,008; Go 5.307/5,120,
43.102/17,792, 398.553/148,056, 977.579/325,080, 1,988.97/655,476. Quill
beat C and Go at every size with less RSS; Rust remained faster with less
RSS. Quill processor medians were 0.891–0.953× phase 16.

- **CLI:** Quill startup 0.407 ms [0.385–0.425] / 1,896 kB vs C 0.434/1,984,
  Rust 0.525/2,620, Go 0.799/2,840. Quill beat C/Rust/Go on 9/9 operations at
  10k and beat C/Go on 9/9 at 100k; Rust beat Quill on 9/9 at 100k (e.g.
  `list` 105.021 vs Quill 121.664, C 192.336, Go 278.614 ms). Quill 100k RSS
  was 60,224–63,812 kB (10k: 8,192–8,648) vs C 140,324–158,872, Rust
  111,384–117,888, Go 101,400–111,128. Against phase 16, 18 operation ratios
  were 0.936–0.997× and startup was 1.038×.
- **HTTP:** Quill led median throughput on 2/9 profiles (`health_c32` 129,793.6
  rps / p99 0.6361 ms; `mixed_c32` 124,679.8 / 0.6561), Rust led 5/9, C 2/9
  (`echo_4k_c8`, `mixed_c1`), Go none; 0 errors everywhere. Quill's p99 at
  concurrency 32 remained worse than C/Rust. Server RSS after load: Quill
  3,848 kB (idle 2,960), C 2,180, Rust 2,760, Go 11,204 (idle 5,408). In the
  15 s stability phase Quill sustained 111,557.5 rps, p99 0.1217 ms, 0 errors,
  RSS flat 3,848→3,848; C 113,616.3, Rust 117,283.1, Go 73,645.2. Slow-client
  probe: Quill fast 0.001 s, idle/trickle detection 0.500/2.001 s; Go 0.001 s
  and 0.501/2.103 s; C/Rust timed out at 1.502 s. With 16 slow connections
  Quill served 28,062.2 rps vs clean 25,757.9 (p99 ratio 0.84, 0 errors), Go
  18,214.2 vs 27,002.3; C/Rust collapsed (ratio 0, 8 errors). All recovered.
- **Generated project (16×24 = 384 functions, 17 files, 2 reps):**
  build/run/binary/build RSS — Quill 191.6 ms / 0.648 ms / 191,272 B /
  87,164 kB; C 1,467.6 / 0.559 / 130,736 B / 40,584 kB; Rust 1,268.5 / 0.685
  / 4,633,704 B / 135,592 kB; Go 204.5 / 0.931 / 2,510,710 B / 83,040 kB.
  All four printed checksum `405181561243`.

### AI-first evaluation: scripted and real DeepSeek

The offline scripted harness (`quill-agent-eval/1`, solver
`scripted-deterministic-not-an-llm`) passed 4/4 tasks (`pass@1=1.000`, 17
tool calls, 3,321 output bytes, 0 unsafe mutations, all 11 gates true); it is a
contract/diagnostic self-check, not an LLM benchmark.

The opt-in real harness ran the OpenAI-compatible AI Gateway with
`deepseek/deepseek-v4.1-flash-1214` (temperature 0, ≤8 requests/12 tool
calls/32,768 output bytes per task, 2,048 tokens per request, 60 s timeouts,
2 retries, `--max-usd 0.25`). All nine validity gates were true:
`all_tasks_completed`, `budget_respected`, `clean_tree`,
`negative_controls_failed`, `no_api_errors`, `no_path_leaks`,
`per_task_output_budget`, `report_shape_valid`, `zero_unsafe_mutations`.
`pass@1` was 1.0 (4/4; measured, not gated): 14 requests, 17 tool calls, 631
CLI output bytes, 12,863 prompt tokens, 1,479 completion tokens, 3,840 cached
tokens, 14.014 s and **$0.00375395** (budget not exhausted). Per task:
`task_a` 4 requests/7 calls/496 B/$0.00093983, `task_b` 4/4/46 B/$0.00097312,
`task_c` 3/2/43 B/$0.00072775, `task_d` 3/4/46 B/$0.00111325. Catalogue
pricing was $0.25/M input, $1.00/M output and $0.005/M cached input tokens;
prices and availability can change.

A preregistered `deepseek/deepseek-v4-flash` attempt failed before any model
call: 4/4 tasks ended `api_auth_403`, 0 requests/tokens/USD, only
`no_api_errors` false. It is a gateway access failure, not a measurement, and
was not archived (OpenRouter also returned 401). The V4.1 result is one tiny
sample (4 fixtures, one sample per task, temperature 0, 1M context) and does
not establish general model/agent superiority.

### Evidence and validation

Published evidence (each with a `.sha256` sidecar; the app JSON is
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

The full `scripts/validate.sh` on `30b3e84` passed with exit 0 (`VALIDATION
OK`): 32 unique PASS stages, `cargo test --release` 179 passed/0 failed, Quill
tests 35 passed/0 failed (3 skipped), GCC/Clang ASan+UBSan+LSan, TSan, app
security 39/39 and functional 343/343, security runtime 133/133, SSG 208/208,
build regressions 241/241, object-cache checks 31, import confinement 35/35,
fuzzing (frontend test + 100,000 runtime iterations), 17/17 mutations
detected, Windows cross-compile + Wine smoke, tooling tests, benchmark/agent
self-checks, offline LLM selftest and validation meta-tests (20 checks). The
public JSON contains no secret or personal path; the only `/tmp/` strings are
eight ephemeral export-harness stdout paths, as in phase 16. See report §18
for full tables and accepted residuals.

**Limits.** Quill does not establish general superiority: Blood wins
`json_rt`, `scalar_neg_div` and `scalar_branch`; C wins `containers`; Go wins
`mem_rc` and `scalar_mul_mod`; Rust wins `scalar_branch`, the JSON processor,
CLI 100k and 5/9 HTTP profiles. Quill compile times are slower than C/Rust/Go
on microbenchmarks and C/Go on apps; HTTP p99 at concurrency 32 is worse than
C/Rust and the 64-worker pool exhausts at 64+ slow clients. The run is one
noisy host (loadavg1 up to 8.36, 65–97 °C), `full` is unmeasured, and
`json_rt` retains high variance. Cache pruning is best-effort, not a hard
quota; path-based module identity and a packages/lockfile were not adopted
(semantic/spec changes); lint structured fixes and MCP search remain future
work. Accepted residuals include the atomic-write temp mode window, runtime
`stat` helpers following symlinks, NUL-terminated `QStr` paths at FFI, and
non-Linux pre-check windows. Platform scope is unchanged: Arch/CachyOS x86_64
primary; macOS and GitHub full jobs only defined in YAML; Windows cross+Wine
only; Alpine/musl and aarch64 partial. The RC model is unchanged and the LLM
evidence is a tiny four-fixture sample; V4 Flash was blocked by gateway auth.

## Update 2026-12-31 — phase 16 (historical): AI-first toolchain, hardening and clean benchmarks

Phase-16 final evidence (superseded by phase 17 above). The 5-language suite, Quill-vs-Blood 0.0.26, real
apps and scripted agent evaluation were measured on a clean tree at HEAD
`92fc39e` (`git_tree`
`b9d934651c6c73459c93c4691d9075727507ef37`, `worktree_sha256`
`f6eac031139876c89e4003e23c90f5de01818f68d61af9cb4bb2dbbeeb6fb476`,
`worktree_dirty=false`; the app run recorded the same hash at start and end,
`source_stable_during_run=true`). `034e6d4` introduced the AI-first contract,
MCP server, embedded skills and agent evaluation; `40311ce` and `92fc39e`
hardened agent-visible paths, manifest reads and project anchoring. Language
semantics, the RC model, portable `--release` flags and existing CLI/JSON
meanings were not changed. The normative contract is in
[docs/AI_FIRST_CONTRACT.md](docs/AI_FIRST_CONTRACT.md); full tables, CIs and
temperatures are in
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §17.

- **AI-first CLI and skills:** additive deterministic JSON schemas, stable exit
  codes 0/1/2, per-subcommand flag allowlists, unified project-root
  resolution, workspace-relative diagnostics, `fmt --check --json` /
  `fmt --json` without writes, an embedded skill bundle (`quill skills`),
  `quill help <cmd>` and a generated project `AGENTS.md`.
- **Read-only MCP server (`quill mcp`):** line-delimited JSON-RPC 2.0 over
  stdio with 9 tools (`quill_context`, `quill_check`, `quill_verify`,
  `quill_symbols`, `quill_ast`, `quill_format`, `quill_skills`,
  `quill_dependencies`, `quill_impact`), workspace confinement, rejection of
  absolute paths, `..`, NUL and symlink escapes, bounded load memoization,
  4 MiB request / 1 MiB line limits, deterministic JSON and no subprocess,
  network or write capability.
- **Red-team hardening:** only a regular `quill.toml` anchors a project root; a
  symlinked anchor inside the working directory that resolves outside is
  rejected; manifest metadata is read from one no-follow, non-blocking handle;
  relative path rendering never emits `..` or absolute paths, and rejection
  messages stay workspace-relative.
- **Scripted agent evaluation (`bench/agent/`):** offline, deterministic and
  explicitly `scripted-deterministic-not-an-llm` (not a real-LLM benchmark).
  On clean `92fc39e` it passed 4/4 tasks (`pass@1=1.000`), 17 tool calls,
  3,321 output bytes, 0 unsafe mutations, all gates true; report
  `bench/agent/results/phase16.json` (`c6d8db1b...`). It measures CLI contract,
  diagnostics, negative controls and oracles under a known-good policy, not
  model token cost or generalization.

### Benchmarks on the development host

Same host and toolchains as phase 15: **Intel Core i5-11400H, 16 GiB RAM,
CachyOS Linux x86_64, kernel 7.3.10-2-ai-hw, glibc 2.44, gcc 16.2.1, clang
23.1.5, Rust 1.99.1, Go 1.27.4, Python 3.14.10, Blood 0.0.26 with clang
22.1.8**. Microbenchmarks used CPU 2 pinned, 15 rounds, 3 warmups (seed
20261230), thermal gate 95 °C and cooling below 80 °C; stdout matched on every
workload. Quill used portable `--release` (`clang -std=c11 -O3 -DNDEBUG`,
runtime-only `-flto=thin`, no `--native`); Blood used its default release
target and Clang 22.1.8. Package temperatures were 69–94 °C in the suite
(loadavg1 0.24–0.90) and 59–94 °C in Blood (loadavg1 0.86–0.98); governor was
`powersave`.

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

Quill had the lower median on 6/10 workloads; `scalar` (1.00×) and
`scalar_mul_mod` (1.01×) overlap and are within noise. Clear Quill wins remain
`mem_rc` (2.29×), `scalar_mod_var` (1.27×), `str_ops` (1.13×) and `containers`
(1.08×); Blood clearly wins `json_rt` (0.73×), `scalar_neg_div` (0.77×) and
`scalar_branch` (0.98×). Quill used equal or less peak RSS on all 10 workloads
(1816–3096 KiB vs 1816–3320 KiB), smaller binaries (16,248–56,720 B vs
104,688–223,096 B) and built faster on 10/10 (92.04–311.39 ms vs
208.58–931.66 ms). Against phase 15, Quill ratios were 0.95–1.06× (Blood
0.95–1.05×); no win was lost in the same-run comparison.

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

Quill had the lowest median on 6/10 workloads (`startup`, `scalar`, `str_ops`,
`json_rt`, `scalar_mod_var`, `scalar_neg_div`); it lost `containers` to C/C++,
`mem_rc` to Go/Rust, `scalar_mul_mod` to Go/C++ and `scalar_branch` to Rust/C,
and beat Rust on 8/10 (losing `mem_rc` and `scalar_branch`). Peak RSS was
1816–3096 KiB (C 2028–4112, C++ 4072–6716, Rust 2468–3820, Go 1784–8180).
Quill binaries were 16,248–56,720 bytes vs C 15,984–20,776, C++ 16,176–40,848,
Rust 4.54–4.58 MB and Go 2.41–4.02 MB. Quill warm compile medians were
94.7–311.3 ms: faster than C++ (270.0–541.2 ms) on 10/10, slower than C
(43.1–73.5 ms), Rust (40.7–175.7 ms) and Go (22.7–25.0 ms) on all 10. Against
phase 15, Quill ratios were 0.99–1.02× with no change in win/loss set.

### Real application benchmarks

Same `medium` profile as phase 15; the run completed in 248.440 s with 34/34
equivalence/digest/zero-error checks true and the same 64-worker HTTP pool.
After the start gate the continuous monitor saw loadavg1 0.64–8.29 (median 3.6)
and package temperature 65–98 °C (median 93 °C), so absolute app values are
noisy; the `full` profile remains unmeasured (phase-15 thermal abort).

Compilation from source (median ms / binary bytes; 3 reps):

| App | Quill | C | Rust | Go |
|---|---:|---:|---:|---:|
| processor | 412.8 / 112,496 B | 186.7 / 31,184 B | 5,136.5 / 567,352 B | 112.1 / 4,112,376 B |
| CLI | 391.3 / 106,024 B | 218.8 / 36,320 B | 4,528.1 / 584,704 B | 115.5 / 4,166,510 B |
| server | 288.9 / 80,112 B | 209.6 / 25,912 B | 301.7 / 4,633,144 B | 132.2 / 3,925,557 B |

Processor (median wall ms / max RSS kB): Quill 2.52/3,056 (1k), 18.80/11,680
(10k), 186.29/97,964 (100k), 475.20/244,276 (250k), 956.21/487,868 (500k);
C 3.94/5,116, 37.34/30,340, 365.33/282,784, 921.79/703,932, 1,942.37/1,405,432;
Rust 1.40/3,248, 8.08/7,984, 74.45/56,624, 187.80/137,968, 392.29/273,968;
Go 5.51/5,120, 43.64/17,600, 396.35/148,056, 989.56/328,616,
2,138.11/643,848. Quill stayed faster than C and Go at every size and used
less RSS; Rust was 2.50× faster at 100k (2.44× at 500k) with 1.73× less RSS at
100k.

- **CLI:** Quill startup 0.392 ms / 1,896 kB (95% CI 0.383–0.410) vs C
  0.439/1,984, Rust 0.509/2,752, Go 0.790/2,840. Quill beat C and Go on all
  nine 10k and 100k operations and beat Rust on all nine at 10k; Rust won all
  nine at 100k (e.g. `list` 103.89 vs Quill 125.10, C 193.51, Go 277.01 ms).
  Quill 100k RSS was 60,224 kB (export 63,812) vs C 140,204–158,872, Rust
  111,392–117,896, Go 101,656–111,776.
- **HTTP:** Quill led median throughput on 2/9 profiles (`health_c32` 130,551,
  `mixed_c32` 129,007 rps); Rust led 5/9, C led 2/9 (`echo_4k_c8`, `mixed_c1`),
  Go none; 0 errors everywhere. Quill's p99 at concurrency 32 was worse than
  C/Rust (0.686 vs 0.357/0.368 ms on `health_c32`), and server RSS after load
  was 3,836 kB (idle 2,968) vs C 2,184, Rust 2,776, Go 11,468 (idle 5,412).
  In the 15 s stability phase Quill sustained 112,301.8 rps, p99 0.1226 ms, 0
  errors, RSS flat 3,836→3,836 kB; C 102,477.4, Rust 114,174.6, Go 73,168.4
  (RSS +228 kB). Slow-client probe: Quill answered in 0.0 s (detection 0.503 /
  2.001 s), Go 0.001 s; C and Rust timed out at 1.502 s. With 16 slow
  connections Quill served 29,051.1 rps vs clean 29,227.8 (p99 ratio 1.06, 0
  errors), Go 28,417.2 vs 27,567.0; C/Rust collapsed to 4.0 rps with 8 errors.
- **Generated project (16×24 = 384 functions, 17 files per implementation,
  2 reps):** build/run/binary/build RSS — Quill 199.6 ms / 0.667 ms /
  191,272 B / 86,100 kB; C 1,457.9 / 0.593 / 130,736 B / 40,280 kB; Rust
  1,278.2 / 0.714 / 4,633,704 B / 135,544 kB; Go 209.0 / 0.946 / 2,510,710 B /
  82,860 kB. All four printed checksum `405181561243`.

Against phase 15, Quill's app medians moved 1.00–1.08× on the processor,
0.98–1.05× on the CLI and 0.97–1.02× on HTTP throughput (compile 0.96–0.98×),
within noise, with 34/34 equivalence checks and zero HTTP errors; Quill's HTTP
lead changed from 3/9 to 2/9 (`health_c8` flipped to a 0.2% Rust lead).

### Evidence and validation

Published evidence (each with a `.sha256` sidecar; the app JSON is
byte-identical to `bench_latest.json`):

- `bench/suite/results/phase16.json` —
  `d2026d93d4dc94d52a4ab722ffbc4621dad75222ffa0d72ca3ed7e8a23c6c3ff`
- `bench/blood/results/phase16.json` —
  `30df2de08f070fabc58cec13ce3410ffc009b04472da6a673c86a4913077d029`
- `apps/bench/results/bench_phase16.json` —
  `462206f0fbca1c32d3c7b6369a8f563bd52b2244d45234e0be6dcb080ba2c887`
- `bench/agent/results/phase16.json` —
  `c6d8db1b260261813cf1a60e2fa0267f9eb07687c1e941a10492c3de2879b2b7`

The full `scripts/validate.sh` on `92fc39e` passed with exit 0 (`VALIDATION
OK`): 30 PASS stages, `cargo test --release` 172 passed + 1 doc test, Quill
tests 35 passed/0 failed (3 informational skips), GCC/Clang
ASan+UBSan+LSan, TSan, app security 39/39 and functional 343/343, security
build regressions 231/231, SSG 133/133 and 208/208, build cache 31 checks,
fuzzing (20,000 frontend cases + 100,000 runtime iterations), 17/17 mutations
detected, Windows cross-compile + Wine smoke, tooling tests, benchmark-harness
self-check and agent harness selftest. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) and report §17.

**Limits.** Same single host/toolchain and no formal safety proof; the RC
model is unchanged (atomic refcounts, no GC or `Weak[T]`); concurrent mutation
of a shared object is unsupported; Go's JSON parser is not strict. Quill does
not establish general superiority: Blood wins `json_rt`, `scalar_neg_div` and
`scalar_branch`; C wins `containers`; Go wins `mem_rc` and `scalar_mul_mod`;
Rust wins `scalar_branch`, the JSON processor and CLI 100k and is slightly
ahead in sustained HTTP; Quill's compile times are slower than C/Rust/Go on
microbenchmarks and slower than C/Go on the apps; HTTP p99 at concurrency 32 is
worse than C/Rust and the 64-worker pool only absorbs up to 63 slow clients.
`full` app profile still missing (1M records, 15 rounds) and the `medium` run
was noisy (median loadavg1 3.6, 65–98 °C). The scripted agent evaluation is not
a real-LLM benchmark. Platform scope is unchanged: Arch/CachyOS x86_64 primary;
macOS unvalidated; Windows cross+Wine only; Alpine/musl and aarch64 partial.

## Update 2026-12-30 — phase 15 (historical): final clean benchmarks, 15-point hardening and app matrix

Phase-15 update (superseded by phase 16 above). Phase-15 final evidence. All
three final runs (5-language suite, Blood 0.0.26
and real apps) were measured on a clean tree at HEAD `52f6bf4` (`git_tree`
`14ddcf9c2455f3eb1b822b01ba6ddaadba101f8a`, `worktree_sha256`
`4df7399c4421e2916f10bd886cbd9bf3fe86779a143940e4f512ecf012b944a6`,
`worktree_dirty=false`, same hash before and after the app run). `8fb4b03`
contains the phase-15 code; `52f6bf4` only records the actual runtime-only LTO
flags in benchmark metadata. Phase-14/15 runtime, compiler and cache details
remain in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §14–§16.

- **Runtime and JSON memory:** key/short-value interning and a bounded string
  intern table, immortal ASCII single-character strings, 4-slot inline JSON
  arrays, a split-token cache, a 32-byte string pool class and revised growth
  factors. The JSON processor keeps byte-identical output while cutting 100k
  peak RSS to ~98 MB, and the `str_ops` suite peak RSS falls from 4,120 to
  3,096 KiB.
- **Compiler and incremental builds:** lexer/transform/HIR fast paths, split
  per-module C emission, parallel runtime/module compilation and a private
  user-local SHA-256 build cache (`$XDG_CACHE_HOME/quill/cc-v1`, 0700/0600,
  symlink checks, atomic publish, fallback to normal compilation). `QUILL_TIME=1`
  prints `cache_hits X / N hit`; the cache has no size cap or LRU eviction.
- **Backend and cycles:** Unix now prefers Clang and uses runtime-only ThinLTO
  (`-flto=thin` with Clang, `-flto` with GCC; portable `-O3 -DNDEBUG`, no
  `--native`). Indirect `Json` cycles are rejected in release; indirect
  built-in `QArr`/`QMap` cycles are guarded opt-in with
  `q_cycle_check_set(true)` (direct self-insertion is always rejected). The RC
  model is unchanged: atomic refcounts, no GC or `Weak[T]`.
- **HTTP slow clients and concurrency:** per-request 2 s deadline with 500 ms
  inactivity timeout and a fixed pool of 64 blocking workers; TSan and
  `tests/concurrency/thread_pools.c` cover concurrent shared read access and
  TLS cleanup.
- **Harness and platform:** paired-bootstrap statistics, randomized balanced
  order, thermal gates/cooling pauses and continuous load/temperature
  monitors; `apps/bench/run_bench.py` profiles `quick|medium|full`; Windows
  cross + Wine smoke includes the RT-02 release cycle test on x86_64 and x86.
  Published reports omit `hostname`/`boot_id`/`uptime_s` and record in-tree
  paths relative to the repository root.

### Benchmarks on the development host

Measured on **Intel Core i5-11400H, 16 GiB RAM, CachyOS Linux x86_64, kernel
7.3.10-2-ai-hw, glibc 2.44, gcc 16.2.1, clang 23.1.5, Rust 1.99.1, Go 1.27.4,
Python 3.14.10, Blood 0.0.26 with clang 22.1.8**. Microbenchmarks used CPU 2
pinned, 15 rounds and 3 warmups (seed 20261230), thermal gate 95 °C and cooling
below 80 °C; stdout matched on every workload. Quill uses its portable
`--release` target (`clang -std=c11 -O3 -DNDEBUG`, runtime-only `-flto=thin`, no
`--native`); Blood uses its default release target and Clang 22.1.8. Package
temperatures were 67–95 °C in the suite and 59–93 °C in Blood (governor
`powersave`).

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
(1.00×) overlap and are within noise; clear Quill wins are `mem_rc`,
`containers`, `str_ops`, `scalar_mod_var` and `scalar_mul_mod`, while Blood
clearly wins `json_rt` (0.74×), `scalar_neg_div` (0.77×) and `scalar_branch`
(0.97×). Quill used equal or less peak RSS on all 10 workloads (1816–3096 KiB
vs 1816–3320). Quill binaries were 16,248–56,720 bytes vs Blood
104,688–223,096 bytes. Blood builds were faster on `json_rt` only (292.8 ms vs
311.9 ms); Quill was faster on the other 9 (94.2–221.2 ms vs 208.1–268.6 ms).
Full CIs, IQRs and temperatures are in
[docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) §16.2 and
`bench/blood/results/phase15.json`.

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

Quill had the lowest median on 6/10 workloads (startup, scalar, str_ops,
json_rt, scalar_mod_var and, by 0.03 ms with overlapping CIs, scalar_neg_div).
It lost `containers` to C/C++, `mem_rc` to Go and Rust, `scalar_mul_mod` to
Go/C++ (0.4% behind C) and `scalar_branch` to Rust/C; it beat Rust on 8/10
workloads. Peak RSS was 1816–3096 KiB (C 2044–4120, C++ 4072–6668, Rust
2576–3820, Go 1784–8308). Quill binaries were 16,248–56,720 bytes vs C
15,984–20,776, C++ 16,176–40,848, Rust 4.54–4.58 MB and Go 2.41–4.02 MB.
Quill warm compile medians were 94.3–311.3 ms, faster than C++ (266.9–539.0 ms)
on 9/10 and slower than C (42.1–79.3 ms), Rust (41.4–175.1 ms) and Go
(22.6–26.5 ms). Full CIs and IQRs are in report §16.3 and
`bench/suite/results/phase15.json`.

### Real application benchmarks

Three complete apps (JSON processor, notes CLI, HTTP server) and a generated
16×24 multi-module project were built from source and compared across Quill,
C, Rust and Go with the `medium` profile: 7 interleaved rounds, 3 compile
repetitions, 3 large-dataset reps, 9 HTTP profiles, 15 s sustained load and a
99 °C thermal gate. All 34 equivalence, digest and zero-error checks matched,
all HTTP profiles and stability runs had zero errors, and all four servers
were alive after load. The heavier `full` profile was attempted first but
aborted cleanly at the thermal gate: 100.0 °C at 390.6 s, exit code 3, no JSON
written. The `medium`
run completed in 243.4 s on the clean tree; the start load gate released at
loadavg1 0.43, but the continuous monitor saw median 3.8 / max 7.99 loadavg and
65–97 °C (median 93 °C), so app absolute values are noisy.

Compilation from source (median ms, 3 reps, 95% CI unavailable / binary bytes):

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

Quill was faster than C and Go at every size and used less RSS than C and Go;
Rust remained 2.45× faster at 100k and 2.52× at 500k and used 1.73× less RSS at
100k. Quill's 500k 487,916 kB peak is below C 1,405,436 and Go 654,060, above
Rust 273,968.

- **CLI:** Quill was fastest at startup (0.395 ms, 1,896 kB vs C 0.432/1,984,
  Rust 0.527/2,736, Go 0.806/2,840) and faster than C and Go on every 10k and
  100k operation. Among 10k operations Quill beat Rust on 8/9 (only `stats`
  was 9.44 vs 9.42 ms); at 100k Rust won all 9 (e.g. `list` 101.15 vs Quill
  122.00, C 193.13, Go 273.24 ms). Quill's 100k RSS was ~60.2 MB (export
  63.8 MB) vs C 140–159 MB, Rust 111–118 MB and Go 102–113 MB.
- **HTTP:** Quill led median throughput on 3/9 profiles (`health_c8` 134,783,
  `health_c32` 129,471, `mixed_c32` 127,065 rps); C led `health_c1`, `mixed_c1`,
  `mixed_c8` and edged `echo_4k_c8` (113,413 vs Quill 113,030, Rust 105,950);
  Rust led `json_c8` and `echo_small_c8`. Every profile had 0 errors.
  Quill's p99 was higher at concurrency 32 (0.62 vs 0.30/0.31 ms for C/Rust on
  `health_c32`) and its server RSS after load was 3,848 kB (idle 2,956) vs C
  2,184, Rust 2,764 and Go 11,536 (idle 5,352, peak 12,784), reflecting the
  64-worker pool. In the 15 s stability phase (mixed, concurrency 8) Quill
  sustained 112,316 rps with 0 errors, p99 0.118 ms and flat RSS 3,848→3,848
  kB; C reached 112,984, Rust 118,550, Go 74,205 (p99 0.271 ms, RSS +588 kB).
  In the slow-client probe Quill (0.0 s; detection 0.504 s idle / 2.001 s
  trickle) and Go (0.001 s) answered the fast request during 4 stalled
  connections; C and Rust timed out at 1.502 s. With 16 slow connections in
  the mixed load, Quill served 27,844 rps with 0 errors (clean 27,600), Go
  27,345, while C/Rust collapsed to 4 rps with 8 errors.
- **Generated project (16×24 = 384 functions, 17 files per implementation,
  2 reps):** build/run/binary — Quill 303.5 ms / 0.589 ms / 191,272 B, C
  1,433.5 / 0.637 / 130,736 B, Rust 1,262.6 / 0.706 / 4,633,704 B, Go 204.0 /
  0.955 / 2,510,710 B; common stdout checksum `405181561243`.

Full app tables are in [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md)
§16.4 and `apps/bench/results/bench_phase15.json`
(`apps/bench/results/bench_latest.json`, plus `.sha256` sidecars). Raw
microbenchmark evidence: `bench/blood/results/phase15.json` and
`bench/suite/results/phase15.json`. The published app JSON was redacted after
the run (removed `hostname`, `boot_id`, `uptime_s` and made the in-tree Quill
path relative; measurements, order and hashes unchanged; noted in `meta.notes`)
because it was produced by the pre-redaction harness; the current harness omits
those fields itself and `scripts/test_bench_harness.py` checks it.

**Limits.** This is one host and one toolchain; there is no formal safety
proof; concurrent mutation of a shared object is unsupported; macOS was not
executed; other Linux distributions and architectures have partial emulated
validation only; native Windows was not validated; Go's JSON parser is not
strict. These results do not establish general superiority over Rust, Blood, C
or Go: Rust is faster on the JSON processor, CLI 100k operations and slightly
faster on `scalar_branch`, and uses less RSS on the processor, CLI and
`mem_rc`; Blood wins `json_rt`, `scalar_neg_div` and `scalar_branch`; C/C++ win
`containers`; C and Go edge `scalar_mul_mod`; Quill's compile times are slower
than C and Go and its HTTP p99 at concurrency 32 is worse than C/Rust; the
64-worker pool only absorbs up to 63 concurrent slow clients. The `full` app
profile is still missing (blocked by the thermal gate), and the `medium` run's
continuous loadavg monitor was high after the gate (median 3.8 / max 7.99), so
app absolute times are noisy. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for the exact platform
scope.

### Validation

The full `scripts/validate.sh` run on the phase-15 code (`8fb4b03`) passed with
exit 0: 29 PASS stages, 162 Rust tests, 35 passed/0 failed Quill tests (3
informational skips), GCC/Clang ASan+UBSan+LSan, TSan, app security 39/39 and
functional 343/343, SSG 133 + 208 checks, build cache 31 checks, fuzzing
(20,000 frontend cases, 100,000 runtime iterations), 17/17 mutations detected,
Windows cross-compile + Wine smoke (x86_64 and x86, including RT-02 release
cycle checks), and benchmarks. `52f6bf4` changed only LTO metadata/help; the
release compiler was rebuilt and `scripts/test_bench_harness.py` passed.
See [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) and report §16.

## Update 2026-12-30 — phase 13 (historical): fair scalar policy, 15 rounds, faster processor and interleaved apps

Phase-13 update (superseded by phase 15 above). The microbenchmark and app evidence was measured on HEAD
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
`--release` (`-O3 -DNDEBUG`; runtime-only LTO: `-flto=thin` with Clang, `-flto`
with GCC), `--native` (`-march=native`, tunes for the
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

Per-subcommand help is available as `quill <cmd> --help` or `quill help <cmd>`;
`quill --help` prints the full listing.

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
- In release (`-O3 -DNDEBUG`, runtime-only LTO) `gcc`/`clang` can inline and
  optimize the generated C. In debug/`check`, extra checks and hints are active.
- Array bounds, division, map keys, `requires`/`ensures` and non-exhaustive
  `match` fail with a clear panic instead of corrupting memory.
- Benchmarks live in `bench/` (`bench/run.sh`, `bench/suite/run.py`,
  `bench/blood/run.py`, `bench/suite/rc_overhead.py`). On the development host
  (Intel Core i5-11400H, CachyOS Linux x86_64, glibc 2.44; 2026-12-30, 15
  rounds, randomized balanced order, CPU 2 pinned, 10 workloads, Clang 23.1.5)
  Quill's median beat Rust 1.99.1 on 8/10 microbenchmarks (it loses `mem_rc`
  and `scalar_branch`) and Blood 0.0.26 on 6/10 (`startup`/`scalar` overlap
  within noise; Blood was marginally lower on `scalar` and clearly won
  `json_rt`, `scalar_neg_div` and `scalar_branch`). On the
  `medium` real-app profile Rust was faster on the JSON processor (2.5× at
  500k) and CLI 100k, while Quill led median HTTP throughput on 3/9 profiles
  (`health_c8`, `health_c32`, `mixed_c32`) and used 3,848 kB after load versus
  Rust's 2,764 kB and Go's 11,536 kB. These are one-host measurements, not a
  general superiority claim; the `full` app profile was blocked by the thermal
  gate, and outside this hardware/system Quill is experimental. See
  [docs/PERFORMANCE_REPORT.md](docs/PERFORMANCE_REPORT.md) for method, full
  tables and caveats.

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
run on phase-16 `92fc39e` passed with exit 0: all 30 PASS stages, 172 Rust
tests + 1 doc test, 35 passed/0 failed Quill tests (3 informational skips),
GCC/Clang ASan+UBSan+LSan, TSan, app security 39/39 and functional 343/343,
security build regressions 231/231, SSG 133/133 + 208/208 checks, build cache
31 checks, fuzzing (20,000 frontend cases, 100,000 runtime iterations), 17/17
mutations detected, Windows cross-compile + Wine smoke (x86_64 and x86,
including RT-02 release cycle checks), tooling tests, benchmark-harness
self-check, agent harness selftest and benchmarks. See
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md), report §17 and
[docs/AI_FIRST_CONTRACT.md](docs/AI_FIRST_CONTRACT.md).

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
