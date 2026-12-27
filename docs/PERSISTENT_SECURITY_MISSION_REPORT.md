# Persistent Security Hardening Mission — Final Report

**Repository:** `<repo>` — branch `exp/concurrency-runtime`
**Final tested code commit:** `11d40be` (runtime Cycle 9); docs/HEAD at validation: `13e7025`
**Validation report commit:** the commit adding this file on top of `13e7025` (recorded in the final reply)
**Protected original:** `<baseline-repo>` — unchanged throughout
**Report date:** 2026-12-27

---

## 1. Executive verdict

No known exploitable Critical or High severity vulnerability remains open in the
tested Linux/POSIX scope. Every finding discovered across the independent audit
and three adversarial re-attack rounds, plus the nine persistent mission cycles,
has been either:

- **Fixed at the root cause** with permanent regression coverage and a
  re-runnable PoC, or
- **Explicitly accepted** with a bounded, documented rationale (NET-05 slow-client
  queueing on example servers; caller-trust boundaries for `--link`/`CPATH`; a
  documented functional false-positive alias refusal; the confirmed race-only
  SSG-07 TOCTOU window requiring concurrent write access to the site directory;
  and the TOCTOU/hardlink/non-UTF-8 platform boundaries).

The last two High findings (Cycle 6 FMT3-01/BUILD3-03/SSG-05 and Cycle 7
BUILD3-05 symlink/`..` confinement; Cycle 8 SSG-07 config symlink) and the
Cycle 9 runtime findings were each repaired at the shared root cause, covered by
class regressions, and re-attacked after the fixes.

**Readiness recommendation: READY for release within the documented Linux/POSIX
platform scope, with the documented limitations below.** This is not a
claim of absolute security: native Windows/macOS verification, TOCTOU races,
hardlinks, non-UTF-8 filesystem names, and the OOM/fault-injection paths noted
below remain outside demonstrated coverage. Do not merge to Stable, publish, or
push from this mission without the release owner's decision.

---

## 2. Final tested commit and integrity evidence

| Item | Value |
|---|---|
| Branch | `exp/concurrency-runtime` |
| Final code commit | `11d40be` — `runtime: validate decimal float syntax and POSIX socket fd range` |
| Cycle 9 report commit | `13e7025` — `docs: Cycle 9 runtime float syntax and socket fd range report` |
| Full validation result | `bash scripts/validate.sh` → **rc=0, `VALIDATION OK`** on `13e7025` (code tree = `11d40be`); log `<tmp>/validate_final.log` |
| Protected repo HEAD | `8ef6d4919e729264c18dab42f7c3fc1359b09bdb` (branch `mission01-maturation`) |
| Protected repo status | `git status --porcelain` empty |
| Protected aggregate hash | `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c` (excluding `.git`/`target`; matches audit-start baseline) |
| Working tree | clean after every completed cycle; no merge, no push, no publish |

The protected repository's aggregate hash and HEAD matched the baseline at the
start of the mission, after Cycle 8, after Cycle 9, and at finalization.

---

## 3. Complete chronological mission history

### 3.1 Pre-mission baseline (maturation audit and red-team rounds)

**Independent audit — `docs/INDEPENDENT_AUDIT_REPORT.md` (`A-01..A-13`, all fixed):**

| ID | Area / issue | Fix commit |
|---|---|---|
| A-01 | atomic write setuid/setgid mode restoration ordering | `7a841f3` |
| A-02 | concurrent `q_thread_join` double-consumption / use-after-free | `7a841f3` |
| A-03 | unpaired drop/retain hooks double-drop/leak | `7a841f3` |
| A-04 | `%.15g` float/JSON precision loss | `7a841f3` |
| A-05 | undocumented syntactic-only `q_json_is_valid` | `7a841f3`, `e21eda0` |
| A-06 | `q_net_send` `int` chunking overflow | `7a841f3` |
| A-07 | SSG `walk_files` followed symlinks | `84fa3a8`, `8d83718` |
| A-08 | SSG work root relative to cwd | `8d83718` |
| A-09 | Quill/C/Rust HTTP parsing/draining/obs-text divergence | `e21eda0`, `ad72068` |
| A-10 | `is_valid` + parse and non-atomic writes in apps/CLI | `e21eda0` |
| A-11 | generic `unwrap_err`/`ok_or` inference and `os.args` type | `84fa3a8` |
| A-12 | generated closure/thread name collisions | `84fa3a8` |
| A-13 | `recv_chunk` idle-timeout retry regression | `039ac18` |

