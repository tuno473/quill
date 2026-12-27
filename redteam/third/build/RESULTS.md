# Third build/filesystem trust audit (quill-hardened)

HEAD `8a9cb9e6817a906f7b4af9267d68fe7a0caf6a88`, binary `target/release/quill`.

## Prior finding re-tests

- BUILD-01 (`redteam/pocs/build/cache_poison.sh`): exits 2 at `ls .quill/quill_rt_obj_*.o` — cached runtime object no longer exists. Not reproduced.
- BUILD2-01 (`redteam/post/ssgnet/pocs/build2_header_hijack.sh`): builds/runs, marker `NOT REPRODUCED`, rc=1.
- `scripts/security_build_regression.sh`: 98 passed, 0 failed.
- `scripts/check_windows_cross.sh`: x86_64 and x86 Windows-Wine cross-compile/smoke checks pass (not native Windows).

## New finding 1 — `.quill/tests` symlink arbitrary outside-project deletion / write

`cmd_test` creates `bin_dir = root/.quill/tests` (main.rs:1172), falls back to
writing the transformed test and build dir through it when the source tree is
read-only (:1253-1263), and unconditionally unlinks
`bin_dir/<stem>.quill` (:1306) even if the harness never created that file.

PoC: `poc_test_symlink_delete.sh` (rc=0, REPRODUCED):
- Case 1: `.quill/tests -> ../outside1`; `outside1/check_test.quill` is deleted
  by `quill test check_test.quill` (command reports 1 passed).
- Case 2: read-only `tests/` source triggers fallback; `outside2/.quill/`
  receives `quill_rt.c`, `quill_rt.h`, `build.lock` (mode 600/644) through the
  symlink.
- Only `.quill` itself is checked for symlink (BuildLock/ensure_runtime); the
  `tests` child is not.

## New finding 2 — exported-symbol probe is incomplete

`check_exported_symbols` (main.rs:572-605) compiles a syntax probe without the
runtime's `_GNU_SOURCE`/`_POSIX_C_SOURCE` defines and without `<dirent.h>`;
Windows headers used by `runtime/quill_rt.c` (`winsock2.h`, `ws2tcpip.h`,
`windows.h`, `direct.h`, `io.h`) are likewise omitted from the probe.

A comparison of `nm -u quill_rt.o` against the probe's effective declarations
found 11 POSIX names that pass the probe: `accept4`, `clock_gettime`,
`closedir`, `fchmod`, `fchown`, `freeaddrinfo`, `getaddrinfo`, `lstat`,
`nanosleep`, `opendir`, `readdir`.

PoC: `poc_probe_gap.sh` (rc=0, REPRODUCED): `extern fn readdir(d: int) -> int
{ return 0 }` builds with rc=0; `nm -g .quill/main` shows `T readdir`; running
`fs.list_dir(".")` prints `0` and `READDIR INTERPOSED` despite files in cwd.
An earlier ad-hoc export of `opendir` built and then aborted at runtime
(`free(): invalid pointer`, rc=134). This is a correctness/runtime-safety gap
in the export-collision guard, not privilege escalation (Quill source can
already run arbitrary code in its own output).

## New finding 3 — 0700 private temp dir is rename-swappable via TMPDIR parent

`make_private_temp_dir` (main.rs:658-683) creates `.rt_tmp_<pid>.<seq>.<nanos>`
inside `env::temp_dir()`. Mode 0700 prevents reading/entering directly, but not
renaming/replacing the directory from a parent that permits rename (non-sticky
world-writable TMPDIR, or attacker-controlled TMPDIR parent). No O_NOFOLLOW/
openat-dirfd isolation is used for subsequent compiler reads.

PoC: `poc_tmpdir_swap.sh` (rc=0, REPRODUCED): a separate watcher with only
write access to a 0777 non-sticky `shared_tmp` renames `.rt_tmp_*` to
`.stolen`, creates a replacement at the same path, copies `main.c`/`quill_rt.c`
and substitutes a `quill_rt.h` whose constructor injects a marker. The build
succeeds and the produced `.quill/main` prints `TMPDIR SWAP CONSTRUCTOR` and
writes `MARKER=PWNED`. A transparent slow `cc` wrapper only widens timing.
`/tmp` (sticky) blocks other users from this rename; a same-user attacker can
already edit sources. Caller-selected `TMPDIR` therefore must be trusted.

## New finding / Info — `--link` forwards arbitrary compiler/linker options

`flags.link` is passed verbatim to the second compiler/link command
(main.rs:895-900; the two branches are identical). `quill.toml` is only checked
for existence, so project source cannot set it; this is caller-controlled like
`--cc`.

PoC: `poc_link_injection.sh` (rc=0, REPRODUCED):
- `quill build --link -include --link evil.h` succeeds; the injected header's
  constructor runs in the output (`link_marker=LINK_INJECTED`).
- `quill build --link @rsp.txt` accepts a response file and emits the requested
  linker map (`rspmap.txt`). `-Wl,...` options likewise pass through unchecked.

## Rejected hypotheses / passing hardening checks

- `poc_headers.sh` (rc=0): planted all runtime/generated-C headers (including
  `math.h`, `time.h`, `dirent.h`, POSIX and Windows header names) plus
  `quill_rt.h`/`main.c`/`quill_rt.c` in `.quill`, project root and `src`.
  Default, `--debug`, `--release`, `--emit-c`, and `quill test` all pass with
  no planted-header marker. Wrapper shows `-I<private temp>`, dir 0700, source
  files 0600, no project `-I`; argv flags `-g -O2` (debug), `-O3 -DNDEBUG -flto`
  (release), no leftover temp dirs.
- `poc_output_symlink.sh` (rc=0): pre-existing final binary symlink, dangling
  symlink and hardlink are replaced by rename without altering victims;
  planted `.quill/main.c` symlink is refused by `--emit-c`; `quill clean` on a
  symlinked `.quill` does not follow it; a wrapper-planted symlink at the link
  `-o` temp path is unlinked by gcc/clang and the victim stays untouched
  (build succeeds). The post-compile `is_symlink_path(&bin_tmp)` check is late,
  but tested gcc/clang do not follow a pre-existing `-o` symlink.
- `poc_temp_edges.sh`: umask 0000 → dir 0700, sources 0600 (object 0666 inside
  0700); TMPDIR symlink works and cleans up; missing TMPDIR fails safely;
  relative `TMPDIR=-evil` fails in compiler (source path starts `-`, no
  injection); 4 concurrent builds share TMPDIR with rc=0 and no leftovers.
  `umask 0777` makes `create_new` sources mode 000 (`create_new_private` never
  chmods), so the compiler cannot read `quill_rt.c` and build fails (rc=1,
  permission denied): restrictive-umask availability edge. SIGKILL with a
  sleeping compiler wrapper leaves `.rt_tmp_*` (mode 700, 600 files) behind
  because Drop does not run; cleanup is not crash/signal robust.
- `poc_env_influence.sh`: without CPATH project `stdio.h` is ignored; with
  caller `CPATH=<project>` the planted header runs (`env_marker=CPATH`). Compiler
  environment is inherited, but this requires caller environment, not project
  source (`quill.toml` not parsed).
- `.quill`/runtime/lock symlink refusals and cache-poison regression remain
  effective; native Windows headers/probe behavior was not runtime-tested.
