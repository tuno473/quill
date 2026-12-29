# Cycle 5 — BUILD3 residual bypasses and HIR JSON missing-key guard

**Base commit:** `8759034` (after Cycle 4, CMP3-02). **Branch:** `exp/concurrency-runtime`.
**Protected original `/path/to/quill-baseline`:** unchanged (HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, aggregate hash `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`).

## Finding 1 — BUILD3 residual: symlinked `tests/` receives build cache

Independent re-attack of the Cycle 2 BUILD3-01 fix found that a symlinked project
`tests/` directory (not only `.quill/tests`) was trusted as the build root: `quill test`
with no arguments wrote `.quill/quill_rt.c`, `.quill/quill_rt.h`, and `.quill/build.lock`
into the symlink target outside the project. The Cycle 2 fix confined `.quill/tests`
but still used `dir = root/tests` (or `root/src`) directly when the source tree was
writable.

**Root cause:** the test harness chose the directory that owns the test source as the
build root without checking that the source path resolves inside the project root.

**Fix (`src/main.rs` `cmd_test`):** compute `dir_in_root` by canonicalizing `dir` and
comparing with the canonical project root (`path_within_root`). If the tests directory
resolves outside the project root (or canonicalization fails), fall back to
`make_private_temp_dir()` for the transformed test, build there, and clean it with
`TempDirGuard`, exactly as for read-only sources. No cache is written through the
symlink.

**Regression (`scripts/security_build_regression.sh`):** symlinked `tests/` and a
symlinked subdirectory of `tests/`: test succeeds, original source preserved, no
`.quill*` files created anywhere in the outside target. PoC:
`redteam/third/systems/build3_residual.sh` case 1 — now `NOT REPRODUCED`.

## Finding 2 — BUILD3-02 residual: TMPDIR validation only checked the leaf

The Cycle 2 BUILD3-02 fix validated only the leaf temporary directory (refusing
non-sticky group/other-writable leaves). A sticky leaf (e.g. `1777 tmp`) under a
world-writable non-sticky parent (e.g. `0777 shared/`) still allowed that parent's
owner to rename the leaf and substitute attacker content.

**Root cause:** the leaf check does not establish that no ancestor of the temp base is
attacker-writable; rename authority over the 0700 child comes from the parent.

**Fix (`src/main.rs` `make_private_temp_dir`, Unix):**
- Canonicalize `env::temp_dir()` once and use the resolved path for creation, so a
  retargeted `TMPDIR` symlink cannot redirect a later creation.
- Walk the resolved base and all its ancestors: every path must be a directory; reject
  any component that is group/other-writable without the sticky bit; reject any
  component owned by a non-root uid other than the effective user (its owner can
  chmod, or with the sticky bit rename our entries). `/tmp` (1777, root) and private
  user directories remain accepted.

**Regression:** `scripts/security_build_regression.sh` additions cover sticky leaf
under 0777 parent, private 0700 leaf under 0777 parent, refusal message mentioning
"non-sticky", and no `.rt_tmp_*` created through the unsafe ancestor. PoC:
`redteam/third/systems/build3_residual.sh` case 2 — now `NOT REPRODUCED`.

## Finding 3 — HIR backend emitted unguarded `q_json_get` for missing keys

Independent runtime re-attack found backend divergence: the legacy/default HIR path
emitted `q_json_get(obj, key)` and used the result directly (`x.stringify()`). A
missing key yields a NULL `QJson*`, and the subsequent use crashed with `SIGSEGV`
(rc=139) instead of the legacy backend's controlled panic `json key not found`.

**Root cause:** the legacy backend guarded the `q_json_get` result; the HIR
`MethodOp::JsonGet` lowering did not, and the runtime getter (documented to return NULL
on missing key) was dereferenced unchecked.

**Fix:**
- `src/codegen/hir_gen.rs` `MethodOp::JsonGet`: emit
  `if (!<tmp>) q_panic_c("json key not found", <line>);` immediately after the getter,
  matching the legacy backend's semantics.
- `runtime/quill_rt.c` native JSON API hardening (broadened RT3-01 class): validate
  `NULL` arguments with diagnostic panics across the JSON accessors (`q_json_get`,
  `q_json_has`, `q_json_at`, `q_json_len`, `q_json_stringify`, `q_json_kind`,
  `q_json_is_null`, `q_json_kind_name`, `q_json_as_*`, `q_json_parse`,
  `q_json_try_parse`, `q_json_is_valid`, `q_json_strv`); reject unknown `q_json_new`
  kinds; initialize the `QJson` union for `QJ_STR`/`QJ_ARR`/`QJ_OBJ` in `q_json_new`
  so `q_json_new(QJ_ARR)` etc. are valid empty containers rather than uninitialized
  pointers.
- `tests/security/runtime_rt3_null_parent.c` extended to 22 NULL/invalid cases plus
  constructor-initialization and valid typed-null/ownership round-trips.

**Regression:** build regression HIR section (`json.get("missing")` builds, exits 134
with `json key not found`, no SIGSEGV). PoC:
`redteam/third/systems/hir_json_missing_key.sh` — now `NOT REPRODUCED`.

## SSG test expectation

`ssg/scripts/test.sh` expects rc=2 (not 1) for a symlinked content root after the
Cycle 1 SSG-04 fix changed diagnostics/preflight exit status; functional SSG suite
passes 208/208 with the updated expectation.

## Verification on this working tree

- `cargo build --release` — rc 0.
- `bash redteam/third/systems/build3_residual.sh` — `NOT REPRODUCED: both BUILD3 residual bypasses are blocked` (rc=1).
- `bash redteam/third/systems/hir_json_missing_key.sh` — `run rc=134`, `quill panic (line 4): json key not found`, `NOT REPRODUCED` (rc=1).
- `bash scripts/security_build_regression.sh` — **146 passed, 0 failed**, `SECURITY BUILD REGRESSION OK`.
- `bash scripts/test_security_runtime.sh` — rc 0 (gcc+clang; default/release/ASan/UBSan/TSan; json-null-parent cases pass).
- `cargo test --release compiler_security` — 16 passed, 0 failed (141 filtered).
- `bash scripts/security_ssg_regression.sh` — **104 passed, 0 failed**.
- `bash ssg/scripts/test.sh` — **208 passed, 0 failed**, `INTEGRATION OK`.

## Validation skipped / limitations

- Native Windows/macOS not run; `q_json_get` HIR guard is backend-generic C code.
- Full `scripts/validate.sh` deferred to a later/final cycle.
- `q_json_get` returning NULL on a missing key remains the documented runtime contract;
  callers other than the HIR `.get` lowering may still observe NULL.