**Round 1 — `docs/RED_TEAM_SECURITY_REPORT.md` / `docs/RED_TEAM_REMEDIATION_REPORT.md` (18 findings + negative RT-04; all fixed, NET-05 accepted):**

| ID | Severity | Issue | Fix commit |
|---|---|---|---|
| CMP-01 | High | module/function identifier injection (hyphen/newline) | `65d6245` |
| CMP-02 | Low | macro hygiene capture | `65d6245` |
| CMP-03 | Low | exported symbol keyword/prologue collision | `65d6245` |
| CMP-04 | Medium | `#line` debug filename injection | `65d6245` |
| RT-01 | High | recursive array release stack overflow | `90969e0` |
| RT-02 | Medium | JSON cycle silent accept/leak | `90969e0` |
| RT-03 | Low | JSON invalid UTF-8 / surrogate handling | `90969e0` |
| RT-04 | negative | thread join/refcount TSan | — |
| SSG-01 | High | backslash path traversal | `227ad21` |
| SSG-02 | Medium | output-root/`--clean` symlink escape | `227ad21` |
| SSG-03 | Medium | template/partial symlink escape | `227ad21` |
| BUILD-01 | Medium | cached runtime object trust (`cache_poison.sh`) | `e8b9c0e` |
| NET-01..04 | Low | HTTP depth/Content-Length/parser-order/UTF-8 divergence | `9a1acaa` |
| NET-05 | Low/Info | slow-client queue starvation (example servers) | **accepted limitation**; drain reduced in `9a1acaa` |
| STD-01/02 | Low | processor trim/case/CLI parity | `9a1acaa` |

**Round 2 — `docs/POST_REMEDIATION_RED_TEAM_REPORT.md` / `docs/SECOND_REMEDIATION_REPORT.md` (5 new; remediation commits `bc01b37`, `b167854`, `cec2578`, `0ac87ab`, `5975585`, `e6c8385`):**

| ID | Severity | Issue | Fix |
|---|---|---|---|
| CMP2-01 | **High** | raw module name in monomorphized `Option`/`Result` C type names → C preprocessor injection and runtime command execution (bypass of CMP-01) | `bc01b37`: injective encoding of module/struct/enum names in the Polish mangler |
| BUILD2-01 | **Medium** | project-writable `.quill` passed as `-I` include dir → planted `stdio.h` constructor in every binary (bypass of BUILD-01) | `b167854`: compile only from private mode-0700 temp dir; `.quill` no longer `-I`/source |
| CMP2-02 | Low | exported-symbol denylist gaps (C header types/macros/runtime enum constants) | `bc01b37`, `e6c8385`: expanded C11 validation + build-time C compiler probe |
| CMP2-03 | Low | import paths escaping project root | `b167854`: reject absolute/prefix-like imports, canonicalize candidate within canonical root (`E020`) |
| RT2-01 | Low/Info | native C JSON setters accepted C `NULL` child (crash) | `cec2578`: diagnostic panic; typed Quill JSON null still works |

### 3.2 Persistent mission cycles

**Cycle 1 — commit `4aa8d76` (`docs/mission/CYCLE_01_CMP3_VERIFY_SSG04.md`)**
- Verified CMP3-01: exported-symbol probe aligned with runtime TU declarations
  (`_GNU_SOURCE`/`_POSIX_C_SOURCE`, POSIX/Windows headers, `-pthread`); all 74
  non-underscore undefined runtime symbols rejected by the probe.
