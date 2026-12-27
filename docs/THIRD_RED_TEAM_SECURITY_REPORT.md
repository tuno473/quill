# Quill Third Independent Red-Team Security Audit

**Target:** `<repo>`
**Branch / tested commit:** `exp/concurrency-runtime` @ `8a9cb9e6817a906f7b4af9267d68fe7a0caf6a88`
**Release binary:** `target/release/quill` (current; `cargo build --release` no-op at audit start)
**Audit date:** 2026-12-27
**Protected original:** `<baseline-repo>` — HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, branch `mission01-maturation`, `git status --porcelain` empty, aggregate file hash (excluding `.git`/`target`) `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c` (matches audit-start baseline).
**Final verdict:** **NOT READY**

## 1. Executive summary

The second remediation closed every prior finding at its original attack path, and all re-run security regression suites are green. However, an independent third audit that looked past the known PoCs found **four new confirmed Medium findings** (plus one Low/Informational C-API hardening gap). The branch should not be published, merged to Stable, or advertised as security-hardened yet.

**Release blockers (all confirmed on current HEAD):**

1. **CMP3-01 — Export-symbol probe misses POSIX/libc symbols (Medium).** `check_exported_symbols` compiles `export_probe.c` with `-std=c11 -fsyntax-only` and no feature-test macros, and omits `<dirent.h>`/`<signal.h>`. glibc hides the POSIX declarations the runtime itself calls (the runtime defines `_GNU_SOURCE`/`_POSIX_C_SOURCE` before its includes), so an exported `extern fn` named `opendir`, `readdir`, `fchmod`, `clock_gettime`, `nanosleep`, `getaddrinfo`, etc. passes validation, is emitted as `int64_t name(void)`, and interposes the runtime's libc calls. Demonstrated: `fs.list_dir` returns 0, `fs.write_atomic` widens a `0600` file to `0644`, `time.clock_ms()` returns uninitialized garbage, `time.sleep_ms(60)` returns immediately. Windows headers used by the runtime (`winsock2.h`, etc.) are also absent from the probe (static cross-toolchain evidence; native Windows not tested).
2. **SSG-04 — Ancestor symlink of configured source directory bypasses confinement (Medium).** `resolve_confined(base, rel)` lstat-checks `base` itself and every component of `rel`, but never ancestors of `base`. If a site project has `link -> ../outside` and `site.json` sets `content_dir: "link/content"` (same for `templates_dir`/`static_dir`), `build` publishes host files from outside the site root; `ssg check` reports `check ok`. Read/publish escape, not write.
3. **BUILD3-01 — `.quill/tests` symlink causes outside-project deletion and writes (Medium).** `cmd_test` trusts `root/.quill/tests`, falls back to writing transformed tests/runtime through it when the source tree is read-only, and unconditionally unlinks `bin_dir/<stem>.quill` even when the harness never created that file. A symlinked `.quill/tests` lets `quill test` delete an arbitrary matching-stem `.quill` file outside the project and write `.quill/quill_rt.{c,h}` + `build.lock` into the symlink target.
4. **BUILD3-02 — Private temp dir is rename-swappable through a permissive `TMPDIR` parent (Medium, timing-dependent).** The mode-0700 `.rt_tmp_*` directory prevents directory traversal, but a user with rename permission on the `TMPDIR` parent (non-sticky world-writable dir, or attacker-controlled `TMPDIR`) can rename it and substitute a replacement before the compiler reads it; the replacement `quill_rt.c`/`quill_rt.h` is compiled into the output binary. Demonstrated with a transparent slow `cc` wrapper that widens the race; a watcher-only attempt failed 3/3 in lead runs. Default sticky `/tmp` blocks other users; same-UID attackers can already edit source. This contradicts the remediation residual claim that "exclusive creation prevents take-over of created dirs" and upgrades the documented temp-namespace risk from DoS to build-time code injection under permissive `TMPDIR`.

**Low/Informational findings:** RT3-01 native JSON C setters dereference a C `NULL` container/key (native embedder misuse only; not reachable from Quill source). Caller-controlled `--link` forwards arbitrary compiler/linker options (`-include`, `@response-file`) and caller `CPATH` can select project headers; neither is project-source controlled. `ssg check` still accepts symlinked templates/dirs (read-only, previously accepted), and `ssg check` also reports ok on the SSG-04 site. SIGKILL during compile leaves `.rt_tmp_*`; `umask 0777` makes private source files mode 0000 and the build fails cleanly.

**Validation:** All runnable security suites run by the lead passed: `cargo test --release compiler_security` 16/16, build regression 98/98, import regression 19/19, runtime security (22 gcc+clang/ASan/UBSan/TSan checks), SSG regression 81/81, SSG variants 17/17, app security 117/117, Windows cross-compile + Wine smoke (x86_64, x86). Full `scripts/validate.sh`, fuzzing, mutation testing, native Windows/macOS, SSG functional/app functional suites, and benchmarks were not rerun in this audit.

## 2. Scope, methodology, and tested commit

