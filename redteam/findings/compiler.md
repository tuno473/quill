# Red-team findings: Quill compiler front end and C code generation

- **Target**: `/path/to/quill`, branch `exp/concurrency-runtime`, HEAD `91db288`
- **Binary**: `target/release/quill` built from HEAD (new HIR backend by default)
- **Date**: 2026-12-27
- **Method**: source review of lexer/parser/transform/HIR/analysis/codegen plus direct dynamic testing
- **PoCs**: `/path/to/quill/redteam/pocs/compiler/`
- **Scratch**: `/tmp/quill/redteam_compiler`
- **Constraints observed**: no file in `/path/to/quill-baseline` or in the protected source/test/doc tree was modified. All compiler runs used timeouts. Conclusions below come from direct code reading and reproduction; no other agent's findings were used.

## Summary

| ID | Severity | Class | Title | Reproduced |
|----|----------|-------|-------|------------|
| CMP-01 | High (precondition: build imports a module with attacker-controlled filename) | Confirmed vulnerability / code injection | Unsanitized module name is emitted verbatim into generated C identifiers, allowing C preprocessor directive injection | Yes (`#error` injection + invalid C) |
| CMP-02 | Low | Confirmed correctness defect | Macro bodies are substituted by value without alpha-renaming, so body binders capture caller identifiers | Yes |
| CMP-03 | Low | Confirmed correctness defect | Exported `extern fn` names are not validated against C keywords or fixed runtime symbols, causing C backend failure | Yes |
| CMP-04 | Medium (debug builds with attacker-controlled filename) | Confirmed vulnerability / code injection | Debug `#line` emission does not escape newlines in the source filename, allowing C preprocessor directive injection | Yes (`--debug`) |

Severity reflects exploitation preconditions: CMP-01/CMP-04 require a build that imports a file whose filename is attacker-chosen (e.g. CI building an untrusted repository or dependency), while the injection itself is unconditional once such a file exists. CMP-01 affects normal builds; CMP-04 only builds that pass `--debug`.

---

## CMP-01 — Module filename is injected verbatim into generated C (preprocessor directive injection)

- **ID**: CMP-01
- **Severity**: High (supply-chain / build-time code injection; requires attacker-controlled module filename)
- **Title**: Unsanitized module name flows into generated C identifiers, enabling C preprocessor directive injection
- **Affected code**
  - `src/main.rs:314` — module name is derived from the last path component with no identifier validation:
    `let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".quill").to_string();`
  - `src/codegen/mod.rs:18-31` — `c_type_name` / `c_fn_name` format the module name directly into C identifiers:
    `format!("qf_{}_{}_{}", module.len(), module, name)`, `format!("{}_{}_{}", m.len(), m, name)`.
  - `src/hir/collect.rs:235, 272, 340, 349` — those names are used for struct/enum `c_name` and function `c_name`.
- **Root cause**: The module name (derived from the file stem) is treated as an opaque string and concatenated into C identifiers. It is never checked to be a valid C identifier, and characters such as `-`, newline, spaces, or `#` are passed through untouched. A newline in the module name terminates the identifier line in the generated `.quill/<stem>.c`, so the rest of the filename becomes a line-level C preprocessor directive.
- **Preconditions**: Building a project that imports a module whose filename is attacker-controlled. No special compiler flags are required. The module only needs to be imported; even an otherwise harmless module triggers the generation of the injected identifier in prototypes, calls, and the definition.
- **Minimal reproduction**
  1. Hyphen (plain invalid C identifier, normal filename):
     ```
     cd /path/to/quill/redteam/pocs/compiler/cmp01-module-name-injection/hyphen
     /path/to/quill/target/release/quill build main.quill --emit-c
     ```
     Files: `main.quill` imports `"he-lper"` as `h`; `he-lper.quill` defines `twice`.
     Generated `.quill/main.c:148`:
     `static int64_t qf_7_he-lper_twice(int64_t v_x_0);`
     C compiler error: `expected '=', ',', ';', 'asm' or '__attribute__' before '-' token`; the compiler reports `C backend failed (this is a compiler bug)`.
  2. Preprocessor injection via a filename containing newlines:
     ```
     python3 /path/to/quill/redteam/pocs/compiler/cmp01-module-name-injection/newline/repro.py
     ```
     The script creates `m\n#error PWNED_BY_MODULE_NAME\n.quill` and `main.quill` importing it as `h` in a temp directory, then runs `quill build main.quill --emit-c`.
