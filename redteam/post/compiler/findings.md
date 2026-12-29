# Red-team findings: Quill compiler/language security (post-remediation, Agent A)

- **Target**: `/path/to/quill`, branch `exp/concurrency-runtime`
- **HEAD observed**: `02885b9` (docs commit; fix commit `65d6245` present in history)
- **Binary**: `target/release/quill` (`cargo build --release` up to date)
- **Date**: 2026-12-27
- **PoCs**: `/path/to/quill/redteam/post/compiler/pocs/`
- **Scratch**: `/tmp/quill/redteam/compiler/`
- **Constraints observed**: `/path/to/quill-baseline` not read or touched; no tracked source/test/doc/Cargo file modified; only new files added under `redteam/post/compiler/`; no state-changing git commands; all compiler invocations had timeouts.

## Summary

| ID | Severity | Class | Title | Reproduced |
|----|----------|-------|-------|------------|
| CMP2-01 | High (precondition: build imports a module with attacker-controlled filename) | Confirmed vulnerability / code injection (CMP-01 bypass) | HIR monomorphized ADT C type names still embed the raw module name, allowing C preprocessor directive injection and clean runtime code execution | Yes (48 `#error` lines; clean build + runtime command execution) |
| CMP2-02 | Low | Confirmed correctness defect (CMP-03 residual gap) | Export validation denylist misses C header types/macros and runtime enum constants; build fails with a bogus "compiler bug" error | Yes (13/15 sample names bypass E032) |
| CMP2-03 | Low | Confirmed validation defect | Import paths are joined without validation, so absolute paths / `..` compile `.quill` files outside the project root | Yes (`out=123`) |

CMP2-01 is the same class and severity as the original CMP-01 (High, requires attacker-controlled module filename), reproduced on a code path the remediation missed. CMP2-02 and CMP2-03 are low-severity correctness/validation defects; no memory unsafety or silent miscompilation was demonstrated for them.

---

## (a) Verification of CMP-01..CMP-04 remediations

| ID | Status | Evidence |
|----|--------|----------|
| CMP-01 | **Fixed on its original paths; bypassed via CMP2-01** | Module `he-lper` (hyphen) now builds and runs: generated `.quill/main.c` uses `qf_7_he_2dlper_twice` (encoded via `encode_c_ident_fragment` in `src/codegen/mod.rs:32-64`, applied by `c_fn_name`/`c_type_name`), output `42`. A newline+`#error` module filename used only for `fn twice` is encoded to `_0a_23error_...` in those names, not emitted as a directive. Legacy backend (`QUILL_BACKEND=legacy`) emitted the same encoded `qf_7_he_2dlper_twice`. Residual bypass: CMP2-01. |
| CMP-02 | **Fixed** | Prior capture PoC (`redteam/pocs/compiler/cmp02-macro-hygiene/capture.quill`) now prints `pick=7` (expected). Nested-macro test (`inner`/`outer` with same binder `a`) prints `106`, the expected value. Source review: `hygienize_expr`/`hygienize_block`/`hygienize_pat` in `src/transform.rs:379-658` alpha-rename binders in `let`/`var`, `for` loop vars, lambda params, and match patterns (fresh `__qhyg_{counter}_{name}` names that avoid all program/macro identifiers; counter is shared across expansions). `GenericCall` callee/type names are not variable binders. Reserved prelude names cannot be used as user binders (see rejected hypotheses). |
| CMP-03 | **Fixed for keywords and runtime namespaces; residual gaps (CMP2-02)** | `exported_symbol_error` (`src/codegen/mod.rs:105-150`) rejects `extern fn int` with E032 ("is a C keyword") and `q_add_i` with E032 ("reserved by the Quill runtime/prologue"). Non-C identifiers, leading `_`, prefixes `q_`/`Q_`/`qf_`/`qcmp_`/`QUILL_`/`quill_`, and the fixed `RESERVED_EXPORTED_SYMBOLS` list (`src/codegen/mod.rs:68-99`) are rejected. Residual: `RESERVED_EXPORTED_SYMBOLS` omits several C header types/macros and runtime enum constants (CMP2-02). Legacy backend shares `exported_symbol_error` (`src/codegen/mod.rs:895`). |
| CMP-04 | **Fixed** | `emit_debug_line` (`src/codegen/hir_gen.rs:183-209`) escapes `\`, `"`, `?`, newline/CR/tab, and control/non-ASCII bytes as 3-digit octal. Tested with filename containing real newlines and `#error PWNED_DBG`: `--debug --emit-c` build succeeds; generated C has a single escaped line `#line 1 "a\n#error PWNED_DBG\n.quill"`, no directive injection. The legacy backend emits no `#line` directives at all (`grep -rn '#line ' src/` finds only `src/codegen/hir_gen.rs:208,836`). |

---

