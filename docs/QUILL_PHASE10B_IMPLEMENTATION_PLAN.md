# Quill — Phase 10B Implementation Plan

**Prerequisite blueprint:** [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md), [`QUILL_OPTION_RESULT_DESIGN.md`](QUILL_OPTION_RESULT_DESIGN.md), [`QUILL_PHASE10A_REPORT.md`](QUILL_PHASE10A_REPORT.md)  
**Starting baseline:** `mission01-maturation` (`HEAD e1515c8` + Phase 10A docs)

Every milestone is small, independently verifiable, and has a clean git rollback boundary. Do **not** skip ahead across dependency edges.

---

## 1. Milestone Dependency Graph

```mermaid
flowchart TD
    M0["M0: Pre-HIR RC Safety & QUnit"] --> M1["M1: Parser & AST Generalization"]
    M0 --> M2["M2: HIR Core, TyInterner, Passes 1-2"]
    M1 --> M2
    M2 --> M3["M3: HIR Pass 3 Bidir + Unification"]
    M3 --> M4["M4: HIR Pass 4 Mono + Codegen Cutover"]
    M4 --> M5["M5: Option[T] & Result[T, E]"]
    M5 --> M6["M6: Postfix ? Propagation"]
    M6 --> M7["M7: M1 Fallible Stdlib Producers"]
    M7 --> M8["M8: Dual-Toolchain, Stress & Benchmarks"]
```

---

## 2. Ordered Milestones (`M0`–`M8`)

### M0 — Pre-HIR Codegen Safety Hardening & `QUnit` Foundation
- **Objective:** Close the 4 latent RC/aliasing hazards that threaten `If`/`Match`/`Block` expressions and `?`, and introduce 1-byte `QUnit`.
- **Prerequisites:** None.
- **Files:** `runtime/quill_rt.h`, `src/codegen/{mod,expr,stmt}.rs`, `src/main.rs` (`collect_refs`).
- **Changes:**
  - Add `typedef struct { uint8_t _0; } QUnit; #define Q_UNIT ((QUnit){0})` in `runtime/quill_rt.h`.
  - Add non-destructive `emit_temp_releases_since(mark)` and `loop_temp_mark: Vec<usize>`.
  - Replace `flush_temps()` with `flush_temps_since(mark)` in `gen_block_into`, `gen_expr_into`, `gen_match`, `Stmt::Expr`, `ArrayLit`, `ArrayRepeat`, and `emit_return_value`.
  - Fix `stmt_may_mutate` (`Stmt::Assign => true`), `expr_mentions_ident` (`mod.rs:1371-1372`), and immutable-only `borrow_root_is_local`.
  - Remove `_ => {}` wildcard in `src/main.rs::collect_refs`.
- **Tests:** `cargo test`, `scripts/check_memory.sh` (ASan+UBSan+LSan), `quill test tests/`, new `tests/memory/loop_temp_break.quill`.
- **Regression risk:** Low–Medium (temp release order).
- **Rollback boundary:** Single commit; revert cleanly restores `619f306` codegen.
- **Acceptance criteria:** 0 Cargo warnings; ASan+UBSan+LSan clean (GCC & Clang); `scripts/mutation_check.sh` 7/7 detected.

### M1 — Parser & AST Generalization
- **Objective:** Support generic type syntax, `()` unit literal/pattern, pattern qualifiers, and postfix `?` in AST/parser without altering semantic behavior.
- **Prerequisites:** M0.
- **Files:** `src/ast.rs`, `src/parser.rs`, `src/main.rs` (`ty_json`, `expr_json`, `pat_json`, `collect_refs`, parser unit tests).
- **Changes:**
  - Replace `Ty::Map` with `Ty::Named { name: String, args: Vec<Ty>, span: Span }`.
  - Add `ExprKind::Unit`, `Pat::Unit`, `Pat::Variant { qualifier: Option<String>, name: String, fields: PatFields }`.
  - Add `ExprKind::Try { expr: Box<Expr>, q_span: Span }` inside `parse_postfix_suffix` with `chain_depth` + `check_chain_depth` (`E012`).
  - Reject `Option[T].None` in expression position cleanly.
  - Update `ast_json_full` & `symbols_json` exhaustively.