- **Scope:** independent third audit of the second remediation (`docs/SECOND_REMEDIATION_REPORT.md`) and every prior finding/bypass. Three scoped attack streams ran in parallel: compiler/codegen (CMP/CMP2), build/file isolation (BUILD-01/BUILD2-01/`--link`), and systems (imports, runtime JSON, SSG, NET-05/apps). The lead independently re-verified every significant new finding and re-ran all prior PoCs and core security regressions.
- **Constraints respected:** no production source, build scripts, runtime code, existing tests/PoCs/docs, or remediation commits were modified; findings were not fixed. Only new audit artifacts under `redteam/third/` and this report were created. No merge/push/publish. A local audit commit of artifacts/report only is made at the end. The protected original `<baseline-repo>` was only read and its HEAD/status/hash match the audit-start baseline.
- **Method:** source review of trust boundaries (`src/main.rs`, `src/codegen/mod.rs`, `src/hir/mono.rs`, `src/codegen/hir_gen.rs`, `runtime/quill_rt.c`, `ssg/src/{util,builder,pages,config}.quill`) plus isolated PoCs in fresh temp projects against the release binary and current SSG binary. Bounded loopback-only NET-05 tests. No external network.
- **Agent roster:** compiler `<session>`; build `<session>`; systems first session `<session>` hit a transient model-unavailable error and was relaunched as `<session>`. Up to 3 concurrent attack agents; the lead ran independent checks and regression suites.
- **Artifacts:** `redteam/third/compiler/cmp3-01-export-probe-posix-bypass/repro.py`; `redteam/third/build/{RESULTS.md,poc_*.sh}`; `redteam/third/systems/{REPORT.md,ssg04_ancestor_symlink.sh,json_null_parent.c}`. Scratch/logs: `<tmp>/redteam/third/...`, `<tmp>/lead-*.log`.

## 3. New findings summary

| ID | Finding | Severity | Status | Exploitability / preconditions | Evidence / PoC |
|---|---|---|---|---|---|
| CMP3-01 | Export probe misses POSIX/libc symbols; runtime calls interposed | **Medium** | **Confirmed** | Linux/glibc host; a program or imported module exports an `extern fn` named a hidden POSIX symbol; normal `quill build` | `redteam/third/compiler/cmp3-01-export-probe-posix-bypass/repro.py`: 13/13 names pass E032+probe; opendir stub → `fs.list_dir` 0; fchmod stub widens `0600`→`0644`; clock_gettime garbage; nanosleep no-op; getaddrinfo stub linked |
| SSG-04 | Ancestor symlink of `content_dir`/`templates_dir`/`static_dir` escapes site root | **Medium** | **Confirmed** | Untrusted site project contains symlink dir + config path under it; `ssg build` (or `check`). Read/publish escape only; output confinement intact | `redteam/third/systems/ssg04_ancestor_symlink.sh`: build rc=0, `dist/leak.txt:TOPSECRET_STATIC`, `dist/secret/index.html:TOPSECRET_CONTENT`; lead fresh repro rc=0 leaked content/static; `ssg check` says ok |
| BUILD3-01 | `.quill/tests` symlink → outside-project deletion / artifact write | **Medium** | **Confirmed** | Untrusted project has `.quill/tests` symlink; user runs `quill test`; symlink target writable; for deletion, a matching `<stem>.quill` file exists there | `redteam/third/build/poc_test_symlink_delete.sh`: case1 deletes `outside1/check_test.quill`; case2 read-only source fallback writes `outside2/.quill/{quill_rt.c,quill_rt.h,build.lock}` |
| BUILD3-02 | Mode-0700 temp dir rename/swap through permissive `TMPDIR` parent | **Medium** (timing/precondition) | **Confirmed** | Attacker can rename entries in `TMPDIR` parent (non-sticky world-writable or attacker-controlled dir); build runs; race window | `redteam/third/build/poc_tmpdir_swap.sh` (transparent 0.4s slow `cc` wrapper): 8/8 rc=0, constructor injected into binary, `MARKER=PWNED`; lead independent 0.7s-wrapper harness `LEAD-CONFIRMED: SWAPPED_PWNED`; watcher-only version failed 3/3 |
| RT3-01 | JSON C setters dereference NULL parent/key (native API misuse) | **Low/Info** | **Confirmed (hardening gap)** | Native C embedder calls `q_json_obj_set(NULL,...)`, `q_json_arr_push(NULL,...)`, or a `QStr` with NULL data/non-zero len; not reachable from Quill source as reviewed | `redteam/third/systems/json_null_parent.c`: `clean_validations=1/4`; three cases die signal 11; valid double-push exits 0 |
| INF3-01 | `--link` forwards arbitrary compiler/linker options | **Low/Info** | **Accepted limitation (caller-controlled)** | Caller passes untrusted `--link` values (`-include`, `@file`, `-Wl,...`); project source cannot set it | `redteam/third/build/poc_link_injection.sh`: `--link -include --link evil.h` rc=0 + `LINK_INJECTED`; `--link @rsp.txt` rc=0 created linker map |
| INF3-02 | Caller `CPATH` selects project headers | **Info** | **Accepted limitation** | Caller sets `CPATH` to the project tree; compiler environment is inherited | `redteam/third/build/poc_env_influence.sh`: project `stdio.h` ignored normally; with `CPATH=<project>` its constructor runs |
| INF3-03 | `ssg check` accepts symlinked templates/dirs | **Low/Info** | **Accepted read-only gap (prior)** | No write/read escape claimed for `check`; now also passes on SSG-04 site | `redteam/third/systems/ssg04_ancestor_symlink.sh`; `ssg_variants.sh` note (`check ok`, rc 0) |
| INF3-04 | Temp edge robustness | **Info** | **Hardening note** | `SIGKILL` during compile leaves `.rt_tmp_*` (0700/0600); `umask 0777` makes private sources mode 0000 and build fails permission denied | `redteam/third/build/poc_temp_edges.sh`; no leak observed |

