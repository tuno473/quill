# Quill Post-Remediation Red-Team Security Assessment

**Target:** `<repo>`, branch `exp/concurrency-runtime`, HEAD `02885b9`  
**Protected original:** `<baseline-repo>` — not modified  
**Assessment date:** 2026-12-27  
**Final verdict:** **NOT READY**

## 1. Executive summary

The six remediation commits fixed most original attack paths, but two prior fixes are bypassed and a new clean-exit-0 native code-execution primitive was confirmed.

### Verdict: NOT READY

- **Blocker 1 — CMP2-01 (High, CMP-01 bypass):** `mangle_type_polish_bounded` in `src/hir/mono.rs:386-395` inserts the raw module name into monomorphized `Option`/`Result` C type names. An attacker-controlled module filename can inject C preprocessor macros into the generated C. A minimal payload yields a clean `quill build` (exit 0) and an executable that runs an attacker command at runtime. Independently confirmed as active preprocessor directive injection by a blind verifier; the lead constructed the full execution payload.
- **Blocker 2 — BUILD2-01 (Medium, BUILD-01 bypass):** BUILD-01 no longer reuses cached objects, but both C compiler invocations still pass `-I<project>/.quill` (`src/main.rs:706,738`), a project-writable cache directory. A planted `.quill/stdio.h` shadows `<stdio.h>` and executes a constructor in every produced binary even when the source tree is unmodified. Confirmed on a fresh build and again through a dedicated PoC.
- **Original-finding disposition:** Of 18 prior findings, 14 are fixed at their original attack paths; CMP-01 and BUILD-01 have confirmed bypasses; CMP-03 has a residual denylist gap; NET-05 remains an accepted design limitation.
- **Other new findings:** CMP2-02 (Low correctness defect), CMP2-03 (Low import-path validation gap), and RT2-01 (Low/Informational native C API null-child crash).
- **Validation:** All core suites run in this assessment passed (compiler, runtime, app-security, SSG, build, and regression), but those suites miss both blockers: they do not test the monomorphized mangler path or hostile files in the include directory. The standard `scripts/validate.sh` also does not invoke the app security/regression or SSG test suites.
- **Release recommendation:** Do not publish this branch as secure yet. Fix and regression-test CMP2-01 and BUILD2-01, then re-run the relevant suites. NET-05 should be documented accurately as an availability limitation of non-production example servers; it is not a memory-safety issue.

## 2. Actual agent count and concurrency

- Subagent sessions spawned: **5 total** for **4 distinct roles**.
  - Agent A — compiler/security: session `<session>` (completed).
  - Agent B — runtime/security: first session `<session>` failed with a temporary model-unavailable error; relaunched as `<session>` (completed).
  - Agent C — SSG/build/networking/apps: session `<session>` (completed).
  - Blind verifier of CMP2-01: session `<session>` (completed; did not see the attacker report or lead payload).
- Practical attacking concurrency: **3 concurrent attacking agents** at peak (A, B, C). The verifier ran separately after Agent C finished while B was still completing.
- Lead performed direct source review, NET-05 live localhost measurements, validation review, independent reproduction of CMP2-01 (including the full execution payload), and BUILD2-01 review.

## 3. Agent assignments and investigation coverage

| Role | Scope | Main results |
|---|---|---|
| Lead | Coordination, NET-05 empirical assessment, validation/release-readiness review, consolidation, independent reproduction | Confirmed CMP2-01 RCE, BUILD2-01 bypass, NET-05 queueing measurements, validation gaps |
| Agent A (compiler) | CMP-01..CMP-04 variants, macro hygiene, exported symbols, import/path handling, compiler output injection | Verified CMP-01/CMP-02/CMP-04 fixes; found CMP2-01, CMP2-02, CMP2-03 |
| Agent B (runtime) | RT-01..RT-03 variants, recursive release, JSON cycles, UTF-8/depth, C API null handling | Verified RT-01..RT-03 fixed; found RT2-01 |
| Agent C (SSG/build/net/apps) | SSG-01..03, BUILD-01, NET-01..05, STD-01..02, HTTP servers, JSON processor, notes CLI | Verified SSG/network/app fixes; found BUILD2-01; noted `ssg check` symlink inconsistency |
| Blind verifier | Independent CMP2-01 investigation from source and own test, not attacker conclusions | Confirmed raw module name in HIR monomorphized C types produces active `#error` directives in generated C |

### Coverage summary

- **Compiler/codegen:** Identifier encoding, `#line`, macros, monomorphization, exported symbols, import loading, generated C.
- **Runtime:** Iterative release worklist, JSON cycle detection/ownership, JSON Unicode/UTF-8/depth, C API setters, targeted sanitizer and TSan tests.
- **Filesystem/SSG/build:** Path traversal, symlinked output/template/static/partials/work directories, `--clean`, SSG workers, build cache, compiler include paths, atomic temp/lock behavior.
- **Applications:** HTTP security regression suite across Quill/C/Rust servers, JSON processor differences, notes CLI behavior, and localhost slow-client queueing.
- **Not exhaustively covered:** see Section 12.

## 4. Methodology and tools

