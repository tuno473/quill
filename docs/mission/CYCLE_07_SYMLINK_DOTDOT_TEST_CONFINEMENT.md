# Cycle 7 — Kernel-order symlink confinement, test source guard, independent re-attack

**Base commit:** `71faff8` (after Cycle 6). **Fix commit:** `182c480`. **Branch:** `exp/concurrency-runtime`.
**Protected original `/path/to/quill-baseline`:** unchanged (HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, aggregate hash `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`).

## Finding — BUILD3-05: symlink-before-`..` bypass, ancestor-depth cap, missing no-project anchor, symlinked test sources (High)

An independent compiler re-attack on `71faff8` found four residual
bypasses of the Cycle 6 source-entry confinement:

1. **Kernel-order `..` bypass.** `normalize_abs` collapsed `..` lexically
   before checking symlinks, while the OS resolves a symlink component first:
   with `link -> ../outside/bad`, `link/../bad/main.quill` resolves to
   `../outside/bad/main.quill`. `quill fmt` rewrote the external file,
   `quill build` wrote `.quill` outside the project, and `ast`/`check`
   echoed external source text.
2. **64-ancestor cap.** `project_root_above` stopped after 64 levels, so a
   70-level nested `quill.toml` project did not discover its project root
   and failed to refuse an internal symlink.
3. **No-project cwd anchor.** Without `quill.toml`, the anchor was only the
   immediate parent, so a symlink reached from a no-project cwd (`../ext/link/...`)
   was not checked.
4. **`quill test` sources.** `cmd_test` did not apply the source guard to
   test files; symlinked test files (and test directories) were read/run.

**Root cause:** source/build confinement was a single lexical check with a
fixed ancestor budget and no kernel-order symlink resolution, applied to the
entry command only and not to every test source.

**Fix (`src/main.rs`, `182c480`):**
- Replaced lexical `normalize_abs` with `raw_abs` plus kernel-order
  `walk_segs`/`walk_path`: resolve each component, follow symlinks before
  applying `..`, return all traversed links, and fail closed on a loop or
  read error.
- `project_root_above` now returns the outermost textual `quill.toml`
  ancestor with no depth cap.
- `confinement_anchor` is the canonical owning project root, or the canonical
  cwd when no `quill.toml` exists.
- `symlink_escapes` refuses any traversed link strictly below the anchor.
- Rewired `source_path_unsafe`, `fmt_target_unsafe` and `build_root_unsafe`
  to these helpers; added `source_path_unsafe` for every test file in
  `cmd_test`.

## Permanent regressions

`scripts/security_build_regression.sh` grew to **219 passed, 0 failed**:
- Symlink+`..` for `fmt`/`build`/`run`/`check`/`verify`/`ast`/`symbols`,
  including no external write and no external source echo.
- 70-level nested ancestor project.
- No-`quill.toml` cwd anchor.
- Explicit symlinked test source and symlinked `tests/` directory/subdir
  expectations updated to refusal.

PoCs under `redteam/mission/cycle7/build/`:
`dotdot_confinement.sh`, `deep_ancestor.sh`, `no_anchor_symlink.sh`,
`test_symlink_source.sh` — each returns `NOT REPRODUCED` (rc=1).

## Validation on `182c480`

- `cargo build --release` — rc 0.
- `bash scripts/security_build_regression.sh` — 219 passed, 0 failed.
- `bash scripts/test_tooling.sh` — `PASS tooling tests`.
- `bash scripts/security_ssg_regression.sh` — 117 passed, 0 failed (before
  Cycle 8 added SSG-07 checks).
- `bash ssg/scripts/test.sh` — 208 passed, 0 failed, `INTEGRATION OK`.
- `bash scripts/test_security_runtime.sh` — rc 0.
- `cargo test --release compiler_security` — 16 passed, 0 failed.

## Fuzzing and mutation gates

- `bash scripts/fuzz.sh` — rc 0: frontend 20,000 cases (498 parsed, 496
  accepted); runtime 100,000 iterations, seed 12345 (seed end
  `236426043618196090`).
- `bash scripts/mutation_check.sh` — rc 0, **17/17 mutations detected**
  (string release/equality/concat, portable mul/add/sub overflow branches,
  M5 Result/Option/main-error, M6 Option success and `?` release, H-4
  array-repeat/eval_args, H-2 index snapshot, H-3 ensures/valid-zero).

## Independent re-attack on `2594b79` / `182c480`

A read-only independent agent verified the Cycle 7 fix (HEAD moved to
`46626f8` mid-run only due to a concurrent docs commit; `src/main.rs`
identical):

- `redteam/mission/cycle7/build/*.sh` (4) — each `NOT REPRODUCED`, rc=1.
- `redteam/mission/cycle6/build/*.sh` (5) plus
  `redteam/mission/cycle6/compiler/symlink_dotdot_confinement_bypass.sh` —
  each `NOT REPRODUCED`, rc=1.