- **Tests:** Unit tests for `?` precedence (`a.b()?.c[0]? as float`, `-f()?`, `f()??`), `MAX_NESTING_DEPTH = 512` on `?` chains, `Option[Result[int, str]]`, `()`, `Pat::Unit`, and `ast_full_json_is_valid_for_control_chars`.
- **Regression risk:** Low (existing syntax unchanged; temporary adapter maps `Ty::Named("Map", [k, v])` until M2).
- **Rollback boundary:** Single commit.
- **Acceptance criteria:** Plain debug `cargo test` passes 0 warnings; `quill test tests/` 17/17; `stress_test.sh` passes.

### M2 — Typed HIR Core: Arenas, `TyInterner`, Passes 1 & 2
- **Objective:** Build the zero-dependency `src/hir/` foundation and resolve all cross-module item headers.
- **Prerequisites:** M0, M1.
- **Files:** new `src/hir/{mod,ty,collect,resolve}.rs`, `src/main.rs` (`mod hir;`).
- **Changes:**
  - Define arena IDs, `TyKind` (with reserved `Param(u32)` and Pass-3-only `Infer(InferVarId)`), `TyInterner`, `HirProgram`, `HirFn`, `HirBody`, `HirExpr`, `HirStmt`, `HirPat`.
  - Implement Pass 1 (item collection, `E022`/`E023`/`E024`/`E028`, prelude reservation `E029`).
  - Implement Pass 2 (header/field/variant/signature resolution, `E025`–`E027`, `E101`/`E104`/`E106`, reject 0-variant enums, transitive `extern fn` ban `E188`, `fn main` signature validation, `(void)` prototype fix).
- **Tests:** Rust unit tests for `TyInterner` deduplication, `E029` prelude shadowing, `E188` transitive `extern fn` rejection, 0-variant enum rejection, multi-module cycles.
- **Regression risk:** Very low (additive module, not yet wired to codegen).
- **Rollback boundary:** Single commit deleting/reverting `src/hir/`.
- **Acceptance criteria:** `cargo test` passes 0 warnings; existing pipeline unchanged.

### M3 — Typed HIR Pass 3: Bidirectional Type Checking, Local Unification & HIR Lowering
- **Objective:** Implement single-source-of-truth type checking, lowering AST into flat-arena `HirBody`.
- **Prerequisites:** M2.
- **Files:** new `src/hir/check.rs`, `src/hir/verify.rs`, `src/main.rs` (wire `quill check` to HIR).
- **Changes:**
  - `CallableCtx` stack, function-body `InferVarId` union-find + occurs check.
  - Strict-equality `unify`; `IntToFloat` only at coercion sites and two-pass LUB join sites (`if`, `match`, `ArrayLit`, binary ops).
  - Unblock `var m = Map.new(); m.set(...)`, `[]` inference, general `If`/`Match`/`Block` expressions, unit-position `if` without `else`.
  - Enforce full arity/type checks on all builtins, stdlib, methods, `ensures` bool check (including `-> ()`), `ArrayRepeat` count type, and module-before-builtin lookup (`my_mod.len()`).
  - Zonk/finalize all `InferVarId`s; implement `verify_hir(&HirProgram)`.
  - Wire `quill check` to stop after Pass 3/4 (no C string emitted).
- **Tests:** Unit + negative tests for all formerly unchecked C-backend errors (`sqrt("hi")`, `write_file(1, 2)`, `ensures { 42 }`, `[1; "bad"]`, `my_mod.len()`), `Map.new()` without annotation, `[1, 2.5]` vs `[2.5, 1]`, `verify_hir` invariants.
- **Regression risk:** Medium (semantic strictness may flag latent invalid tests).
- **Performance check:** Measure `quill check` on `large_30k` (baseline: 79.3 ms).
- **Rollback boundary:** Switch `cmd_build(..., check_only: true)` back to `Gen`.
- **Acceptance criteria:** All existing `tests/*.quill` pass `quill check`; `verify_hir` clean; 0 `Infer`/`Error` survive Pass 3.