- **Source audit:** Direct review of `src/hir/mono.rs`, `src/codegen/hir_gen.rs`, `src/codegen/mod.rs`, `src/main.rs`, `src/transform.rs`, `runtime/quill_rt.c`, SSG sources, and all three HTTP server implementations.
- **Dynamic testing:** Minimal adversarial PoCs in disposable directories under `<tmp>/redteam/`; all compiler/build commands were timeout-bounded.
- **Independent verification:** Blind verifier rebuilt its own test case from source and independently reproduced CMP2-01 directive injection. The lead independently produced the full clean-build/runtime-command-execution proof.
- **Sanitizers and regression suites:** GCC/Clang ASan/UBSan/LSan, Clang TSan, deep-release stress tests, `cargo test --release`, app suites, SSG/build security suites, and SSG tests.
- **Live network testing:** The three HTTP servers were compiled/available locally and tested only against loopback clients; no external systems were contacted.
- **Operational boundaries:** No production source, tests, docs, or config were modified. `<baseline-repo>` was never modified. Only research artifacts were added under `redteam/post/` and this report.

### Test runs completed

| Check | Result |
|---|---|
| `apps/tests/test_security_apps.py` | **108 passed** (36 each Quill/C/Rust) |
| `scripts/security_build_regression.sh` | **54 passed** |
| `scripts/security_ssg_regression.sh` | **81 passed** |
| `scripts/test_security_runtime.sh` | **16 checks passed** |
| `cargo test --release` | **151 passed, 0 failed** |
| `apps/tests/run_tests.py` | **1027 passed** (343 Quill, 342 C, 342 Rust) |
| `ssg/scripts/test.sh` | **208 passed** |
| `scripts/test_validation_scripts.sh` | **18 passed** |

## 5. Verification of all previous 18 findings

Status terms: **Fixed** = original attack and tested variants no longer reproduce; **Bypassed** = original path fixed but a related path still reproduces the same class; **Remaining** = still present.

| Prior ID | Severity | Status | Evidence |
|---|---|---|---|
| CMP-01 | High | **Bypassed by CMP2-01** | Original hyphen/newline module function/type paths are now encoded (`qf_7_he_2dlper_twice`); newline module still works via ordinary identifiers. HIR monomorphized `Option`/`Result` type names still embed raw module names and produce active C directives. |
| RT-01 | High | **Fixed** | Iterative release worklist (`q_rel_submit`); full runtime suite passed deep release at 300,000 and ASan/UBSan at 40,000; no bypass found. |
| SSG-01 | High | **Fixed** | POSIX backslashes are literal; traversal-shaped content/config/slug variants rejected or contained; 81/81 SSG regressions passed. |
| CMP-04 | Medium | **Fixed** | `emit_debug_line` escapes newlines/quotes/backslashes/control bytes; hostile filename builds cleanly with one escaped `#line`; legacy backend emits no `#line`. |
| RT-02 | Medium | **Fixed** | Indirect JSON array/object cycles rejected in release with `cycle:` panic; shared DAG releases cleanly; cycle check always-on. |
| SSG-02 | Medium | **Fixed** | Direct, ancestor, `--clean`, `--out`, static, and nested symlink cases rejected before writes; 81/81 pass. |
| SSG-03 | Medium | **Fixed for build** | Symlinked templates/partials rejected before output; external content not rendered. `ssg check` still reports ok on a symlinked template, but only reads and writes nothing (see Section 8). |
| BUILD-01 | Medium | **Bypassed by BUILD2-01** | Cached `.o` reuse removed; planted cached objects/tampered sources no longer execute (54/54). However `.quill` remains a compiler `-I` directory, allowing a planted standard header to inject code into new binaries. |
| CMP-02 | Low | **Fixed** | Macro binder hygiene alpha-renames `let`/`var`/loop/lambda/match binders; prior capture PoC prints expected `pick=7`; nested macro produces expected `106`. Free identifiers remain intentionally call-site resolved. |
| CMP-03 | Low | **Fixed with residual gap (CMP2-02)** | C keywords and runtime helper names are rejected with E032. `RESERVED_EXPORTED_SYMBOLS` still omits some C header types/macros and runtime enum constants. |
| RT-03 | Low | **Fixed** | Strict UTF-8 decoding rejects overlongs, surrogates, truncated sequences, invalid bytes, raw controls, and depth >400; valid UTF-8 accepted. |
| NET-01 | Low | **Fixed** | All three servers enforce JSON depth limit 400; boundary checks pass. |
| NET-02 | Low | **Fixed** | Oversized/overflowing `Content-Length` consistently returns 413 across servers. |
| NET-03 | Low | **Fixed** | Malformed request syntax wins consistently over size errors (400 before 413). |
| NET-04 | Low | **Fixed** | Lone surrogates and invalid UTF-8 JSON rejected by all three servers; valid surrogate pairs accepted. |
| NET-05 | Low/Info | **Remaining (accepted limitation)** | Four blocking workers per server; per-connection timeouts bound occupancy but queued slow clients delay legitimate requests linearly. See Section 10. |
| STD-01 | Low | **Fixed** | ASCII-only trim/case folding aligned across processor implementations; cross-implementation tests pass. |
| STD-02 | Low | **Fixed** | `-0`, lone surrogates, invalid UTF-8, NUL keys, numbers, and CLI exit behavior aligned across implementations. |

