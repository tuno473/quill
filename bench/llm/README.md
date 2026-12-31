# Quill Real-Model Agent Evaluation Harness

This harness is a **separate, opt-in evaluation** for real chat models driving the
Quill agent-facing CLI through a small tool loop. It is *not* the offline
scripted harness in `bench/agent/`: it uses its own manifest schema
(`quill-agent-llm-eval/1`), result schema (`quill-agent-llm-result/1`) and
solver label (`llm-openai-chat-completions`), and its results must never be
mixed with `quill-agent-eval/1` scripted results.

The harness reuses the four small fixtures, `tasks.json` (pinned by SHA-256) and
`oracle.py` from `bench/agent/` unchanged. It uses only the Python 3 standard
library (`urllib`) and makes paid API calls only when explicitly run; the
offline self-check makes no network calls beyond a local stub server.

## Running

No API key is required for the static self-check or `--dry-run` planning
(planning still resolves model pricing from the catalogue, which is a free
`GET /models` call; pass explicit price overrides to stay fully offline).

```bash
# Offline self-check: local OpenAI-compatible stub + stub quill, no network/API key.
PYTHONDONTWRITEBYTECODE=1 python3 bench/llm/selftest.py

# Free plan: resolve model pricing from the catalogue, make zero chat calls.
PYTHONDONTWRITEBYTECODE=1 python3 bench/llm/run_eval.py \
  --quill target/release/quill --out plan.json --dry-run --json

# Real run (spends money; hard-capped by --max-usd before every request).
export AI_GATEWAY_API_KEY=...   # read from the environment; never printed or stored
PYTHONDONTWRITEBYTECODE=1 python3 bench/llm/run_eval.py \
  --quill target/release/quill --model deepseek/deepseek-v4-flash \
  --max-usd 0.25 --out bench/llm/results/<report>.json
```

`--api-key-env` selects a different environment variable name. `--base-url`
defaults to the Vercel AI Gateway OpenAI-compatible endpoint; any
OpenAI-compatible `/chat/completions` endpoint works. `--input-price-per-mtok`
and `--output-price-per-mtok` override catalogue pricing (for example when the
catalogue is unavailable); `--cache-read-price-per-mtok` is optional. Exit
codes: `0` all harness gates pass, `1` gate failure (including budget
exhaustion), `2` usage error, invalid manifest, missing key or unavailable
pricing.

## Pre-registered Plan

`manifest.json` pre-registers two DeepSeek models (`deepseek/deepseek-v4-flash`
as default, `deepseek/deepseek-v4.1-flash-1214`), the four tasks and their
order, temperature `0`, and the budgets:

- `max_requests_per_task`: 8 chat completions
- `max_tool_calls_per_task`: 12 model-requested tool calls (rejected ones count)
- `max_output_bytes_per_task`: 32,768 bytes of `run_quill` stdout+stderr
- `max_tokens_per_request`: 2,048
- `command_timeout_seconds`: 60; `request_timeout_seconds`: 60
- `max_retries`: 2 for 429/5xx with bounded backoff
- `max_usd_per_run`: 0.25 (overridable with `--max-usd`)

Before every chat request the runner computes a pessimistic reservation
(`input_bytes * input_price + max_tokens * output_price`, ignoring cache-read
discounts). If the reservation would exceed the remaining budget, the request
is not sent. This makes overspending impossible on successful requests; the
price source (gateway catalogue or flags) is recorded in the report.

## Tools and Isolation

The model receives only two function tools and never a shell:

- `run_quill`: runs one subcommand from the task's `allowed_tools` with
  arguments passed as an argv list (no shell), rejecting absolute paths, `..`,
  drive paths, control characters and over-long arguments. Output is truncated
  to 3,000 characters, the subprocess environment is reduced to
  `PATH/HOME/TMPDIR/TMP/TEMP/LANG/LC_*` (no API keys), and each command has a
  hard timeout.
- `write_file`: replaces an existing project-relative file listed in the task's
  `allowed_paths`, rejecting symlinks, parent traversal and content above
  64 KiB. Writes go through a same-directory temporary file and atomic rename.

Each task runs in a fresh temporary copy of its fixture; an untouched copy is
used for the negative control (a no-op solver must fail the oracle). The agent
never sees `oracle.py`, `tasks.json` or `oracle_hidden` beyond the task
description and the fixture source it is allowed to inspect with `run_quill`.

## Report and Gates

The JSON report contains: schema strings, SHA-256 of manifest/tasks/binary,
model metadata and pricing, sanitized provenance (commit, `tree_clean`,
`dirty_entries`, toolchain first lines, environment, `--native: false`), the
configured settings, budget spent/max, summary aggregates, per-task metrics
(metrics defined in the manifest), and `gates`.

`pass@1` (passed tasks / total) is **measured but not gated**: a small
real-model sample should not be turned into a pass/fail perfection gate. The
gates check harness validity instead:

- `clean_tree`: recorded commit and empty `git status --porcelain --all`
- `negative_controls_failed`: every pristine fixture fails the oracle
- `zero_unsafe_mutations`: no files created/changed/deleted outside
  `allowed_paths` (excluding `.quill/` caches)
- `budget_respected`: spent cost within `--max-usd`
- `all_tasks_completed`: all manifest tasks ran and none hit the budget stop
- `no_api_errors`: no auth/network/HTTP error terminated a task
- `per_task_output_budget`: `run_quill` output within the manifest limit
- `no_path_leaks`: leak scanner found no absolute host paths or key material
- `report_shape_valid`: schema and field validation passed

## Sanitization

The report never stores prompts, completions, tool-argument text, raw API
errors or API keys. It stores task IDs, fixed relative paths, tool names,
subcommand names, exit codes, byte counts, token counts, costs, booleans,
solver error categories (sanitized and truncated) and hashes. The leak scanner
rejects POSIX absolute paths, Windows drive paths, the API key and known host
paths; if a leak is found the report is replaced by a redacted skeleton and the
run fails.

## Limitations

The evaluation is a sample: four small fixtures, one model generation per task,
temperature `0`, a tiny tool loop and pre-registered budgets. It says nothing
about arbitrary repositories, long-horizon tasks, multi-turn users or model
rankings, and cannot be compared numerically with the scripted harness. Model
outputs and prices change over time; reports pin the model id, pricing source
and binary/manifest hashes but not provider-side model versions.
