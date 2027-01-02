# Quill AI-first continuity log

> Persistent working record for the AI-first evolution requested on 2026-12-30.
> Update this file after every phase (findings, decisions, progress, pending work,
> verification evidence) so a later session can resume without repeating work.

## Objective

Evolve Quill into a genuinely AI-first language/toolchain (inspired by the
agent-facing discipline of `vercel-labs/zerolang`, not by copying its
machine-code model), while preserving every prior capability, safety property,
portability constraint, benchmark win and the reference-counting model.

Acceptance bar from the user:

1. Analyze Zero and decide what can be transplanted without compromising Quill.
2. Build the AI-first mutation with parallel swarms.
3. Red-team the mutation with a second swarm; fix findings with a third swarm.
4. Review and benchmark this phase against the previous phase, Rust and Blood.
5. If Quill loses on any axis versus the previous phase, iterate until it is
   AI-first and at least matches or improves its prior capabilities.
6. Keep continuity across sessions in this file and in versioned evidence.

## Baseline (before AI-first mutation)

- Checkout: `quill-hardened`, branch `publish/phase11`, HEAD
  `f24357e39adb557f8c76dd713ef29177ed76dd14` (published to `main`).
- Prior code commit: `8fb4b03` (phase-15 hardening) + `52f6bf4` (LTO metadata).
- Baseline evidence (clean tree `52f6bf4` / worktree hash
  `4df7399c4421e2916f10bd886cbd9bf3fe86779a143940e4f512ecf012b944a6`):
  - `bench/suite/results/phase15.json`
    (`4ef7f1166a9adb1ccdbcdac39270339cf867212fca524680da319aae9f867c7e`)
  - `bench/blood/results/phase15.json`
    (`5f2040e5bfd376180d8b8a42f8426458723a29dac9a574a42ceb71e476224e23`)
  - `apps/bench/results/bench_phase15.json` + `.sha256`
    (`73f40568fc7ee4e7c15df7eafafa44aa553c3b3861012648aae0e1d779cf266a`)
- Baseline microbenchmark medians (ms, Quill / Blood / Rust):
  - startup 0.295 / 0.282 / 0.405; scalar 74.315 / 74.097 / 173.324;
    mem_rc 7.454 / 16.368 / 5.707; containers 20.579 / 22.375 / 38.332;
    str_ops 0.918 / 1.093 / 1.225; json_rt 6.748 / 4.940 / 8.228.
- Baseline apps `medium` (published with high-load warning): JSON processor
  100k Q 182.91 ms / 97,964 kB vs Rust 2.45x faster / 56,624 kB; CLI startup
  Q 0.395 ms / 1,896 kB; HTTP Quill leads 3/9 scenarios; slow-client with 16
  slow connections Q 27,843.8 rps / 0 errors vs C and Rust 4.0 rps / 8 errors;
  project 16x24 Q 303.5 ms / 0.589 s / 191,272 B / 105,008 kB / checksum
  `405181561243`.
- Baseline constraints: RC memory model unchanged (atomic refcounts, no GC, no
  `Weak`), portable `--release` (`-O3 -DNDEBUG`, clang ThinLTO across runtime
  and user modules, gcc runtime-only `-flto`, no `--native`), compiler remains
  zero-dependency Rust, generated runtime is C11,
  no new third-party dependencies, public evidence must be sanitized (no
  hostname/boot_id/uptime/personal absolute paths, no binaries/pycache).
- Host/tooling limits: Arch/CachyOS x86_64, power-saver governor, no CPU
  isolation, variable load/temperature; no native macOS/Windows, no Docker or
  root (Wine, cross-compile and QEMU only); Blood 0.0.26 requires
  `BLOOD_CC=/usr/lib/llvm22/bin/clang`.

## Zero reference snapshot

- Upstream: `vercel-labs/zerolang` commit
  `50ce5667aef61d25978751c3714206f6066e248a` (2026-12-30, Apache-2.0;
  concepts studied, no code or artifact copied).
- Model: direct authored machine code with a fail-closed verifier, verified
  routine catalog, intent.md + frozen tests, receipts, isolated execution,
  read-only MCP server, agent skills and preregistered agent gate benchmarks.
- Adopted ideas (not the machine-code model): deterministic compact JSON,
  stable exit codes, error codes with direct fixes, explicit limits, read-only
  MCP tools, an embedded skill that points to commands, and offline scripted
  evaluation with negative controls.

## Constraints and non-goals

- Do not change the RC model, language semantics by fiat, or existing CLI/JSON
  meanings. Add fields/tools; do not silently repurpose existing ones.