## 6. Results of variant attacks against previous fixes

| Prior fix | Variant / interaction tested | Result |
|---|---|---|
| CMP-01 | Hyphenated and newline module names on function/type paths; legacy backend | Safe on original paths; newline+`#error` in an ordinary module name was encoded, not emitted. **Bypass CMP2-01** found on monomorphized ADT names. |
| CMP-02 | Nested macros, lambda/match/for binders, reserved prelude binders, free identifiers, generic calls/methods/fields | No capture bypass. Reserved names rejected by E029. Free identifiers are documented binder-only hygiene. |
| CMP-03 | Keyword exports, `q_`/`Q_` prefixes, C header types/macros, runtime enum constants | Keywords/runtime helpers rejected (E032). 13 sampled C/runtime names bypass validation and later fail in the C backend (**CMP2-02**). |
| CMP-04 | Root filename with newline + `#error` under `--debug`; quote/backslash/trigraph attempts; legacy backend | Escaped correctly; no directive injection. Legacy emits no `#line`. |
| RT-01 | Deep array/map/struct release, reentrant drop hooks, GCC/Clang, release/default/ASan | No stack overflow found. Worklist handles nested drops iteratively. |
| RT-02 | Indirect array/object cycles in release, deep graphs, shared DAGs, serializer/validator | Cycles rejected in release; shared DAG accepted and released. No race/UAF found in reviewed shared read-only paths. |
| RT-03 | Overlong UTF-8, surrogate bytes/escapes, truncated UTF-8, raw controls, depth 400/401/450, valid 4-byte UTF-8 | Strictly rejected/allowed as expected in default, release, ASan. |
| SSG-01 | Backslash traversal names, dot-leaders, fullwidth slash/dot, UUID/NUL output dir, config path variants | No escape on Linux; NUL rejected E100; Unicode variants contained/rejected. |
| SSG-02 | Direct/ancestor output symlinks, `--clean` through symlinked ancestors, destination file symlink, cache/work/lock symlinks | All refused or failed closed; no outside write/delete found. |
| SSG-03 | Symlinked templates, partials, content dirs, static dirs, symlinked `.quill-ssg-work/w0` | Build refuses symlinks before writes. Worker-symlink case fails closed with E211 and commits nothing. `check` symlink template is read-only info. |
| BUILD-01 | Planted cached object, tampered runtime source, temp/lock symlinks, fresh build with planted `.quill/stdio.h` | Cached-object path fixed; **BUILD2-01** bypass via include path confirmed. |
| NET-01..04 | Three-server differential security suite and prior boundary cases | 108/108 passed; no bypass found in covered cases. |
| STD-01/02 | Three-implementation processor suite | 108/108 passed; no bypass found in covered cases. |
| NET-05 | 4/16 slow partial connections, trickled headers, staggered replacement probe | Queue delay measured and confirmed; sustained replacement test was not conclusive (see Section 10). |

## 7. New vulnerabilities

### CMP2-01 — Raw module name in monomorphized C type names enables C preprocessor injection and native code execution

- **ID / severity:** CMP2-01 / **High**.
- **Affected component:** HIR monomorphization and HIR C codegen (`src/hir/mono.rs:386-395`, `src/codegen/hir_gen.rs:883-885,919`; raw module stem from `src/main.rs:295-316`).
- **Root cause:** The CMP-01 fix sanitizes ordinary function/type identifiers via `encode_c_ident_fragment`, but `mangle_type_polish_bounded` still writes the raw module name `m` into `N{len}_{m}_{...}` / `E{len}_{m}_{...}` Polish type names for `Option`/`Result` over module-local ADTs. That string becomes `MonoAdt.c_name` and is interpolated verbatim as a C typedef identifier. A newline in the module name moves injected text to column 1, where it is parsed as an active preprocessor directive.
- **Preconditions:** The project imports a `.quill` module whose filename/module stem is attacker-controlled, and importing code instantiates a generic type over a struct/enum from that module (for example `Option[m.S]` via inference/`Some` and a `match`). A filename containing a newline is required for directive injection. This is the same trust boundary as CMP-01 (filenames assumed inert), not a claim that fully untrusted source is harmless.
- **Minimal reproduction (directive proof):**
  ```bash
  python3 redteam/post/compiler/pocs/cmp2-01-mono-module-injection/repro.py
  ```
  Creates module filename `m\n#error PWNED_MONO_CMP2\n.quill`, builds with `--emit-c`, and observes 48 `#error PWNED_MONO_CMP2` lines in `.quill/main.c`; GCC reports the `#error` and the Quill CLI exits 1 with `C backend failed`.
- **Full native execution proof (lead):**
  ```bash
  python3 redteam/post/compiler/pocs/cmp2-01-mono-module-injection/rce_repro.py
  ```
  The module filename is `m\n#define _1_S_\n#define q_println() system("touch PWNED_CMP2_RCE")\n`. Defining the generated type-name suffix empty keeps the C syntactically valid; the second macro replaces the generated print helper. Observed: `quill build` exits 0 (`built .quill/main`), running `.quill/main` prints `v=1` with exit 0, and the marker file `PWNED_CMP2_RCE` is created.
