# Quill testing reference

`quill test [file|dir]` compiles and runs tests, then exits `0` when nothing
failed, `1` if any test file failed, and `2` when no tests are found or usage
is invalid. When tests are found, `--json` produces a single valid JSON object
(nothing else on stdout); when no tests are found, `--json` emits a
`quill-test/1` object with one `fail` row (`tests: 0`) whose message names the
missing target or empty directory, and exits 2. Without `--json` the error
goes to stderr. `--cc <compiler>` and `--link <file|lib>` are forwarded to the
C compiler/linker.

## Discovery

Without a target, `quill test` collects `.quill` files under `tests/`:

- Files directly in `tests/` and one level of subdirectories are included, in
  sorted order.
- Files whose names start with `.quill_test_` are excluded (temp artifacts).
- If no test files exist and `src/main.quill` exists, it is used as the single
  target: a file with `main` runs as a program, otherwise its `test_*`
  functions run through the harness.
- An explicit file argument runs that file; a directory argument runs its
  `.quill` files with the same one-level recursion.

## What runs

For each test file:

1. **File with `fn main()`**: compiled and executed as a program. Exit code 0
   is a pass; any other exit is a failure. `test_*` functions are not
   auto-invoked when the file has its own `main`.
2. **File without `main`**: the harness appends a `main` that calls every
   zero-argument, non-exported `test_*` function in declaration order.
   - `fn test_x()` returning `()` is called directly.
   - `fn test_x() -> Result[(), str]` is matched: `Err(msg)` panics with `msg`.
   - Any other `test_*` return type fails the file; use `()` or
     `Result[(), str]`.
3. **No `main` and no `test_*`**: the file is skipped (`status:"skip"`,
   `message:"no main or test_* functions"`). Helper modules therefore do not
   count as passes.
4. **`// quill-test: hir-only`** in the first three lines: skipped only when
   the legacy backend is selected (`QUILL_BACKEND=legacy`), because that
   backend lacks `Option`/`Result`/`?`.

Only zero-argument, non-`export`ed `test_*` functions are discovered; a
`test_*` with parameters or `export` is ignored. Add `_` to unused bindings so
`quill verify` stays clean.

## JSON output

`quill test --json` prints:

```json
{
  "schema": "quill-test/1",
  "passed": 2,
  "failed": 0,
  "skipped": 1,
  "tests": 2,
  "results": [
    {"file": "tests/basic_test.quill", "status": "pass", "tests": 2},
    {"file": "tests/helper.quill", "status": "skip", "tests": 0, "message": "no main or test_* functions"}
  ]
}
```

- Top-level `passed`, `failed`, `skipped` are preserved alongside `schema` and
  `results`; they count files by status, not individual test functions.
- Top-level `tests` counts parsed `test_*` functions across pass/fail rows.
- `results[]` entries have `file` (relative path), `status`
  (`pass`|`fail`|`skip`), `tests` (parsed `test_*` count for pass/fail rows; 0
  for skip/unreadable rows) and an optional `message` for `fail`/`skip`.
- A file that fails to read, compile or run is `status:"fail"` with a
  `message`; the remaining files still run.

## Writing tests

- Use `tests/*.quill` with `test_*` functions; keep each file self-contained
  and import only project-local or builtin modules (`json`, `fs`, `os`, `cli`,
  `time`, `math`, `thread`, `net`).
- Assert with `assert(cond)` and `panic("message")`. Failed assertions panic
  and make the run exit 1.
- Checked `int` arithmetic panics on overflow and on division by zero, in
  debug and release. Test overflow behavior with the explicit helpers
  (`wrapping_add`, `saturating_mul`, ...) when that is the intent.
- `requires`/`ensures` are runtime checks: a violated contract panics, which
  fails the test.
- `match` arm coverage is checked statically (`E187`); cover every variant or
  include a `_` arm.
- Tests that need a return status can use `fn test_x() -> Result[(), str]`.
- Do not write into `.quill/` from a test; it is generated build cache. Tests
  that touch the filesystem should use a temporary directory unique to the
  test and clean it up.

## Agent loop and repository validation

For a change, the smallest loop is:

```bash
quill check --json [file]
quill verify --json [file]
quill test tests/your_test.quill
quill fmt --check [file]
```

For the Quill repository itself:

```bash
cargo build --release
cargo test --release
./target/release/quill test tests/
bash scripts/validate.sh          # full suite
bash scripts/validate.sh --fast   # skips fuzz + mutation (exits 77 if skipped)
```

The full validation script runs memory, concurrency, security, app, SSG,
benchmark-harness and tooling checks in addition to the Rust and Quill test
suites. AI-first contract checks (CLI JSON schemas, skills bundle, MCP,
confinement, flag allowlists, relative paths) live in `cargo test --release`
and the CLI regression block in `scripts/test_tooling.sh`; the offline agent
harness self-check runs as a step in `scripts/validate.sh`
(`python3 bench/agent/selftest.py`). The scripted evaluation itself
(`python3 bench/agent/run_eval.py --quill target/release/quill --out ...`)
requires a clean git tree and is run separately. Do not mark a change complete
unless the relevant checks pass. Any evaluation under `bench/agent` is
scripted and offline; see `docs/AI_FIRST_CONTRACT.md` in the repository.