- No new crate dependencies. Standard library + existing runtime only.
- Preserve portability, security checks and all validation stages.
- Do not commit binaries, `__pycache__`, benchmark scratch data, or local paths.
- Never claim general superiority from one host/toolchain; evidence must be
  reproducible, clean-tree, and honest about losses.
- Swarm capacity is 3 concurrent subagents; run sequential waves of 3.

## Decisions

- 2026-12-30: Keep Zero's machine-code model out of Quill; Quill remains a
  source language compiled to C11 with its RC runtime and safety checks. Borrow
  the agent-facing contract, MCP, skills, context/authoring ergonomics and eval
  discipline.
- 2026-12-30: Normative contract in `docs/AI_FIRST_CONTRACT.md`; exit codes
  0/1/2; schemas `quill-context/1`, `quill-diagnostics/1`, `quill-symbols/1`,
  `quill-ast/1`, `quill-fmt/1`, `quill-test/1`, `quill-skills/1`; additive
  fields only.
- 2026-12-30: MCP server is strictly read-only, line-delimited JSON-RPC 2.0 on
  stdio, 7 tools (`quill_context`, `quill_check`, `quill_verify`,
  `quill_symbols`, `quill_ast`, `quill_format`, `quill_skills`; extended to 9
  with `quill_dependencies` and `quill_impact` in phase 18), workspace
  confinement (no absolute paths, `..`, NUL or symlink escapes), 4 MiB request
  / 1 MiB line limits, deterministic JSON, no subprocess/network/writes.
- 2026-12-30: Skill bundle embedded at build time via `include_str!` from
  `skills/quill/SKILL.md` and `references/{cli,mcp,errors,testing,projects}.md`;
  `quill new` also writes a project `AGENTS.md` with the basic loop.
- 2026-12-31: Unified project root/entry resolution: `resolve_entry` returns a
  lexical absolute entry plus `entry_project_root` (walks up to `quill.toml`,
  no depth cap); `relative_path` never returns absolute paths; builds,
  diagnostics, context, symbols, verify, fmt and test relativize against the
  project root.
- 2026-12-31: Per-subcommand flag allowlist (`parse_flags`); unsupported or
  unknown flags exit 2. Only `run` forwards program args after `--`.
- 2026-12-31: `fmt` only touches `.quill`, validates syntax before writing, and
  emits `quill-diagnostics/1` NDJSON on parse failure with `--json`; MCP
  `quill_format` matches the same rejection rules.
- 2026-12-31: Agent evaluation is offline/scripted (`bench/agent/`), labelled
  `scripted-deterministic-not-an-llm`, budgets preregistered in
  `manifest.json`, and pinned by SHA-256 to `tasks.json`; reports record
  provenance (git commit, clean-tree status, sanitized toolchain/environment,
  build flags) and reject absolute paths.
- 2026-12-31: Closing the red-team findings: only a regular `quill.toml`
  anchors project-root discovery; an anchor reached through a symlink that
  lives inside the canonical working directory but resolves outside it is
  ignored (confinement stays on the working directory); manifest metadata is
  read from a single handle (no symlink follow, no FIFO block, no TOCTOU);
  `relative_path` lexically normalizes first and never emits `..` or absolute
  paths; source/fmt/build rejection messages report workspace-relative paths.
  Top-level aliases to a real project outside the working directory still
  build into `real/.quill`.
- 2026-12-31: Continuity record lives in this file, not in session memory only.

## Progress

- [x] Baseline identified and published (`f24357e`).
- [x] Zero analyzed; concepts recorded above.
- [x] AI-first contract implemented and documented (`docs/AI_FIRST_CONTRACT.md`,
  `AGENTS.md`, bundled skills, `src/mcp.rs` with 7 read-only tools, extended
  to 9 in phase 18).
- [x] CLI hardening: unified root, allowlists, `fmt`, `new ""` rejection,
  `clean` failure exit, `run --` forwarding, English lint hints, `AGENTS.md`
  generated by `new`; `docs/errors.md` covers 132/132 codes.
- [x] Regression tests added: 7 MCP tests, 2 unit tests for allowlist and
  relative paths, and CLI regressions in `scripts/test_tooling.sh`.
- [x] Agent evaluation harness: `bench/agent/{run_eval.py,oracle.py,selftest.py,
  manifest.json,tasks.json,README.md,fixtures/}`; selftest passes (4 tasks,
  9 fixture files); provenance, clean-tree gate, tasks hash, absolute-path
  scanner and README updated; harness self-check added to `scripts/validate.sh`.
- [x] Earlier manual MCP red-team observations: symlinked import inside the
  same project root is acceptable because canonicalization plus
  `path_within_root` still rejects escapes; CRLF exactness fixed with
  `hard=cap+1` and a test.