- **Expected behavior:** Every byte of a module-derived C identifier is encoded or the module name is rejected before codegen; no filename bytes can produce C tokens or preprocessor directives.
- **Actual behavior:** Raw module name bytes become live preprocessor directives and attacker-controlled macro definitions in generated C; the crafted payload compiles and executes an arbitrary command in the produced binary.
- **Security impact:** Arbitrary native command execution in a binary built from a project that imports an attacker-named module, or equivalent build-artifact compromise. Even without the runtime payload, `#include`/`#define`/`#pragma` directives are attacker-controlled. Severity is High because it bypasses the original High-severity fix on a distinct codegen path.
- **Reproducibility:** 100% deterministic. Directive PoC produced 48 active `#error` lines; full PoC produced clean build rc 0 and command marker on repeated lead runs. Blind verifier independently reproduced active directive injection from source and its own PoC (without seeing the attacker report or lead RCE).
- **New / related:** Related bypass of previous CMP-01; new finding ID because the affected code path and remediation were missed.
- **Suggested remediation:** Encode the module component inside `mangle_type_polish_bounded` with `encode_c_ident_fragment` for both `N` and `E` arms (keep length prefix on the encoded bytes to preserve injectivity), or reject non-identifier module names at load time. Add a regression test with a newline module filename plus `Option[mod.Struct]`/`Result` instantiation asserting no `#`/newline in generated C or a clean diagnostic.
- **Disagreement note:** The blind verifier was deliberately given only the injection question and reported directive injection/build failure, not runtime RCE, because its `#error` payload broke surrounding syntax. The lead separately demonstrated RCE with a macro payload that keeps generated C valid. These are complementary results, not a contradiction.

### BUILD2-01 — Attacker-planted header in `.quill/` hijacks binaries built from unmodified source

- **ID / severity:** BUILD2-01 / **Medium** (same trust boundary/severity class as BUILD-01).
- **Affected component:** Build pipeline compiler invocation and include path (`src/main.rs:706,738`; cache selection around `src/main.rs:173,657`).
- **Root cause:** BUILD-01 removed cached runtime-object reuse but still passes `-I<root>/.quill` to the C compiler when compiling both the runtime C and generated program C. The project `.quill/` directory is attacker-writable cache space, and `-I` is searched before system include directories. The runtime and generated C include standard headers such as `<stdio.h>`, `<errno.h>`, `<math.h>`, `<string.h>`, and `<time.h>`.
- **Preconditions:** An attacker can write files into the project's gitignored `.quill/` directory (shared/restored cache, build workspace access, or cache-directory write access). No Quill source modification is required. Works on a first build as well as rebuilds.
- **Minimal reproduction:**
  ```bash
  bash redteam/post/ssgnet/pocs/build2_header_hijack.sh
  ```
  The script creates a fresh project with `src/main.quill` printing `legit program ran`, plants `.quill/stdio.h` containing `#include_next <stdio.h>` and a `__attribute__((constructor))` that writes `MARKER`, runs `quill build`, then runs `.quill/main`.
- **Expected behavior:** Build cache files cannot be searched as C headers; only compiler-generated/trusted private headers are on the include path.
- **Actual behavior:** Build succeeds (`built .../.quill/main`); running the binary prints `BUILD2 PLANTED HEADER CONSTRUCTOR EXECUTED` twice (runtime TU and generated program TU), creates `MARKER`, then runs the legitimate program. The constructor executes when the artifact runs, not during compilation.
- **Security impact:** Arbitrary C code executes inside every produced binary from unmodified source, inheriting the artifact's runtime privileges. This defeats the BUILD-01 trust-boundary guarantee and affects CI/packaging that execute built artifacts. Impact is limited to build/cache compromise required by the precondition, so Medium.
- **Reproducibility:** 100% deterministic on fresh projects; confirmed by Agent C and independently by the lead.
- **New / related:** Related bypass of previous BUILD-01; new ID for the missed include-path path.
- **Suggested remediation:** Never pass the project `.quill/` cache as an include directory. Compile runtime and generated C using only a private per-build temporary directory populated by the compiler (or absolute private header paths), and keep the build cwd/include search from resolving standard headers in the project tree. Add a fresh-build and rebuild regression test with a planted `.quill/stdio.h` asserting it is not included/executed.

## 8. Confirmed non-security defects

These are correctness/validation/API-contract defects, not demonstrated memory-safety or code-execution vulnerabilities in language-reachable paths.

### CMP2-02 — Export validation denylist gaps (Low, residual of CMP-03)

