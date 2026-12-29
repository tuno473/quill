# Quill — Second Remediation Report

- **Date:** 2026-12-27
- **Branch:** `exp/concurrency-runtime`
- **Baseline before this remediation:** `409e0cb` (`docs: add post-remediation red-team assessment`)
- **Scope:** close the remaining findings from `docs/POST_REMEDIATION_RED_TEAM_REPORT.md` (CMP2-01, BUILD2-01, CMP2-02, CMP2-03, RT2-01, NET-05) and confirm the prior 18 findings still hold.
- **Out of scope:** no third independent audit was started, no Stable merge was attempted, and nothing was published to GitHub. The protected original `/path/to/quill-baseline` was not used as a working directory or modified.

## 1. Verdict

Both release blockers from the prior report are fixed at their trust boundaries and their original PoCs, plus the additional variants tested here, no longer reproduce:

- **CMP2-01 (High, CMP-01 bypass): FIXED** — monomorphized `Option`/`Result`/ADT C type names no longer embed raw module or type names.
- **BUILD2-01 (Medium, BUILD-01 bypass): FIXED** — the compiler no longer uses the project-writable `.quill` directory as an include directory or as the source directory when compiling generated C.

CMP2-02 and CMP2-03 are fixed; RT2-01 is fixed; NET-05 remains an accepted, documented availability limitation of the non-production example servers.

**Important:** green test suites are regression evidence, not a passed security audit. This report records the lead's own validation; independent re-verification of the fixes and a release decision are still required before any public release. The branch was not merged to Stable and nothing was published.

## 2. Finding disposition

| Finding | Severity | Status | Summary |
|---|---|---|---|
| CMP2-01 | High | **FIXED** | Module and struct/enum names encoded with the existing injective C-fragment encoder in the Polish mangler; encoded lengths used in the length prefix. |
| BUILD2-01 | Medium | **FIXED** | Runtime and generated C are copied to a private mode-0700 temp directory (files 0600) and compiled only from there; project `.quill` is no longer passed to `-I` or used as compile source. |
| CMP2-02 | Low | **FIXED** | Expanded C11/reserved-symbol validation plus a build-time C compiler probe against the same headers the runtime TU sees; reports actionable `E032`. |
| CMP2-03 | Low | **FIXED** | Import paths are rejected if absolute/prefix-like and canonicalized candidates must stay inside the canonical project root (`E020`). |
| RT2-01 | Low/Info | **FIXED** | Native C JSON setters reject C `NULL` children with a panic diagnostic; typed Quill JSON null (non-NULL `QJson` with `QJ_NULL`) still works. |
| NET-05 | Low/Info | **ACCEPTED RISK** | Four blocking workers per example server; slow clients delay legitimate requests up to the bounded timeout. Documented as a non-production limitation with bounded loopback evidence and regression checks. |

### Prior findings (still fixed after this remediation)

| Prior ID | Status | Notes |
|---|---|---|
| CMP-01 | **FIXED** | Original identifier encoding intact; the monomorphized bypass (CMP2-01) is now closed too. |
| CMP-02 | **FIXED** | Binder hygiene unchanged; regression suite passes. |
| CMP-03 | **FIXED** | Residual export denylist gap (CMP2-02) closed. |
| CMP-04 | **FIXED** | `#line` escaping unchanged; regression suite passes. |
| RT-01 | **FIXED** | Iterative release worklist unchanged; deep release tests pass. |
| RT-02 | **FIXED** | JSON cycle detection always-on; tests pass. |
| RT-03 | **FIXED** | Strict UTF-8/depth validation unchanged; tests pass. |
| BUILD-01 | **FIXED** | No cached runtime object reuse; the include-path bypass (BUILD2-01) is now closed too. |
| SSG-01 | **FIXED** | Backslash/path confinement regressions pass. |
| SSG-02 | **FIXED** | Output/ancestor/clean symlink refusals pass. |
| SSG-03 | **FIXED** | Build refuses symlinked templates/partials before writes. `ssg check` remains a read-only informational check on a symlinked template (no read/write escape). |
| NET-01 | **FIXED** | JSON depth limit 400 verified across all three servers. |
| NET-02 | **FIXED** | Oversized/overflowing `Content-Length` returns 413 consistently. |
| NET-03 | **FIXED** | Malformed syntax precedes size errors (400/501 before 413). |
| NET-04 | **FIXED** | Invalid UTF-8 / lone surrogates rejected consistently. |
| STD-01 | **FIXED** | ASCII-only trim/fold aligned across processor implementations. |
| STD-02 | **FIXED** | `-0`, lone surrogates, invalid UTF-8, NUL keys and CLI semantics aligned. |