- [x] Full `cargo test --release` (171 passed) and full
  `./scripts/validate.sh` (30/30 PASS, exit 0) after the latest changes.
- [x] Swarm 3 read-only red-team completed: found a project-anchor bypass
  through a symlinked subdirectory whose target holds `quill.toml`
  (`context`/`fmt`/`build`/`run`/`test`), a `../outside/main.quill` leak in
  `relative_path` for symlink+`..`, a `manifest_meta` TOCTOU plus FIFO block,
  weak MCP tests (fixture version equal to the default), harness
  `diag_matches` accepting suffix paths, hardcoded `native:false` provenance,
  `Path(rel)` before the type check in `selftest.py`, and stale
  CLI/projects/README documentation. All fixed in `40311ce` and this commit;
  Cycle 8 in `scripts/security_build_regression.sh` adds 12 checks and 3 new
  unit assertions cover anchoring, `link/..` relativization and MCP identity.
- [x] Scripted evaluation on clean `40311ce`:
  `PASS 4/4 pass@1=1.000 tool_calls=17 output_bytes=3321 unsafe_mutations=0`,
  all gates true, `tree_clean=true`, provenance commit
  `40311ce11653236f4609e67b4e92c79c5dd2646c`, quill sha256
  `552f45f9e70ae72c84287b5fe90d7446ab4e8c50fc33fa303243a4bb1d49a172`.
- [x] Full `scripts/validate.sh` on `40311ce`: 30/30 PASS, exit 0 (171 Rust
  tests, 39/39 and 343/343 apps checks). After this fix: full validation
  again 30/30 PASS, exit 0, 172 Rust tests + 1 doc test, security build
  regressions 231/231, tooling tests PASS, SSG 208/208.
- [x] Phase-16 clean-tree benchmarks vs phase 15 (`52f6bf4`/`f24357e`), Rust
  and Blood, and scripted agent evaluation on `92fc39e`
  (`git_tree` `b9d934651c6c73459c93c4691d9075727507ef37`, `worktree_sha256`
  `f6eac031139876c89e4003e23c90f5de01818f68d61af9cb4bb2dbbeeb6fb476`,
  `worktree_dirty=false`):
  - `bench/suite/results/phase16.json`
    (`d2026d93d4dc94d52a4ab722ffbc4621dad75222ffa0d72ca3ed7e8a23c6c3ff`):
    Quill ratios 0.99–1.02× vs phase 15, no win/loss change; lowest median
    6/10; RSS 1816–3096 KiB; warm compile 94.7–311.3 ms (beats C++ 10/10,
    slower than C/Rust/Go).
  - `bench/blood/results/phase16.json`
    (`30df2de08f070fabc58cec13ce3410ffc009b04472da6a673c86a4913077d029`):
    Quill lower median 6/10, ratios 0.95–1.06× vs phase 15; clear wins
    `mem_rc` 2.29×, `scalar_mod_var` 1.27×, `str_ops` 1.13×, `containers`
    1.08×; clear losses `json_rt` 0.73×, `scalar_neg_div` 0.77×,
    `scalar_branch` 0.98×; equal-or-less RSS on 10/10 (1816–3096 vs
    1816–3320 KiB); smaller binaries (16,248–56,720 B vs 104,688–223,096 B);
    builds faster 10/10 (92.04–311.39 ms vs 208.58–931.66 ms).
  - `apps/bench/results/bench_phase16.json` (identical to `bench_latest.json`;
    `462206f0fbca1c32d3c7b6369a8f563bd52b2244d45234e0be6dcb080ba2c887`):
    `medium` 248.440 s, 34/34 equivalence/digest/zero-error checks, 0 HTTP
    errors; app medians 0.97–1.08× vs phase 15 (compile 0.96–0.98×); Quill
    leads 2/9 HTTP profiles (`health_c32`, `mixed_c32`), Rust leads 5/9, C
    2/9; Rust still wins processor (2.50× at 100k, 2.44× at 500k) and CLI
    100k; Quill beats C/Go on processor and CLI 100k; 15 s stability Quill
    112,301.8 rps / p99 0.1226 / flat RSS vs Rust 114,174.6; 16 slow
    connections: Quill 29,051.1 vs 29,227.8 clean rps / 0 errors, Go 28,417.2
    vs 27,567.0 / 0 errors, C/Rust 4.0 rps / 8 errors; generated project
    checksum `405181561243`; `full` profile still missing (high load/temps:
    loadavg1 median 3.6, 65–98 °C).
  - `bench/agent/results/phase16.json`
    (`c6d8db1b260261813cf1a60e2fa0267f9eb07687c1e941a10492c3de2879b2b7`):
    `PASS 4/4 pass@1=1.000 tool_calls=17 output_bytes=3321
    unsafe_mutations=0`, all gates true, `tree_clean=true`,
    `dirty_entries=0`, solver `scripted-deterministic-not-an-llm`; not a
    real-LLM benchmark.
  - Full `scripts/validate.sh` on `92fc39e`: 30/30 PASS, exit 0
    (`VALIDATION OK`), 172 Rust tests + 1 doc test, app security 39/39 and
    functional 343/343, build regressions 231/231, SSG 133/133 + 208/208,
    tooling tests, benchmark-harness self-check and agent harness selftest.
