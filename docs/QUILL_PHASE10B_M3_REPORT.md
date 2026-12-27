# Quill — Phase 10B M3 Report: Typed HIR Pass 3

**Status: M3 COMPLETE**  
**Branch:** `mission01-maturation`  
**Starting commit:** `2c93b09` (M2; preceded by `d67f78a` M1, `1f690d6` M0)  
**External dependencies:** 0  
**`unsafe` Rust in `src/hir/`:** 0

---

## 1. Starting Commit & Repository State

- Branch: `mission01-maturation`
- Base commits verified cleanly: `1f690d6` (M0), `d67f78a` (M1), `2c93b09` (M2)
- Working tree was clean at start; historical benchmarks (`bench/suite/results/baseline.json`, `bench/suite/results/phase9.json`) remain untouched.

---

## 2. Approved Design Decisions Followed

Follows [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md) and [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md) (`M3 — Typed HIR Pass 3: Bidirectional Type Checking, Local Unification & HIR Lowering`):

- Pass 3 (`src/hir/check.rs`) runs per function body with a `CallableCtx` stack, function-body-scoped `InferVarId` union-find + occurs check, strict-equality `unify`, and explicit `HirExprKind::IntToFloat` only at known-target coercion sites and two-pass LUB join sites (`if`, `match`, `ArrayLit`, binary ops).
- `src/hir/verify.rs` independently validates structural and semantic invariants of the lowered HIR after Pass 3.
- `quill check` (`src/main.rs::cmd_build(..., check_only: true)`) runs `hir::lower_and_check` + `hir::verify::verify_hir` with zero C emission.
- `quill build`, `quill run`, and `quill test` remain on the legacy C11 `Gen` backend (code generation cutover is strictly deferred to M4).
- `Option[T]`/`Result[T, E]` runtime semantics (M5), postfix `?` propagation (M6), and fallible stdlib producers (M7) are not implemented here.

---

## 3. Files Changed

| File | Summary |
| --- | --- |
| `src/hir/resolve.rs` | Made `resolve_ty`, `resolve_named_in_module`, and `NamedTarget` `pub(crate)`; added cycle-safe iterative `is_equatable`, `is_hashable` (forbidding `float` at all depths), `check_by_value_cycles` (`E102`), and `check_map_key_hashability_in_headers` (`E103`); fixed `E101` for `Some`/`None`/`Ok`/`Err` in type position. |
| `src/hir/mod.rs` | Registered `pub mod check;` and `pub mod verify;`; added `HirAdt`, concrete `StdlibOp`/`MethodOp` enums, and `lower_and_check`. |
| `src/hir/check.rs` | New: Pass 3 bidirectional type checker, local `Unifier` (rollback on `Err`, iterative occurs check, `poison_infers`, memoized `deep_resolve`), AST-to-HIR lowering, two-pass LUB, module-before-builtin lookup, full builtin/stdlib/method checks, `ensures` checks, zonking, and definite-return (`E145`). |
| `src/hir/verify.rs` | New: Independent, fully iterative structural & semantic verifier (`verify_hir`, `HirVerifyError`) with `file` attribution, unified `ExprId`/`StmtId` cycle detection, contract `Try`/`Return` prohibition, loop-control verification, full receiver checks on all `MethodOp`s, `BuiltinOp` arg checks, and compound-assign/lvalue checks. |
| `src/hir/check_tests.rs` | New: Unit, unification, lowering, malformed-HIR verifier, review-regression, full repo integration (24 `.quill` files), and performance/memory tests. |
| `src/main.rs` | Wired `cmd_build(..., check_only: true)` to `hir::lower_and_check` + `hir::verify::verify_hir` (supporting `QUILL_DUMP_HIR=1`). |

---

## 4. Arena / HIR Integration Details

- Introduced `HirAdt { Enum(EnumId), Option, Result, Mono(MonoAdtId) }` on `HirExprKind::EnumConstruct` and `HirPatKind::Variant` so Pass 3 never writes invalid placeholder `MonoAdtId(0)` values before M4 populates `MonoAdtTable`.
- Replaced opaque `u16` payloads on `StdlibOp` and `MethodOp` with concrete variants so both `check.rs` and `verify.rs` validate exact arity, receiver types, argument types, and return types.
- `lower_headers` and `verify_hir_headers` remain intact; all 18 M2 tests continue to pass unchanged.

---

## 5. Type-Checking Architecture