### M4 — Typed HIR Pass 4 & C11 Codegen Cutover
- **Objective:** Make `HirProgram` the sole input to `src/codegen/`, deleting all duplicated inference logic.
- **Prerequisites:** M3.
- **Files:** new `src/hir/{mono,exhaust,analysis}.rs`, `src/codegen/{mod,expr,stmt}.rs`, `src/main.rs`, `scripts/mutation_check.sh`.
- **Changes:**
  - `MonoAdtTable` with prefix-free `Q_G...` Polish mangling (length-capped fallback for extreme nesting).
  - `topo_visit` visiting user structs/enums before mono types (fixes `E102` span).
  - Split `is_equatable` (allows `float`) vs `is_hashable` (forbids `float` at all depths).
  - Static `match` exhaustiveness (`E187`, guarded arms cover 0) + recursive nested patterns + `E317` duplicate binding check + resolve duplicate `E302` -> `E318`.
  - Definite-return (`E145`) with `Never` propagation.
  - `LocalId`-based borrow/escape, `MovePlan`, `FusionPlan`, `EnsuresStrategy` (`SingleEpilogue` vs `Inline`).
  - Switch `src/codegen/` to consume `HirProgram`; use `QUnit` internally (delete `ign` hacks); fix `x as Foo`, implicit tail `if`/`match`/block, `else match`, `gen_assign` retain guard & single-eval index; delete `infer_expr`, `method_ret`, `builtin_ret_type`, `stdlib_ret`, `resolve_ty_quiet`, `is_map_new`.
  - Update `scripts/mutation_check.sh` target string for `q_str_release`.
- **Tests:** Full `quill test tests/`, `check_memory.sh` (ASan+UBSan+LSan), `test_arith_panics.sh`, `test_overflow_fallback.sh`, `fuzz.sh`, `mutation_check.sh` (7/7), `stress_test.sh`.
- **Regression risk:** High (primary backend cutover). Mitigate with clean M0–M3 commits before cutting over.
- **Performance check:** Verify no regression on `bench/suite/` vs `phase9.json`.
- **Rollback boundary:** Revert M4 commit(s) while retaining M0–M3.
- **Acceptance criteria:** Zero duplicated inference tables; `E130`–`E132` lifted; all existing tests & sanitizers green; 0 Cargo warnings.

### M5 — `Option[T]` & `Result[T, E]` Full Implementation
- **Objective:** Implement complete semantics, layout, methods, equality/hashing, and `main`/`test_*` support for `Option[T]` and `Result[T, E]`.
- **Prerequisites:** M4.
- **Files:** `src/hir/{check,mono,analysis}.rs`, `src/codegen/{mod,expr,stmt}.rs`, `src/main.rs` (`test_source_for`).
- **Changes:**
  - Unqualified (`Some`/`None`/`Ok`/`Err`) and qualified (`Option.Some`/`Result.Ok`) constructors & patterns.
  - `QUnit` support for `Option[()]`, `Result[(), E]`, `Result[T, ()]`.
  - Methods: `Option` (`is_some`, `is_none`, `unwrap`, `expect`, `unwrap_or`, `ok_or`); `Result` (`is_ok`, `is_err`, `unwrap`, `expect`, `unwrap_err`, `unwrap_or`, `ok`, `err`) with exact borrow/retain/move rules (`unwrap_or`/`ok_or` arg 0 escaping).
  - Structural `==`/`!=` and `Map` key hashing + `QArr`/`QMap` element hooks via `MonoAdtId`.
  - `fn main() -> Result[(), str]` / `Result[int, str]` and `quill test` `test_*() -> Result[(), str]`.
- **Tests:** New `tests/option_result_test.quill`, `tests/memory/option_result.quill` (ASan+UBSan+LSan covering nested `Option[Option[str]]`, `[Option[str]]`, `Map[Option[str], Result[int, str]]`, `Option[()]`, `Result[(), str]`, `unwrap_or` self-aliasing), negative tests for `E180`, `E181`, `E187`, `E188`, `E317`, `E029`.
- **Regression risk:** Medium (ownership of extracted payloads).
- **Rollback boundary:** Single milestone commit.
- **Acceptance criteria:** ASan+UBSan+LSan clean (GCC & Clang); `fn main() -> Result` exits 1 with stderr & 0 leaks on `Err`.