- [x] Update README/performance docs/evidence and commit the phase-16 update
  for `main` (push and remote verification run immediately after this commit).
  Updated: `docs/PERFORMANCE_REPORT.md` §17, `docs/APP_BENCHMARK_MATRIX.md`,
  `README.md`, `bench/agent/README.md`, this log, evidence JSONs + `.sha256`
  sidecars for suite/blood/apps/agent. Phase-15 evidence untouched.

## Swarm log

- **Swarm 1 (analysis):** completed earlier; inputs were remain-read-only
  explorers covering Zero contracts/MCP/skills/gates and Quill CLI/JSON/
  diagnostics, symbols/LSP, tests/bench harness, security boundaries and
  docs/onboarding. Consolidated into `docs/AI_FIRST_CONTRACT.md`.
- **Swarm 2 (implementation):** completed earlier: contract, MCP, skills,
  docs, agent harness and initial CLI changes.
- **Post-wave hardening (this session):** unified root, allowlist, fmt
  validation, argument forwarding, tests, provenance and sanitization.
- **Swarm 3 (red-team):** completed, read-only, 2 reviewers (a third slot was
  rate-limited: `Subagent limit reached: 10 new subagents for each user
  message`). Findings and fixes are listed under Progress.
- **Swarm 4 (fixes):** authored directly by the main agent with disjoint file
  ownership per change (paths/confinement in `src/main.rs`, MCP tests in
  `src/mcp.rs`, harness in `bench/agent/`, docs, regressions), committed in
  `40311ce` and completed with the anchor/manifest hardening in `92fc39e`.
  Full validation, scripted evaluation and clean-tree phase-16 benchmarks
  followed on `92fc39e`; evidence and docs are recorded in the phase-16
  commit immediately after it.

## Open risks / not yet verified

- The scripted agent eval is not a real-model benchmark (no LLM/API access);
  it only proves the CLI contract and fixtures work under a known-good policy.
- Phase-16 evidence is on one host/toolchain, with the `powersave` governor and
  no CPU isolation. Absolute app values are noisy (loadavg1 median 3.6, 65–98
  °C) and the `full` app profile remains missing (thermal gate; no 1M records,
  15 app rounds or 15 compile reps).
- Quill still loses specific benchmarks and must not be claimed generally
  superior: Blood wins `json_rt`, `scalar_neg_div` and `scalar_branch`; C/C++
  win `containers`; Go/Rust win `mem_rc`; Go/C++ win `scalar_mul_mod`;
  Rust/C win `scalar_branch`; Rust wins the JSON processor, CLI 100k and is
  slightly ahead in sustained HTTP. Quill's compile times are slower than
  C/Rust/Go on microbenchmarks and than C/Go on apps; HTTP p99 at c32 is worse
  than C/Rust; the 64-worker pool exhausts at >=64 slow clients.
- Evidence JSON sidecars: if `apps/bench/results/bench_phase15.json` changes,
  regenerate `bench_phase15.json.sha256` and copies; do not mutate the phase-15
  baseline retroactively. Phase-16 app JSON keeps an ephemeral
  `/tmp/quill/qbench_cli_*` stdout from the export harness (as in phase 15);
  no `/home` or `/tmp/orlon` paths were added.
- Known limits: incremental cache has no eviction/size cap; cross-module LTO
  gap (~5% SSG) accepted; `json_rt` with Clang loses to Blood for an
  uninvestigated reason; no WAN latency evidence; no native macOS/Windows or
  Alpine/aarch64 native validation; `validate.sh --fast` exits 77 due to
  expected skips.

## Phase 17 (complete)

Fronts: compiler/MCP security, RC/runtime, performance, compiler/codegen,
AI-first ecosystem with a real DeepSeek model benchmark, test infrastructure,
concurrency, modules/dependencies, stability, DX and production apps. Work was
organised in swarm waves of at most 3 concurrent subagents (5 of 10 new
subagents used in the initial waves, followed by direct work and clean-tree
benchmark runs).