## 4. Results for every previous finding (current HEAD `8a9cb9e`)

All 23 known finding IDs (18 first-round + 5 new second-round, with NET-05 tracked across both rounds) were re-tested on the current HEAD. Prior PoCs are expected to exit non-zero when fixed; none of the original attack paths reproduced.

| Prior finding | Status on HEAD | Independent evidence / command result |
|---|---|---|
| CMP-01 (High) module filename C injection | **Fixed** | `redteam/pocs/compiler/cmp01-module-name-injection/newline/repro.py` rc=1 (`preprocessor injection not observed`); module names encoded via `encode_c_ident_fragment` (`src/codegen/mod.rs:24-34`); compiler_security 16/16. Hyphen/newline symbol paths inert. |
| CMP-02 (Low) macro binder hygiene | **Fixed** | `capture.quill` builds/runs and prints `pick=7`; compiler_security tests pass. |
| CMP-03 (Low) export name collision | **Fixed** | `export_keyword.quill` rejected `error[E032]: exported extern fn 'int' is a C keyword`; `q_add_i` also E032 per agent; compiler_security 16/16. Remaining export-symbol guard gap is new **CMP3-01** (below), not the original keyword/helper path. |
| CMP-04 (Medium) `#line` newline injection | **Fixed** | Old `repro.py` rc=0 is a false-positive oracle (substring-matches echoed path); fresh `--debug --emit-c` build with filename `d\n#error DBG_INJECT\n.quill` rc=0 and emitted C contains escaped `#line 1 "d\n#error DBG_INJECT\n.quill"` (`src/codegen/hir_gen.rs` escape path). |
| RT-01 (High) recursive release stack overflow | **Fixed** | `scripts/test_security_runtime.sh` 22/22 pass (gcc+clang deep-release/default/ASan); iterative worklist in `runtime/quill_rt.c`; Quill deep-release test passes. |
| RT-02 (Medium) cyclic JSON accepted in release | **Fixed** | Runtime suite: cycle release ASan/UBSan with `-DNDEBUG` passes; shared DAG releases cleanly; cycle check always-on. |
| RT-03 (Low) invalid UTF-8 JSON accepted | **Fixed** | Runtime suite JSON unicode default/release/ASan passes; strict UTF-8/depth regressions pass. |
| SSG-01 (High) backslash traversal writes outside | **Fixed** | `redteam/pocs/network/ssg01_backslash_traversal.sh` `NOT REPRODUCED` (rc=1); `security_ssg_regression.sh` 81/81. |
| SSG-02 (Medium) output symlink / `--clean` escape | **Fixed** | `redteam/pocs/network/ssg02_out_symlink.sh` not reproduced; SSG variants 17/17; SSG regression 81/81. |
| SSG-03 (Medium) template/content symlink policy bypass | **Fixed for build** | `redteam/pocs/network/ssg03_template_symlink.sh` build failed/not reproduced; SSG regression 81/81. `ssg check` still reports ok on symlinked template (accepted read-only). New ancestor-symlink variant of source dirs is **SSG-04**. |
| BUILD-01 (Medium) trusted cached runtime object | **Fixed** | `redteam/pocs/build/cache_poison.sh` rc=2 (`.quill/quill_rt_obj_*.o` no longer exists); build regression 98/98 confirms cached objects not reused. |
| NET-01 (Low) JSON nesting depth differences | **Fixed** | `apps/tests/test_security_apps.py` 117/117 (39 Quill + 39 C + 39 Rust) covers depth 400/401. |
| NET-02 (Low) huge `Content-Length` status | **Fixed** | Apps suite 117/117 covers oversized/overflow/whitespace/non-digit Content-Length expectations. |
| NET-03 (Low) header-error precedence | **Fixed** | Apps suite 117/117 covers malformed-header vs oversized precedence. |
| NET-04 (Low) invalid UTF-8/lone surrogate JSON bodies | **Fixed** | Apps suite 117/117 covers lone surrogates, bad pairs, invalid UTF-8 rejection and valid pairs. |
| NET-05 (Low/Info) slow-client worker exhaustion | **Remaining — accepted bounded limitation** | Lead `python3 redteam/post/net05/pocs/net05_bounded.py apps/http_server/.quill/server 16 idle 6`: baseline 0.000s; burst 16 slow = 1.936s; sustained probes 2/3 ok, max 2.002s; recovery 0.000s. Systems agent: C 7.91s / 0/3, Rust 8.09s / 0/3; 256-connection probe RSS stable 2.1–2.7 MB, fds 4–8, no crash/leak. Example servers are non-production. |
| STD-01 (Low) Unicode trim/case folding parity | **Fixed** | Apps suite 117/117 covers processor differential expectations. |
| STD-02 (Low) `-0`/surrogate/invalid UTF-8 parity | **Fixed** | Apps suite 117/117 covers `-0`, lone/bad surrogates, invalid UTF-8. |
| CMP2-01 (High) monomorphized ADT module-name injection | **Fixed** | `redteam/post/compiler/pocs/cmp2-01-mono-module-injection/repro.py` rc=1 (`expected #error directive` assertion not met); `rce_repro.py` rc=1 (no marker). Mangler encodes module/type names and checks `used_c_names` (`src/hir/mono.rs:311-330,352`); fallback `Q_G_{id}` cannot collide with user identifiers (`Q_` prefix reserved). |
| CMP2-02 (Low) export denylist gaps | **Fixed for original 13 names** | `redteam/post/compiler/pocs/cmp2-02-export-denylist-gaps/repro.py` rc=1 (no >=8 bypasses); 13/13 named samples rejected E032 per compiler agent; prefixes `q_`/`Q_`/`qf_`/`QJ_`/leading `_` and C keywords rejected. Export guard still incomplete for POSIX probe symbols → new **CMP3-01**. |
| CMP2-03 (Low) import path traversal | **Fixed** | `redteam/post/compiler/pocs/cmp2-03-import-path-traversal/repro.py` rc=1; import regression 19/19; systems agent additionally rejected absolute, UNC/drive/prefix, `..`, NUL, escaping `mod.quill`/`src` symlinks; legit symlinked project root works. Canonicalize→read TOCTOU remains theoretical. |
| BUILD2-01 (Medium) planted `.quill` header hijack | **Fixed** | `redteam/post/ssgnet/pocs/build2_header_hijack.sh` rc=1 `NOT REPRODUCED`; `poc_headers.sh` planted all runtime/generated-C headers and `quill_rt.{h,c}`/`main.c` in `.quill`, root, `src`: default/debug/release/emit-c/test all rc=0, no marker; wrapper shows `-I<private temp>`, dir 0700, files 0600, no project `-I`; build regression 98/98. New temp swap issue is **BUILD3-02**. |
| RT2-01 (Low/Info) NULL JSON child crash | **Fixed** | Runtime suite 22/22 checks; NULL child now hits `q_panic_c("json ... value must not be NULL")` (SIGABRT), regression rejects SIGSEGV. Historical `redteam/post/runtime/pocs/poc_rt2_null_json.c` treats any child signal as "confirmed" and falsely prints confirmed on SIGABRT; `tests/security/runtime_rt2_null_json.c` is the correct oracle. New NULL-parent/key C-API misuse is **RT3-01**. |