## 3. Root causes, decisions and rejected alternatives

### CMP2-01 — raw module/type names in monomorphized C identifiers

**Root cause.** CMP-01 encoded ordinary function/type identifiers, but `mangle_type_polish_bounded` in `src/hir/mono.rs` still wrote raw module names and raw struct/enum names into `N{len}_{module}_{type}_` / `E{len}_{module}_{type}_` Polish type names for `Option`/`Result` over module-local ADTs. A newline in a module filename therefore reached generated C as a live preprocessor directive (`#error`), and a crafted payload produced native code execution from a clean build.

**Fix.** `mangle_type_polish_bounded` now encodes the module name and the struct/enum name with the existing `encode_c_ident_fragment` and uses the encoded length in the length prefix. The encoding is injective, so the type-name scheme keeps its no-collision property. Tests in `src/hir/compiler_security_tests.rs` cover hostile module names and generated-C inertness.

**Rejected alternatives.** A character denylist or ad-hoc stripping would repeat the CMP-01 mistake; dropping the length prefix would break injectivity; disabling module-local ADTs would break supported semantics.

**Residual risk.** None identified for generated identifiers; the boundary is the single encoding function used by both ordinary and monomorphized paths.

### BUILD2-01 — compiler include/source trust in project-writable `.quill`

**Root cause.** BUILD-01 stopped linking cached runtime objects, but both C compiler invocations still passed `-I<project>/.quill`, and generated C was compiled from that directory. GCC searches the source directory for quoted includes, so a planted `.quill/stdio.h` (or `string.h`, `errno.h`, `quill_rt.h`, generated `main.c`) shadowed system headers and ran a constructor in every produced binary, including first builds from unmodified source.

**Fix.** Each build creates a fresh private directory under `env::temp_dir()` with exclusive `mkdir` and mode `0700` (permissions enforced explicitly), writes the embedded `quill_rt.h`, `quill_rt.c` and a private copy of generated C with exclusive `0600` creation, compiles only from those paths with `-I<private_dir>`, and removes the directory on success or failure via `TempDirGuard`. Project `.quill/quill_rt.h|c` copies and `--emit-c` output are kept for compatibility but are never used to compile the build. The final binary rename also refuses a symlinked output path. Regressions: `scripts/security_build_regression.sh` covers planted `stdio.h`, `string.h`, `errno.h`, `quill_rt.h` and generated C, private compiler argv, permissions, failure cleanup, and temp cleanup.

**Rejected alternatives.** Hashing/trusting the `.quill` runtime sources (read-after-check/TOCTOU and still writable); requiring users to clean `.quill` before every build (breaks compatibility and leaves the trust boundary in the project cache); keeping `-I<project>/.quill` with a different search order (quoted includes still resolve relative to the source directory).

**Residual risk (updated by Cycle 2 of the persistent security mission).** The original claim that "exclusive creation prevents take-over of created dirs" was incomplete: a mode-0700 child under a parent where an attacker can rename entries (non-sticky world-writable `TMPDIR`, e.g. a caller-selected shared directory) could be renamed and replaced before the compiler read it (third-audit finding BUILD3-02). The build now refuses a temporary base directory that is writable by group/other without the sticky bit, and file modes are enforced at 0600 even under a restrictive umask. Same-UID attackers still control the system temp namespace and `TMPDIR` is caller-controlled (same-UID can already edit sources); predictable names can cause retry/DoS; pre-existing `.quill` build-lock and output parent-directory races remain outside this header-include trust boundary. Windows ACL behavior of the temp parent is not verified natively. `scripts/check_memory.sh` still invokes `cc` directly with `-I<dir>/.quill` for sanitizer test builds; that is a test harness, not the `quill` build path. These are documented here, not claimed fixed.