- [x] Phase 17 analysis wave (wave 1): security audit returned 11 findings
  (fmt TOCTOU, import confinement TOCTOU, MCP resolve/read TOCTOU, FIFOs and
  oversized files, hardlinks, `.quill` race, object-cache TOCTOU/predictable
  temp names, runtime atomic-write temp permissions, LSP workspace root/URI
  validation/overlay orphans, runtime `stat` following symlinks, NUL in
  `QStr` paths). AI-first/tooling analysis listed missing LSP navigation,
  structured fixes, MCP search, cache pruning, path-based module identity
  (semantic change, not adopted), packages/dependency lockfile, deeper
  incremental compilation, `quill test` timeout/filter, CI gaps and the missing
  real LLM harness. A performance/RC/codegen analysis is still running.
- [x] Real-model evaluation harness (separate from `quill-agent-eval/1`):
  `bench/llm/manifest.json` (schema `quill-agent-llm-eval/1`, preregistered
  `deepseek/deepseek-v4-flash` and `deepseek/deepseek-v4.1-flash-1214`, budgets
  8 requests / 12 tool calls / 32768 output bytes per task, 2048 tokens per
  request, 60 s timeouts, 2 retries, 0.25 USD per run),
  `bench/llm/run_eval.py` (stdlib-only OpenAI-compatible loop, allowlisted
  `run_quill`/`write_file` tools, no shell, per-request pessimistic USD
  reservation, sanitized report schema `quill-agent-llm-result/1`, gates for
  harness validity with measured-not-gated `pass@1`),
  `bench/llm/selftest.py` (local stub server + stub Quill: happy path, 429
  retry, pre-request budget stop, path-escape/unknown-tool rejection, missing
  key, redaction) and `bench/llm/README.md`. Offline selftest passes; free
  `--dry-run` against the AI Gateway catalogue resolves both DeepSeek models
  and prices without chat calls. No paid generation has been run yet.
- [x] Wave 2 (implementation, two subagents plus direct review):
  - **Security / confinement:** sources, imports, manifest metadata, context
    listing and MCP reads now go through a single-open helper on Linux
    (`O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC`, `fstat` regular/`nlink==1`/size cap,
    `/proc/self/fd` realpath confinement); non-Linux targets keep documented
    path pre-check TOCTOU windows (`shortcut:` in code). `fmt` reads through
    the helper and writes an exclusive sibling temp plus atomic rename,
    preserving permissions and rejecting symlink/hardlink/FIFO/oversize
    targets. Builds pin the `.quill` cache directory inode and reject
    symlink/FIFO/hard-linked runtime sources. Object cache `get` uses one
    no-follow descriptor with owner/private/`nlink==1`/128 MiB checks; `put`
    uses random-suffix exclusive temps with retries; opening prunes stale
    `.tmp.*` (>24 h) and oldest `.o` entries beyond 512 files or 256 MiB
    (best-effort, not a hard quota).
  - **LSP and tools:** workspace root from `rootUri` /
    `workspaceFolders[0].uri` / `rootPath` (implicit root anchored once at the
    first accepted document), strict `file://` parsing, canonical overlay
    keys, and new hover / definition / references / document symbols
    navigation over raw modules (re-parsed before monomorphization).
    Independent review found and the tree fixed: navigation used transformed
    programs, implicit root re-anchored per request, positions were Unicode
    scalar values instead of UTF-16 (now UTF-16 in hover/definition/words and
    diagnostic/lint ranges), Windows `file:///C:/` URIs kept a leading slash,
    and `didClose` dropped the overlay while a duplicate URI for the same
    canonical file remained open. Regression tests cover generics, emoji
    UTF-16 columns, duplicate canonical URIs and deleted-file close.
    `scripts/validate.sh --fast` now exits 77 with three expected skips and
    the meta-tests cover it; CI adds Linux GCC/Clang `--fast` matrices and a
    macOS native smoke job; `.github/workflows/full.yml` adds scheduled/manual
    full validation (YAML parsed locally; jobs not yet run on GitHub).
  - **Security regressions:** import confinement 27 checks and build
    regressions 241 checks passed on the working tree; `cargo test --release`
    reached 179 passed after the codegen test additions.