## 5. New findings in detail

### 5.1 CMP3-01 — Export-symbol probe misses POSIX/libc symbols (Medium, confirmed)

- **Affected:** `src/main.rs:572-613` (`check_exported_symbols`; probe compiled at `:601-602` with `-std=c11 -fsyntax-only`; called at `:840`), `src/codegen/mod.rs:165-212` (reserved export checks), `runtime/quill_rt.c:1-8` (runtime defines `_GNU_SOURCE`/`_POSIX_C_SOURCE` and calls POSIX functions such as `opendir`/`readdir`/`lstat`/`fchmod`/`clock_gettime`/`nanosleep`/`getaddrinfo`/`accept4`).
- **Root cause:** The probe header set omits `<dirent.h>`/`<signal.h>` and compiles without the feature-test macros the runtime TU uses. Under strict C11 glibc hides those POSIX declarations, so `int <name> = 0;` compiles cleanly for exported names that conflict with the runtime's libc calls. The runtime TU then links against the Quill stub with an incompatible declaration (`int64_t name(void)`), producing UB/misbehavior or a wrong symbol resolution. The second remediation claim that the probe covers the POSIX headers the runtime TU includes is inaccurate.
- **PoC / commands:**

```
cd <repo>
python3 redteam/third/compiler/cmp3-01-export-probe-posix-bypass/repro.py
# rc=0
BYPASS: 13/13 POSIX/libc names pass E032 + export probe
OPENDIR: control count=2, exported opendir stub -> count=0
OPENDIR legacy backend: count=0
FCHMOD: control keeps 0o600, exported fchmod stub widens to 0o644
CLOCK_GETTIME: control t=... exported clock_gettime stub -> t=<uninitialized garbage>
NANOSLEEP: control dt=60ms, exported nanosleep stub -> dt=0ms
GETADDRINFO: exported getaddrinfo passes validation and links; generated C declares int64_t getaddrinfo(void); runtime q_net_tcp_connect call binds to the stub
CONFIRMED: CMP3-01 export-probe bypass + runtime symbol interposition
```

  Names verified passing: `accept4`, `clock_gettime`, `closedir`, `fchmod`, `fchown`, `freeaddrinfo`, `getaddrinfo`, `lstat`, `nanosleep`, `opendir`, `readdir`, `usleep`, `kill`. Lead mechanism check: compiling `int clock_gettime = 0; int opendir = 0; int lstat = 0;` with `cc -std=c11 -fsyntax-only` succeeds ("strict c11: probe compiles (names hidden)"); adding `-D_GNU_SOURCE` or `-D_POSIX_C_SOURCE=200809L` rejects ("conflict visible"). Lead build of `extern fn opendir() -> int { return 0 }` with `--emit-c`: `.quill/main.c:153 int64_t opendir(void);`, definition at `:167`, `nm .quill/main` shows `T opendir`.
- **Windows-host probe gap:** `check_exported_symbols` excludes all Windows headers under `#ifndef _WIN32` (main.rs:581). Static cross-toolchain check (zig cc `x86_64-windows-gnu -std=c11 -c`): a probe-shaped file with the current probe headers accepts `socket`, `connect`, `bind`, `recv`, `send`, `closesocket`, `WSAStartup`, `WSACleanup`, `_open` (rc=0); including `<winsock2.h>` makes `socket` conflict visible (rc=1). This is cross-toolchain static evidence only; native Windows host behavior was not tested.
- **Impact:** silent miscompilation/UB, state corruption (permission widening `0600`→`0644`), uninitialized reads, broken fs/net/time behavior. No direct code execution or memory-corruption RCE was demonstrated. Precondition: Linux/glibc host and a program/imported module exporting one of these names; normal `quill build`.
- **Demonstrated vs theoretical:** Interposition and behavioral effects demonstrated on HEAD; Windows-host behavior theoretical/untested.