### CMP2-02 — exported C symbol validation gaps

**Root cause.** Exported `extern fn` names are emitted verbatim as C ABI symbols. Validation used a finite denylist that omitted C11 header types/macros and runtime enum constants, so accepted names later failed in the C compiler; names colliding with runtime-internal symbols (for example `read` or `pthread_create`, declared in POSIX headers used by `quill_rt.c`) could also interpose runtime calls at link time.

**Fix.** `src/codegen/mod.rs` expands `RESERVED_EXPORTED_SYMBOLS` with C11/C99 header types and macros and runtime enum constants, and rejects the `QJ_`/`QK_` prefixes (`E032`). In addition, `check_exported_symbols` in `src/main.rs` runs a C compiler probe for every build that has exported symbols: it compiles a private `export_probe.c` that includes `quill_rt.h`, `<errno.h>`, `<math.h>`, `<time.h>` and (on non-Windows hosts) the POSIX headers the runtime TU includes, then declares `int NAME = 0;` for each exported symbol with `-std=c11 -fsyntax-only`. Any conflict (header function/type/macro or runtime symbol) produces an actionable `error[E032]` naming the collision instead of a misleading backend failure. Regressions include a compiler wrapper that injects a custom header macro (`CUSTOM_COLLISION`), a legitimate exported symbol that still builds and runs, and a POSIX runtime-internal symbol (`read`) that is rejected.

**Rejected alternatives.** A static denylist alone (continues to drift with libc/platform headers); mangling exported symbols (breaks the documented C ABI interop); banning all exports (breaks intended FFI). The probe is only invoked when the program exports symbols, so ordinary builds are unaffected.

**Residual risk.** Windows host runtime headers (`winsock2.h`, `windows.h`, etc.) are not included in the probe because native Windows was unavailable; Windows cross-compilation of the runtime was verified with zig cc + Wine smoke, not this probe. Symbols that collide only with externally linked libraries (not declared in the probed headers, e.g. via `--link`) are outside this compile-time check and remain an ABI linking concern.

### CMP2-03 — import path escape from project root

**Root cause.** The import loader joined an import path onto the importing file's directory without rejecting absolute paths or verifying that the resolved file stayed inside the project. `../../outside` and escaping symlinks loaded `.quill` files outside the project root.

**Fix.** `load_programs_overlay` now rejects absolute paths, root/prefix components, and Windows drive/UNC-style syntax (including a leading slash/backslash) cross-platform, canonicalizes every existing candidate, and requires the canonical path to be inside the canonical project root; violations return `E020` with a clear diagnostic. Legitimate relative imports, nested `src/` fallback, `mod.quill` directories and in-root `../` imports still work. Unit tests cover path classification, component-aware containment and loader behavior; `scripts/security_import_regression.sh` covers absolute, traversal, symlink, Windows-style, legitimate imports, and the original PoC.

**Rejected alternatives.** Banning `..` lexically would reject legitimate in-root relative imports and still miss symlinks; string-prefix root checks are component-unsafe (`/proj` vs `/proj2`); OS sandboxing/chroot is not portable and unnecessary for a compiler path-validation boundary.

**Residual risk.** Same-user project writers can still change files between canonicalization and read (no privilege separation); the loader used by the LSP overlay shares the same confinement rules.

### RT2-01 — native C JSON setters accept C `NULL` child

**Root cause.** `q_json_obj_set` and `q_json_arr_push` stored a C `NULL` child. Serialization later dereferenced the invalid child, producing a native SIGSEGV. The typed Quill JSON null is a different representation (a non-NULL `QJson` with kind `QJ_NULL`), so rejecting C `NULL` does not change language semantics.

**Fix.** Both setters now panic with a diagnostic when the child is C `NULL`; typed JSON null remains accepted. `tests/security/runtime_rt2_null_json.c` runs both setters in child processes and requires no SIGSEGV and a panic diagnostic on stderr; `scripts/test_security_runtime.sh` runs it in default, release and ASan/UBSan modes with gcc and clang.

**Rejected alternatives.** Silently ignoring `NULL` (hides API misuse and creates surprising data loss); treating `NULL` as JSON null (ambiguous native API contract); changing function signatures to return error codes (breaks C API compatibility).

