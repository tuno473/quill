# Quill — Phase 10B M3 Hardening Audit Report

**Status:** M3 HARDENING COMPLETE (M4 NOT started)  
**Branch:** `mission01-maturation`  
**Base commit (M3):** `f5ccffd0e80eec2aff8401b591edda1bd002509b` (`feat(hir): implement typed HIR pass 3`)  
**Preceding ancestry:** `1f690d6` (M0) → `d67f78a` (M1) → `2c93b09` (M2) → `f5ccffd` (M3)  
**Hardening commit:** committed directly on top of `f5ccffd` with message `fix(hir): harden M3 type checking and verification` (see `git log -1` for exact hash)  
**External dependencies:** 0  
**`unsafe` Rust in `src/hir/`:** 0

This report documents the post-M3 hardening mission. The original [`QUILL_PHASE10B_M3_REPORT.md`](QUILL_PHASE10B_M3_REPORT.md) is preserved untouched.

---

## 1. Confirmed Defects Fixed (D1–D7)

### D1 — Short-circuit divergence analysis (`&&` / `||`)
- **Files:** `src/hir/check.rs`, `src/hir/verify.rs`
- **Root cause:** Both `expr_diverges` and `eval_stmts_diverge` (formerly `expr_diverges_iter`) treated `&&` and `||` as always evaluating both operands. A diverging RHS (`false && panic("x")`, `true || panic("x")`) falsely marked the enclosing expression/block as diverging (`Never`), compromising definite-return (`E145`) and tail-less block typing.
- **Fix:** Added dedicated `HirExprKind::Binary { op: BinOp::And | BinOp::Or, lhs, .. }` arms in both `check.rs` and `verify.rs` that inspect only `lhs`. Ordinary binary operators continue checking both `lhs` and `rhs`.
- **Regression test:** `d1_short_circuit_divergence_regression` (all truth-value combinations, tail-less block typing, nested blocks, diverging LHS, ordinary binary ops, and malformed-HIR verifier rejection of `Never`-typed tail-less blocks).

### D2 — Break detection ignores loop header expressions
- **Files:** `src/hir/check.rs`, `src/hir/verify.rs`
- **Root cause:** `stmts_have_break` and `stmts_have_break_iter` skipped inner loops entirely, ignoring breaks inside `While.cond`, `ForRange.from`, `ForRange.to`, and `ForIter.iter` even though those expressions execute at the enclosing loop depth.
- **Fix:** Updated both functions to inspect `While.cond`, `ForRange.{from, to}`, and `ForIter.iter` while continuing to exclude all inner loop bodies. Also added `seen_stmt`/`seen_expr` visited sets to `stmts_have_break_iter` to keep traversal linear on acyclic DAGs.
- **Regression test:** `d2_loop_header_break_detection` (all four header break cases triggering `E145`, positive inner-loop-body break cases still diverging, nested loop inside `while` condition, and malformed-HIR verifier test).

### D3 — Local `Map` annotations & nested container hashability
- **Files:** `src/hir/resolve.rs`, `src/hir/check.rs`, `src/hir/verify.rs`
- **Root cause:** `E103` was checked in item headers and `MapNew`, missing local annotations (`let m: Map[float, int] = panic("x");`), nested containers (`[Map[float, int]]`, `Map[str, Map[float, int]]`), and casts.
- **Fix:** Extracted reusable iterative `resolve::find_unhashable_map_keys(prog, root)` and wired it into `check_map_key_hashability_in_headers` and `FnChecker` (`pending_map_ty_checks` for `Stmt::Let` annotations and `ExprKind::Cast` targets, plus full `expr.ty` checking for `pending_map_news` post-zonk). Deduplication drops the redundant `pending_map_news` entry when `Map.new()` is the direct initializer of an annotated `Stmt::Let` and uses span containment otherwise (handling both multi-line annotated lets and multiple maps on the same line without suppressing distinct errors).
- **Regression test:** `d3_local_map_annotations_and_nested_hashability` (and span-dedup tests in `review_hardening_regressions_helium_and_carbon`).