### 5.2 SSG-04 — Ancestor symlink of configured source directory escapes site root (Medium, confirmed)

- **Affected:** `ssg/src/util.quill:156-173` (`resolve_confined`; base check at `:161` checks only the final `base`), `ssg/src/builder.quill:450-451` (templates/content joined from `cfg.root`), `:260,291` (static), `ssg/src/pages.quill:186`, `ssg/src/util.quill:295-298` (`walk_files` checks only `dir` itself), `ssg/src/config.quill:187-193` (only lexical `is_safe_rel_path`).
- **Root cause:** `resolve_confined` and `walk_files` do not lstat the ancestor components of the configured `content_dir`/`templates_dir`/`static_dir` under the project root. A symlinked directory entry (`link -> ../outside`) referenced by a path under it (`content_dir: "link/content"`) is followed. Output-dir confinement remains intact, so this is read/publish escape, not arbitrary write.
- **PoC / output:**

```
cd <repo>
bash redteam/third/systems/ssg04_ancestor_symlink.sh
# build rc=0
# VULNERABLE: files from outside site root were published:
# dist/leak.txt:1:TOPSECRET_STATIC
# dist/secret/index.html:2:<p>TOPSECRET_CONTENT</p>
```

  Lead independent fresh project (`site/link -> ../outside`, `site.json` pointing content/templates/static at `link/...`): `main build` rc=0, `build ok: 1 pages... 1 assets`; `dist/a.txt:1:STATIC_LEAD_SECRET`, `dist/s/index.html:2:<p>CT_LEAD_SECRET</p>`. Systems agent isolated variants: content-only, templates-only, static-only each leaked (`CT_SECRET`/`TPL_SECRET`/`ST_SECRET`); `ssg check` printed `check ok` (rc 0).
- **Impact:** an untrusted site project can make the trusted build read any host-readable file reachable by the symlink and publish it into `dist/` (information disclosure/exfiltration if published/served). No write outside site root. Precondition: project contains the symlink directory entry and config references a path under it.

### 5.3 BUILD3-01 — `.quill/tests` symlink causes outside-project deletion and write (Medium, confirmed)

- **Affected:** `src/main.rs:1153` (`cmd_test`), `:1172` (`bin_dir = root/.quill/tests`), `:1252-1263` (read-only source fallback writes transformed test into `bin_dir`), `:1306` (unconditional `remove_file(bin_dir.join(format!("{}.quill", stem)))`). `BuildLock`/`ensure_runtime` refuse a symlinked `.quill` root but not the `tests` child.
- **Root cause:** `.quill/tests` is trusted; the fallback writes through it and cleanup deletes `bin_dir/<stem>.quill` even when the harness never created that file.
- **PoC / output:**

```
cd <repo>
bash redteam/third/build/poc_test_symlink_delete.sh
# ok check_test.quill (1 test) / 1 passed, 0 failed
# case1 rc=0
# REPRODUCED-DELETE: outside1/check_test.quill was deleted through .quill/tests symlink
# case2 rc=0
# REPRODUCED-WRITE: fallback wrote build artifacts through .quill/tests symlink:
# ... .quill/quill_rt.c (600), .quill/quill_rt.h (600), .quill/build.lock (644)
# REPRODUCED
```

- **Impact:** arbitrary deletion of a matching-stem `.quill` file in the symlink target directory, and writes of runtime/build artifacts through the symlink on read-only source fallback. Precondition: untrusted checkout contains `.quill/tests` symlink; user runs `quill test`; target dir writable. No code execution beyond running the project's own tests was demonstrated.

### 5.4 BUILD3-02 — Private temp dir rename/swap through permissive `TMPDIR` parent (Medium, confirmed with timing window)

- **Affected:** `src/main.rs:656-683` (`make_private_temp_dir` creates `.rt_tmp_<pid>.<seq>.<nanos>` under `env::temp_dir()`), `:817-837` (writes `quill_rt.{h,c}`/`main.c` into it and invokes compiler by path), compile calls at `:847-88x`.
- **Root cause:** mode 0700 prevents traversal into the directory but does not prevent renaming/replacing the directory by a user with write permission on the parent directory; subsequent compiler reads by pathname can be redirected to a substituted directory. No directory-fd / identity revalidation is used.
- **PoC / output:**

```
cd <repo>
bash redteam/third/build/poc_tmpdir_swap.sh
# build rc=0
# swapped .../shared_tmp/.rt_tmp_<pid>.<seq>.<nanos>
# TMPDIR SWAP CONSTRUCTOR (binary run)
# MARKER=PWNED
# REPRODUCED: swapped TMPDIR child injected constructor into built binary
```

  The PoC uses a 0777 non-sticky `shared_tmp` and a transparent 0.4s slow `cc` wrapper solely to widen the timing window. Lead ran the updated script 8/8 success; a lead-owned independent harness (0.7s slow wrapper) reproduced `LEAD-CONFIRMED: SWAPPED_PWNED`. The earlier watcher-only version (no slow wrapper) failed 3/3 lead runs, so the race is timing-dependent.
- **Impact:** attacker-controlled C code (`quill_rt.c`/`quill_rt.h`) is compiled into the produced binary (build-time supply-chain injection; constructor executes when binary runs). Precondition: attacker can rename entries in the `TMPDIR` parent. Default sticky `/tmp` blocks other-user renames; a same-UID attacker can already edit source. Caller-selected `TMPDIR` pointing at a shared non-sticky directory makes the cross-user risk real.