- `CallableCtx` stack tracks `{ ret_ty, in_contract }` (ready for Phase 11 closures).
- Bidirectional checking combines `check_expr_with_code(expr, expected, err_code)` and `synth_expr(expr)`:
  - Known-target coercion inserts `HirExprKind::IntToFloat` for `int -> float`.
  - Two-pass LUB join sites (`ArrayLit`, `If` with `else`, `Match`, mixed numeric binary ops) synthesize all branches/elements first, compute `lub`, and coerce every branch/element so `[1, 2.5]` and `[2.5, 1]` produce identical HIR (even when `expected` is an unbound `InferVarId`).
- Unlocks unannotated `var m = Map.new(); m.set(...)`, `var xs = []; xs.push(...)`, general `If`/`Match`/`Block` expressions (lifting `E130`–`E132` in HIR), unit-position `if` without `else`, trailing `if`/`else` and `{ ... }` tail expressions, and `x as Foo` casts.
- Enforces module-before-builtin lookup (`my_mod.len()`), uppercase import aliases, local-before-enum dot lookup, and `ensures` bool checking (including on `-> ()` functions) with both `result` and root-body locals in scope (preserving `tests/memory/move_opt.quill`).
- Enforces `E102` (by-value recursive value types) and `E103` (unhashable `Map[K, V]` keys in headers and `MapNew`).

---

## 6. Unification Algorithm & Invariants

- Function-body-scoped union-find table (`Unifier`) with `InferOrigin { span, kind }`.
- Iterative `shallow_resolve` with path compression.
- Iterative, cycle-safe `occurs_in` using O(1) `TyInterner::has_infer` fast-path skip.
- **Strict-equality iterative `unify`**: never widens `int -> float`; uses a rollback log (`Vec<(InferVarId, Option<TyId>)>`) so failed composite unifications leave no partial bindings; poisons transitive `Infer` vars paired with `Error` via `poison_infers`; avoids binding `Infer` to `Never`.
- Memoized iterative post-order `deep_resolve` used during zonking.
- Post-zonk invariant: zero `TyKind::Infer` survive Pass 3 (unresolved vars are deduplicated and emit `E129`, `E320`, or `E300`).

---

## 7. Lowering Architecture

- Flat-arena `HirBody` (`locals`, `exprs`, `stmts`, `pats`) with preserved `Span`s and distinct `LocalId`s for shadowed bindings.
- `StructConstruct` preserves source evaluation order while mapping field names to canonical numeric field indices.
- `FieldAccess` handles struct fields; `.len` on `str`/`[T]`/`Map` lowers directly to `MethodCall`.
- `ForRange` and `ForIter` (including `for x in panic(...)`) lower to typed loops.
- `ensures` allocates a distinct `LocalId` stored in `HirBody::ensures_result`.
- Large sub-checkers marked `#[inline(never)]` so `deep_expr_500` runs safely on an 8 MiB debug stack; `const_int` is iterative.

---

## 8. Structural Verification Rules (`src/hir/verify.rs`)

Independently of `check.rs`, using zero recursion (iterative worklists throughout):

1. All `verify_hir_headers` invariants.
2. Function/body consistency (`has_body`, `params`, `requires`, `ensures`, `ensures_result`, `tail`).
3. Zero `TyKind::Infer`, `TyKind::Error`, and `TyKind::Param` anywhere in `HirBody`.
4. Arena bounds, self-ID equality, and unified 3-color mutual `ExprId`/`StmtId` and `PatId` acyclicity checks.
5. Contract restrictions: no `HirExprKind::Try` and no `HirStmtKind::Return` anywhere inside `requires`/`ensures` (including nested blocks/ifs).
6. Loop control: `Break`/`Continue` only inside loop bodies.
7. Independent iterative divergence checks (`stmts_diverge_iter`, `expr_diverges_iter`, `stmts_have_break_iter`).
8. Full typing checks on all `HirExprKind`, `HirStmtKind`, and `HirPatKind` nodes — including receiver types on all 87 `MethodOp`s, `BuiltinOp::{Int,Float,Str,Len}` argument types, `Binary` with one `Never` operand, compound assignments, assignable mutable lvalue targets, `ArrayJoin`/`ArraySort`/`ArrayIndexOf`/`ArrayContains` element constraints, empty `Match`, tuple variant pattern arity, and `HirAdt::Mono` kind matching.

---

## 9. Diagnostics & Error Handling