- **Expected vs actual**
  - Expected: module names are rejected or mangled into valid, inert C identifiers; filenames cannot alter the generated C token stream.
  - Actual: the filename is copied into the C code. Generated `.quill/main.c` contains (lines 149, 155, 163):
    ```
    #error PWNED_BY_MODULE_NAME
    ```
    and gcc reports `error: #error PWNED_BY_MODULE_NAME` at those lines. Any preprocessor directive supplied in the filename is executed by the C compiler at build time.
- **Impact**: An attacker who can influence a module filename in a project built by Quill can inject arbitrary C preprocessor directives into generated code. Even without a full code-execution payload, this yields reliable build-time denial of service and potentially arbitrary compile-time code execution / file inclusion via preprocessor directives. The `#error` proof shows the directive reaches and is executed by the compiler; a full runnable code-execution payload was not constructed during this assessment.
- **Reproducibility**: 100% deterministic. The same failure occurs on repeated runs and with any invalid identifier character in a module filename.
- **Evidence**: gcc diagnostics captured above are from the default (HIR) backend; no sanitizer is needed because the fault is generated-C text, not memory corruption. Generated `.quill/main.c` inspected directly (lines 148-164).
- **Suggested remediation**:
  - Sanitize or encode module names used in C identifiers instead of embedding raw text. Prefer an injective encoding of arbitrary bytes (e.g. hex/base32 or `_XX` escaping for non-`[A-Za-z0-9_]` bytes) applied consistently in `c_type_name` and `c_fn_name`.
  - Alternatively, validate the module name at load time (`main.rs:314`) and reject names that are not valid Quill identifiers (or at minimum contain only `[A-Za-z0-9_]`), with a clear diagnostic.
  - Add regression tests covering module filenames with `-`, spaces, newlines, `#`, quotes, and non-ASCII characters, asserting the build either rejects them or produces valid C.

---

## CMP-02 — Macro body binders capture caller identifiers (no hygiene)

- **ID**: CMP-02
- **Severity**: Low (confirmed semantic correctness defect; not memory-unsafe)
- **Title**: By-value macro substitution without alpha-renaming lets macro-local bindings capture caller identifiers
- **Affected code**
  - `src/transform.rs:55-75` — `expand_macros` entry point.
  - `src/transform.rs:160-223` — `MacroExpander::expand_expr`: parameters are expanded and inserted into a `HashMap<String, Expr>`; the macro body is then substituted by `subst_expr` with no renaming of binders introduced by the body.
  - `src/transform.rs:331-441` — `subst_expr`, and `src/transform.rs:442+` — `subst_block`, perform structural by-value replacement only.
- **Root cause**: Macro expansion substitutes parameter identifiers with caller AST expressions but keeps the macro body's own `let`/`var` binders under their original names. When a body binder has the same name as an identifier in an argument expression, the argument is captured by the body binder in the expanded AST.
- **Preconditions**: A macro whose body declares a binding with the same name as a caller identifier passed as an argument (or referenced by an argument expansion). This is a normal macro definition pattern.
- **Minimal reproduction**
  ```
  cd /tmp/quill/redteam_compiler  # or copy the PoC to scratch
  /path/to/quill/target/release/quill run /path/to/quill/redteam/pocs/compiler/cmp02-macro-hygiene/capture.quill
  ```
  Source:
  ```quill
  macro pick(x) { { let y = 100; x } }
  fn main() {
      let y = 7;
      println("pick=", pick!(y));
  }
  ```