### 5.5 RT3-01 — JSON C setters dereference NULL container/key (Low/Informational, confirmed)

- **Affected:** `runtime/quill_rt.c:3991-4005` (`q_json_obj_set` dereferences `j->kind` at `:3992` before any NULL check; `q_json_arr_push` at `:4001`), NULL-data key path in `q_map_set_raw` (~`:2175`).
- **PoC / output:** `redteam/third/systems/json_null_parent.c` compiled with the runtime (`-O2 -DNDEBUG`, and ASan/UBSan per agent):

```
obj_set(NULL parent, valid child): child died signal 11 (no clean validation)
arr_push(NULL parent, valid child): child died signal 11 (no clean validation)
obj_set(valid parent, NULL-data key len=5): child died signal 11 (no clean validation)
arr_push same QJson* twice then release: child exited 0
clean_validations=1/4
```

- **Reachability:** generated Quill code passes non-NULL containers/valid `QStr` keys; typed Quill JSON null is a non-NULL `QJ_NULL` node; RT2-01 NULL child is fixed. Native C embedder API misuse only; hardening gap, not reachable from Quill source as reviewed.

### 5.6 Informational / accepted-limitation observations

- **INF3-01 `--link` option forwarding:** `src/main.rs:895-900` forwards each `--link` value verbatim to the link command. `poc_link_injection.sh`: `--link -include --link evil.h` rc=0 and constructor writes `LINK_INJECTED`; `--link @rsp.txt` rc=0 and processes the response file (`rspmap.txt` created). Caller-controlled like `--cc`; `quill.toml` is not parsed, so project source cannot set it. External `--link` libraries/objects are also outside the export-symbol probe (ABI collision concern).
- **INF3-02 inherited compiler environment (`CPATH`/`C_INCLUDE_PATH`):** `poc_env_influence.sh`: without `CPATH` planted project `stdio.h` is ignored; with `CPATH=<project>` its constructor runs. Requires caller environment, not project source.
- **INF3-03 `ssg check` symlink acceptance:** prior accepted read-only gap; `ssg_variants.sh` notes `check` followed symlinked template and said ok; SSG-04 site also prints `check ok`.
- **INF3-04 temp edge robustness:** `poc_temp_edges.sh`: `umask 0000` → dir 0700/sources 0600; TMPDIR symlink and missing/relative TMPDIR handled safely (relative `-evil` fails in compiler, no injection); 4 concurrent builds rc=0 with no leftovers. `umask 0777` makes private sources mode 0000 (create_new_private does not chmod) so compile fails permission denied (availability edge). SIGKILL during compile leaves `.rt_tmp_*` (dir 700/files 600) because `Drop` does not run.
- **Passing hardening checks (no regression):** `poc_headers.sh` (planted all runtime/generated-C headers + `quill_rt.{h,c}`/`main.c` in `.quill`/root/`src`; default/debug/release/emit-c/test rc=0, no marker, wrapper shows private `-I`, dir 0700/files 0600, debug `-g -O2`, release `-O3 -DNDEBUG -flto`, no project `-I`, no leftover temp). `poc_output_symlink.sh` (final binary symlink/dangling symlink/hardlink replaced by rename with victims untouched; `--emit-c` refuses symlinked `.quill/main.c`; `quill clean` does not follow symlinked `.quill`; wrapper-planted link `-o` symlink not followed by gcc/clang).

## 6. Independent verification (lead)

The lead did not rely on agent transcripts for any new finding or prior-finding status. Independent checks run on HEAD `8a9cb9e`:

| Finding | Lead verification performed | Result |
|---|---|---|
| CMP3-01 | Compiled probe-shaped C with `cc -std=c11 -fsyntax-only` (pass) vs `-D_GNU_SOURCE`/`-D_POSIX_C_SOURCE=200809L` (conflict); built `extern fn opendir() -> int { return 0 }` with `--emit-c`: generated `.quill/main.c` declares/defines `opendir`, `nm .quill/main` shows `T opendir`; ran agent PoC `repro.py` (13/13 names pass; opendir/fchmod/clock_gettime/nanosleep/getaddrinfo effects); cross-toolchain `zig cc -target x86_64-windows-gnu -std=c11 -c` probe check (current headers accept `socket` etc. rc=0; `<winsock2.h>` conflict rc=1; static only, not native) | Confirmed |
| SSG-04 | Fresh minimal site (`link -> ../outside`, content/static/templates under `link/...`), rebuilt with current SSG binary: build rc=0, `dist/a.txt:1:STATIC_LEAD_SECRET`, `dist/s/index.html:2:<p>CT_LEAD_SECRET</p>`; `ssg check` prints `check ok`, rc=0; ran agent `ssg04_ancestor_symlink.sh` | Confirmed |
| BUILD3-01 | Ran `poc_test_symlink_delete.sh`: case 1 rc=0, `outside1/check_test.quill` deleted through symlink; case 2 rc=0, `outside2/.quill/{quill_rt.c,quill_rt.h,build.lock}` written through symlink | Confirmed |
| BUILD3-02 | Ran `poc_tmpdir_swap.sh` 8 consecutive times with 0.4s slow `cc` wrapper: 8/8 rc=0, swap landed, constructor injected, `MARKER=PWNED`; independent lead harness with 0.7s wrapper (`LEAD-CONFIRMED: SWAPPED_PWNED`); original watcher-only attempt without slow compiler failed 3/3 | Confirmed (timing-dependent) |
| RT3-01 | Built/ran `json_null_parent.c` against runtime: three NULL-parent/key cases die signal 11, valid double-push exits 0, `clean_validations=1/4`; agent also ran ASan/UBSan | Confirmed (native C API only) |
| INF3-01/02 | Ran `poc_link_injection.sh` (`-include` constructor marker, `@rsp` linker map) and `poc_env_influence.sh` (project `stdio.h` ignored by default; constructor runs with caller `CPATH=<project>`) | Confirmed as caller-controlled |
| BUILD-01 / BUILD2-01 | `bash redteam/pocs/build/cache_poison.sh` rc=2 (cache object no longer exists); `SCRATCH=... bash redteam/post/ssgnet/pocs/build2_header_hijack.sh` rc=1 `NOT REPRODUCED`; `poc_headers.sh` clean | Fixed / not reproduced |
| Prior compiler PoCs | CMP-01 `repro.py` rc=1; CMP-02 `capture.quill` prints `pick=7`; CMP-03 `export_keyword` E032; CMP-04 fresh debug newline-filename build rc=0 with escaped `#line` (old `repro.py` false-positive substring oracle noted); CMP2-01 `repro.py`/`rce_repro.py` rc=1; CMP2-02 `repro.py` rc=1 (13 denylist names rejected); CMP2-03 `repro.py` rc=1 plus import regression | Fixed (CMP2-02 only for original denylist; see CMP3-01) |
| Prior SSG/build PoCs | SSG-01/02/03 `NOT REPRODUCED`; `redteam/post/ssgnet/pocs/ssg_variants.sh` 17 PASS / 0 FAIL; output-symlink and temp-edge probes as above | Fixed for build; `ssg check` read-only gap accepted |
| Protected repo | `git -C <baseline-repo> rev-parse HEAD` = `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`; `git status --porcelain` empty; aggregate hash `find . -path ./.git -prune -o -path ./target -prune -o -type f -print0 \| sort -z \| xargs -0 sha256sum \| sha256sum` = `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c` | Matches audit-start baseline |

## 7. Validation results, skips, and platform limits

### 7.1 Suites actually run (all on HEAD `8a9cb9e`)

| Command | Result |
|---|---|
| `cargo test --release compiler_security` | 16 passed, 0 failed (141 filtered) |
| `bash scripts/security_build_regression.sh` | 98 passed, 0 failed (`SECURITY BUILD REGRESSION OK`) |
| `bash scripts/security_import_regression.sh` | 19 passed, 0 failed |
| `bash scripts/test_security_runtime.sh` | 22 `ok` checks, rc 0 (gcc+clang, default/release/ASan/UBSan/TSan, deep release, JSON cycle/NULL/UTF-8/depth) |
| `bash scripts/security_ssg_regression.sh` | 81 passed, 0 failed |
| `bash redteam/post/ssgnet/pocs/ssg_variants.sh` | 17 PASS, 0 FAIL |
| `python3 apps/tests/test_security_apps.py` | 117/117 (39 each Quill/C/Rust) |
| `bash scripts/check_windows_cross.sh` | rc 0: `x86_64-windows-gnu` and `x86-windows-gnu` cross-compile + Wine smoke ok |
| `python3 redteam/post/net05/pocs/net05_bounded.py apps/http_server/.quill/server 16 idle 6` | baseline 0.000s; burst 16 slow clients = 1.936s; sustained 3 probes: 2 ok / 1 failed, max delay 2.002s, 44 slow replacements; recovery 0.000s |
| `bash -n redteam/third/build/*.sh` | syntax OK (agent) |

### 7.2 Not run / skipped

- Full `scripts/validate.sh` (including benchmark/performance/SSG functional/app functional/LSP suites) was intentionally not rerun; only targeted security suites and PoCs were run.
- No fuzzing, mutation testing, symbolic execution, or large-scale differential testing beyond the existing app security suite and bounded NET-05 loopback probe.
- Native Windows and native macOS build/run/security testing was not possible in this environment; `check_windows_cross.sh` is a `zig` cross-compile plus optional Wine smoke test of `tests/concurrency/win_smoke.c`, **not** the Quill compiler, the export-symbol probe, or native Windows-host headers. Windows-host header coverage (`winsock2.h`, `ws2tcpip.h`, `windows.h`, `direct.h`, `io.h`) remains unverified at runtime; only static cross-toolchain evidence is reported.
- No external network, real deployment, or production hosting was exercised; NET-05 was bounded to loopback.
- LSP overlay and canonicalize→read TOCTOU paths were code-reviewed only; no reliable exploit was demonstrated.
- `--link` symbols/objects are not covered by the export-symbol probe; only forwarding behavior was tested.

### 7.3 NET-05 starvation/resource evidence

- Loopback Quill server (release-built `apps/http_server/.quill/server`): baseline 0.000s; 16 idle slow clients cause a legitimate burst delay of ~1.94s; during 6s sustained load 2/3 legitimate probes still succeeded with max delay ~2.00s and replacement cycling (44 slow replacements). Recovery after load was immediate (0.000s).
- Systems agent cross-server measurements on the same workload: C server ~7.91s burst, 0/3 sustained probes; Rust server ~8.09s burst, 0/3 sustained probes. A 256-connection probe showed RSS stable at 2.1–2.7 MB, file descriptors 4–8, immediate recovery, no crash/leak.
- Prior round evidence also showed 16 trickle clients delaying Quill ~8.0s and 32 slow clients yielding 0/3 probes. This confirms per-connection timeouts do not bound aggregate availability; the example servers remain non-production and this is tracked as an accepted bounded limitation, not a newly discovered blocker.