## (b) Confirmed new / bypass findings

### CMP2-01 — HIR monomorphized ADT type names embed raw module name (CMP-01 bypass, C preprocessor injection)

- **ID**: CMP2-01
- **Severity**: High (same as CMP-01: requires build of a project importing a module with attacker-controlled filename; injection is unconditional once such a file is imported)
- **Class**: Confirmed vulnerability / C code injection (bypass of CMP-01 remediation)
- **Affected code**:
  - `src/hir/mono.rs:352-396` — `mangle_type_polish_bounded` writes the module name directly: `write!(out, "N{}_{}_{}_{}_", m.len(), m, s.name.len(), s.name)` / `E...` (lines 388, 393).
  - `src/hir/mono.rs:311-334` — `alloc_mono_adt` takes that string as the mono ADT `c_name`.
  - `src/main.rs:315` — module name is derived from the import path's last `/` segment with `.quill` trimmed, without validation.
  - Root cause relation: `src/hir/collect.rs:235,272` encode the *named* struct/enum C type via `c_type_name` (which encodes), but monomorphized wrapper type names (`Option[ModuleStruct]`, `Result[...]`, etc.) are generated later from the raw module name and never pass through `encode_c_ident_fragment`.
- **Root cause**: The CMP-01 fix was applied only to `c_fn_name`/`c_type_name`; the separate monomorphization mangler (`mangle_type_polish_bounded`) still concatenates the raw `m` into a C identifier. A newline in the module name terminates the identifier line, so text after it becomes active C preprocessor directives in the generated `.quill/main.c`.
- **Preconditions**: The build imports a `.quill` module whose filename (i.e., module name) is attacker-controlled, and the importing code instantiates a generic type over a user struct/enum from that module so the monomorphized wrapper is emitted (e.g., `Option[m.S]` via `fn make() -> Option[S]` and a `match`). A filename with a newline is required; ordinary invalid characters just cause a C syntax error.
- **Reproduction**:
  ```
  python3 /path/to/quill/redteam/post/compiler/pocs/cmp2-01-mono-module-injection/repro.py
  ```
  The script creates a temp dir under `/tmp/quill/redteam/compiler/`, creates a module file named `m\n#error PWNED_MONO_CMP2\n.quill` defining `struct S { a: int }` and `fn make() -> Option[S]`, and `main.quill` importing it (with `\n` escapes in the import string) and matching on `m.make()`, then runs `quill build main.quill --emit-c`.
- **Actual**: The generated `.quill/main.c` contains 48 lines starting with `#error PWNED_MONO_CMP2` embedded where a type name should be (e.g., `typedef struct Q_GON23_m` newline `#error PWNED_MONO_CMP2` newline `_1_S_ { ... }`). gcc executes the directives and fails with `error: #error PWNED_MONO_CMP2`; the Quill CLI reports `error: C backend failed (this is a compiler bug)`.
- **Full execution proof (lead-addendum)**: `rce_repro.py` uses a module filename of `m\n#define _1_S_\n#define q_println() system("touch PWNED_CMP2_RCE")\n`. The injected macros keep the generated C valid and redefine the print helper; `quill build` exits 0, the built binary runs successfully, and creates `PWNED_CMP2_RCE`.
  ```
  python3 /path/to/quill/redteam/post/compiler/pocs/cmp2-01-mono-module-injection/rce_repro.py
  ```
- **Expected**: Module names used in C identifiers are encoded or rejected, as in `c_fn_name`/`c_type_name`; no filename bytes can alter the generated C token stream. Build should either encode safely or produce a clean module-name diagnostic.
- **Impact**: An attacker who can influence a module filename in a built project can inject arbitrary C preprocessor directives into generated code compiled by the host C compiler. The full-execution PoC proves arbitrary native command execution inside the built program; the same path can also execute commands at binary runtime and enables supply-chain build artifact compromise. The existing CMP-01 fix does not cover the mono path.
- **Reproducibility**: 100% deterministic. Verified three times (`mono_inj`, `clean_poc`, script run) with 48 injected `#error` lines; full-execution PoC reproduced clean build rc 0 and marker creation.
- **Suggested fix**: Encode the module component inside `mangle_type_polish_bounded` (e.g., `write!(out, "N{}_{}_{}_{}_", enc_m.len(), enc_m, ...)` using `encode_c_ident_fragment(&m)`; apply consistently to both `N` and `E` arms, keeping length prefix on the encoded bytes to preserve injectivity), or reject non-identifier module names at load time in `src/main.rs` before use. Add a regression test with a newline module filename + `Option[mod.Struct]` and `Result[mod.Struct, int]` asserting either an E-diagnostic or absence of `#`/newline in emitted C.

### CMP2-02 — Export validation denylist gaps for C header types/macros and runtime enum constants (CMP-03 residual)