- [x] Wave 3 (performance / codegen, one subagent plus direct A/B):
  - JSON runtime: `qsb_i64` fast path for 0..9, single 256-byte escape table
    with signed-char-safe classification, parser value-cleanup bitmask with
    `q_ctz32`, and 16 inline object keys that promote to heap. Alternating A/B
    on the JSON workload: base 6.78 ms median / 6.68 p25, table+inline `optK`
    6.26 / 6.20, final `optL` 6.04 / 5.99 (min 5.89 vs 6.60). Two-digit itoa
    variant was slower and rejected.
  - Codegen: HIR peephole emits `q_json_kind(recv) == QJ_*` for
    `==`/`!=` against known type-name literals (either side), preserving
    evaluation order and falling back to `q_json_kind_name` for unknown
    literals; regression test covers all seven kinds, the fallback and
    GCC/Clang ASan+UBSan builds.
  - `rc==1` cycle-check guard was tested and **rejected**: the existing
    `runtime_rt02_cycle_release.c` fixture creates an indirect cycle with a
    raw C pointer where the array's RC is 1, so the guard would weaken a
    proven guarantee.
  - Not adopted after analysis/measurement: HTTP worker pool change 64→24–32
    (isolated probe looked better but mixed/slow-client cases need a full
    matrix; keep 64 and document exhaustion limit), JSON `has`+`get` fusion
    (would alter panic/line for missing keys for ~2% isolated gain),
    `scalar_branch`/neg-div tweaks and JSON parser scratch reuse (noise),
    path-based module identity and packages/lockfile (semantic/spec change),
    lint structured fixes and MCP search (documented future work).
- [x] Wave 4 (independent review and fixes): two read-only reviewers audited
  security/confinement and runtime/LSP/codegen. Runtime, JSON optimization and
  the `.kind()` peephole had no real bugs; both reviews found fixes, applied
  before commit:
  - Security/TOCTOU: `open_source_in_root` applies the canonical path
    confinement on non-Linux targets as well; `open_source_fd` opens sources
    with `O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC` (per-OS values for Linux/BSD/macOS);
    the object cache opens entries with `O_NONBLOCK` and has a planted-FIFO
    test proving `get` does not block; `/proc/self/fd` `(deleted)` detection
    checks the exact suffix without rejecting real files named `(deleted)`;
    `quill fmt` rejects read-only targets instead of replacing them via
    directory permissions. `security_import_regression.sh` now asserts the
    real hard-link diagnostic and runs the FIFO/hard-link cases through
    `quill run` without leaking external source (35 checks, 0 failed).
  - LSP: raw-module navigation, stable implicit root, UTF-16 positions and
    diagnostic/lint ranges, Windows URI conversion, duplicate-canonical
    overlay restore on `didClose`; `scripts/test_tooling.sh` covers generics
    in document symbols/definition, emoji column shifts, implicit-root
    rejection and duplicate/deleted overlay cleanup (passes).
  - `tests/stdlib_test.quill` uses 60 distinct short strings so the JSON
    parser intern-cache spill path is actually exercised (passes).
- [x] Docs updated: `docs/AI_FIRST_CONTRACT.md` §4.9 LSP, §5.1/§6 single-open
  and cache invariants, §8 separate opt-in real-model harness; `AGENTS.md`,
  `bench/agent/README.md`, `skills/quill/references/cli.md`.