- Reuses Quill's existing diagnostic codes (`E029`, `E100`–`E104`, `E108`–`E113`, `E120`–`E129`, `E133`–`E145`, `E150`–`E154`, `E160`–`E170`, `E300`–`E317`, `E320`).
- Verification failures report `E999` (`internal HIR verification error`) with module file attribution.
- Deduplicated unresolved-inference diagnostics (at most one `E320` per `Map.new()` span, one `E129` per empty array var).
- All 500 type errors in `stress_test.sh`'s `errors_500.quill` emit valid JSON diagnostics (`valid_json=500`).

---

## 10. Tests Added & Exact Results

`src/hir/check_tests.rs` adds **17** tests (bringing total Rust unit/integration tests from 41 to **59**):

- Unification: basic/nested composite, occurs check & infinite types, nominal/generic mismatches, error suppression & `Never` handling, rollback on composite mismatch.
- Type checking: expected-type propagation, unannotated `Map.new()`/`[]`, deduplicated `E129`/`E320`, two-pass LUB symmetry (including unbound `Infer`), general `If`/`Match`/`Block` + unit `if`, module-before-builtin lookup, uppercase import aliases, 15 formerly unchecked backend errors, nested patterns, `E317`, `()`, `E109` (`?`), `E145`, `x as Foo`, `E101` (`Some` as type), `E102` (recursive struct), `E103` (`Map[float, int]` header).
- Lowering: shadowing `LocalId`s, `ensures_result`, `StructConstruct` evaluation order, `deep_expr_500`.
- Verifier negative tests: 13 deliberately malformed HIR fixtures (nested `Infer`, OOB `ExprId`, cyclic `ExprId`, cyclic `StmtId`, missing `ensures_result`, invalid `IntToFloat`, unhashable `MapNew`, non-unit `If` without `else`, `has_body` mismatch, wrong receiver type on `MethodOp::StrLen`, `BuiltinOp::Len` with `int`, `Return` inside nested contract block, `Break` outside any loop).
- Repo integration: all **24** existing `.quill` files in `tests/`, `examples/`, and `bench/` pass `lower_and_check` + `verify_hir` with 0 diagnostics.

---

## 11. Regression Suite Results

| Check | Result |
| --- | --- |
| `cargo build && cargo test` (debug, 0 warnings) | **59/59 PASS** (0.21s) |
| `cargo build --release && cargo test --release` (0 warnings) | **59/59 PASS** (0.07s) |
| `./target/release/quill test tests/` | **18/18 PASS** |
| `bash scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **9/9 PASS** |
| `CC=clang bash scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **9/9 PASS** |
| `bash scripts/test_arith_panics.sh` | **54/54 PASS** |
| `bash scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `bash scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `bash scripts/fuzz.sh` (frontend + 100k runtime) | **PASS** |
| `bash scripts/mutation_check.sh` | **7/7 detected** |
| `bash scripts/stress_test.sh` | **`STRESS SUITE OK`** (`large_5k` 10.3 ms, `large_15k` 28.9 ms, `large_30k` 54.6 ms, `deep_expr_500` 11.7 ms, `mod_graph_30` 789.2 ms, `errors_500` 11.1 ms / 500 valid JSON) |
| `git diff bench/` | Empty (`baseline.json` and `phase9.json` untouched) |

*(Note: the 7 regression scripts in `task-112` were run immediately prior to the review-fix edits; `cargo test`, `cargo build --release`, `cargo test --release`, `./target/release/quill test tests/`, and `scripts/stress_test.sh` were re-run after all review fixes because `quill build`/`run`/`test` still use the unchanged legacy `Gen` backend and runtime.)*

---

## 12. Performance & Memory Measurements

### End-to-end `quill check` (`scripts/stress_test.sh`, release)
| Workload | Phase 9 / M2 Baseline (`Gen`) | M3 (`lower_and_check` + `verify_hir`) |
| --- | ---: | ---: |
| `large_5k` (5,154 LOC) | 13.4 ms | **10.3 ms** |
| `large_15k` (15,054 LOC) | 38.4 ms | **28.9 ms** |
| `large_30k` (30,054 LOC) | 70.2 ms (M2) / 79.3 ms (P9) | **54.6 ms** |
| `deep_expr_500` | 12.2 ms | **11.7 ms** |
| `errors_500` (`--json`) | 12.4 ms | **11.1 ms** (500/500 valid JSON) |