- Fixed **SSG-04** (Medium, commit `69dbc0c`): ancestor symlink of
  `content_dir`/`templates_dir`/`static_dir` escaped the site root; configured
  source roots now reject ancestor symlinks.

**Cycle 2 — commit `953c945` (`docs/mission/CYCLE_02_BUILD3_01_BUILD3_02.md`)**
- Fixed **BUILD3-01** (Medium): `quill test` deleted/wrote outside the project
  through a `.quill/tests` symlink (unconditional `<stem>.quill` removal,
  read-only fallback write).
- Fixed **BUILD3-02** (Medium, timing/precondition): private temp dir could be
  renamed/swapped through a permissive `TMPDIR` parent; TMPDIR base validation
  and private-temp isolation hardened (swap PoC `poc_tmpdir_swap.sh` injected a
  constructor into produced binaries before the fix).

**Cycle 3 — commit `fa7e819` (`docs/mission/CYCLE_03_RT3_01_NULL_JSON.md`)**
- Fixed **RT3-01** (Low/Info, native embedding hardening): `q_json_obj_set`/
  `q_json_arr_push` dereferenced NULL parent/key/`QStr` data; now diagnostic
  panics. Not reachable from reviewed Quill source.

**Cycle 4 — commit `8759034` (`docs/mission/CYCLE_04_CMP3_02_MINGW_ASM_ALIAS.md`)**
- Independently re-attacked CMP3-01 and found **CMP3-02** (Medium on Windows
  cross toolchain): MinGW asm-alias exported symbols bypassed the export probe;
  compiler now rejects exported symbols colliding with the runtime object.

**Cycle 5 — commit `aa8be70` (`docs/mission/CYCLE_05_BUILD3_RESIDUAL_HIR_JSON.md`)**
- BUILD3 residuals: symlinked `tests/` receiving build cache; BUILD3-02 residual
  (TMPDIR validation only checked the leaf).
- HIR backend emitted unguarded `q_json_get` for missing keys → `SIGSEGV`
  instead of legacy controlled panic; fixed in `src/codegen/hir_gen.rs`.
- Native JSON API null-argument hardening broadened; `q_json_new` initializes
  union members for empty containers.

**Cycle 6 — commit `71faff8` (`docs/mission/CYCLE_06_SOURCE_SYMLINK_SSG_WORKDIR_JSON_FUZZ.md`; artifacts `2594b79`)**

| ID | Severity | Root cause | Fix |
|---|---|---|---|
| FMT3-01 | High | `quill fmt` rewrote host files through symlinked source entries; source path resolution was lexical only | confine source-entry symlinks |
| BUILD3-03 | High | `build`/`run` wrote `.quill` outside the project through symlinked entries | same source-entry confinement |
| BUILD3-04 | Medium | read commands echoed external source content through symlinks | same confinement |
| SSG-05 | High | `.quill-ssg-work` symlink tree trusted | workdir confinement |
| SSG-06 | Medium | `check` accepted symlinked templates; `build` read through them | `validate_templates` uses `util.resolve_confined`; both reject with `E208` |

Also added a runtime JSON differential fuzz harness (Cycle 6 compiler audit
artifacts preserved in `2594b79`).

**Cycle 7 — commit `182c480` (`docs/mission/CYCLE_07_SYMLINK_DOTDOT_TEST_CONFINEMENT.md`)**
- Independent re-attack found **BUILD3-05** (High): four residual bypasses of
  Cycle 6 confinement:
  1. kernel-order symlink-before-`..` bypass (lexical `..` collapse vs OS
     resolution);
  2. 64-ancestor cap in `project_root_above` (70-level nested project missed);
  3. missing no-`quill.toml` cwd anchor;
  4. `quill test` sources not guarded (symlinked test files/dirs).