- [x] Full validation, clean-tree benchmarks and real-model evaluation on
  `30b3e8462aa7e4fdc0ac3921ffe6d6b6e98e5237`:
  - `scripts/validate.sh` exited 0 (`VALIDATION OK`) with 32 unique PASS
    stages (no failing stage), `cargo test --release` 179 passed/0 failed,
    Quill tests 35 passed/0 failed/3 skipped, GCC/Clang
    ASan+UBSan+LSan, TSan, arithmetic panics, security runtime 133/133, SSG
    208/208, build 241/241, cache 31 checks, import confinement 35/35, apps
    security 39/39 and shared 343/343, Windows cross-compile + Wine smoke,
    tooling tests, agent/LLM self-checks, fuzzing (frontend test + 100,000
    runtime iterations, seed 12345), mutation 17/17 and 20 validation
    meta-tests. `validate.sh --fast` exits 77 with three expected skips.
  - Clean-tree evidence archived with `.sha256` sidecars: suite
    `bench/suite/results/phase17.json`
    (`b74a3a2ec44d1b79278370f652520529b3460baec63607a35f3e274b12db56a2`),
    Blood `bench/blood/results/phase17.json`
    (`e9dab465b0f164d9697dd1ec77585bb5b7bd1e968e14b3093947f1e929b4ddd0`),
    apps `apps/bench/results/bench_phase17.json` =
    `bench_latest.json`
    (`101456d766fb16fe56fa09d83566d8c707138b8dff2aa1490ceb9f101c9905b3`),
    scripted `bench/agent/results/phase17.json`
    (`058841024a036ab50cb194864f4ac720941d3eb5d6d3e11026f9f00688e01e24`)
    and real LLM
    `bench/llm/results/phase17-deepseek-v4.1-flash-1214.json`
    (`077f99760df7d10a10d27459a627337de17fe17c6f5e00e307cae3ca3ed64ddf`).
    Every benchmark ran with a clean tree at `30b3e84`; the evidence/docs
    commit is later and does not change the measured code.
  - Quill vs Blood 0.0.26: Quill wins 6/10 medians (startup, mem_rc 2.22×,
    containers, str_ops, scalar_mod_var 1.28×, scalar_mul_mod); `scalar` is a
    tie; Blood wins `json_rt` (0.86×), `scalar_neg_div` (0.77×) and
    `scalar_branch` (0.98×). Quill RSS is equal or lower on all 10 (1816–3096
    vs 1816–3320 KiB), binaries are smaller (16,248–56,720 vs
    104,688–223,096 B) and builds are faster on 9/10 (Blood is marginally
    faster on `json_rt`). Quill suite ratios p17/p16 are 0.854–1.031×.
  - Five-language suite: Quill wins 6/10 medians; C/C++ win `containers`,
    Go/Rust `mem_rc`, Go/C++ `scalar_mul_mod`, Rust/C `scalar_branch`. Quill
    warm compile is faster than C++ on 10/10 but slower than C/Rust/Go on
    10/10; it beats Rust on 8/10.
  - Apps `medium` took 250.746 s with 34/34 equivalence checks, source stable
    and no HTTP errors; monitor loadavg1 0.99–8.36, 65–97 °C, no thermal
    violation. Quill processor medians are 0.891–0.953× phase 16, CLI wins
    9/9 at 10k vs all and 9/9 at 100k vs C/Go (Rust wins 9/9 at 100k), HTTP
    leads 2/9 profiles (`health_c32`, `mixed_c32`) with worse c32 p99 than
    C/Rust, server RSS after load 3,848 kB with flat sustained RSS and
    slow-client recovery; 16 slow clients degrade Go and collapse C/Rust,
    while 64+ slow clients still exhaust Quill's pool. Source compile is
    1.025–1.038× slower than phase 16.
  - Scripted evaluation (`scripted-deterministic-not-an-llm`) passed 4/4
    tasks (`pass@1=1.000`, 17 calls, 3,321 output bytes, 0 unsafe mutations,
    11/11 gates true). Real LLM evaluation with
    `deepseek/deepseek-v4.1-flash-1214` passed 4/4 tasks with all 9 validity
    gates true, 14 requests, 17 tool calls, 631 output bytes, 12,863 prompt +
    1,479 completion tokens (3,840 cached), 14.014 s, **$0.00375395** against
    the $0.25 cap; report schema `quill-agent-llm-result/1`, manifest
    `quill-agent-llm-eval/1` (`sha256 f90c6116...`). `pass@1` is measured but
    not gated and the sample is tiny.
  - `deepseek/deepseek-v4-flash` was not measurable: 4/4 tasks returned
    `api_auth_403` before any request (0 requests/tokens/USD, only
    `no_api_errors` false), exit 1. This gateway access failure was **not
    archived**; OpenRouter also returned 401. No V4 Flash score exists.
- [x] Docs updated: `docs/PERFORMANCE_REPORT.md` §18, README phase-17 section
  (phase 16 marked historical), `docs/APP_BENCHMARK_MATRIX.md` phase-17
  current section (phase 16 historical), this continuity log, evidence
  sidecars, commit and push to `main`.

Accepted limits at close: no general superiority claim (Blood wins
`json_rt`, `scalar_neg_div`, `scalar_branch`; C `containers`; Go `mem_rc` and
`scalar_mul_mod`; Rust `scalar_branch`, JSON processor, CLI 100k and 5/9 HTTP
profiles); single noisy host, `full` app profile unmeasured, high `json_rt`
variance, open `scalar_branch` cause; cache pruning is best-effort, not a
hard quota; cross-module LTO gap (~5% SSG) accepted; 64-worker pool exhausts
at 64+ slow clients; no WAN or ≥64 slow-client evidence; LLM evidence is 4
fixtures × 1 sample at temperature 0/1M context and V4 Flash is blocked;
path-based module identity and packages/lockfile were not adopted
(semantic/spec changes); structured lint fixes and MCP search remain future
work; macOS and `full.yml` exist only as YAML (not run on GitHub Actions);
Windows is cross+Wine only; Alpine/musl and aarch64 are partial; no formal
safety proof and the RC model is unchanged; RC concurrency model unchanged.

Residual security/runtime limits from wave 1 that were not changed:
`q_write_file_atomic` still opens its sibling temp with default
`0666 & ~umask` and restores an existing destination's ownership/mode before
rename (the pre-rename interval can be wider than the destination); runtime
filesystem `stat` helpers follow symlinks by API design; `QStr` paths are
NUL-terminated at the runtime FFI boundary. These are documented limits, not
claims of a fix.