- **ID**: CMP2-02
- **Severity**: Low (confirmed correctness defect; build failure, no code execution or silent miscompilation demonstrated)
- **Class**: Correctness defect / validation gap (residual of CMP-03)
- **Affected code**: `src/codegen/mod.rs:68-99` (`RESERVED_EXPORTED_SYMBOLS`) and `src/codegen/mod.rs:105-150` (`exported_symbol_error`). The generated C includes `<stdint.h>`, `<stdbool.h>`, `<stddef.h>`, `<stdlib.h>`, `<string.h>`, `<stdio.h>` (via `quill_rt.h`) and `<math.h>` (`PROLOGUE`), plus runtime headers declaring `QJ_*`/`QK_*` enum constants.
- **Root cause**: The denylist covers many functions but omits common C types/macros and runtime enum constants. Exported names are emitted verbatim as C symbols (`extern fn`), so they clash after the check passes.
- **Preconditions**: A program declares an exported `extern fn` with one of these names. No special flags.
- **Reproduction**:
  ```
  python3 /path/to/quill/redteam/post/compiler/pocs/cmp2-02-export-denylist-gaps/repro.py
  ```
  Tries: `FILE`, `fpos_t`, `div_t`, `ldiv_t`, `lldiv_t`, `intmax_t`, `uintmax_t`, `NAN`, `INFINITY`, `HUGE_VAL`, `FP_NAN`, `QJ_ARR`, `QK_STR`; controls `int`, `q_add_i`.
- **Actual**: All 13 candidates pass Quill validation and reach gcc, which fails; Quill reports `error: C backend failed (this is a compiler bug): .quill/e.c:150:9: error: 'FILE' redeclared as a different kind of symbol` (and similar for the others). Controls `int` and `q_add_i` are cleanly rejected with E032.
- **Expected**: Clean E032 diagnostic ("collides with a C or Quill runtime symbol") before C compilation, as for the covered names.
- **Impact**: Build failure misreported as a compiler bug when an exported function name happens to match an uncovered C/runtime identifier. No code execution or wrong-symbol behavior confirmed (some names such as `y1`, `isfinite`, `signbit`, `va_list`, `wint_t`, `time_t` built and ran in probing; their semantics were not audited and could be a latent macro/overload issue).
- **Reproducibility**: 100% deterministic.
- **Suggested fix**: Extend `RESERVED_EXPORTED_SYMBOLS` with the missing C header types/macros (at least `FILE`, `fpos_t`, `div_t`, `ldiv_t`, `lldiv_t`, `intmax_t`, `uintmax_t`, `NAN`, `INFINITY`, `HUGE_VAL`, `FP_*`, `va_list`, `wint_t`, `time_t`, `sig_atomic_t`) and runtime enum constants (`QJ_*`, `QK_*`), or disallow exported names that are all-uppercase / match a compiler-probed symbol set. A more robust option is to forbid exporting names that conflict with a generated C probe compiled against the same headers, or prefix exported names.

### CMP2-03 — Import paths (absolute / `..`) escape the project root and compile external `.quill` files

- **ID**: CMP2-03
- **Severity**: Low (validation defect; compile-time read of external files with `.quill` suffix)
- **Class**: Confirmed validation gap
- **Affected code**: `src/main.rs:299` (`let mut cand = dir.join(format!("{}.quill", path));`), `:303` (`dir.join(path).join("mod.quill")`), `:306` (`root.join("src").join(...)`), `:315` (stem = last `/` segment). `Path::join` with an absolute path replaces the base; `..` components are not normalized or rejected.
- **Root cause**: Import paths from source are never checked for being relative or confined to the project root before joining with the importing file's directory.
- **Preconditions**: A Quill source file contains an `import` string with an absolute path or `..` traversal to a `.quill` file (or a directory with `mod.quill`) outside the project root. The target file must be readable and valid Quill source (or the failure diagnostic reveals its path/parse errors).
- **Reproduction**:
  ```
  python3 /path/to/quill/redteam/post/compiler/pocs/cmp2-03-import-path-traversal/repro.py
  ```
  Creates `/tmp/quill/redteam/compiler/cmp2_03_outside.quill` with `fn secret() -> int { 123 }`, imports it from a temp project via its absolute path (`import "/tmp/quill/redteam/compiler/cmp2_03_outside" as o`), and runs `quill run main.quill`.