**Residual risk.** The C API contract is now abort-on-misuse. The historical PoC `redteam/post/runtime/pocs/poc_rt2_null_json.c` is intentionally left untouched and classifies any child signal as "confirmed", so it still prints "confirmed" for the new SIGABRT panic; it is not used as the pass/fail oracle. The permanent regression explicitly rejects SIGSEGV.

### NET-05 — slow-client availability limitation in example HTTP servers

**Root cause / design.** All three example HTTP servers (Quill, C, Rust) use four blocking workers. A slow or trickling client occupies a worker until the per-connection timeout; additional legitimate requests queue, so `/health` latency grows linearly with the number of slow connections, bounded by the timeout. This is an availability limitation of non-production example servers, not a memory-safety defect.

**Disposition: ACCEPTED RISK.** Rewriting all three example servers into nonblocking/event-driven designs is outside this remediation's scope. `apps/http_server/README.md` now states the four-worker blocking model and explicitly marks these servers as non-production; `apps/tests/test_security_apps.py` adds nine NET-05 checks pinning bounded timeout behaviour across all three implementations; `redteam/post/net05/pocs/net05_bounded.py` and `redteam/post/net05/evidence/net05_bounded.log` provide reproducible bounded loopback measurements. Production deployments should not use these examples directly or should front them with an event-driven server/rate limits.

**Rejected alternatives.** Increasing the worker count (linear scaling, DoS remains); only shortening timeouts (still linear and penalizes slow legitimate clients); describing the issue as fixed without changing the design.

**Residual risk.** Slow-client queueing/starvation remains; bounded evidence: 16 slow clients caused burst `/health` delay up to 7.955–7.962 s (C), 7.960–8.059 s (Rust), 1.984 s (Quill idle) and 8.019 s (Quill trickle); sustained probes were 0/3 for C, Rust, and trickled Quill and 2/3 for Quill idle, with 32 slow clients 0/3 for Quill; recovery once slow clients stop was <0.005 s. The exact Quill bounded re-run on 2026-12-27 also observed 1.960 s burst delay, 2/3 sustained probes and 0.000 s recovery.

## 4. Before/after PoC evidence

A baseline binary was rebuilt from `409e0cb` in `/tmp/quill/redteam/second/baseline-src` and all original PoCs were rerun against it and the fixed release binary. Complete logs are in `/tmp/quill/redteam/second/after/` (`before-*.log`, `cmp2-*.log`, `build2-01.log`, `rt2-01.log`, `net05-bounded.log`, `validate-full*.log`, `bench-*.log`).

| PoC | Before (baseline binary) | After (fixed binary) |
|---|---|---|
| CMP2-01 directive (`repro.py`) | rc 0; **48** injected `#error` lines; "CONFIRMED" | rc 1; **0** injected directives; assertion "expected #error directive" fails (inert) |
| CMP2-01 full RCE (`rce_repro.py`) | rc 0; `v=1`; marker created; "CONFIRMED" | rc 1; marker absent; assertion fails |
| CMP2-01 blind-verifier PoC (`poc_mono_filename_directive.py`) | active directive | 0 injected directive lines; "PoC did not reproduce" |
| CMP2-02 export gaps (`repro.py`) | rc 0; 2 names rejected with `E032`, 13 bypassed validation and failed in the C compiler | rc 1; 0 bypassed validation (assertion expecting ≥8 fails) |
| CMP2-03 import traversal (`repro.py`) | rc 0; outside module compiled; `out=123` | rc 1; `error[E020]: import ... resolves outside the project root` |
| BUILD2-01 header hijack (`build2_header_hijack.sh`) | planted `.quill/stdio.h` constructor executed twice; marker `pwned via -I header`; "VULNERABLE" | legitimate program ran; marker not created; "NOT REPRODUCED" |
| RT2-01 native NULL (`poc_rt2_null_json.c`) | child died with signal 11 (SIGSEGV) | child dies with signal 6 (SIGABRT panic); permanent regression asserts no SIGSEGV and panic diagnostic |
| NET-05 bounded (`net05_bounded.py`) | four-worker queue delay measured | same limitation measured and documented; regression/app checks pin bounded model; status ACCEPTED RISK |