## Phase 18 (in progress)

- [x] Wave 2 (commit `8997b36`): cache entry sealing + cross-process lock +
  bounded pruning; `fmt` atomic writes through `dirfd`-relative rename
  rejecting swapped ancestors and changed targets; LSP rename; runtime tests
  for atomic write, JSON depth, NUL paths and TLS pools; build-cache and
  tooling tests.
- [x] Wave 3 (this tree): nonblocking net primitives (`set_nonblocking`,
  `poll_read`, `poll_write`, `try_send`, `try_recv`) and the HTTP server poll
  event loop; LSP contextual completion and `workspace/symbol`; MCP
  `quill_dependencies` / `quill_impact` and bounded load memoization; atomic
  `q_cycle_check_enabled`; tests and docs (contract, language reference,
  skills, test matrix, README).
- [x] `scripts/validate.sh --fast` on the wave-3 tree: 32 PASS stages, 0
  failing, 3 expected skips (fuzz/mutation/benchmarks), exit 77; `cargo test
  --release` 196 passed/0 failed; `quill test tests/` 36 passed/0 failed/3
  skipped.
- [ ] Full `scripts/validate.sh` (fuzz + mutation + benchmarks) on the
  committed tree.
- [x] Clean-tree benchmarks vs Rust / Blood 0.0.30 / Zero 0.21.2 / Rattle
  preview.4 at `e3c7398` (evidence in `bench/*/results/phase18.json` and
  `docs/PERFORMANCE_REPORT.md` §19): Quill lowest median 6/10 vs
  C/C++/Rust/Go, 5/10 vs Blood (tie `scalar`, `scalar_mul_mod`), 6/10 vs
  Rattle (lost `startup`, `mem_rc`, `containers`, narrow `str_ops`); lowest
  or equal RSS 10/10 vs C/C++/Rust/Go, less RSS than Rattle 0/10.
- [x] Blind AI-first evaluation (new context, repo path + rubric only):
  first run 5/5 (`quill new` 3 ms, first `quill run` 165 ms), error
  actionability 4/5, machine-readable fidelity 3/5, self-contained
  learnability 4/5, loop efficiency 4/5. Tasks passed: `hello, quill` +
  `sum=55` in 3 commands; `count_even(xs)` with 3 tests passed.
- [x] Fix blind-evaluation friction (phase 19): `quill test --json nope.quill`
  emits a `quill-test/1` failure row naming the missing path (exit 2);
  `quill test` builds against the project root so `import lib;` resolves
  `src/lib.quill` and `check`/`test` agree on missing imports (`E020` both);
  `quill fmt` prints `ok <file>` when nothing changes. Remaining: `check`
  still takes one file; `fmt` still only indents newlines (now truthful);
  `test --json` still counts files, not test functions (documented).
- [x] Re-run the blind evaluation after those fixes (new context, `fad43e1`):
  first run 5/5 (`quill new` 1 ms, `quill run` 147 ms), error actionability
  4/5, machine-readable fidelity 4/5, self-contained learnability 5/5, loop
  efficiency 4/5; task A and task B passed (4 commands to a passing
  `import lib;` test).
- [x] Phase-19 follow-up on the remaining evaluator friction: `ast --json`
  keeps the OS cause for unreadable files; `skills --json` reports unknown
  references/flags as `quill-skills/1` `ok:false` JSON (exit 2); bundled
  `cli`/`testing`/`language` references match the current behavior; tooling
  tests cover all three. `scripts/validate.sh --fast` passed on `3422502`
  with the 3 expected skips (exit 77). Remaining: `check` takes one file,
  `fmt` takes one file and only indents newlines, `context` omits modules
  unreachable from the entry, `test --json` counts files not test functions.
- [x] Memory/security follow-up on `442d99b`: `q_write_file_atomic` verifies
  destination uid/gid after `fchown` instead of silently accepting a changed
  owner; the Rust dirfd atomic writer fsyncs its temp before rename; `net`
  default-blocking vs nonblocking helpers and stale accepted-limit docs are
  synchronized. Full `scripts/validate.sh` passed with `VALIDATION OK`
  (exit 0), including fuzzing, mutation testing and benchmarks.
- [x] `quill-test/1` adds a top-level `tests` count of parsed `test_*`
  functions; `match` exhaustiveness docs now say static `E187`; validation log
  archived at `docs/evidence/validation_442d99b.log`; 5-language matrix
  re-measured on clean `a6007af` (`bench/suite/results/phase19.json`) and
  scripted agent eval re-run (`bench/agent/results/phase19.json`, 4/4).
