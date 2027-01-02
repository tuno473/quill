# AGENTS.md — working on the Quill repository

Work only in the `quill-hardened` checkout. Do not copy code, fixtures or
artifacts from any other Quill checkout, and do not produce claims from mixed
trees. Quill is a Rust-like source language compiled to C11 with a
reference-counted runtime; the compiler is zero-dependency Rust.

## Build, test, validate

- Build the toolchain: `cargo build --release` (binary at
  `target/release/quill`).
- Rust tests: `cargo test --release` (build the binary first; some tests spawn
  it).
- Quill tests: `./target/release/quill test tests/`.
- Full validation: `bash scripts/validate.sh`. `bash scripts/validate.sh
  --fast` skips fuzz and mutation and exits 77 when steps are skipped.
- AI-first contract checks (CLI JSON schemas, skills bundle, MCP protocol and
  confinement, flag allowlists, relative paths) live in `cargo test --release`
  and the CLI regression block in `scripts/test_tooling.sh`. The offline agent
  harness self-check runs as a step in `scripts/validate.sh`
  (`python3 bench/agent/selftest.py`). The scripted evaluation itself
  (`bench/agent/run_eval.py`) requires a clean tree and is run separately.
- Real-model agent evaluation is a separate opt-in harness in `bench/llm/`
  (schemas `quill-agent-llm-eval/1` / `quill-agent-llm-result/1`). Its offline
  self-check runs as a validation step; the real run makes paid API calls and
  is never part of validation or CI. Never mix its results with
  `quill-agent-eval/1` scripted results.
- Run the smallest relevant check after each change; run full validation
  before claiming release readiness.

## Invariants

- Memory model is frozen: atomic reference counts, no GC, no `Weak`, no cycle
  collector. Do not add tracing, GC or `Weak` semantics.
- Portable release is the default claim: `quill build --release` uses
  `-O3 -DNDEBUG` and no `--native`; Clang adds `-flto=thin` across runtime and
  user modules, GCC keeps runtime-only `-flto`. Never make `--native` the
  default; never publish `--native` results as portable.
- The compiler stays zero-dependency Rust (no new crates) emitting C11 and
  linking the runtime in `runtime/`. Keep generated C portable C11.
- JSON/schema discipline is additive: never rename, remove or repurpose
  fields, schema strings, exit codes, diagnostic codes or MCP tools. Add
  fields/tools instead, and update `docs/AI_FIRST_CONTRACT.md` and tests in the
  same change.
- Exit codes everywhere: 0 success, 1 diagnostics/check/operation failure,
  2 usage error. `--json` diagnostics remain NDJSON on stdout.
- MCP is read-only: no writes, subprocesses or network, and all paths are
  confined to the workspace (reject absolute paths, `..` and symlink escapes).
  Keep mutating/executing commands CLI-only.
- Security: preserve import confinement (`E020`), symlink-source rejection,
  `source_path_unsafe`/`fmt_target_unsafe`/`build_root_unsafe` checks, and
  runtime bounds/overflow checks. Fix root causes; never weaken a check.
- Published evidence must not contain personal data, binaries, `__pycache__`,
  secrets or absolute host paths. Sanitize logs to relative paths. Benchmarks
  need a clean tree and provenance (commit, compiler flags, sanitized host
  facts). Agent evaluations are offline and scripted: label them scripted, not
  real-model, and keep pass/fail thresholds preregistered in
  `bench/agent/manifest.json`. Real-model runs are kept separate in
  `bench/llm/` (own schemas and `llm-openai-chat-completions` solver label,
  never mixed with scripted results, budgeted before every request).
- Describe Quill on its own terms (Rust-like source compiled to C11 with an RC
  runtime); do not copy Zero's code or artifact-specific wording.

## Repository map

- `src/` — Rust compiler and tools: `main.rs` (CLI), `lexer.rs`, `parser.rs`,
  `ast.rs`, `transform.rs`, `hir/` (resolve/check/exhaust/mono/verify),
  `codegen/` (C emission), `fmt.rs`, `lint.rs`, `lsp.rs` and the `mcp` module
  (read-only MCP server).
- `runtime/` — C11 runtime (`quill_rt.c`, `quill_rt.h`): RC, strings, arrays,
  maps, JSON, I/O, threads.
- `docs/` — language reference, platform/release docs, and
  `AI_FIRST_CONTRACT.md` (normative for agent-facing surfaces).
- `scripts/` — validation, memory, concurrency, security, apps, SSG and
  tooling checks (including AI-first CLI regressions in `test_tooling.sh`).
- `tests/` — Quill language, stdlib, security and regression tests.
- `bench/` — benchmark suites and scripts (clean tree + provenance required),
  plus `bench/agent/` for offline scripted agent evaluation and `bench/llm/`
  for the separate opt-in real-model evaluation.
- `apps/` — example applications used by app tests and benchmarks.
- `skills/quill/` — bundled agent skill (`SKILL.md` and
  `references/{cli,mcp,errors,testing,projects}.md`), embedded in the binary at
  build time; it is the single source of truth for `quill skills`.

## Where the rules live

`docs/AI_FIRST_CONTRACT.md` is normative for exit codes, CLI JSON schemas, the
MCP server, security/confinement invariants, the skill bundle and agent
evaluation. `docs/LANGUAGE_REFERENCE.md` is normative for language semantics.
`skills/quill/SKILL.md` is the short agent workflow. When changing a documented
surface, update the contract, the skill reference and the tests together.