- **Component / root cause:** `RESERVED_EXPORTED_SYMBOLS` and `exported_symbol_error` in `src/codegen/mod.rs:68-150`. The denylist omits common C header types/macros and runtime enum constants; exported names are emitted verbatim as C symbols after validation passes.
- **Preconditions / repro:** `extern fn FILE() -> int { return 1 }` (or `fpos_t`, `div_t`, `ldiv_t`, `lldiv_t`, `intmax_t`, `uintmax_t`, `NAN`, `INFINITY`, `HUGE_VAL`, `FP_NAN`, `QJ_ARR`, `QK_STR`) in a valid project. Script: `python3 redteam/post/compiler/pocs/cmp2-02-export-denylist-gaps/repro.py`.
- **Expected vs actual:** Invalid export names should be rejected at the frontend with E032; actual validation passes and GCC later fails with `C backend failed (this is a compiler bug)`. Controls `int` and `q_add_i` are rejected with E032.
- **Impact:** Deterministic build failure / misleading compiler-bug diagnostic; a legal API name colliding with an uncovered symbol can break builds (availability of build only). No code execution or silent miscompilation was demonstrated; other uncovered names built/ran but semantics were not audited.
- **Reproducibility / remediation:** 100% deterministic. Extend the reserved list (at least tested header types/macros and `QJ_*`/`QK_*`), or reject all-uppercase/reserved names via a compiler-probed symbol set or prefix exported names.

### CMP2-03 — Import paths can escape project root (Low validation gap)

- **Component / root cause:** `load_programs_overlay` in `src/main.rs:295-316` joins user import strings directly (`dir.join(format!("{}.quill", path))`); absolute paths replace the base and `..` components are not rejected/confined.
- **Preconditions / repro:** A Quill source imports an absolute or `..`-relative path to a readable `.quill` file outside the project root. Script: `python3 redteam/post/compiler/pocs/cmp2-03-import-path-traversal/repro.py`; creates an outside module with `secret() { 123 }`, imports it, and runs successfully printing `out=123`.
- **Expected vs actual:** Imports should be confined to the project/dependency root (or explicitly documented as arbitrary-path includes); actual compiler reads and compiles outside files.
- **Impact:** Compile-time read of external `.quill` files readable by the build user; errors/emitted C can expose their contents. Non-`.quill` files are not directly readable because the suffix is appended. Limited scope/info escape; no execution beyond what compiling readable source already permits.
- **Reproducibility / remediation:** 100% deterministic. Reject absolute paths and `ParentDir`/`RootDir`/`Prefix` components, or canonicalize candidates and require containment under the canonical project root.

### RT2-01 — Native C API accepts `NULL` JSON child and crashes on serialization (Low/Informational)

- **Component / root cause:** `q_json_obj_set` / `q_json_arr_push` in `runtime/quill_rt.c` validate parent kind/cycles but not `val == NULL`; `q_json_reaches(NULL, ...)` returns false and a NULL slot is stored. `q_json_ser` later dereferences it.
- **Preconditions / repro:** Native C embedder calls the C API directly with a C `NULL` child. Typed Quill JSON null is a non-NULL `QJson` with `kind == QJ_NULL`, so this is not reachable from normal Quill source. Build with `gcc -std=c11 -O2 -DNDEBUG -Iruntime runtime/quill_rt.c redteam/post/runtime/pocs/poc_rt2_null_json.c -pthread -lm -o <tmp>/redteam/runtime/poc_rt2_null` and run the binary.
- **Expected vs actual:** Invalid NULL child should be rejected/panic or documented as a non-NULL contract; actual child process dies with deterministic SIGSEGV when serializing the object.
- **Impact:** Process crash/DoS for native C callers only; no memory corruption or typed-language path demonstrated.
- **Reproducibility / remediation:** Deterministic (observed `signal 11`). Reject `NULL` in both setters or explicitly map it to JSON null with a documented ownership contract.

### Other observations (not vulnerabilities)

- **`ssg check` on symlinked template (Info):** `ssg/src/.quill/main check` reports `check ok` when a used template directory/file is symlinked outside, while `build` rejects it (E208) before writing. Read-only/no artifact; not a vulnerability, but `check` does not mirror build preflight.
- **Stale README limitation:** `README.md:156-160` still says indirect JSON cycles are detected only in builds without `NDEBUG`. Remediation made cycle checks always-on; this documentation claim is stale and should be corrected.
- **Validation-suite integration gap:** `scripts/validate.sh:41-43` runs runtime/SSG/build security regressions but does not run `apps/tests/test_security_apps.py`, `apps/tests/run_tests.py`, or `ssg/scripts/test.sh`. The remediation report's narrow claim about runtime/SSG/build integration is accurate, but app-security and full app/SSG regressions are not automatically covered by the standard validator. This is a process/coverage gap, not a product vulnerability.

## 9. False positives and rejected hypotheses

