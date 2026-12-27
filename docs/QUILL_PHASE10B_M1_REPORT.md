# Quill — Phase 10B M1 Report: Parser & AST Generalization

**Status: M1 COMPLETE**  
**Base commit:** `1f690d6` (Phase 10B M0)  
**Branch:** `mission01-maturation`

## 1. Scope Alignment

The user confirmed that M1 follows [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md) (`M1 — Parser & AST Generalization`): generalize the parser and AST for generic type syntax, `()`, postfix `?`, and pattern qualifiers without altering existing semantic behavior or emitted C. The Typed HIR core (`src/hir/`, `TyInterner`, Passes 1–2) remains **M2**, as specified in the plan.

## 2. Implemented Changes & Modified Files

| File | Summary |
| --- | --- |
| `src/ast.rs` | Replaced `Ty::Map(Box<Ty>, Box<Ty>)` with `Ty::Named { name: String, args: Vec<Ty>, span: Span }`; added manual span-ignoring `PartialEq`/`Eq` on `Ty`; added `ExprKind::Unit`, `ExprKind::Try { expr, q_span }`, `Pat::Unit`, and `qualifier: Option<String>` on `Pat::Variant`. |
| `src/parser.rs` | Added out-of-line `#[inline(never)] parse_named_ty` (generic type args with optional trailing comma, rejecting empty `Foo[]`, no hardcoded `"Map"` arity); added `parse_paren_or_unit` capturing full 2-byte `()` span; added `ExprKind::Try` in `parse_postfix_suffix` enforcing `chain_depth` + `check_chain_depth` (`E012`); rejected `Option[...]` / `Result[...]` in expression position via `reject_generic_expr_ty` (`E008`); preserved `qualifier` on `Pat::Variant` including `Qualifier.lowercase` (`Mode.fast`, `Option.none`). |
| `src/codegen/mod.rs` | Adapted `resolve_ty` and `resolve_ty_quiet` for `Ty::Named { name: "Map", args }` (validating wrong `Map` arity and other generic args with `E107`); updated AST walkers exhaustively for `Unit` and `Try`; marked `Try` unsafe in `expr_unsafe_for_fusion` (`true`), impure in `expr_is_pure_key` (`false`), non-straight-line in `expr_is_straight_line` (`false`), and mutating/early-exiting in `may_mutate` (`true`); added `(ExprKind::Unit, ExprKind::Unit) => true` to `expr_structurally_eq`. |
| `src/codegen/expr.rs` | Added `ExprKind::Unit => Some(QT::Unit)` in `infer_expr`; added `check_unsupported_cast_ty` in `ExprKind::Cast` so `x as Foo[int]` / `x as [Foo[int]]` emit `E107` instead of silently dropping type args; emitted `E108` for `ExprKind::Unit` and `E109` (at `*q_span`) for `ExprKind::Try`. |
| `src/codegen/stmt.rs` | Simplified `is_map_new` annotation match in `Stmt::Let` using a Rust 2024 `if let` chain; rejected `Pat::Unit` with `E108`; ignored `qualifier` in `Pat::Variant` adapter until M4. |
| `src/main.rs` | Updated `expr_json`, `pat_json`, and exhaustive `collect_refs` for `Unit`, `Try` (with `q_span`), and `Pat::Variant.qualifier` (omitted when `None` to keep pre-M1 JSON byte-identical for unqualified patterns); added deep `Option[...]` nesting case (depth 4000) to `parser_deep_nesting_never_overflows`; added `ast_generalization_tests` (10 tests). |

## 3. Invariants & Edge Cases