- **Actual**: Build succeeds and prints `out=123`; the compiler reads and compiles the external file. (Relative `../` paths behave the same via `Path::join`.)
- **Expected**: Import paths are constrained to the project (or dependency) root; absolute paths and `..` escaping the root are rejected with a diagnostic. Alternatively, document that imports may reference arbitrary paths relative to the importing file and treat this as intended; in that case no security claim should be made that imports are root-confined.
- **Impact**: A project can make the compiler read/compile `.quill` files anywhere the build user can read, and diagnostics/emitted C can surface their contents to whoever sees build output or artifacts. Arbitrary non-`.quill` files are not directly readable (suffix appended), so this is a limited info/scope escape rather than general file disclosure. The module-identity check (`seen` keyed by module name) still reports E021 on stem collisions.
- **Reproducibility**: 100% deterministic.
- **Suggested fix**: In `load_programs_overlay`, reject absolute `path` and any `Component::ParentDir`/`RootDir`/`Prefix` before joining (or canonicalize candidates and require they start with `canonicalize(root)`), returning a diagnostic (e.g. E020 with "import path escapes project root").

---

## (c) Rejected hypotheses / false positives

- **CMP-02 reserved prelude names in macro binders (`Some`, `None`, `Ok`, `Err`, `Option`, `Result`)**: Not a bypass. User/caller bindings with these names are rejected by the checker with E029 ("shadows a reserved prelude name") — verified `let Some = 7;` and macro body `let Some = 100;` both produce E029. The renamer leaves these names unchanged only to preserve that diagnostic.
- **CMP-02 `GenericCall` callee / `GenericValue` / `StructLit` names not run through `resolve_callee`**: Not a capture vector; these names refer to top-level functions/types/constructors, not local binders. `GenericCall` args are hygienized. A macro-body call test compiled and ran normally.
- **CMP-02 method names / field names**: `MethodCall.name` and `Field.name` are not renamed, but receiver/base expressions are hygienized and member names are not variable bindings. No capture observed.
- **CMP-02 free identifiers in macro bodies**: Resolve at expansion site (binder-only hygiene); this is a documented design limitation of the fix, not a new violation. No memory-safety consequence.
- **CMP-02 nested/multiple macro expansions**: Shared `hygiene_counter` and `used_names` (collected from program + all macro bodies) prevent collisions; nested macro test produced the expected `106`.
- **Legacy backend CMP-01/CMP-03/CMP-04**: `QUILL_BACKEND=legacy` shares `c_fn_name`/`c_type_name` encoding and `exported_symbol_error`; a hyphen module built with encoded `qf_7_he_2dlper_twice`. The newline-module+`Option` program is rejected by the legacy backend before C emission (legacy lacks generics: E107/E110), so the CMP2-01 path is HIR-backend-only. Legacy codegen emits no `#line` directives at all, so CMP-04 has no legacy path.
- **CMP-04 escaping completeness**: `emit_debug_line` escapes backslash, quote, `?`, newline/CR/tab, and every byte outside printable ASCII as `\ooo`; a live newline+`#error` filename built cleanly with `--debug` and produced the escaped single `#line` (gcc parsed it as one string). Quotes/backslashes/trigraph sequences cannot break out.
- **Raw struct field (`f_{name}`) / enum variant (`v{tag}`) / local variable names in generated C**: Quill identifiers are lexed as ASCII `[A-Za-z_][A-Za-z0-9_]*` only, so they cannot contain newlines, `#`, quotes, or non-ASCII bytes; `local_cname` additionally sanitizes and suffixes the `LocalId`. No injection path.
- **String literals / `c_escape`**: escapes `\`, `"`, `\n`, `\r`, `\t`, `?`, non-printable bytes as 3-digit octal; strings are never format strings in generated printf-style calls (Quill `println` uses separate format calls). No injection found.
- **Mono fallback name `Q_G_{id}` / `MAX_MANGLED_LEN` truncation**: fallback uses numeric `MonoAdtId` and collision set `used_c_names`; no injection or name collision found there. (The raw module-name path is CMP2-01.)

---

## (d) Coverage gaps

- Export-denylist gaps were sampled (13 names plus controls), not exhaustively enumerated against every symbol/macro in the included C headers; names like `y1`, `isfinite`, `signbit`, `va_list`, `wint_t`, `time_t` built successfully and their runtime/link semantics were not audited for silent miscompilation.
- Windows/MSVC (`__declspec`) paths were not tested; this environment is Linux/gcc.
- LSP `load_programs_overlay` with unsaved buffers, incremental/diagnostic paths, and editor-supplied filenames were not tested beyond shared loader code review.
- Runtime C library (`runtime/quill_rt.c`) memory safety, borrow/type-checker soundness, and concurrency/thread runtime were out of scope except as touched by codegen naming.
- Macro expansion budget DoS (`MAX_MACRO_NODES`, depth), monomorphization limits (`MAX_MONO_ADTS`, `MAX_MANGLED_LEN`), and parser/lexer stack exhaustion were not stress-tested.
- Full `cargo test` suite was not run; verification used the release binary with targeted CLI repros (timeouts on every compile/run). No sanitizers were used.
- Legacy backend was spot-checked only (hyphen module build and grep for `#line`), not comprehensively audited.
