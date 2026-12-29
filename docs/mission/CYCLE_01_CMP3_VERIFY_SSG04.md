# Cycle 1 — CMP3-01 re-verification and SSG-04 repair

**Tested commit at cycle start:** `4aa8d7639a75994b38adf30fee13199dfb199325` (branch `exp/concurrency-runtime`).
**Protected original `/path/to/quill-baseline`:** unchanged (HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, aggregate hash `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`).

## CMP3-01 verification

- `4aa8d76` aligns `check_exported_symbols` with the runtime TU: `_GNU_SOURCE`/`_POSIX_C_SOURCE`, `<dirent.h>`, `<signal.h>`, and Windows headers (`winsock2.h`, `ws2tcpip.h`, `windows.h`, `direct.h`, `io.h`) plus `-pthread` on non-Windows.
- `python3 redteam/third/compiler/cmp3-01-export-probe-posix-bypass/repro.py` now fails at the first name: all 13 originally bypassing names are rejected with `error[E032]` (rc=1).
- Lead check: every non-underscore undefined symbol of the compiled Linux runtime (74 names across debug/release) is rejected by the probe; no runtime-referenced libc symbol is accepted.
- Windows cross-probe (`zig cc -target x86_64-windows-gnu -std=c11 -fsyntax-only`): `socket`, `connect`, `bind`, `recv`, `send`, `closesocket`, `WSAStartup`, `WSAGetLastError`, `WSAPoll`, `Sleep`, `WaitForSingleObject`, `CreateThread`, `CloseHandle`, `DeleteFileA`, `MoveFileExA`, etc. are all rejected by the updated headers.
- Remaining gap (found by independent re-attack agent, to be fixed in a later cycle): MinGW declares `stat` via `__MINGW_ASM_CALL(stat64i32)`; exporting `extern fn stat64i32() -> int` passes the identifier probe while the runtime's `stat()` call links to the alias. Also `utime`, `waitpid`, `epoll_create`, `epoll_wait` pass because their headers are not included (not called by the current runtime). Tracked as **CMP3-02** for repair.
- Independent re-attack verdict for Linux CMP3-01: fixed.

## SSG-04 repair

**Finding:** `resolve_confined(base, rel)` checked only the final `base` and components of `rel`; configured source dirs (`content_dir`, `templates_dir`, `static_dir`) were joined directly to `cfg.root` and `walk_files` checked only the leaf directory. An ancestor symlink inside the site root (e.g. `link -> ../outside`, `content_dir: "link/content"`) let `ssg build` read and publish host files from outside the site root; `ssg check` reported `check ok`.

**Root cause:** the confinement invariant was enforced at file/relative-path resolution, not at the configured source-root boundary.

**Fix:**
- `ssg/src/config.quill`: `load_config` now resolves `content_dir`, `templates_dir` and `static_dir` with `util.resolve_confined(root, rel)` and rejects any symlink component from the root downward (applies to build, check and clean).
- `ssg/src/builder.quill`: `preflight_symlinks` validates all three configured source dirs; `build_site_unlocked` resolves them and reports diagnostics if unsafe; `check_site` emits E200/E208 and skips unsafe dirs; `copy_static` and `static_rel_list` resolve `static_dir` through `resolve_confined`.
- `ssg/src/pages.quill`: `build_pages` resolves `content_dir` with `resolve_confined` and returns an error diagnostic on failure.

**Regression tests added:** `scripts/security_ssg_regression.sh` SSG-04 section covers content/templates/static ancestor symlinks, a deeper ancestor (`link/sub/content`), that `build` and `check` both refuse with rc=2 and that no outside secret is published. Header comment updated.

**Verification:**
- `target/release/quill build ssg/src/main.quill` — rc 0.
- `bash redteam/third/systems/ssg04_ancestor_symlink.sh` — `NOT REPRODUCED` (build rc=2, `error[E001] config 'content_dir' is unsafe: symbolic link is not allowed: 'link/content'`).
- `bash scripts/security_ssg_regression.sh` — **104 passed, 0 failed**, `SECURITY SSG REGRESSION OK`.
- `bash redteam/post/ssgnet/pocs/ssg_variants.sh` — 17 passed, 0 failed.
- Prior SSG-01/02/03 PoCs remain fixed.

**Residual:** `ssg check` still accepts symlinked templates/partials *inside* a legitimate templates dir only where it reports errors (existing SSG-03 build tests); check now refuses ancestor-symlinked configured dirs. Canonicalize/read TOCTOU (symlink swapped after validation) is theoretical and unaddressed; the fix closes the static symlink layout.

## Validation skipped / limitations

- Native Windows/macOS not run; Windows evidence is cross-compile + Wine smoke only.
- Full `scripts/validate.sh` deferred to final cycle.