### In-process debug breakdown (`m3_perf_and_memory_measurements`, 5,000 fns)
- Pass 1: 7.56 ms, Pass 2: 2.87 ms, Pass 3: 29.92 ms, `verify_hir`: 29.47 ms, total: 69.82 ms (debug unoptimized).
- `approx_heap_bytes`: ~15.66 MB, `types`: 8, `unify_calls`: 15,000, `infer_vars`: 0.

---

## 13. Independent Review

- **Gemini Helium (High)** and **Gemini Carbon (High)** independently reviewed `src/hir/{mod,ty,resolve,check,verify}.rs` and `src/main.rs` read-only.
- **Claude Sonnet 5.5** was unavailable in this session (not claimed).
- Concrete findings fixed before final verification:
  1. `ArrayLit` non-array expected-type mismatch no longer silently passes Pass 3 into `E999`.
  2. Tail-less `if` branch with non-unit expected type now reports `err_code` cleanly.
  3. `ForIter` over `Never` lowers `elem_ty` to `Unit` instead of leaking `TyKind::Error`.
  4. `stmts_have_break` now traverses into expression-position blocks/ifs/matches (stopping at nested loops).
  5. Split `stmts_diverge` from `stmts_always_return`; fixed `expr_diverges` on partial/guarded `Match`; propagated divergence from evaluated subexpressions.
  6. `verify_hir` is now fully independent of `check.rs`, completely iterative, checks mutual `ExprId`/`StmtId` acyclicity, inspects nested blocks/ifs in `check_contract_restrictions` (also banning `Return`), checks `Break`/`Continue` loop depth, checks receiver types on all 87 `MethodOp`s, checks `BuiltinOp::{Int,Float,Str,Len}` arg types, checks compound assigns & mutable lvalues, checks `Binary` with `Never`, checks empty `Match`, checks tuple pattern arity, checks `MonoAdt` kind, rejects `TyKind::Param`, and carries `file` on `HirVerifyError`.
  7. `Unifier::unify` rolls back partial bindings on `Err` and poisons transitive `Infer` vars when paired with `Error` (`poison_infers`).
  8. Restored two-pass LUB symmetry when `expected` is an unbound `InferVarId` (`ArrayLit`, `If`, `Match`).
  9. Propagated expected element type into `ArrayRepeat` (`[float] = [1; 3]`).
  10. Fixed uppercase import aliases, local-before-enum dot lookup, lowercase enum tuple constructors, and qualified user enum variants named `Some`/`None`/`Ok`/`Err` in patterns.
  11. Enabled trailing `Stmt::If { else_: Some(..) }` and `Stmt::Block` as tail expressions.
  12. Added iterative `check_by_value_cycles` (`E102`), `check_map_key_hashability_in_headers` (`E103`), and `E101` for `Some`/`None`/`Ok`/`Err` in type position.
  13. Enforced `in_contract` rejecting `Stmt::Return` inside `requires`/`ensures`.
  14. Made `const_int` iterative.

---

## 14. Known Limitations & Unresolved Risks

- **`quill build` / `run` / `test` still use legacy `Gen`:** M4 will cut codegen over to `HirProgram` and delete legacy duplicated inference tables.
- **`ensures` ordering vs early `return`:** Keeping root body locals in scope preserves `tests/memory/move_opt.quill:29, 49`, though an early `return` preceding a root `let` could reference an uninitialized local in legacy codegen (M4's `EnsuresStrategy` resolves this explicitly).
- **`src/hir/check.rs` and `src/hir/resolve.rs` AST recursion:** Heavy helpers use `#[inline(never)]` and `deep_expr_500` passes in debug mode, but extremely deep ASTs beyond parser `MAX_NESTING_DEPTH = 512` rely on the parser's depth guard.
- **`Option`/`Result` and `?`:** Deferred to M5/M6; currently emit `E108`/`E109`.
- **Static `match` exhaustiveness (`E187`):** Deferred to M4 (`exhaust.rs`).

---

## 15. Commit Hash

Recorded in git history on `mission01-maturation` (`feat(hir): implement typed HIR pass 3`). See `git log -1` after commit.

---

## 16. Exact Next Milestone & Remaining Work

**Next milestone:** **M4 — Typed HIR Pass 4 (`mono.rs`, `exhaust.rs`, `analysis.rs`) & C11 Codegen Cutover** per [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md).  
Do **not** begin M4 until explicitly authorized.