## 8. Residual risks and accepted limitations

1. **NET-05 slow-client queue delay:** even with per-connection timeouts, a bounded number of slow clients can delay legitimate requests by seconds and, at higher counts, starve them; resources remain bounded (no crash/leak) and example servers are non-production. Documentation should state this clearly.
2. **`ssg check` symlink acceptance:** read-only lint still reports `check ok` for symlinked templates/configured directories, including the SSG-04 ancestor-symlink layout. If `check` is consumed as a safety gate, this is misleading even though `build` blocks direct template/content symlinks and output confinement remains intact.
3. **RT3-01 native C API misuse:** Quill-generated code paths reviewed do not reach `q_json_obj_set(NULL,...)`; native embedders can still crash with SIGSEGV on NULL parent/key rather than clean validation.
4. **BUILD3-02 precondition scope:** default sticky `/tmp` prevents cross-user rename; the attack requires a permissive/shared non-sticky `TMPDIR` parent or attacker-controlled `TMPDIR`. Same-UID attackers can edit source anyway. The residual-risk wording in `docs/SECOND_REMEDIATION_REPORT.md` should be corrected.
5. **Caller-controlled toolchain inputs:** `--cc`, `--link` (`-include`, `@file`, `-Wl,...`), inherited `CPATH`/`C_INCLUDE_PATH` and related compiler env are trusted caller inputs. They are not project-source controlled, but a wrapper that forwards attacker-supplied flags/environment gets code execution in the build.
6. **Other races/robustness:** `ensure_runtime`/`BuildLock` check-then-open patterns and import canonicalize→read TOCTOU remain theoretical; SIGKILL during compile leaves a 0700/0600 `.rt_tmp_*` directory; `umask 0777` makes temp source files mode 0000 and the build fails permission denied. No leak was shown.
7. **CMP3-01 Windows surface:** static cross-toolchain check indicates the same probe gap for Windows socket/runtime symbols, but no native Windows host test was possible; generated code/runtime Windows-host headers were not exercised beyond the smoke test.

## 9. Release blockers and recommended actions

No production code was modified in this audit. Recommended minimal fixes (owner decision; not applied):

| Blocker | Recommended action |
|---|---|
| **CMP3-01** export probe gap | Make `check_exported_symbols` compile under the same feature-test macros and include set as the runtime TU (or check exported symbols against the runtime object's strong/undefined symbol table and reject any collision, including POSIX and Windows socket symbols), rather than relying on a strict-C11 declaration probe. Add regression tests for `opendir`, `readdir`, `fchmod`, `clock_gettime`, `nanosleep`, `getaddrinfo`, etc., and for Windows headers under the cross toolchain. |
| **SSG-04** ancestor symlink read escape | In `resolve_confined`/config validation and `walk_files`, canonicalize or lstat every component from the site root through each configured `content_dir`/`templates_dir`/`static_dir` (not just the final path), rejecting any symlink ancestor; make `ssg check` report the same rejection. Add content/templates/static ancestor-symlink regressions. |
| **BUILD3-01** `.quill/tests` symlink deletion/write | Refuse a symlinked `.quill` or `.quill/tests` (and any symlink component) before test/build artifact handling; write per-test outputs to a private per-run temp dir (or verify `bin_dir` is a real directory under the project root with no symlink components); only remove a test binary/file that the harness itself created, never an arbitrary pre-existing `bin_dir/<stem>.quill`. |
| **BUILD3-02** permissive `TMPDIR` parent swap | Create the private temp directory under a private per-user directory with verified permissions, or open/retain a directory fd and operate via `openat`/`fstat` identity checks rather than trusting a pathname under an untrusted parent; at minimum detect a world-writable non-sticky parent and fail safely (documenting the trust requirement). Fix the residual-risk claim in `docs/SECOND_REMEDIATION_REPORT.md` regardless. |
| **RT3-01** (non-blocking) | Add NULL-safe validation to `q_json_obj_set`/`q_json_arr_push` and reject NULL-data keys with a clean panic; cover via runtime C regression. |
| **NET-05** (accepted) | Keep example servers labeled non-production; document that individual timeouts do not bound aggregate queue delay/starvation (or add admission/queue limits if production claims are intended). |
| **Documentation / residual** | Correct temp-namespace wording, document caller-controlled `--link`/`CPATH` trust boundary, and state that `ssg check` is not a confinement guarantee for symlinks. |

Until the four Medium blockers are fixed and re-verified, the branch should be considered **NOT READY** for public release, Stable merge, or a "security-hardened" claim.

## 10. Audit integrity

- Tested commit: `8a9cb9e6817a906f7b4af9267d68fe7a0caf6a88` (`exp/concurrency-runtime`). No tracked production source, build script, runtime, existing test/PoC, or remediation commit was modified.
- Changes introduced by this audit are limited to new files under `redteam/third/` and this report; they are committed together as audit artifacts only, with the working tree left clean.
- Protected `<baseline-repo>` remained untouched (HEAD, status, and aggregate hash verified against the audit-start baseline). No merge, push, or publish was performed.
- Ephemeral logs under `<tmp>/redteam/third/...` and `<tmp>/lead-*.log` were not committed; the committed scripts/reports and command outputs quoted above are the reproducible evidence.