### D4 — Non-terminating verifier on cyclic `FieldAccess` assign targets
- **File:** `src/hir/verify.rs`
- **Root cause:** `is_valid_assign_target` looped over `FieldAccess` chains without cycle detection.
- **Fix:** Added an explicit `HashSet<ExprId>` visited guard in `is_valid_assign_target` (zero recursion, deterministic `false` on cycle) and passed `acyclic: bool` into `verify_stmts` so `HirStmtKind::Assign` skips target-validity checking when `check_body_acyclic` already reported a cycle.
- **Regression test:** `d4_verifier_cyclic_field_access_assign_target_terminates` (both self-cycle `fa -> fa` and 2-node cycle `fa1 -> fa2 -> fa1`).

### D5 — Independent verifier completeness gaps (1–6)
- **Files:** `src/hir/mod.rs`, `src/hir/verify.rs`
- **Fixes:**
  1. `HirExprKind::If` with `else_expr: None` now validates `then_tail` against `Unit`/`Never`.
  2. `verify_loop_control` now inspects `requires` and `ensures` contract expressions at loop depth `false`.
  3. `is_valid_assign_target` enforces mutability on direct `Local` bases of `Index` assignments and rejects `FieldAccess` rooted at `Index`.
  4. `check_header_ty` (`src/hir/mod.rs`) rejects transitive `TyKind::Param` (and `TyKind::Never`, per review).
  5. Added independent iterative 3-color `verify_no_by_value_cycles` in `verify.rs` (handling structs, enums, `Option`, and `Result`; ignoring `Array`/`Map`).
  6. Added independent memoized iterative `verify_map_keys_in_ty` across all headers and body `locals`/`exprs`/`pats` (including nested containers and locals without `MapNew`).
- **Regression test:** `d5_independent_verifier_completeness` (malformed-HIR fixtures and positive cases for all 6 sub-findings).

### D6 — Unifier rollback fails to restore `poison_infers` / path-compression mutations
- **File:** `src/hir/check.rs`
- **Root cause:** `poison_infers` and `shallow_resolve` mutated `self.table` directly without recording changes in `undo`.
- **Fix:** Added `set_slot`, `shallow_resolve_with_log`, `occurs_in_with_log`, and `poison_infers_with_log`. `Unifier::unify` allocates `undo` before resolving top-level `a`/`b` and logs every write (including path compression and `poison_infers`). On `Err`, `undo` is replayed in reverse; on `Ok`, all bindings and poison propagation persist.
- **Regression test:** `d6_unifier_transactional_rollback_with_poison_infers` (composite `Mismatch`, `InfiniteType`, chained `?x -> ?y`, successful poison retention) plus Helium #1 top-level path-compression rollback check.

### D7 — Local inference, pattern bindings & error poisoning (1–5)
- **File:** `src/hir/check.rs`
- **Fixes:**
  1. `Array.join` now unifies an unresolved element `Infer` var with `str` instead of rejecting it prematurely (`E161`).
  2. Unary `!` now unifies `Infer` operands with `bool` (`E123` on mismatch).
  3. `str +=` now unifies an unresolved RHS `Infer` var with `str` (`E310` on mismatch).
  4. Variant patterns on `Never` bind subpattern variables (using declared enum field types when qualified with a valid enum, or `Unit` for unqualified variants via `bind_never_variant_fields` while keeping `E317` duplicate-binding checks). *Note:* unqualified variant patterns on `Never` allocate dead `Unit`-typed locals referenced in unreachable arm bodies while `arm.pat` stays `Wildcard` (no enum definition exists).
  5. Added `poison_infers` across error recovery paths (`check_binary`, `check_assign` compound/`E308`/`E309`, `check_builtin`, `check_stdlib`, `Unary::Neg`, `Cast`, `check_method`, `check_index`, `check_field`, `check_call`, `check_struct_lit`, `ForIter`, `Try`, `E108` prelude ctors/patterns, `E111`/`E112` enum ctors, `E311` literal patterns, and `E313`/`E314`/`E315` subpattern bindings) to suppress cascading `E129`/`E320`/`E100` diagnostics.
