# Cycle 2 — BUILD3-01 (.quill/tests trust) and BUILD3-02 (TMPDIR parent swap)

**Base commit:** `69dbc0c` (after Cycle 1). **Branch:** `exp/concurrency-runtime`.
**Protected original `/path/to/quill-baseline`:** unchanged (re-verified before commit of this cycle).

## BUILD3-01 — `quill test` deletes/writes through `.quill/tests` symlink

**Finding (third audit, Medium):** `cmd_test` created and wrote through the project-writable `<root>/.quill/tests` directory, used it as a fallback build root for read-only source trees, and unconditionally removed `<bin_dir>/<stem>.quill` after each test. A repository shipping `.quill/tests` as a symlink to an external directory caused deletion of an arbitrary same-stem file outside the project and (for read-only sources) wrote transformed tests/build artifacts through the symlink.

**Root cause:** the test harness treated a project-writable cache subdirectory as trustworthy storage and unlinked a path it had not created.

**Fix (`src/main.rs` `cmd_test`):**
- Removed all use of `<root>/.quill/tests` (creation, fallback root, and the unconditional `remove_file`).
- Read-only source fallback now creates a private per-invocation temp directory via `make_private_temp_dir()`, writes the transformed test there with exclusive `0600` creation, builds there, and removes the directory with `TempDirGuard` at the end of the iteration.
- Normal path still writes a unique `.quill_test_<stem>_<pid>...` sibling exclusively and removes only that file (and its own generated binary).

**Regression tests (`scripts/security_build_regression.sh`):** symlinked `.quill/tests` with an outside same-stem file is preserved unchanged and the symlink is untouched; read-only `tests/` directory fallback succeeds while the symlink target receives no files.

## BUILD3-02 — private temp dir rename/swap through permissive TMPDIR parent

**Finding (third audit, Medium):** `make_private_temp_dir` created a 0700 `.rt_tmp_*` directory directly under `env::temp_dir()`. If a process can rename entries in that parent (non-sticky world-writable `TMPDIR`), it can rename the directory after sources are written, substitute its own directory with a malicious `quill_rt.h`, and inject a constructor into the produced binary (`poc_tmpdir_swap.sh`, 8/8 reproduced with a 0.4s slow compiler).

**Root cause:** exclusive creation and mode 0700 protect the directory contents, not the name binding in the parent; the parent's permissions were never validated.

**Fix (`src/main.rs`):**
- `make_private_temp_dir` (Unix) now stats the temporary base directory (following symlinks) and refuses it when it is not a directory or when it is writable by group/other without the sticky bit (`mode & 0o1000 == 0 && mode & 0o022 != 0`). Sticky shared directories (`/tmp`, `/var/tmp`, mode 1777+) and private user directories remain accepted. Default systems use sticky `/tmp`, so normal builds are unaffected.
- `create_new_private` now explicitly enforces mode `0600` on Unix after exclusive open, so a restrictive umask (e.g. `0777`) no longer leaves private sources unreadable by the compiler.
- `docs/SECOND_REMEDIATION_REPORT.md` residual-risk wording corrected: rename-swap was possible before; now non-owner rename is refused and the remaining trust requirement (same-UID/caller-controlled TMPDIR, Windows ACLs unverified) is documented.

**Residual limitations:** a same-UID attacker who controls `TMPDIR` can already edit project sources; the base-directory validation is by path at the time of creation (a TOCTOU between stat and `mkdir` in an already-untrusted parent is not defended beyond the permission gate); on Windows the ACL semantics are not validated natively and no permission check is applied.

**Verification:**
- `cargo build --release` — rc 0.
- `bash redteam/third/build/poc_test_symlink_delete.sh` — `NOT REPRODUCED` (both cases: outside file preserved, no fallback artifacts through symlink; rc=1 as expected for fixed).
- `bash redteam/third/build/poc_tmpdir_swap.sh` — `NOT REPRODUCED`; build rc=1 with `error: refusing writable non-sticky temporary directory ... (mode 777)`.
- `bash scripts/security_build_regression.sh` — **124 passed, 0 failed**, `SECURITY BUILD REGRESSION OK` (previous 98 + 21 new BUILD3 checks + adjusted counts).
- `bash redteam/third/build/poc_temp_edges.sh` — umask 0000/0777 private sources are now mode 0600; umask 0777 build still fails rc=1 because the C compiler's own temp file cannot be reopened under umask 0777 (environment limitation, not injection); TMPDIR symlink/missing/relative, 4 concurrent builds, and SIGKILL leftovers behave as before.

## Validation skipped / limitations

- Native Windows/macOS not run.
- Full `scripts/validate.sh` deferred to the final cycle.