- `security_build_regression.sh` — 219/0; `security_ssg_regression.sh` —
  117/0; `security_import_regression.sh` — 19/0; `test_tooling.sh` —
  `PASS tooling tests`.
- Bypass matrix (all blocked, rc=1, no outside write/echo): absolute and
  relative links, nested `..` (1–3 levels), link targets containing `..`,
  two-link chains, self/2-cycle loops, dangling links, `//`, `./`, `.`
  segments, absolute paths through links, absolute link+`..`, trailing-slash
  directories, final-component file symlinks, symlinked `src/main.quill` and
  fallback `main.quill`, cwd via symlink alias, absolute external link paths,
  nested/outermost `quill.toml` (3 levels), symlinked `quill.toml`,
  directory arguments, `build`/`check`/`verify`/`symbols`/`ast`/`run`,
  `test` symlinked files/dirs/subdirs/symlink+`..`/single-file modes,
  `.quill` and `.quill/build.lock` symlinks.
- Normal project regression: check, verify, symbols, ast, build, fmt, run,
  test all rc=0.

Residual findings from the re-attack (not release blockers):

1. **Low / functional false positive:** top-level alias directory argument
   `quill build alias` / `quill run alias` (no trailing slash) is refused
   with `refusing to write build artifacts through symbolic link 'alias'`,
   while `alias/`, `alias/.` and `build alias/src/main.quill` succeed. Cause:
   early `is_symlink_path(root)` in `build_root_unsafe` (`symlink_metadata`
   follows a trailing slash). Kept deliberately: removing it would let a
   symlink inside a no-`quill.toml` cwd that points to an external project
   redefine its own anchor. Safe-direction refusal; documented as a
   functional limitation.
2. **Accepted anchor boundary:** symlinks outside the anchor (explicit
   absolute paths to external projects) are trusted as caller-supplied, per
   the same caller-trust policy as `--link`/`CPATH`.
3. **Pre-existing functional limit:** `find_root` caps discovery at 8
   levels; a no-argument command from 9 directories deep returns rc=2
   `no quill source file found`. Explicit paths unaffected; not a security
   defect.
4. **Residual limits:** check-then-use (TOCTOU) between lstat/read_link and
   the later path-based read/write; hardlinks are not symlinks (out of
   scope); Unix-only testing, no fuzzing of non-UTF-8 names.

## Performance

Path-confinement microbenchmark on this host (pre-Cycle-6 `aa8be70` vs
current): startup 0.47→0.49 ms, check 0.65→0.66 ms, fmt 0.52→0.53 ms,
build-release 346→334 ms, test 1143→1132 ms, SSG compile 5051→4716 ms — no
measurable confinement overhead.

`bench/suite/run.py --rounds 5 --output /tmp/quill/bench_cycle7.json`
(commit `2594b79`, i5-11400H, 12 threads, 16 GiB):

| workload | baseline.json (2026-12-21) | current |
|---|---|---|
| startup | 0.294 ms | 0.362 ms |
| scalar | 183.93 ms | 181.841 ms |
| mem_rc | 2.455 ms | 25.318 ms |
| containers | 49.201 ms | 18.554 ms |
| str_ops | 5.281 ms | 2.140 ms |
| json_rt | 14.458 ms | 8.159 ms |

**`mem_rc` investigation:** the 10× delta vs the stale `baseline.json`
predates Cycles 6–7 (identical on the Cycle 5 compiler `pre6`). Generated-C
and runtime diffs show `eda209f` ("runtime: atomic shared refcounts, …",
2026-12-26) replaced non-atomic `s->rc++/--` in `q_str_retain/release` and
`q_arr_*` with `q_rc_load`/`q_rc_inc`/`q_rc_dec` atomic RMWs (`__atomic_*`)
and deferred release for containers. `bench/mem.quill` does 3M string
retain/release pairs; each iteration now performs atomic RMWs. The
protected-base compiler built locally from `8ef6d49` runs the same workload
at ~11.8 ms vs ~25 ms current (per-run), so the regression is real at branch
level (~2.1× on this refcount-heavy microbenchmark) but was introduced by
the atomic-refcount concurrency fix, not by confinement or Cycles 6–7. The
C baseline matches this host (13.139 ms baseline vs 12.852 ms now), while
`iter10.json` at `8ef6d49` recorded 2.629 ms on the original host. We did
not attempt a speculative refcount redesign; the atomic refcounts are
required for thread-safe shared-value retain/release. Other measured
workloads improved vs `baseline.json` (containers 2.7×, str_ops 2.5×,
json_rt 1.8×). Accepted as a bounded, documented performance tradeoff for
concurrency safety; re-evaluating a biased/thread-local ownership scheme is
left as future work.

## Limitations

- Native Windows/macOS not run (cross-compile/Wine only).
- TOCTOU, hardlinks, and non-UTF-8 names not covered.
- `scripts/validate.sh` full gate run after Cycle 8 (see final mission
  report).