- **Stack-frame discipline at `MAX_NESTING_DEPTH = 512`:** `parse_named_ty` and `parse_paren_or_unit` (and `reject_generic_expr_ty`) are `#[inline(never)]`, keeping recursive `parse_ty_inner` / `parse_primary` frames small enough that plain debug `cargo test` passes `parser_deep_nesting_never_overflows` including `Option[...]` at depth 4000.
- **Span-ignoring `Ty` equality:** Manual `PartialEq`/`Eq` on `Ty` compares `Ty::Named` by `(name, args)` only, keeping `expr_structurally_eq` valid when the same named cast type appears at different source spans.
- **Clean rejection of generic expr constructors:** `Option[int].None`, `Option[int].Some(1)`, `Option[[int]].None`, `Option[()].None`, and `Result[int, str].Ok(1)` fail immediately at parse time with a single `E008` diagnostic rather than cascading errors or an accidental array-index parse.
- **`Pat::Variant` qualifier preservation:** `qualifier.is_some() || ...` ensures `Mode.fast` and `Option.none` remain `Pat::Variant { qualifier: Some(...), .. }` and never silently degrade into catch-all `Pat::Ident` bindings.
- **Conservative `Try` analysis predicates:** `expr_is_straight_line == false`, `expr_is_pure_key == false`, `may_mutate == true`, and `expr_unsafe_for_fusion == true`, matching `QUILL_TYPED_HIR_DESIGN.md` and `QUILL_OPTION_RESULT_DESIGN.md`.
- **Temporary `Map` adapter:** `Map` arity is validated in `Gen::resolve_ty` / `check_unsupported_cast_ty` (`E107`), keeping `parse_named_ty` purely syntactic.

## 4. Verification Results

All commands executed on the final M1 tree:

| Check | Result |
| --- | --- |
| `cargo test` (debug, 0 warnings) | **23/23 PASS** (incl. `parser_deep_nesting_never_overflows` with `Option[...]` depth 4000) |
| `cargo build --release && cargo test --release` (0 warnings) | **23/23 PASS** |
| `./target/release/quill test tests/` | **18/18 PASS** |
| `bash scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **9/9 PASS** |
| `CC=clang bash scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **9/9 PASS** |
| `bash scripts/test_arith_panics.sh` | **54/54 PASS** |
| `bash scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `bash scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `bash scripts/fuzz.sh` (20k frontend + 100k runtime) | **PASS** |
| `bash scripts/mutation_check.sh` | **7/7 detected** |
| `bash scripts/stress_test.sh` | **`STRESS SUITE OK`** (`large_5k` 12.7 ms, `large_15k` 36.5 ms, `large_30k` 69.5 ms, `mod_graph_30` 778.7 ms, `errors_500` 12.3 ms) |
| Emitted-C parity vs `1f690d6` (29 `.quill` files across `tests/`, `examples/`, `bench/`) | **29/29 byte-identical** |
| `git diff bench/` | Empty (`baseline.json` and `phase9.json` untouched) |

## 5. Performance & Memory Observations

Frontend check timings remain within noise of baseline (`large_30k`: 69.5 ms vs 79.3 ms pre-Phase 10B baseline). Emitted C is 100% byte-identical across all 29 programs, so no new benchmark JSON was generated.

## 6. Independent Review

- **Gemini Helium (High)** and **Gemini Carbon (High)** independently reviewed the uncommitted M1 diff in read-only mode.
- **Claude Sonnet 5.5** was unavailable due to third-party quota exhaustion (HTTP 429).
- All concrete findings from Helium and Carbon were fixed before the final verification run:
  1. Rejected `Option[...]` / `Result[...]` cleanly in expression position (`E008`).
  2. Preserved `Pat::Variant` qualifier for lowercase variants (`Mode.fast`, `Option.none`).
  3. Made `Ty::PartialEq`/`Eq` ignore `span`.
  4. Fixed `ExprKind::Unit` span to cover both `(` and `)`.
  5. Fixed `Try` classification in `expr_unsafe_for_fusion`, `expr_is_pure_key`, and `may_mutate`.
  6. Moved `Map` arity validation out of `parse_named_ty` into sema (`E107`), allowed trailing commas in type arg lists, added `check_unsupported_cast_ty` for `Cast`, added `ExprKind::Unit` to `infer_expr` and `expr_structurally_eq`, pointed `E109` at `*q_span`, simplified `Stmt::Let` `is_map_new` check, and added deep `Option[...]` and analysis-predicate unit tests.

## 7. Remaining Limitations & M2 Readiness

- `Option[T]`, `Result[T, E]`, `()`, and `?` are intentionally parsed-only in M1 and rejected by the backend (`E107`/`E108`/`E109`).
- `src/codegen/stmt.rs` still ignores `Pat::Variant.qualifier` during legacy matching until HIR Pass 2/3/4 replace it.
- M1 introduces no HIR modules (`src/hir/`). The repository is clean and ready for **M2 — Typed HIR Core: Arenas, `TyInterner`, Passes 1 & 2**.
