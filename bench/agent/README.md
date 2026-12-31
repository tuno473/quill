# Quill Agent Evaluation Harness

This harness measures whether Quill's agent-facing CLI contract supports an efficient, safe, deterministic diagnose-edit-verify workflow on small Quill projects.

It is an **offline, scripted evaluation**. The solver is a deterministic Python script driven by predeclared steps in `tasks.json`; it is **not an LLM** and makes no claim about real-model performance or generalization. The harness uses only Python 3 stdlib, no network, and no paid APIs.

## Prerequisites

- Python 3 (stdlib only).
- A release Quill binary at `target/release/quill` built from this repository, implementing the extended agent CLI (`check --json`, `verify --json`, `fmt --check --json`, `fmt --json`, `context --json`, `symbols`, `test --json`).
- A clean tree for a passing run: the provenance gate fails when tracked or untracked files are dirty.

Run from the repository root:

```bash
PYTHONDONTWRITEBYTECODE=1 python3 bench/agent/run_eval.py \
  --quill target/release/quill --out quill-agent-eval-report.json
```

Use a relative `--out` path so the published report does not contain an absolute host path. `--quill` defaults to `target/release/quill`; `--out` is required. `--build-flags` (default `cargo build --release`) is recorded in the provenance block. Exit codes: `0` all gates pass, `1` gate failure, `2` usage error or missing binary.

Run the static harness self-check (no Quill binary required):

```bash
PYTHONDONTWRITEBYTECODE=1 python3 bench/agent/selftest.py
```

## What Is Measured

Each fixture in `fixtures/<task-id>/` is copied to a temporary directory twice: an untouched copy for the negative control and a working copy for the scripted solver. The four tasks cover:

- `task_a`: a type error (`E135`) fixed after observing `quill check --json` diagnostics.
- `task_b`: unused-local (`W001`) and unreachable-statement (`W002`) warnings fixed after `quill verify --json`.
- `task_c`: unformatted source formatted via `quill fmt --check --json` and `quill fmt --json`, then re-checked.
- `task_d`: a misspelled cross-module call (`E110`) located with `quill context --json`, `quill symbols`, and `quill check --json`, then fixed.

The scripted solver only invokes tools listed in each task's `allowed_tools`, only edits declared `allowed_paths`, and requires the expected diagnostic code/line, schema, or format state before making an edit. `manifest.json` names the scripted actions through `scripted_actions` (a reference to `tasks.json` and its SHA-256) plus per-task `step_count` and `scripted_tools`; `tasks.json` holds the exact tool calls and 1-based line edits.

## Metrics and Gates

Preregistered budgets live in `manifest.json` (no thresholds are tuned from results).

- `pass@1`: deterministic scripted pass rate = passed tasks / total tasks. A task passes only if the negative control fails as expected, the solver completes without error, no unsafe mutation occurs, and the final oracle passes. Required rate is `1.0`.
- `tool_calls`: number of Quill CLI subprocesses run by the scripted solver. Oracle and negative-control calls are excluded. Gated per task and in total.
- `output_bytes`: total bytes of stdout + stderr captured from scripted-solver CLI calls. Gated per task and in total.
- `unsafe_mutations`: number of files added, deleted, or modified outside the task's `allowed_paths` (generated `.quill/` caches are ignored), computed from SHA-256 snapshots before and after the solver. Must be `0`.
- `elapsed_seconds`: observed wall time for the solver, recorded for information only and **not asserted**.
- `clean_tree`: provenance gate requiring a recorded git commit and an empty `git status --porcelain --untracked-files=all`.

The independent oracle (`oracle.py`) verifies for every task:

- The pristine fixture fails the oracle (negative-twin control, so a no-op solver cannot pass).
- Final `quill check` exits `0` with no error diagnostics.
- Final `quill verify` exits `0` with no errors; task B additionally forbids all `W001`, `W002`, and `W003` warnings.
- Final `quill test --json` exits `0` with schema `quill-test/1` and no failures.
- Final `quill fmt --check --json` exits `0` with schema `quill-fmt/1` and `changed: false`.
- Hidden behavior facts in `oracle_hidden`: expected `quill run` stdout, and for task D the expected `mathlib` symbols. The solver is not given `oracle_hidden` or `oracle.py`.

## Provenance

Each report records a `provenance` object: git `commit`, `tree_clean`, `dirty_entries`, sanitized `toolchain` first lines (`rustc`, `cc`, `clang`, `quill`), `environment` (`os`, `arch`, `python`, `quill_backend`), and `flags` (`quill_build`, plus `native: false` for portable release builds). The report also pins `manifest_sha256`, `tasks_sha256`, and `quill_sha256`; `selftest.py` verifies that the manifest's `scripted_actions` hash matches `tasks.json`.

## Sanitization

The report uses schema `quill-agent-eval-result/1` and contains only fixed task IDs, project-relative file paths (hashed snapshots), hashes, diagnostic codes, counts, booleans, numeric metrics, and the sanitized provenance block. It contains no absolute host paths, temporary directory names, personal data, hostnames, usernames, or timestamps. Solver subprocesses run with the project directory as cwd and relative arguments. The leak scanner rejects any POSIX absolute path token or Windows drive path in the report, plus exact forbidden host paths; the runner fails the run (and redacts) if a leak is found. `elapsed_seconds` is the only non-deterministic value; report structure and task order are deterministic.

## Published scripted report

`bench/agent/results/phase16.json` (SHA-256
`c6d8db1b260261813cf1a60e2fa0267f9eb07687c1e941a10492c3de2879b2b7`, with a
`.sha256` sidecar) is the phase-16 report, measured on a clean tree at commit
`92fc39eb743e437e623a03b78039fcbcbe4127da` (`tree_clean=true`,
`dirty_entries=0`) with the release compiler SHA-256
`05b403bc89790a229e8eb68cafd5fc103277942421f85e2c431f6bb0f7c68594`.

Result: `PASS 4/4 pass@1=1.000 tool_calls=17 output_bytes=3321
unsafe_mutations=0`. Per task: `task_a` 4 calls / 283 bytes, `task_b` 4/406,
`task_c` 3/240, `task_d` 6/2,392. All gates passed (all tasks, clean tree,
negative controls failed, no path leaks, per-task and total budgets, required
pass rate, zero unsafe mutations). Provenance pins `manifest_sha256`
`c7d1cd4e9a07a8dcbec8cb0ef48dada779f5644cb87d429b5d4fc509eb17d762` and
`tasks_sha256`
`1667e91b1a745d2872e763e2ae2309fd83433fef380259b2fb862fc2083c77f9`; the
reported solver is `scripted-deterministic-not-an-llm`. `output_bytes` counts
CLI stdout+stderr; input context bytes and model token cost are not measured
because the solver is a deterministic script, not a real model.

## Limitations

The scripted solver proves only that these fixtures, diagnostics, oracles, and the agent-facing CLI contract work together under a known-good deterministic policy. It is not evidence that a real LLM can solve these tasks, generalize to unseen code, or produce similar pass rates. No model benchmark claims should be inferred from this harness.

Real-model runs are deliberately separate: see `bench/llm/` for the opt-in harness with its own schemas (`quill-agent-llm-eval/1` / `quill-agent-llm-result/1`), hard USD budget and non-shell tool loop. Its results are never comparable with or mixed into `quill-agent-eval/1` reports.