- **Regression test:** `d7_local_inference_pattern_bindings_and_error_poisoning` plus `review_hardening_regressions_helium_and_carbon`.

---

## 2. Potential Findings Investigation (P1–P5)

| ID | Finding | Reproduced? | Design Interpretation & Technical Reasoning | Classification | Change Made? |
| --- | --- | --- | --- | --- | --- |
| **P1** | Order-dependent `Infer` binding in `compute_lub` | Yes | Mixing an unbound `Infer` with `int` and `float` (e.g. `[xs[0], 1, 2.5]`) could lock `?0 = int` before seeing `2.5`, violating order-independent two-pass LUB semantics. | **Confirmed Defect** | **Yes:** partitioned non-`Never` items into `concrete` before `infers` in `compute_lub`; tested all 6 permutations (`p1_order_independent_compute_lub`). |
| **P2** | Mutable indexed assignment through non-`Identifier` expressions | Yes (by design) | Quill containers (`[T]`, `Map[K, V]`) are shared mutable handles (`docs/MEMORY_MODEL.md`). `let` forbids rebinding a variable or struct field, and `let a = [1]; a[0] = 1` emits `E307`, while mutating a container obtained from `s.arr[0] = 9`, `get_arr()[0] = 8`, or `({ a })[0] = 7` is permitted and consistent with legacy `src/codegen/stmt.rs`. | **Not a Defect (Intended Semantics)** | **No semantic change:** aligned `verify.rs::is_valid_assign_target` with `check.rs` and added `p2_indexed_assignment_mutability_rules`. |
| **P3** | Unreachable trailing `if`/`else` or block promoted to return tail | Yes | In `check_block_with_tail`, a trailing `Stmt::If` or `Stmt::Block` after an unconditionally diverging prefix (`return`/`break`/etc.) was promoted to a return tail. Independent review also caught `if / else if` without a final `else` and unreachable trailing `match` without `;`. | **Confirmed Defect** | **Yes:** gated promotion on `!stmts_diverge(&self.body, &s)`, walked `else_` chains to verify a terminal `else`, and included `ExprKind::Match`/`If`/`Block` in `is_stmt_tail` (`p3_unreachable_trailing_if_not_promoted_to_return_tail` + Carbon #2). |
| **P4** | Qualified variant patterns on unresolved `InferVarId` | Yes | Matching `xs[0]` against a qualified enum variant (e.g. `Color.Red => 1`, `E.Val(x) => x`) can uniquely identify the scrutinee enum type, consistent with `Pat::Int`/`Str`/`Bool`/`Unit`. | **Confirmed Enhancement / Gap** | **Yes:** `TyKind::Infer(_)` with a known qualifier unifies `exp` with the enum type and continues checking; unknown qualifiers or unqualified variants poison `exp` and emit `E312` (`p4_qualified_variant_pattern_infers_scrutinee`). |
| **P5** | `Never` nested inside composite unification | Yes (unit-level) | Binding `?0` to `[Never]` or `Map[str, Never]` would violate C11 layout invariants (top-level `unify(Never, ?0)` must continue returning `Ok(?0)` without binding). Neither `check_header_ty` nor `verify_hir` rejected nested `Never` before. | **Confirmed Defensive Invariant Gap** | **Yes:** added `TY_FLAG_HAS_NEVER` / `TyInterner::has_never` in `src/hir/ty.rs`, rejected nested `Never` in `Unifier::unify`, rejected `has_never` in `check_header_ty`, and rejected forbidden/nested `Never` in `verify.rs` (`p5_unifier_forbids_nested_never_binding` + Carbon #4). |

---

## 3. Independent Review Results

Read-only reviews were performed after the initial implementation:

- **Gemini Helium (High):** Completed. Reported 4 low-severity concrete findings — **all fixed/documented**:
  1. D6 top-level `shallow_resolve` path-compression rollback (`check.rs`).
  2. D3 `reported_map_keys` `(k, sp.line)` dedup edge cases (`check.rs`).
  3. Missed `poison_infers` sites (`E308`, `E309`, `E109`, `E108`, `E111`, `E112`) and `E313`/`E314`/`E315` subpattern bindings (`check.rs`).
  4. D7-4 latent invariant note on unqualified variant patterns on `Never` (documented in code & report).
- **Gemini Carbon (High):** Completed. Reported 5 concrete findings — **all fixed**:
  1. **High:** `concrete_exp` in `check_block_expr`/`check_if_expr`/`check_match` used `.filter(...)` returning raw un-resolved `TyId` instead of `.and_then(...)` returning `r` (`check.rs`).
  2. **Medium:** P3 tail promotion gaps for `if / else if` without terminal `else` and unreachable trailing `match` (`check.rs`).
  3. **Medium:** Mutually recursive unmemoized `stmts_diverge_iter`/`expr_diverges_iter` and unvisited `stmts_have_break_iter` (`verify.rs`) — rewritten as fully iterative post-order memoized `eval_stmts_diverge` with `seen_stmt`/`seen_expr` sets.
  4. **Low–Medium:** `verify_hir` and `check_header_ty` did not reject forbidden/nested `TyKind::Never` (`mod.rs`, `verify.rs`).
  5. **Low:** Remaining D7.4/D7.5 error-recovery gaps (`E108` prelude patterns, `E313`/`E314`/`E315`, `E308`/`E309`/`E109`) (`check.rs`).
- **Claude Sonnet 5.5:** Unavailable in this environment's subagent model list (not claimed).

No reported finding was rejected.

---

## 4. Full Regression Suite Results (Post-Fix)

All 13 commands were executed after all code and review edits completed:

| Check | Result |
| --- | --- |
| `cargo build` (debug, 0 warnings) | **PASS** |
| `cargo test` (debug, 0 warnings) | **72/72 PASS** (0.23s) |
| `cargo build --release` (0 warnings) | **PASS** |
| `cargo test --release` (0 warnings) | **72/72 PASS** (0.07s) |
| `./target/release/quill test tests/` | **18/18 PASS** |
| `bash scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **9/9 PASS** |
| `CC=clang bash scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **9/9 PASS** |
| `bash scripts/test_arith_panics.sh` | **54/54 PASS** |
| `bash scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `bash scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `bash scripts/fuzz.sh` (frontend + 100k runtime) | **PASS** |
| `bash scripts/mutation_check.sh` | **7/7 detected** |
| `bash scripts/stress_test.sh` | **`STRESS SUITE OK`** (`large_5k` 12.7 ms, `large_15k` 29.3 ms, `large_30k` 58.3 ms, `deep_expr_500` 12.2 ms, `deep_expr_1000..8000` `valid_E012=1`, `mod_graph_30` 804.3 ms, `errors_500` 11.2 ms / 500 valid JSON, `rec_tree` rc=0, `mem_heavy` rc=0) |
| `git diff bench/` | Empty (historical baselines untouched) |

---

## 5. Remaining Limitations (Out of Scope for M3 Hardening)

- `quill build`, `quill run`, and `quill test` still use the legacy C11 `Gen` backend until M4 codegen cutover.
- `Option[T]`/`Result[T, E]` runtime semantics (M5), postfix `?` propagation (M6), and fallible stdlib producers (M7) remain deferred (`E108`/`E109`).
- Static `match` exhaustiveness (`E187`) and monomorphization (`mono.rs`) remain deferred to M4.
- Unqualified variant patterns on `Never` allocate dead `Unit`-typed locals in unreachable arm scopes while `arm.pat` stays `Wildcard`; M4 codegen must handle unreachable `Never`-scrutinee arms cleanly.
- `src/hir/check.rs` AST-walking helpers still rely on parser `MAX_NESTING_DEPTH = 512` (verified via `lowering_deep_expr_500_never_overflows_stack`).