- Fix: `raw_abs` + kernel-order `walk_segs`/`walk_path` resolving symlinks
  before `..` (fail closed on loops/read errors); unlimited outermost
  `quill.toml` ancestor search; anchor = canonical owning project root or
  canonical cwd; refuse any traversed link strictly below the anchor; rewired
  `source_path_unsafe`/`fmt_target_unsafe`/`build_root_unsafe`; per-test-source
  guard in `cmd_test`.
- Independent re-attack on `182c480` (`<session>`): all
  Cycle 6/7 PoCs `NOT REPRODUCED`; build regression 219/0, SSG 117/0, import
  19/0, tooling pass; extensive bypass matrix blocked; normal project commands
  rc=0. Three non-blocking findings recorded: alias false positive, anchor
  boundary, `find_root` depth cap.

**Cycle 8 — commit `5ac982e` (`docs/mission/CYCLE_08_SSG_CONFIG_SYMLINK.md`)**
- **SSG-07** (High): `load_config` read a symlinked `site.json`/`--config`
  without checking symlinks; `check` accepted it and `build` published the
  external title into 10 files under `dist/`.
- Fix: in `ssg/src/config.quill::load_config`, reject empty normalized path and
  walk every component of the normalized config path checking
  `fs.is_symlink(prefix)` before reading; error `refusing symbolic link in
  config path '<path>'`, exit rc=2 (`E001`). Workers call the same
  `load_config`.
- Regression: `security_ssg_regression.sh` SSG-07 section, suite 133 passed/0
  failed; `ssg/scripts/test.sh` 208/0 `INTEGRATION OK`; PoC
  `redteam/mission/cycle8/ssg/config_symlink_read.sh` → `NOT REPRODUCED`.

**Cycle 9 — commit `11d40be`, report `13e7025` (`docs/mission/CYCLE_09_RUNTIME_FLOAT_SYNTAX_NET_FD.md`)**
New Low findings from the independent runtime/JSON/net re-attack
(`<session>`) of `46626f8` (runtime identical to
`182c480`):

1. **RT9-01 (Low):** `q_str_to_float` copied the string to a NUL-terminated
   buffer and accepted any `strtod` result with `*end==0 && isfinite`, so
   embedded NUL (`"1.5\0junk"` → 1.5), hex/hex-float (`0x10` → 16.0, `0x1p2` →
   4.0), and trailing bytes after a NUL were accepted by `str.to_float`,
   `json.as_float` on strings, and both backends. Fix: `q_float_syntax_ok`
   pre-validates the entire trimmed string as an ASCII decimal float before
   `strtod`.
2. **RT9-02 (Low):** POSIX net functions cast `int64_t` fds to `int` without
   range validation; `(1<<32)|real_fd` aliased an unrelated descriptor so
   Quill-level `net.send`/`net.shutdown`/`net.close` could touch or close a
   real socket (probe closed listener fd 3 and re-bound the port to fd 3).
   Fix: `q_net_fd_valid` rejects negative fds and, on POSIX, values `> INT_MAX`
   before any cast in `q_net_accept`, `q_net_send`, `q_net_try_recv_impl`
   (covers `q_net_recv`), `q_net_set_timeout`, `q_net_shutdown`, `q_net_close`;
   header contract comment added.

Regression: new `tests/security/runtime_float_syntax.c` and
`tests/security/runtime_net_fd_range.c` compiled in default/release/ASan modes
for gcc and clang via `scripts/test_security_runtime.sh` (suite grew 28 → 40
ok checks). PoCs under `redteam/mission/cycle9/runtime/`.

The same runtime re-attack confirmed all prior RT PoCs not reproducible, the
runtime security suite and JSON fuzzers clean (250k + 360k+ cases under
ASan/UBSan/LSan), and threads/refcounts probes clean under TSan. It rejected
JSON mutator ownership bugs, cycle acceptance, and documented-depth panic
hypotheses as non-findings.

---

## 4. Complete finding disposition summary