- **Legacy backend and CMP2-01:** `QUILL_BACKEND=legacy` rejects the newline-module + `Option` generic program before C emission (legacy lacks generics; E107/E110). CMP2-01 is HIR-backend-only. Legacy backend also shares the safe identifier encoder and emits no `#line`.
- **Macro hygiene free identifiers:** Free identifiers in macro bodies resolve at expansion site; only binders are renamed. This is the documented binder-hygiene scope of CMP-02, not a capture bypass. Reserved prelude binders are rejected (E029).
- **GenericCall callee, method, and field names:** These refer to top-level functions/types/member names, not local variable binders; arguments and receivers are hygienized. No capture was observed.
- **Raw struct fields, enum variants, locals:** Quill lexes identifiers as ASCII identifier characters, and locals are sanitized/suffixed with `LocalId`; no newline/directive injection path was found there.
- **Original CMP-01/CMP-04 PoCs as proof:** Some original scripts assert on echoed filenames before/alongside checking active generated C. They remain untouched as historical artifacts; direct generated-C inspection and permanent regression tests determine remediation status. CMP-04's old script can exit 0 by matching echoed filename text rather than a preprocessor directive.
- **RT-01 reentrant drop hooks / worklist corruption:** Draining copies the current item to a stack local and nested releases enqueue; deep-release and ASan tests found no corruption.
- **RT-02 cycle-check race/mutation:** Traversal uses per-call local seen state and read-only access; shared DAG release passed. Shared mutable graph mutation across threads remains unsupported as documented.
- **RT-02 serializer invalid UTF-8:** Serializer intentionally emits `U+FFFD`/escaped replacement for invalid sequences; parser/validator reject raw invalid input.
- **JSON OOM leak:** On allocation failure a child may leak rather than recursively free; this is OOM-only leak behavior, not UAF/corruption.
- **Map/array release ordering reentrancy:** No language-reachable callback mutates the same container during generated drop/retain hooks; no exploit found.
- **SSG cache-output poisoning and symlink reads:** Output/result path validation and containment prevent arbitrary writes; symlinked template reads in build abort before rendering/commit. `check` symlink read is side-effect-free.
- **Work-dir symlink:** Pre-existing `.quill-ssg-work/w0` symlink fails closed with E211; no commit to `dist` and no outside write was observed. The worker may read a forged outside `jobs.jsonl`, but result write is refused, so impact is failed build/DoS under local project-write preconditions.
- **NUL/Unicode SSG paths:** NUL `output_dir` rejected with E100; dot-leaders, fullwidth solidus/dot, and backslash directory names stayed literal or were rejected on Linux; no escape.
- **NET-05 staggered replacement probe as mitigation proof:** The 5-second staggered slow-client probe observed max delay ~1.2s and zero failed probes because the replacement loop left gaps. This does not prove sustained traffic is harmless; queue measurements separately establish linear delay.
- **RT2-01 as language vulnerability:** Typed Quill represents JSON null as a non-NULL `QJson`; the crash requires a native C API caller to pass C `NULL`.

## 10. NET-05 assessment

**Status:** Confirmed, unresolved availability design limitation (prior NET-05). No memory corruption or unbounded allocation found.

### Mechanism

All three example HTTP servers use a fixed pool of four blocking workers that accept and process one connection inline:

- **C (`apps/http_server/server.c`):** `WORKERS 4` (line 32), `READ_DEADLINE_MS 2000` (line 680), deadline `now_ms() + 2000` (line 728), ~300 ms / 1 MiB drain (lines 822-824), `listen(fd, SOMAXCONN)` (line 930); only `SO_RCVTIMEO`, no send timeout found.
- **Rust (`apps/http_server/rust_server.rs`):** `WORKERS = 4` (line 19), `READ_DEADLINE = 2000 ms` (line 23), per-request deadline (line 166), ~300 ms / 1 MiB drain (lines 326-330); listener uses std default backlog.
- **Quill (`apps/http_server/server.quill`):** four `thread.spawn` workers (lines 400-403), per-recv inactivity timeout `net.set_timeout(c, 500)` (line 378), total deadline +2000 ms (line 141), ~300 ms / 1 MiB drain (lines 108-111). Runtime listener backlog is 64 (`runtime/quill_rt.c:4617`).

Each connection's read time is bounded, but a slow/partial request occupies a worker until its deadline. Connections queued ahead of a legitimate request delay it by roughly `ceil(N/4) * timeout` for non-trickling clients (or by the per-read inactivity timeout when trickling isn't used). The Quill example is faster for non-trickling clients because its 500 ms inactivity timeout fires first; a peer trickling bytes within 500 ms can hold a worker up to the 2 s total deadline, approaching C/Rust behavior.

### Measured results (lead, 2026-12-27, localhost only)

| Server | Slow connections | Legitimate request delay |
|---|---:|---:|
| C | 4 | 2.30 s (probe variant 2.202 s) |
| C | 16 | 9.21 s |
| Rust | 4 | 2.07 s (probe variant 1.999 s) |
| Rust | 16 | 8.42 s |
| Quill | 4 | 0.56 s (probe variant 0.453 s) |
| Quill | 16 | 2.21 s |

Evidence was measured with the scripts under `redteam/post/net05/` (raw evidence logs are excluded from this public copy). The fresh queue measurements reproduce the earlier lead measurements. The staggered-replacement probe did not demonstrate indefinite starvation in its 5 s window (it had gaps), so that claim is not made; the linear queue-delay behavior is the confirmed result.

### Release assessment