### M6 — The `?` Propagation Operator
- **Objective:** Implement postfix `?` with exact propagation diagnostics and leak/UAF-free Two-Phase lowering.
- **Prerequisites:** M5.
- **Files:** `src/hir/{check,verify,analysis}.rs`, `src/codegen/{expr,stmt}.rs`, `scripts/mutation_check.sh`.
- **Changes:**
  - Typecheck `?` per `QUILL_OPTION_RESULT_DESIGN.md` §4.2 (`E182`–`E186`); discarded `Err(e)?;`/`None?;` default `T = ()`.
  - Lower `Try` with non-destructive `emit_temp_releases_since(0)`, borrowed `x?` retaining both `Ok`/`Err`, owned `foo()?` avoiding branch-asymmetric `moved`.
  - Unified Two-Phase evaluation + eager `{0}` temp registration for calls, `StructConstruct`, `EnumConstruct`, `ArrayLit`, `ArrayRepeat`.
  - `ensures` execution via `SingleEpilogue` (`__q_ret_epilogue:`) or `Inline` fallback.
  - Add new mutation target in `scripts/mutation_check.sh` that drops `?` early-return temp release (must trip LSan!).
- **Tests:** New `tests/try_test.quill`, `tests/memory/try_propagation.quill` (ASan+UBSan+LSan covering `foo(make_str(), bar()?)`, `[make_str(), fail()?]`, `S { a: make_str(), b: fail()? }`, `match` guard/arm `?`, `&&`/`||` `?`, loop `?`, borrowed vs owned `?`, `ensures` + `?`, nested `f()??`), negative tests for `E182`–`E186`.
- **Regression risk:** Medium–High (early-exit RC). Mitigated by ASan/UBSan/LSan + mutation check.
- **Rollback boundary:** Single milestone commit.
- **Acceptance criteria:** ASan+UBSan+LSan clean (GCC & Clang); new `?` mutation check detected; 0 leaks on every early-return path.

### M7 — Additive M1 Fallible Stdlib Producers
- **Objective:** Expose existing M1 `bool *ok` / `NULL` runtime APIs as non-breaking `Option`/`Result` methods.
- **Prerequisites:** M6.
- **Files (corrected post-audit M-7):** `src/hir/{mod,check,verify,analysis}.rs`, `src/codegen/hir_gen.rs`, `tests/stdlib_test.quill`. The earlier list named legacy `src/codegen/expr.rs`, which is not part of the default path (legacy is frozen; see `QUILL_POST_M6_ARCHITECTURE_AUDIT.md` §11 M-7).
- **Changes:** Add `str.try_to_int`, `str.try_to_float`, `fs.try_read`, `os.lookup_env`, `Map.try_get`, `Array.try_pop`, `Array.try_get`. Preserve all existing panicking/sentinel methods unchanged. Implement through HIR check/verification, analysis metadata and HIR C emission; do not fork legacy. Because method/stdlib metadata is currently duplicated across checker, verifier, analysis and codegen (M-7), the implementer must update every table consistently or first introduce a single declarative table (decision required).
- **Tests:** Boundary tests reusing M1 edge cases (`±2^63`, `±(2^63+1)`, `"1e400"`, `"inf"`, `"nan"`, missing file/env/map key/empty pop) + ASan suite.
- **Regression risk:** Low (purely additive).
- **Rollback boundary:** Single commit.
- **Acceptance criteria:** All M1 boundaries return exact `Ok`/`Err`/`Some`/`None`; zero existing API regressions.

### M8 — Dual-Toolchain Validation, Stress Testing, New Benchmarks & Final Docs
- **Objective:** Complete full verification and publish Phase 10B results against untouched `baseline.json` and `phase9.json`.
- **Prerequisites:** M7.
- **Files:** `bench/suite/result_prop.quill`, `bench/suite/option_container.quill`, `bench/suite/results/phase10b.json`, `docs/QUILL_PHASE10B_REPORT.md`, canonical doc updates.
- **Checks:**
  - GCC 16.2.1 & Clang 23.1.5: `cargo test` (debug & release, 0 warnings), `quill test tests/`, `scripts/check_memory.sh`, `scripts/test_arith_panics.sh`, `scripts/test_overflow_fallback.sh`, `scripts/test_validation_scripts.sh`, `scripts/fuzz.sh`, `scripts/mutation_check.sh` (17/17 at the 2026-12-26 audit; was 12/12 at M6), `scripts/stress_test.sh`. Legacy backend is classified as frozen compatibility (M-6) and is not a stable-release target; `quill check` always validates the HIR backend.
  - Run `bench/suite/run.py --output bench/suite/results/phase10b.json` (never overwrite `baseline.json` or `phase9.json`) + `result_prop`, `option_container`, and `hir_check_30k`.
- **Acceptance criteria:** 100% green dual-toolchain matrix; measured benchmark report saved; Phase 10B report & handoff committed cleanly.