## 5. Validation results

All commands were run from `/path/to/quill`.

### Full validator

- `bash scripts/validate.sh` (full, including fuzzing and mutation testing): **PASS — `VALIDATION OK`** on two independent full runs (`/tmp/quill/redteam/second/after/validate-full.log`, `validate-full2.log`). Steps in those runs:
  - `cargo tests`: **157 passed, 0 failed**
  - `quill tests`: **34 passed, 0 failed, 3 skipped** (`tests/modules/a.quill`, `tests/modules/b.quill`, `tests/try_helper_mod.quill` have no main/test functions)
  - memory suite GCC (ASan+UBSan+LSan): **PASS**
  - memory suite Clang (ASan+UBSan+LSan): **PASS**
  - concurrency harness (ASan+UBSan+LSan and TSan): **PASS**; TSan run skips `hooks-pair` and `cycle-across-thread` (known TSan-unsupported cases)
  - arith panics (-O0 and -O3 -DNDEBUG): **PASS**
  - security runtime (RT-01..RT-03 + RT2-01): **PASS** (22 checks across GCC/Clang default/release/ASan+UBSan and TSan)
  - security SSG (SSG-01..SSG-03): **81 passed, 0 failed**
  - security build cache (BUILD-01/BUILD2-01): **96 passed, 0 failed** in those full runs; **98 passed** in the later `--fast` run after the POSIX-probe follow-up
  - security import confinement (CMP2-03): **19 passed, 0 failed**
  - apps functional + security (Quill): **39 security + 343 functional checks passed**
  - portable overflow fallbacks (CC=cc and fallback): **PASS**
  - Windows cross-compile (zig cc, x86_64-windows-gnu and x86-windows-gnu) + Wine smoke: **PASS**
  - M5 main Result contract probe: **PASS**
  - tooling tests (verify, lsp, dwarf, ffi): **PASS**
  - phase-2 feature tests (macros, generics, traits, closures, threads, net): **PASS**
  - validation script meta-tests: **18 checks passed**
  - fuzzing: frontend fuzz passed; runtime fuzz **100,000 iterations** passed
  - mutation testing: **17/17 injected defects detected** (including LSan leak, string equality/concat, portable overflow branches, M5/M6 Option/Result, H-4/H-3 regressions)
  - benchmarks: **PASS**
- `bash scripts/validate.sh --fast` after wiring the SSG functional step: every runnable step **PASS** (including build cache 98, import 19, Apps 39 + 343, SSG functional 208, Windows cross-compile/Wine smoke, tooling, phase-2 features, meta-tests 18, benchmarks). Fuzzing and mutation testing are skipped by design, so the script reports `VALIDATION INCOMPLETE: 2 step(s) SKIPPED (not PASS)` and exits 77 (`/tmp/quill/redteam/second/after/validate-fast-final.log`).
- During my own validation I also added the full `ssg/scripts/test.sh` as a standard validator step; its standalone run passed **208 passed, 0 failed**.

### Standalone suites (all three implementations where applicable)

- `python3 apps/tests/run_tests.py`: **1027 passed, 0 failed** (Quill 343, C 342, Rust 342)
- `python3 apps/tests/test_security_apps.py`: **117 passed, 0 failed** (39 per implementation)
- `bash ssg/scripts/test.sh`: **208 passed, 0 failed**
- `cargo test --release compiler_security`: **16 passed, 0 failed**
- `bash scripts/security_build_regression.sh`: **98 passed, 0 failed** after the POSIX-probe follow-up (the two full validator runs saw 96 because they preceded that commit)
- `bash scripts/security_import_regression.sh`: **19 passed, 0 failed**
- `bash scripts/test_security_runtime.sh`: **all modes passed** (including RT2-01 null regression, GCC/Clang default/release/ASan/UBSan)

### Disclosures