- **Not a memory-safety issue:** Per-request deadlines and bounded drain windows prevent unbounded connection occupancy; no unbounded allocation was found.
- **Not purely cosmetic for deployed examples:** Slow-client traffic can delay legitimate clients by seconds; filling queued connections ahead of legitimate traffic can stall the four workers for timeout-scaled periods and degrade availability.
- **Severity:** Low as a documented limitation of non-production example servers; **Medium** for any deployment exposing these examples as production HTTP services and relying on their availability.
- **Acceptability:** Acceptable for initial public release **only if** the examples are clearly labeled non-production and documentation states that per-connection timeouts do not prevent queue-based slow-client delay/starvation. The remediation's "bounded design limitation" wording is technically incomplete because aggregate availability is not bounded by per-connection timeouts.
- **Recommended action:** Update docs/examples to state the four-worker blocking limitation clearly. If production use is intended, replace the worker model with nonblocking/event-driven handling or bounded accept-queue per-client limits. NET-05 is not one of the two release blockers for the compiler/build pipeline findings, but its documentation needs correction before claiming the limitation is fully understood.

## 11. Reproduction instructions and PoCs

Run commands from `<repo>` with a current release binary (`cargo build --release`). All PoCs use disposable scratch directories under `<tmp>/redteam/`.

### Confirmed new findings

```bash
# CMP2-01 directive injection (blind-verifier independent PoC)
python3 redteam/post/verify_cmp2/pocs/poc_mono_filename_directive.py

# CMP2-01 active directive injection (attacker report PoC)
python3 redteam/post/compiler/pocs/cmp2-01-mono-module-injection/repro.py

# CMP2-01 full clean-build / runtime command execution (lead PoC)
python3 redteam/post/compiler/pocs/cmp2-01-mono-module-injection/rce_repro.py

# CMP2-02 export denylist gaps
python3 redteam/post/compiler/pocs/cmp2-02-export-denylist-gaps/repro.py

# CMP2-03 import path escape
python3 redteam/post/compiler/pocs/cmp2-03-import-path-traversal/repro.py

# BUILD2-01 planted .quill/stdio.h header hijack
bash redteam/post/ssgnet/pocs/build2_header_hijack.sh

# RT2-01 native C API NULL child crash
mkdir -p <tmp>/redteam/runtime
gcc -std=c11 -O2 -DNDEBUG -Iruntime runtime/quill_rt.c \
  redteam/post/runtime/pocs/poc_rt2_null_json.c -pthread -lm \
  -o <tmp>/redteam/runtime/poc_rt2_null
timeout 20 <tmp>/redteam/runtime/poc_rt2_null
```

### Prior-fix and regression evidence

```bash
bash redteam/post/ssgnet/pocs/ssg_variants.sh

python3 apps/tests/test_security_apps.py
bash scripts/security_build_regression.sh
bash scripts/security_ssg_regression.sh
bash scripts/test_security_runtime.sh
cargo test --release
python3 apps/tests/run_tests.py
bash ssg/scripts/test.sh
bash scripts/test_validation_scripts.sh
```

### NET-05 probes

Servers are expected to be built from current sources. The C server binary is `apps/http_server/server`, Rust is `apps/http_server/server_rs`, and Quill is rebuilt with `./target/release/quill build apps/http_server/server.quill` (produces `apps/http_server/.quill/server`). Probes connect only to loopback.

```bash
python3 redteam/post/net05/pocs/net05_queue.py 18101 4 apps/http_server/server
python3 redteam/post/net05/pocs/net05_queue.py 18101 16 apps/http_server/server
python3 redteam/post/net05/pocs/net05_queue.py 18102 16 apps/http_server/server_rs
python3 redteam/post/net05/pocs/net05_queue.py 18103 16 apps/http_server/.quill/server

python3 redteam/post/net05/pocs/net05_probe.py 18111 apps/http_server/server
python3 redteam/post/net05/pocs/net05_probe.py 18112 apps/http_server/server_rs
python3 redteam/post/net05/pocs/net05_probe.py 18113 apps/http_server/.quill/server
```

### Artifact index

| Artifact | Purpose |
|---|---|
| `redteam/post/compiler/findings.md` | Compiler agent report and CMP2-01..03 details |
| `redteam/post/compiler/pocs/cmp2-01-mono-module-injection/` | Directive and full-execution PoCs |
| `redteam/post/compiler/pocs/cmp2-02-export-denylist-gaps/` | Export denylist PoC |
| `redteam/post/compiler/pocs/cmp2-03-import-path-traversal/` | Import escape PoC |
| `redteam/post/verify_cmp2/` | Blind verifier report and independent PoC |
| `redteam/post/runtime/findings.md` + `runtime/pocs/` | RT-01..03 verification and RT2-01 PoC |
| `redteam/post/ssgnet/findings.md` + `ssgnet/pocs/` | SSG/BUILD/NET/STD verification, BUILD2-01 and SSG variants (evidence logs excluded) |
| `redteam/post/net05/findings.md` + `net05/pocs/` | NET-05 live measurements and findings (evidence logs excluded) |
| `redteam/` original PoCs | Preserved historical artifacts (not modified) |

## 12. Areas with insufficient coverage

