# Cycle 6 — Source-entry symlink confinement, SSG workdir/template hardening, JSON differential fuzz

**Base commit:** `aa8be70` (after Cycle 5). **Fix commit:** `71faff8`. **Branch:** `exp/concurrency-runtime`.
**Protected original `/path/to/quill-baseline`:** unchanged (HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, aggregate hash `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`).

## Finding 1 — FMT3-01: `quill fmt` rewrote host files through symlinked entries (High)

A project-controlled symlink at `src/main.quill` (or an ancestor inside the
project, e.g. `src -> ../outside`) made `quill fmt` reformat an arbitrary host
file outside the project, because the target was opened and rewritten without
checking for symlinked components.

**Root cause:** source-entry commands derived paths lexically and wrote/read
through the path the OS resolved, with no confinement of symlinked components
inside the project root.

**Fix (`src/main.rs`):** added confinement helpers (`normalize_abs`,
`symlink_under`, `project_root_above` — outermost `quill.toml` ancestor,
`source_path_unsafe`, `fmt_target_unsafe`, `build_root_unsafe`) and applied
them to `cmd_fmt`, `cmd_build`, `cmd_run`, `cmd_check`/`cmd_verify`,
`cmd_symbols`, and `cmd_ast`. Symlinked source entry or project-internal
ancestor is refused before read or write.

## Finding 2 — BUILD3-03: build/run wrote `.quill` outside the project (High)

Explicit `quill build src/main.quill` / `quill run src/main.quill` from any
cwd wrote `.quill/{quill_rt.c,quill_rt.h,build.lock,<bin>}` into the symlink
target directory when `src` (or a nested project path) was a symlink to an
external directory.

**Root cause:** the build root was taken as the parent of the resolved entry
path with no check that the path did not traverse a project-internal symlink.

**Fix:** `build_root_unsafe` applied to `cmd_build`/`cmd_run`. A top-level alias
to a real project (e.g. `link/src/main.quill` where `link -> realproj`) still
works and builds in the real project's `.quill`.

## Finding 3 — BUILD3-04: read commands echoed external source content (Medium)

`quill check`/`verify`/`symbols`/`ast` on a symlinked source entry read the
external target and printed its source text in diagnostics (e.g.
`found identifier 'HOST_SECRET'`), a host-file read/echo primitive.

**Root cause:** same unconfined source-path resolution as Finding 1.

**Fix:** `source_path_unsafe` applied to all read commands (`build`, `run`,
`check`, `verify`, `symbols`, `ast`); refusal happens before the file is read.

## Finding 4 — SSG-05: `.quill-ssg-work` symlink tree trusted (High)

A symlinked `.quill-ssg-work` directory, worker dir, or `results.json` in the
SSG build let the build read/write attacker-selected host files outside the
project.

**Root cause:** SSG auxiliary validation and the worker setup trusted the work
directory tree without checking for symlinks.

**Fix:**
- `ssg/src/builder.quill`: aux validation rejects symlinks anywhere in the
  `.quill-ssg-work` tree; worker setup checks `remove_tree`/`ensure_dir`/
  `write_text` errors; builder refuses a symlinked `results.json`.
- `ssg/src/worker.quill`: worker skips a symlinked `jobs.jsonl`.

## Finding 5 — SSG-06: `check` accepted symlinked templates, `build` read through them (Medium)

`ssg check` accepted a symlinked template (e.g. `templates/evil.html`) while
`build` validated it inconsistently; template resolution did not confine the
path.

**Root cause:** `validate_templates` built paths lexically and did not resolve
them through the confinement helper.

**Fix (`ssg/src/builder.quill` `validate_templates`):** use
`util.resolve_confined(templates_abs, name)` and read the confined
`safe_path`; both `check` and `build` reject symlinked templates with
`error[E208] templates/<name>: symbolic link is not allowed: '<name>'`.

## Runtime JSON differential fuzz

Added `redteam/mission/cycle6/runtime/json_fuzz.c`: links the real
`runtime/quill_rt.c` and exercises parse/stringify/accessors over a curated
corpus, depth boundaries, 200k random JSON-ish inputs, and 50k valid-ish
inputs under ASan+UBSan. Result: `json fuzz ok` (rc 0). No new memory-safety
finding.

## PoCs committed under `redteam/mission/cycle6/`

- `build/build_entry_symlink_write.sh`
- `build/fmt_entry_symlink_write.sh`
- `build/source_entry_symlink_read.sh`
- `build/ssg_check_template_symlink.sh`
- `build/ssg_workdir_jobs_symlink_leak.sh`
- `runtime/json_fuzz.c`

All five build/SSG PoCs return `NOT REPRODUCED` (rc=1) on `71faff8`:
`refusing to read through symbolic link 'src/main.quill'` (build/read),
`refusing to format symbolic link` (fmt),
`error[E208] templates/evil.html: symbolic link is not allowed` (SSG check),
`error[E100] .quill-ssg-work: symbolic link is not allowed in work directory`
(SSG workdir).

## Independent re-attack of `71faff8`

Two read-only independent agents were dispatched on `71faff8`; the
build/fs/SSG/compiler agent found a residual bypass in the Cycle 6 path
confinement: lexical `normalize_abs` collapsed `..` before symlink checks,
while the OS resolves the symlink first (`link/../bad/main.quill`), and the
64-ancestor cap plus the no-`quill.toml` immediate-parent-only fallback were
too weak; `quill test` also read symlinked test sources. These were reproduced
and fixed in Cycle 7 (`182c480`) — see `docs/mission/CYCLE_07_*.md`. The
runtime/JSON re-attack agent was retried after a transient model error.

The compiler agent also recorded three low-severity non-security compiler/ABI
quirks in `redteam/mission/cycle6/compiler/` (commit `2594b79`): generic
struct field `E101`, generic enum `ensures` pattern `E312`, and generic `extern
fn` exporting a mangled symbol (`G2_id_int`). None are memory-safety or
confinement defects; they are tracked as compiler completeness/ABI issues.

## Verification on this tree (`71faff8`)

- `cargo build --release` — rc 0.
- `bash scripts/security_build_regression.sh` — **187 passed, 0 failed**.
- `bash scripts/security_ssg_regression.sh` — **117 passed, 0 failed**.
- `bash ssg/scripts/test.sh` — **208 passed, 0 failed**, `INTEGRATION OK`.
- `bash scripts/test_security_runtime.sh` — rc 0 (gcc+clang; ASan/UBSan/TSan).
- `cargo test --release compiler_security` — 16 passed, 0 failed.
- `redteam/mission/cycle6/runtime/json_fuzz.c` — `json fuzz ok`, rc 0 under ASan+UBSan.

## Validation skipped / limitations

- Native Windows/macOS not run (cross-compile/Wine only).
- Cycle 6 confinement is lstat-based/check-then-use; TOCTOU against a
  concurrent writer in a shared directory is not modeled.
- `site.json`/`--config` symlinks are read by SSG config parse (error reported,
  no content echo observed); not hardened in Cycle 6.
- Full `scripts/validate.sh` (fuzzing, mutation, benchmarks) run at a later
  cycle.
