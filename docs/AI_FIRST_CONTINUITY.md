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
  `Weak`), portable `--release` (`-O3 -DNDEBUG`, runtime-only LTO, no
  `--native`), compiler remains zero-dependency Rust, generated runtime is C11,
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
  `quill_symbols`, `quill_ast`, `quill_format`, `quill_skills`), workspace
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
  `AGENTS.md`, bundled skills, `src/mcp.rs` with 7 read-only tools).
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
- [ ] Phase-16 clean-tree benchmarks vs phase 15 (`52f6bf4`/`f24357e`), Rust
  and Blood; measure agent cost honestly (context bytes, tool calls, output
  bytes).
- [ ] Update README/performance docs/evidence, commit and publish to `main`,
  verify remote.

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
  `src/mcp.rs`, harness in `bench/agent/`, docs, regressions). Final review
  and phase-16 benchmarks follow this commit.

## Open risks / not yet verified

- The scripted agent eval is not a real-model benchmark (no LLM/API access);
  it only proves the CLI contract and fixtures work under a known-good policy.
- Phase-16 benchmarks are pending; do not claim superiority over phase 15, Rust
  or Blood until clean-tree evidence exists.
- Evidence JSON sidecars: if `apps/bench/results/bench_phase15.json` changes,
  regenerate `bench_phase15.json.sha256` and copies; do not mutate the phase-15
  baseline retroactively.
- Known limits: incremental cache has no eviction/size cap; cross-module LTO
  gap (~5% SSG) accepted; `json_rt` with Clang loses to Blood for an
  uninvestigated reason; no WAN latency evidence; >=64 slow HTTP connections
  exhaust the pool; no native macOS/Windows or 1M-record/15-round app evidence;
  `validate.sh --fast` exits 77 due to expected skips.