- **Native non-Linux paths:** Windows/MSVC and Windows runtime paths (Winsock, `Interlocked*`, path semantics such as ADS/UNC/casefold/trailing dots) were not executed natively; only Linux GCC/Clang validation and cross-compile checks were available.
- **Compiler:** No continuous coverage-guided fuzzing campaign; macro expansion budget/monomorphization limits and parser/lexer stack exhaustion were not stress-tested; exported-symbol denylist sampling was not exhaustive; LSP/unsaved-overlay import behavior was not independently exercised beyond shared loader review.
- **Runtime/concurrency:** Targeted ASan/UBSan/LSan and TSan tests passed, but no exhaustive concurrency fuzzing, allocation-failure fault injection, or every interleaving for shared mutable JSON (unsupported/documented) was tested. Unicode tables were regression-tested, not exhaustively verified.
- **Validation scripts:** The full prior HTTP differential/fuzz corpus and notes CLI differential were not re-run in this assessment; the app security suite (108 checks) and SSG/build/runtime suites were run. `scripts/validate.sh` does not automatically run app-security/full app/SSG tests, so a standard validation run can miss those surfaces.
- **SSG/build:** No long-running concurrent build stress or deliberate symlink-race stress test; POSIX symlink TOCTOU remains a documented limitation. `--jobs > 1`/incremental paths were exercised only by targeted symlink probes, not exhaustive stress.
- **NET-05:** Live localhost probe measured queue delay for 4/16 slow clients; a replacement-loop probe did not prove or disprove indefinite sustained starvation. The full network behavior under long adversarial load was not modeled.
- **Build cache:** CMP2-01 and BUILD2-01 prove two missed paths, so the existing regression suites cannot be treated as exhaustive coverage of module-name and cache-trust boundaries.
- **Blind verifier scope:** Verifier proved active directive injection but did not build a successful runtime payload; the lead's RCE proof covers that gap.

## 13. Release-readiness assessment

**Assessment: NOT READY for public release.**

Positives:

- Most remediations are real at their tested root causes: RT-01..03, SSG-01..03, CMP-02/CMP-04, NET-01..04, STD-01/02, and the original BUILD-01 cache-object path.
- Broad regression suites and sanitizer checks pass; no memory-safety or concurrency flaw was found in the tested runtime paths.
- NET-05 is an availability limitation of non-production example servers, not a language/runtime memory-safety defect.

Why not ready:

1. **CMP2-01 is a High-severity bypass of CMP-01** with an independently verified C-preprocessor injection and a clean full native execution proof. The compiler's identifier encoding is still bypassed by the monomorphized ADT mangler. This is a public-release blocker.
2. **BUILD2-01 is a Medium-severity bypass of BUILD-01** that permits code execution in produced binaries from unmodified source via a planted `.quill/stdio.h` header, including on fresh builds. This is a public-release blocker given the build-artifact trust boundary and the remediation's explicit security claim.
3. Passing suites do not cover either blocker, and the standard validator does not run the app-security/full app/SSG suites. Release confidence must be restored by adding targeted regression tests and rerunning them.

Required before reconsidering release: fix CMP2-01 and BUILD2-01, add regression tests that fail today and pass after the fix, rerun compiler/runtime/app/SSG/build suites, and have the two High/Medium blockers independently reproduced/verified after remediation. Also update NET-05 and stale JSON-cycle documentation and decide whether the missing app/SSG suites should be part of the release gate. CMP2-02, CMP2-03, and RT2-01 should be addressed or explicitly accepted as low-scope defects.

## 14. Explicit release blockers

### Blocker 1 — CMP2-01 (High): fix `mangle_type_polish_bounded` module-name encoding

- Encode module names in both `N` and `E` Polish type arms (or reject invalid module names before codegen).
- Add regression coverage for newline/`#` module filenames with `Option`/`Result` over module ADTs.
- Re-verify with the directive PoC, blind verifier, and clean-build runtime execution PoC.

### Blocker 2 — BUILD2-01 (Medium): remove project `.quill` from compiler include paths

- Use a private per-build temp directory for runtime source/header and only trusted include paths; never pass `-I<project>/.quill`.
- Add fresh-build and rebuild regressions with planted `.quill/stdio.h` (and equivalent shadowed standard headers) asserting attacker code is not compiled into the artifact.
- Re-verify both the original BUILD-01 cached-object PoC and the BUILD2-01 header-hijack PoC.

**After the two blockers are fixed, release conditions:** document NET-05 accurately for example-server deployments, correct the stale README JSON-cycle statement, integrate or explicitly gate the app-security/full app/SSG suites in validation, and record dispositions for CMP2-02, CMP2-03, and RT2-01. Until then, the honest decision is **NOT READY**.

## Appendix — Protected repository and working-tree state

- Protected original `<baseline-repo>`: `git rev-parse HEAD` = `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`; `git status --porcelain` empty; aggregate file hash (excluding `.git` and `target`) = `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`. Both match the saved baseline from the start of the assessment.
- Working repository `<repo>`, branch `exp/concurrency-runtime`: no production source, tests, or configuration files were modified during the assessment. The only additions are this report and dedicated research artifacts under `redteam/post/`.
- The assessment also confirmed that the original Red Team artifacts under `redteam/` were left intact and that no project data or assets were deleted.