| Finding | Severity | Status | Notes |
|---|---|---|---|
| A-01..A-13 (13) | High/Medium/Low | Fixed pre-mission | Audit round; evidence in `docs/INDEPENDENT_AUDIT_REPORT.md` |
| CMP-01/RT-01/SSG-01 | High | Fixed | Round 1 |
| CMP-04/RT-02/SSG-02/SSG-03/BUILD-01 | Medium | Fixed | Round 1 |
| CMP-02/03/RT-03/NET-01..04/STD-01/02 | Low | Fixed | Round 1 |
| NET-05 | Low/Info | **Accepted limitation** | slow-client queueing on example servers |
| CMP2-01 | High | Fixed (`bc01b37`) | bypass of CMP-01; blind verifier + lead RCE repro before fix |
| BUILD2-01 | Medium | Fixed (`b167854`) | bypass of BUILD-01 |
| CMP2-02/03, RT2-01 | Low/Low/Info | Fixed | Round 2 |
| CMP3-01, CMP3-02 | Medium/Medium (Windows cross) | Fixed (`4aa8d76`, `8759034`) | Round 3 + Cycle 4 |
| SSG-04, BUILD3-01, BUILD3-02 | Medium | Fixed (`69dbc0c`, `953c945`) | Round 3 + Cycles 1–2 |
| RT3-01 | Low/Info | Fixed (`fa7e819`) | native C API gap |
| INF3-01, INF3-02 | Low/Info | **Accepted caller-trust boundary** | `--link`/`CPATH` are caller-controlled; not symbol-probed |
| INF3-03, INF3-04 | Info | Superseded/resolved | template symlinks now rejected; temp edges documented |
| FMT3-01, BUILD3-03, SSG-05 | High | Fixed (`71faff8`) | Cycle 6 |
| BUILD3-04, SSG-06 | Medium | Fixed (`71faff8`) | Cycle 6 |
| BUILD3-05 | High | Fixed (`182c480`) | Cycle 7, independent re-attack after fix |
| SSG-07 | High | Fixed (`5ac982e`) | Cycle 8 |
| SSG-07 TOCTOU (race-only) | Low–Medium | **Accepted limitation (TOCTOU boundary)** | requires concurrent write access to the site dir during build; static untrusted archive blocked; PoC `redteam/mission/cycle9/ssg_config_toctou/` |
| RT9-01, RT9-02 | Low | Fixed (`11d40be`) | Cycle 9 |

Every fixed finding has permanent regression coverage by class (not just a
point denylist): security runtime suite, `security_build_regression.sh` (219
checks), `security_ssg_regression.sh` (133 checks),
`security_import_regression.sh` (19 checks), compiler security tests, and
apps/SSG functional+security suites.

---

## 5. PoC and independent verification evidence

**PoCs preserved in-repo**
- `redteam/` first/second/third round PoCs and reports (no edits to original
  protected repo).
- `redteam/mission/cycle6/`: build/compiler/SSG PoCs and runtime JSON fuzzer
  (`runtime/json_fuzz.c`).
- `redteam/mission/cycle7/build/`: `dotdot_confinement.sh`, `deep_ancestor.sh`,
  `no_anchor_symlink.sh`, `test_symlink_source.sh`.
- `redteam/mission/cycle8/ssg/config_symlink_read.sh`.
- `redteam/mission/cycle9/runtime/float_nul.sh`, `net_fd_alias.sh`.
- `redteam/mission/cycle9/ssg_config_toctou/repro_toctou.sh` (+ `racer_ex.c`):
  race-only TOCTOU evidence for SSG-07 (see below).

On the final trees all PoCs exit with `NOT REPRODUCED` (rc=1 by convention).

**Independent verification agents**
- Cycle 7 compiler/systems re-attack (`<session>`) on
  `2594b79`/`182c480`: no Cycle 6/7 PoC reproduced; bypass matrix blocked;
  regression suites green; 3 non-blocking limitations.
