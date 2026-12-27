# Cycle 4 — CMP3-02 MinGW asm-alias export bypass

**Base commit:** `fa7e819` (after Cycle 3). **Branch:** `exp/concurrency-runtime`.

## Finding (independent re-attack of CMP3-01, Medium on Windows cross toolchain)

`check_exported_symbols` (CMP3-01 fix) compiles an identifier probe that
declares `int <name> = 0;` after including the runtime's headers. On
x86_64-windows-gnu MinGW, `<sys/stat.h>` declares

```c
int stat(const char *__path, struct stat *__statbuf) __MINGW_ASM_CALL(stat64i32);
```

so the runtime object's `stat()` call assembles to the symbol `stat64i32`.
That name is not a C identifier in any header, so `extern fn stat64i32() -> int`
passed the probe, was emitted as a strong definition in generated C, and at
link time the runtime's `stat` resolved to the user stub. On x86-windows-gnu
the alias is `_stat64i32` (leading underscore); the export namespace rule
already rejects names starting with `_`.

Additionally `utime`, `waitpid`, `epoll_create`, `epoll_wait` were accepted
because the probe did not include `<utime.h>`, `<sys/wait.h>`, or
`<sys/epoll.h>` (the current runtime does not call them, so this was a
probe-surface gap, not an interposition of an existing runtime call).

## Reproduction (before fix, `target/release/quill` at `fa7e819`)

`quill build` cannot cross-compile directly, so the build was driven through a
`--cc` wrapper that maps `-fsyntax-only` to a throwaway object and adds
`-target x86_64-windows-gnu` (zig's `-fsyntax-only` emits no object and zig
then fails to rename it; the wrapper drops `-pthread`/`-lm`):

```quill
import fs;
extern fn stat64i32() -> int { return 0 }
fn main() {
    if fs.exists("/definitely/not/here/xyz") { println("missing=yes"); } else { println("missing=no"); }
    if fs.exists(".") { println("dot=yes"); } else { println("dot=no"); }
}
```

`quill build ... --cc zigcc --link -lws2_32` → rc 0; `nm` on the cross runtime
object shows `stat64i32 U`; running the PE under Wine printed
`missing=yes` and `dot=yes` (a nonexistent path reported as existing).

## Fix (`src/main.rs`)

- New `check_runtime_symbol_collisions(cc, rt_obj, exported_names)`, called
  after the runtime object is compiled and before linking. It runs the target
  toolchain's `nm` (`<cc> -print-prog-name=nm`, then `$NM`, then `nm`) on the
  compiled `quill_rt.o` and compares every externally visible symbol
  (undefined imports/requirements and strong definitions) with exported names.
  - Target decoration is derived from `cc -dM -E -`: `_WIN32` strips
    `__imp_` import prefixes, leading underscores, and `@N` stdcall suffixes;
    `__APPLE__` strips the leading Mach-O underscore; ELF compares exact
    names (so Linux `__isoc23_strtoll` does not falsely reject
    `isoc23_strtoll`).
  - If the target cannot be queried, or `nm` cannot be run, the check fails
    closed with a clear error (never silently skips validation when exports
    exist).
  - This is the ABI-level check recommended by the third report: it does not
    depend on knowing header asm aliases or on the probe's identifier
    surface.
- Extended the declaration probe header set with `<utime.h>`,
  `<sys/wait.h>`, and `<sys/epoll.h>` (`__linux__` only) in the POSIX branch,
  closing the `utime`/`waitpid`/`epoll_*` gaps.

## Permanent regression

- `scripts/security_build_regression.sh`:
  - POSIX probe loop now includes `utime waitpid epoll_create epoll_wait`.
  - New zig-gated cross check: exports `stat64i32` against
    `x86_64-windows-gnu` and requires rc≠0 with `error[E032]` naming
    `stat64i32`; then verifies a legitimate `demo_export` still cross-compiles
    (skips cleanly when zig is absent).
- Durable PoC: `redteam/third/compiler/cmp3-02-mingw-asm-alias/repro.py`
  (same wrapper + Wine observation; prints `NOT REPRODUCED` and exits 1 on the
  fixed build).
- `scripts/security_build_regression.sh` result: **132 passed, 0 failed** (up
  from 124 before this cycle).

## Verification

- `cargo build --release` — rc 0.
- Cross repro via `quill build --cc zigcc --link -lws2_32`:
  - `x86_64-windows-gnu`: `error[E032]: exported extern fn collides with a
    runtime symbol (stat64i32); rename the exported function`, rc 1.
  - `x86-windows-gnu`: same rejection (normalization handles `_stat64i32`).
  - The wrapper's probe invocation is handled by zig; the runtime object for
    x86_64 lists `stat64i32 U`, x86 lists `_stat64i32 U`.
- `python3 redteam/third/compiler/cmp3-02-mingw-asm-alias/repro.py` →
  `NOT REPRODUCED: exported stat64i32 rejected with E032`, rc 1.
- `python3 redteam/third/compiler/cmp3-01-export-probe-posix-bypass/repro.py`
  → rc 1 (13/13 names still rejected).
- Header-gap names `waitpid`, `utime`, `epoll_create`, `epoll_wait` → all
  rejected with E032 (probe compile diagnostic).
- Legitimate exports: `demo_export` builds/runs on Linux (default) and
  release with gcc and clang (LTO object symbol scan works), prints `3`;
  cross-compiles on both Windows targets. `stat64i32` on Linux is still
  accepted (not referenced by the Linux runtime; `nm` shows exact-name
  comparison), and `isoc23_strtoll` is still accepted on Linux
  (`__isoc23_strtoll` differs by underscores).
- `bash scripts/check_windows_cross.sh` → rc 0; x86_64 and x86
  cross-compile + Wine smoke both `ok`.
- `bash scripts/security_build_regression.sh` → 132 passed, 0 failed.

## Scope / skipped

- No native Windows host was available; Windows evidence is zig
  cross-compilation + Wine only. Native Windows MinGW nm/COFF behavior is
  expected from the same binutils format but not executed here.
- `--link` object/library symbol interposition (INF3-01) remains
  caller-controlled like `--cc` and is not symbol-probed; accepted limitation.
- `nm` is now required for builds that export symbols; if it is absent the
  build fails closed instead of skipping the check.
