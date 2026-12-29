# Build pipeline findings (lead review)

- **Target**: `/path/to/quill`, branch `exp/concurrency-runtime`, HEAD `91db288`
- **Scope**: `src/main.rs` build pipeline (build lock, atomic writes, runtime cache, staging, `cmd_test`)
- **PoC**: `redteam/pocs/build/cache_poison.sh` (verified)
- `/path/to/quill-baseline` and all tracked repository files were left untouched.

## Summary

| ID | Severity | Class | Title | Status |
|----|----------|-------|-------|--------|
| BUILD-01 | Medium (precondition: attacker can write into the project `.quill/` cache) | Build-cache attack / code injection | Cached runtime object `quill_rt_<mode>_<cc>_<hash>.o` is reused based on existence only, with no content validation | Confirmed |

---

## BUILD-01 — Cached runtime object is trusted based on existence, allowing code execution in binaries built from unmodified source

- **ID**: BUILD-01
- **Severity**: Medium (supply-chain / local build-cache poisoning; requires write access to `<project>/.quill/`)
- **Location**:
  - `src/main.rs:485-501` `ensure_runtime` — verifies and rewrites `quill_rt.h` and `quill_rt.c` by content comparison.
  - `src/main.rs:587-591` — deterministic cached object name:
    `quill_rt_{lto|obj}_{cc_tag}_{runtime_hash:016x}.o`.
  - `src/main.rs:593-632` — if `!rt_o.exists()`, the runtime is compiled in a temporary file and renamed into place; existing objects are never checked.
  - `src/main.rs:635-670` — the link step passes the cached object path to the C compiler.
- **Root cause**: Unlike the runtime sources (which are compared byte-for-byte against the embedded copies and atomically rewritten when they differ), the cached runtime object is accepted whenever the path exists. Its name is fully deterministic and derivable from public information (runtime sources hash, build mode, compiler tag). A planted object at that path is passed directly to the linker without validating that it was produced from the embedded runtime or that its content matches the expected compilation.
- **Preconditions**:
  1. The attacker can create or replace files in `<project>/.quill/` before the victim's build runs (for example, a copied/archived project tree, a shared cache, an extracted tarball, or a local low-privilege writer on a multi-user checkout).
  2. A build is then started in that project (normal `quill build`; source files remain unmodified).
  Note: `quill new` writes `.quill/` into the project `.gitignore`, so a plain `git clone` does not include a committed cache; the attack requires propagation through an archive/copy/shared directory or direct cache write access.
- **Minimal reproduction** (self-contained, cleans up after itself):
  ```sh
  bash /path/to/quill/redteam/pocs/build/cache_poison.sh
  ```
  The script builds a trivial project once to obtain the real runtime object name, links the genuine object together with a C object containing a `__attribute__((constructor))` payload into the same filename, then rebuilds the unmodified project and runs the resulting binary.
- **Expected vs actual**:
  - Expected: the cached runtime object is validated (or the object is always rebuilt/replaced atomically rather than accepted by existence), so a modified cache cannot alter the produced program.
  - Actual: the second build reports success and the resulting binary executes the planted constructor before `main`:
    ```text
    runtime object: .quill/quill_rt_obj_cc_ab63c3f3d9261da0.o
    POISONED RUNTIME OBJECT EXECUTED
    legit program ran
    pwned
    VULNERABLE: unmodified source, attacker code executed from cached object
    ```
- **Security impact**: Arbitrary native code executes in every binary produced from the poisoned project until the cache directory is removed (`quill clean`) or the runtime hash/compiler tag changes. The source tree itself can be completely genuine, so source review, checksums of source files, and diff-based CI checks do not detect the tampering. This overlaps in precondition with any build system that trusts a gitignored local cache directory; severity is rated Medium because `.quill/` is not tracked by git and the attacker needs a channel to place the file.
- **Reproducibility**: Deterministic (100%) in a scratch directory; verified with an unmodified source tree.
- **Suggested remediation**:
  - Treat the cached runtime object as untrusted unless verified: compile it to a temporary file and atomically rename on every build when the cache may be untrusted, or store and check a cryptographic digest of the expected object alongside it (noting that hash checks do not help if an attacker can write both the object and the metadata).
  - Prefer building into a per-invocation temporary directory or a cache under a user-owned trusted location (e.g. `${XDG_CACHE_HOME}/` or a `0700` directory) rather than inside the project tree.
  - Alternatively, compile the runtime from the embedded sources each build (or embed object bytes in the compiler binary) when `--cache` is not explicitly enabled.
  - Add a test that plants a modified object in `.quill/` and asserts the build either overwrites it or fails.

## Potential hardening items (not counted as confirmed vulnerabilities)

- **Predictable temporary names / symlink-following in `write_atomic` and `cmd_test`**: `tmp_path_for` (`src/main.rs:448-454`) builds `.{name}.tmp.{pid}.{seq}` and `write_atomic` (`src/main.rs:456-468`) uses `fs::write` (follows symlinks, `O_CREAT|O_TRUNC`, no `O_EXCL`/`O_NOFOLLOW`). `cmd_test` similarly derives `.quill_test_{stem}_{pid}` (`src/main.rs:1001`). A concurrent process with write access to `.quill/` could pre-create a symlink to redirect a write. The same precondition (write access to the cache directory) applies as for BUILD-01; not separately reproduced.
- **Build lock opened without `O_NOFOLLOW`**: `BuildLock::acquire` (`src/main.rs:423-436`) opens `cache/build.lock` following symlinks and truncates nothing; a pre-existing symlink would redirect locking only. Same precondition; not reproduced.
- **Import path traversal**: an import string is joined as `<dir>/<path>.quill` (`src/main.rs:298`) without validating for `..`; an attacker-supplied module import could load a `.quill`-suffixed file outside the project. Not evaluated as a standalone finding because the imported code is source the build compiles anyway within the same trust boundary as CMP-01.
- **LSP input bounds**: `src/lsp.rs` JSON parser is recursive without a depth limit and `Content-Length` allocates an attacker-chosen size. Local-only editor helper; not tested beyond code reading.
- **Unchecked allocations under OOM**: `q_read_line` (`runtime/quill_rt.c:2738-2752`) and `q_read_file` reallocs are not checked before writing; only reachable under global OOM, not treated as a vulnerability.