- Cycle 6 compiler audit artifacts (`2594b79`): F1 fixed; 3 low quirky generic
  compiler issues recorded (`redteam/mission/cycle6/compiler/`).
- Runtime/JSON/net re-attack (`<session>`) on `46626f8`:
  prior RT PoCs blocked; JSON fuzz 250k + extended curated/generated 120k/seed
  under ASan+UBSan+LSan; thread/refcount probes TSan clean; found RT9-01/02,
  both fixed in Cycle 9.
- Final-commit re-attack (`<session>`) on `13e7025`
  (HEAD `13e70254ceb90482a69cab1352514ae4450a1f17`, no tracked changes by the
  agent):
  - `security_build_regression.sh` 219/0, `security_ssg_regression.sh` 133/0,
    `security_import_regression.sh` 19/0, `test_security_runtime.sh` rc 0
    (40 ok), standalone ASan+UBSan builds of the two Cycle 9 tests pass, SSG
    rebuilt from HEAD rc 0.
  - All prior PoCs `NOT REPRODUCED` (cycle9 ×2, cycle8, cycle7 ×4,
    cycle6 build ×5 + compiler symlink PoC).
  - RT9-01 float matrix (~80 cases under ASan+UBSan): 0 failures — embedded NUL
    anywhere, hex/hex-float, inf/nan, unicode digits, junk inside/around,
    huge exponents, malformed forms all rejected; required decimal/subnormal
    spellings accepted; JSON `as_float` panics on invalid strings; Quill
    `str.to_float` invalid input panics `invalid float`.
  - RT9-02 net fd matrix (send/try_recv/recv/accept/set_timeout/shutdown/close):
    0 failures — negative, `INT64_MIN/MAX`, `INT_MAX+1/+2`, `real+(1<<31)`,
    `real+(1<<32)`, `1<<32` all rejected, real fd untouched, no bytes reached
    peer; `INT_MAX` fails cleanly EBADF; real operations still work.
  - SSG-07 config static bypasses all blocked (rc=2 `error[E001]`, no leak):
    symlinked `site.json`, `--config` variants, symlinked parent/deeper
    ancestor dirs, `..` variants, self-loop/dangling links, symlinked cwd +
    symlinked config; symlinked cwd with real config still builds; missing
    config rc=2.
  - **Confirmed race-only finding (accepted TOCTOU boundary):** `load_config`
    checks `fs.is_symlink(config_prefix)` at `ssg/src/config.quill:179` and
    reads via `util.try_read` → `fopen` (`runtime/quill_rt.c:2886`) at
    `config.quill:183`; a concurrent `renameat2(RENAME_EXCHANGE)` exchanging a
    regular config with a symlink to an external config during the build won
    the race (agent: trial 1 in both default and `--config` modes; lead re-run
    of the committed PoC leaked in `cfg` mode trial 1). Severity Low–Medium:
    requires a concurrent writer able to modify the site directory during the
    build (that writer can already modify project sources); not reachable
    from a static untrusted archive. Recorded as accepted bounded limitation
    (same TOCTOU class documented in Cycles 6–8); template/partial read path
    likely shares it (noted, not probed).
- Lead independently verified each release-blocking finding: Cycle 1 CMP3-01
  probe, Cycle 7 `LEAD-CONFIRMED` swap PoC pre-fix, SSG-04 fresh repro, and
  re-ran every regression suite and PoC after each cycle.

---

## 6. Full validation results

**Command:** `bash scripts/validate.sh` on `13e7025` (code `11d40be`), log
`<tmp>/validate_final.log`.
**Outcome: `validate rc=0`, `VALIDATION OK` — 0 FAIL, 0 SKIP step.**