- Native Windows and macOS environments were not available. Windows x86_64/x86 cross-compile plus Wine smoke passed; no native Windows or macOS runtime validation was performed.
- The only full-validation run discrepancies were transient development-time test fixture issues (the first export regression fixture used `quill_demo_export`, which correctly tripped the reserved `quill_` prefix; renamed to `demo_export`). An intermediate `--fast` validation was stopped after it picked up the newly added POSIX export fixture against the pre-rebuild binary; the binary was rebuilt and the regression rerun (98/98) before the final validation pass. No product test failed in the final runs.
- `/tmp` logs are ephemeral evidence for this run; the permanent artifacts are the PoCs, regression scripts, tests and evidence files committed in the repository.
- No third independent audit or independent reproduction was performed during this remediation; this is a self-reported result, not a passed security audit.

## 6. Comparative benchmarks

Workload: the same simple clean-build project (`src/main.quill` with a trivial `main`) as the baseline, removing `.quill` before every run. A baseline binary was rebuilt from `409e0cb` (`baseline-src/target/release/quill`). The final measurement alternated baseline/current builds for 15 pairs on an otherwise quiet machine:

| Metric | Baseline (`409e0cb`) | Current (remediation) | Delta |
|---|---|---|---|
| Mean clean build (15 runs) | **1.1142 s** | **1.1128 s** | **-0.13%** |
| Median clean build | **1.1126 s** | **1.1128 s** | **+0.02%** |

Interpretation: no measurable regression; the difference is within run-to-run noise. Unpaired earlier runs executed while fuzzing/validation jobs were running in parallel and were noisy (baseline 1.1324/1.1164 s vs current 1.1961/1.1980 s, and a later pair under load baseline 2.1542/2.1958 s vs current 1.2163/1.2197 s); those are not used for the conclusion.

Cause: optimization flags are unchanged. The build now creates a private temp directory and copies the runtime header/source/generated C into it, adds a symlink check and import canonicalization, and runs the exported-symbol probe only when a program exports symbols (the benchmark program exports none). No security check was removed or weakened to obtain the benchmark result.

## 7. Residual risks and limitations

- **No independent security audit:** all evidence here is the lead's own reproduction/regression testing; independent re-verification is required before release.
- **NET-05 accepted:** slow-client queueing/starvation remains in the non-production example servers; see Section 3.
- **BUILD2-01/BUILD3-02 temp namespace:** private temp names live under the shared system temp directory (`TMPDIR` is caller-controlled). Exclusive creation plus a mode-0700 child prevents take-over by non-owners of the parent only when the parent cannot be renamed into; the build now refuses a non-sticky base directory writable by group/other (BUILD3-02 fix). Same-UID attackers still control `TMPDIR`, predictable names can cause retry/DoS, and pre-existing `.quill` lock/parent-symlink races remain outside the include-path boundary.
- **CMP2-02 probe scope:** the probe covers host C standard/POSIX headers used by the runtime; Windows host headers and symbols declared only by external libraries linked via `--link` are not covered.
- **RT2-01 API change:** C callers passing `NULL` now abort with a panic diagnostic; this is intentional abort-on-misuse. Historical PoC signal heuristics are not a valid pass/fail oracle.
- **SSG-03 `ssg check`:** `ssg check` still reports ok on a symlinked template; it only reads and writes nothing. Build paths refuse it.
- **Platform coverage:** no native Windows/macOS run; only Linux native plus Zig cross-compile/Wine smoke.
- **Green suites are not a security audit:** regression passes demonstrate the tested boundaries, not absence of other issues.

## 8. Repository state and commits

- Branch: `exp/concurrency-runtime`
- Baseline: `409e0cb`
- Remediation commits (added on top of `409e0cb`):
  - `bc01b37` compiler: encode monomorphized ADT identifiers and harden exported symbols
  - `b167854` build: isolate compiler temps and confine imports to the project root
  - `cec2578` runtime: reject NULL JSON children in native setters
  - `0ac87ab` net: document and test the bounded slow-client limitation
  - `5975585` validation: gate apps, SSG, import and export-collision regressions
  - `e6c8385` build: extend exported symbol probe over runtime headers
  - this commit: `docs: add second remediation report and refresh JSON cycle note` (report + README correction)
- Protected original `/path/to/quill-baseline` baseline verified after the remediation:
  - `git rev-parse HEAD` = `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`
  - `git status --porcelain` empty (0 entries)
  - aggregate file hash (excluding `.git` and `target`) = `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`
- No Stable merge; no GitHub publication; protected repository untouched.
- Working tree is clean at the end of remediation.