- **Expected vs actual**
  - Expected under hygienic macro semantics: `pick=7` (the `y` in the argument refers to the caller's `y`).
  - Actual: `pick=100`.
  - Generated C shows the expansion: `v_y_0 = 7LL; int64_t v_y_1 = 100LL; int64_t _blk_1 = v_y_1;` — the argument reference to `v_y_0` was rewritten to the macro-local `v_y_1`.
- **Impact**: Silent behavioral divergence from the call site's expectation; macros that introduce temporary locals can corrupt caller-visible expressions. Under a supply-chain threat model, a macro in an imported module can silently capture a caller's variable name and alter results; it does not by itself bypass the type system or cause memory unsafety.
- **Reproducibility**: 100% deterministic. Verified with `quill run` and by inspecting the generated C.
- **Evidence**: Output `pick=100`; generated C lines 154-157 as quoted. No sanitizer diagnostics (the value is memory-safe, just semantically wrong). The same by-value substitution also implies double evaluation of macro arguments (inherent to the current design), which was not treated as a separate vulnerability.
- **Suggested remediation**: Implement hygienic expansion with fresh binder renaming (alpha-renaming of binders in the macro body before substitution) and resolve parameter references in the substituted body to the renamed locals; or, if hygiene is intentionally out of scope, document the behavior and emit a warning when a macro body binder could capture a caller name. Add regression tests matching the PoC above.

---

## CMP-03 — Exported `extern fn` names collide with C keywords and runtime helpers

- **ID**: CMP-03
- **Severity**: Low (confirmed correctness defect; build failure, not code execution)
- **Title**: Exported `extern fn` names are not validated against C keywords or symbols in the fixed C prologue
- **Affected code**
  - `src/hir/collect.rs:320-352` — for exported functions, `c_name` is set to the raw `f.name`. The only export-specific check is duplicate export-name detection across modules (E028); there is no check against C keywords, C library names, or generated helper names.
  - `src/codegen/hir_gen.rs:1149+` — `fn_c_signature` emits `hf.c_name` directly as the C symbol.
  - `src/codegen/mod.rs:2195` — fixed runtime prologue defines helpers such as `static inline int64_t q_add_i(...)`, which exported symbols can collide with.
- **Root cause**: Quill identifiers are broader than C identifiers plus the compiler/runtime reserved namespace. Exporting a function uses the source name verbatim as an externally visible C symbol, without reserving `q_`/`Q_` prefixes, C keywords, or C standard library names. The C backend then emits source that does not compile.
- **Preconditions**: Any program declaring an exported `extern fn` whose name is a C keyword (e.g. `int`) or matches a runtime helper (e.g. `q_add_i`). No special flags required; this fails whenever the generated C is compiled.
- **Minimal reproduction**
  ```
  cd /path/to/quill/redteam/pocs/compiler/cmp03-export-symbol-names
  /path/to/quill/target/release/quill build export_keyword.quill --emit-c
  /path/to/quill/target/release/quill build export_prologue_collision.quill --emit-c
  ```
  - `export_keyword.quill`: `extern fn int() -> int { return 1; }`
  - `export_prologue_collision.quill`: `extern fn q_add_i(a: int, b: int) -> int { return 0; }`
- **Expected vs actual**
  - Expected: the front end rejects a name that cannot be emitted as a valid C symbol (with a clear diagnostic), or mangles the exported symbol in a documented way.
  - Actual: the front end accepts the program, then the C compiler fails and Quill reports `C backend failed (this is a compiler bug)`.
    - Keyword case: generated `.quill/export_keyword.c:150` is `int64_t int(void);` → `error: dos o más tipos de datos en los especificadores de la declaración`.
    - Collision case: generated line 148 declares `int64_t q_add_i(int64_t v_a_0, int64_t v_b_1);` conflicting with the prologue at line 11 `static inline int64_t q_add_i(int64_t a, int64_t b, int64_t line)`.
- **Impact**: Valid-looking Quill source with an exported `extern fn` cannot be compiled; identifier choice alone triggers a C backend failure. No memory safety or injection impact.
- **Reproducibility**: 100% deterministic for both cases. An unexported (normal) function named `int` is not affected the same way because its C name is prefixed via `c_fn_name`.
- **Evidence**: gcc diagnostics above from both repro files; generated C inspected.
- **Suggested remediation**: Validate exported function names against a reserved set (C keywords, `q_`/`Q_` runtime namespace, standard headers/runtime symbols) and emit a diagnostic at HIR lowering time. Alternatively always emit an explicit export symbol attribute with a mangled internal name, or provide an explicit `@export("c_name")` mechanism that validates the requested C identifier.

---

## CMP-04 — Debug `#line` filename emission allows C preprocessor injection

- **ID**: CMP-04
- **Severity**: Medium (debug builds only; same injection class as CMP-01, requires attacker-controlled source filename)
- **Title**: `emit_debug_line` escapes backslashes and quotes but not newlines in the source filename
- **Affected code**
  - `src/codegen/hir_gen.rs:185-199` — `emit_debug_line`:
    ```rust
    match c {
        '\\' => f.push_str("\\\\"),
        '"' => f.push_str("\\\""),
        c => f.push(c),
    }
    ```
    and then `#line {} "{}"` is emitted. Newlines and carriage returns are not escaped.
  - `src/main.rs:575` — the output C file is derived from the entry file stem (`file_stem`), which can also contain newlines.
- **Root cause**: When `--debug` is enabled, the source filename is embedded in a C string literal inside a `#line` directive. A filename containing a newline terminates the string literal and starts new lines in the generated C, where attacker-controlled text is interpreted as preprocessor directives.
- **Preconditions**: The build is invoked with `--debug` and the entry source filename contains a newline (or CR). The entry filename is attacker-controlled in the same supply-chain scenario as CMP-01.
- **Minimal reproduction**
  ```
  python3 /path/to/quill/redteam/pocs/compiler/cmp04-debug-line-injection/repro.py
  ```
  The script creates `d\n#error DBG_INJECT\n.quill` containing a normal `fn main() { println("hi"); }` and runs `quill build <that file> --debug --emit-c`.
- **Expected vs actual**
  - Expected: the filename is escaped (including `\n`/`\r` and other control characters) or rejected, so the generated `#line` directive stays within a single valid C string literal.
  - Actual: the generated C contains an unterminated string literal followed by the injected directive:
    ```
    warning: falta el carácter de terminación "
    #line 1 "d
    error: ' "d' no es un nombre de fichero válido
    #error DBG_INJECT
    error: #error DBG_INJECT
    ```
    The C compiler processes the injected `#error`, and Quill reports `C backend failed (this is a compiler bug)`.
- **Impact**: Same build-time preprocessor injection primitive as CMP-01, limited to builds with `--debug`. An attacker-controlled filename can inject arbitrary preprocessor directives during debug builds. No sanitizer issue; deterministic compile failure / directive execution.
- **Reproducibility**: 100% deterministic.
- **Evidence**: gcc diagnostics and generated C quoted above from `--debug --emit-c`. (Without `--debug`, `emit_debug_line` returns early and this specific path is not exercised.)
- **Suggested remediation**: Escape at least `\n`, `\r`, and other control characters in `emit_debug_line` (or drop non-printable characters from the filename before embedding it), and validate that the emitted `#line` directive forms a single C string literal. Add a regression test using a filename with an embedded newline under `--debug`.

---

## Areas covered

- **Lexer/parser hardening**: read `src/lexer.rs`, `src/parser.rs`; reviewed NUL handling, Unicode escape validation, nesting/chain depth limits (`MAX_NESTING_DEPTH = 512`), non-finite float rejection, `i64::MIN` literal handling. Token-soup fuzzing (3000 cases) and corpus mutation fuzzing (2000 cases, 56 `.quill` files) against `quill check`: 0 panics, 0 timeouts, no abnormal exit codes.
- **Transform/macro expansion**: reviewed `src/transform.rs` macro expander (budget/depth limits, E260-E262), monomorphization/generic mangling, closure conversion helpers, and generated-name collision handling (`__thread_fn_N`, closure enums). Reproduced macro capture (CMP-02). Macro depth/budget errors were checked for graceful diagnostics.
- **HIR construction/checking**: reviewed `src/hir/collect.rs`, `check.rs`, `mono.rs`, `exhaust.rs`, `verify.rs`; tested empty enums (E030), duplicate struct fields (E025), duplicate enum variants (E026), duplicate/missing struct-literal fields (E127/E128), missing struct fields, and exported `extern fn main` rejection (E031). All rejected with diagnostics as expected.
- **Borrow/escape analysis (`src/hir/analysis.rs`)**: reviewed `compute_param_borrows`, `compute_move_plan`, `then_body_allows_fusion`. Built targeted PoCs where an owned parameter reaches an escape-relevant operation not traversed directly by `compute_param_borrows` — match on `Option[str]` moving out the payload, field extraction from a borrowed struct, indexing a borrowed array, assignment of a borrowed string into a local, `?` on a borrowed `Result[str,str]`, and `for x in borrowed_array`. All ran clean under ASan/UBSan because codegen retains/materializes owned values on use and `can_move_local` excludes borrowed locals (generated C showed `q_str_retain`/`q_ret_Q_GOs` copies). No UAF/double-free found on these paths.
- **Test suite under sanitizers**: copied `tests/` to `/tmp/quill/redteam_compiler/corpus/tests` and ran `quill test tests/ --cc <ASan+UBSan gcc wrapper>` with `ASAN_OPTIONS=detect_leaks=0`: 34 passed, 0 failed, 3 skipped; no sanitizer reports in existing memory/regression tests.
- **Codegen**: inspected `src/codegen/hir_gen.rs` signature/body emission, temp/move handling, traceback line directives, generated prologue, C identifier construction, and runtime helper inclusion. Found CMP-01, CMP-03, CMP-04.

## Gaps and limitations

- **No full RCE payload built for CMP-01/CMP-04**: demonstrated that attacker-controlled filename text becomes processed by the C preprocessor (`#error` executed) and that arbitrary preprocessor directives can be injected; a fully compiled runnable payload achieving arbitrary code execution was not completed within the session. Impact assessment for code execution is therefore based on the confirmed injection primitive.
- **HIR semantic coverage was targeted, not exhaustive**: match exhaustiveness edge cases (deep nested patterns, named-field enum patterns, guards if any), generic inference across modules, trait dispatch in `transform.rs`, closure capture semantics, and thread-wrapper lowering were only partially reviewed; no findings there beyond those listed.
- **Fuzzing was limited to `quill check`**: token-soup and mutation fuzzing did not exercise C emission, linking, or runtime execution. A grammar-aware fuzzer driving `build --emit-c` plus sanitizer-compiled binaries would give broader coverage.
- **Legacy backend and platform variance**: testing used the default HIR backend; the legacy `QUILL_BACKEND=legacy` path and non-Linux platforms were not exercised. The prologue symbol collision (CMP-03) is backend-specific to emitted C names but the export-name validation gap is front-end-level.
- **Concurrency runtime / stdlib / FFI boundary**: not in scope for this compiler front-end/codegen pass beyond reviewing how thread spawn and runtime helpers interact with generated names.

## Rejected hypotheses (tested, not findings)

- **Lexer/parser panic or hang on malformed input**: 3000 random token streams and 2000 mutated corpus files through `quill check` produced no panics, timeouts, or unexpected exit codes; the lexer/parser hardening limits appear effective for tested inputs.
- **Empty enum generating invalid C union**: rejected by E030 at type-collection time.
- **Duplicate struct fields / enum variants / struct literal fields**: rejected by E025/E026/E127/E128 with diagnostics.
- **Borrow/escape misclassification causing UAF/double-free**: targeted attempts covering match payload extraction, field/index extraction, assignment, `?` propagation, and iteration over borrowed owned parameters all executed cleanly under ASan/UBSan; codegen's retain-on-use and move-plan exclusion of borrowed locals prevent the hypothesized unsoundness on these paths.
- **Macro depth/budget exhaustion**: bounded expansion produces E260 diagnostics rather than hangs; not a finding.