| Step | Result |
|---|---|
| cargo tests (`QUILL_REQUIRE_SANITIZERS=1 cargo test --release`) | PASS |
| quill tests (`./target/release/quill test tests/`) | PASS — 34 passed, 0 failed, 3 skipped (module files with no `main`/`test_*`, informational) |
| memory suite GCC (ASan+UBSan+LSan) | PASS |
| memory suite Clang (ASan+UBSan+LSan) | PASS |
| concurrency harness (ASan/UBSan/LSan + TSan) | PASS — TSan run reports "no races"; 2 of 23 sub-checks skipped under TSan by design (`hooks-pair`, `cycle-across-thread`; both run in the ASan/UBSan/LSan configuration) |
| arith panics (-O0 and -O3 -DNDEBUG) | PASS |
| security runtime (RT-01..RT-03 + Cycle 9) | PASS — 40 ok checks (gcc+clang, default/release/ASan, TSan) |
| security SSG (SSG-01..SSG-03 + SSG-07) | PASS — 133/0 |
| security build cache (BUILD-01/BUILD2-01 + Cycles 6–7) | PASS — 219/0 |
| security import confinement (CMP2-03) | PASS — 19/0 |
| apps functional + security (Quill) | PASS |
| SSG functional + fuzzer | PASS — 208/0, `INTEGRATION OK` |
| portable overflow fallbacks (CC=cc) | PASS |
| Windows cross-compile (zig cc, Wine when available) | PASS — `x86_64-windows-gnu` and `x86-windows-gnu` compiled and Wine smoke passed |
| M5 main Result contract probe | PASS |
| tooling tests (verify, lsp, dwarf, ffi) | PASS |
| phase-2 feature tests (macros, generics, traits, closures, threads, net) | PASS |
| validation script meta-tests | PASS — 18 checks |
| fuzzing | PASS — frontend 20,000 cases (498 parsed, 496 accepted); runtime 100,000 iterations seed end `236426043618196090` |
| mutation testing | PASS — **17/17** mutations detected |
| benchmarks | PASS |

Additional targeted checks run during Cycle 9: standalone ASan+UBSan builds of
the two new tests, `cargo build --release`, `quill run
tests/{basics,stdlib,regression}_test.quill`, and
`security_build_regression.sh` 219/0 — all passed.

---

## 7. Before/after performance and memory

Benchmark harness `bench/suite/run.py --rounds 5` at `2594b79` (runtime code
unchanged through Cycle 9) vs `bench/suite/results/baseline.json`. Workload
times are medians in ms on i5-11400H, 12 threads, 16 GiB:

| workload | baseline | current | note |
|---|---|---|---|
| startup | 0.294 ms | 0.362 ms | small constant overhead |
| scalar | 183.930 ms | 181.841 ms | slightly faster |
| mem_rc | 2.455 ms | 25.318 ms | **regression analyzed below** |
| containers | 49.201 ms | 18.554 ms | 2.7× faster |
| str_ops | 5.281 ms | 2.140 ms | 2.5× faster |
| json_rt | 14.458 ms | 8.159 ms | 1.8× faster |

C baseline vs current on the same host matches for `mem_rc` (13.139 ms baseline
vs 12.852 ms current), while Quill `mem_rc` rose. **Investigation:** the delta
predates Cycles 6–7 (identical on Cycle 5 compiler `pre6`). Branch commit
`eda209f` replaced non-atomic `s->rc++/--` in `q_str_retain/release` and
`q_arr_*` with atomic RMWs (`__atomic_*`) and deferred container release — a
required concurrency-safety fix. The protected-base compiler built locally from
`8ef6d49` runs the same workload at ~11.8 ms vs ~25 ms current per run, so the
refcount-heavy microbenchmark regresses ~2.1× against the locally built base.
No speculative refcount redesign was attempted; alternative ownership schemes
are future work.

Path-confinement microbenchmark (pre-Cycle-6 `aa8be70` vs post-Cycle-7): startup
0.47→0.49 ms, check 0.65→0.66 ms, fmt 0.52→0.53 ms, build-release 346→334 ms,
test 1143→1132 ms, SSG compile 5051→4716 ms — no measurable confinement
overhead.

Memory: peak RSS is unchanged in the suite (e.g. startup 2032 KiB both,
scalar 2160 KiB both, containers ~2280→2312 KiB, str_ops 4796→4560 KiB,
json_rt 2184→2128 KiB). Sanitizer/leak runs (ASan/UBSan/LSan across GCC and
Clang) are clean.

---

## 8. Platform limitations and accepted boundaries

- **Native Windows/macOS not run.** Windows evidence is `zig` cross-compile
  to `x86_64-windows-gnu` and `x86-windows-gnu` plus Wine smoke tests; no
  native Windows or macOS host validation. 32-bit Windows socket `SOCKET`
  width was not tested.
- **TOCTOU:** check-then-use between `lstat`/`readlink` and later path-based
  read/write is not atomic against a concurrent writer in a shared directory.
  Confirmed at the SSG config boundary (Cycle 9 re-attack): a concurrent
  `renameat2(RENAME_EXCHANGE)` swapping a regular config with a symlink during
  the build defeats the Cycle 8 static symlink check and publishes the
  external config (`redteam/mission/cycle9/ssg_config_toctou/`). Fixing this
  at the root requires fd-based `openat`/`O_NOFOLLOW` reads across SSG/runtime
  (config, templates, sources); accepted as a bounded limitation because it
  needs write access to the site directory during the build, a precondition
  that already allows modifying project source inputs.
- **Hardlinks** are not symlinks and are outside confinement scope.
- **Non-UTF-8 filenames** were not fuzzed.
- **External symlinks outside the canonical anchor** are trusted caller paths
  (same policy as `--link`/`CPATH`).
- **`find_root` depth cap 8** (pre-existing functional limit) for no-argument
  commands from deep directories; explicit paths unaffected.
- **Alias functional false positive** (`quill build alias` without trailing
  slash refused, `alias/`, `alias/.`, `build alias/src/main.quill` work) kept
  deliberately as a safe-direction refusal tied to the no-`quill.toml` cwd
  anchor.
- **macOS/benign system symlinks in config paths:** absolute `--config` paths
  through symlinked system prefixes (e.g. `/tmp -> /private/tmp`) are refused
  after Cycle 8 — portability limitation, not a bypass.
- **NET-05:** example HTTP servers use four blocking workers; slow clients delay
  legitimate requests up to bounded timeouts (availability limitation, not a
  memory-safety issue).
- **Caller-trust boundaries:** `--link` forwards compiler/linker options and
  `CPATH` selects headers; both are caller-controlled and not symbol-probed
  (INF3-01/02 accepted).
- **Native C API embedding:** assumes valid retained handles and documented
  contracts; indirect C-API array cycles and `q_json_release` OOM `realloc`
  worklist drop remain unverified (not reachable from typed Quill code).
- **Example-server slow-client and 2 GiB send-chunk paths**, IPv6 connect, and
  EINTR fault injection were not exhaustively exercised.

---

## 9. Remaining risks, accepted limitations, confidence boundaries

1. **No absolute security claim.** Regression suites, fuzzing, mutation
   testing, and independent re-attacks raise confidence but cannot prove the
   absence of unknown defects.
2. **Availability under slow clients (NET-05)** remains a documented
   non-production example-server limitation.
3. **Atomic refcount performance cost** (`mem_rc` ~2.1× vs locally built base)
   is an accepted safety tradeoff for thread-safe shared retain/release.
4. **Filesystem race / hardlink / non-UTF-8 / native OS gaps** bound confidence
   on adversarial shared-directory or unusual-filesystem deployments.
5. **Final-commit independent re-attack status** is recorded in section 5;
   Cycles 1–7 and the runtime fixes have independent or lead-reproduced
   evidence as documented.

## 10. Readiness recommendation

**Ready for release within the documented Linux/POSIX scope and limitations,
subject to the release owner's merge/publish decision.** Before claiming
broader support, run native Windows/macOS validation and decide whether the
accepted NET-05 and caller-trust boundaries are acceptable for the target
deployment.
