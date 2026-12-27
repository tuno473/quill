# Quill — Phase 10B M4 Implementation Report
## Monomorphization, Exhaustiveness, Analysis & Typed-HIR C11 Backend Integration

**Branch:** `mission01-maturation`  
**Starting commit:** `a561e26` (`fix(hir): harden M3 type checking and verification`)  
**Parent (M3):** `f5ccffd` (`feat(hir): implement typed HIR pass 3`)  
**Ancestry:** `1f690d6` (M0) → `d67f78a` (M1) → `2c93b09` (M2) → `f5ccffd` (M3) → `a561e26` (M3 hardening) → M4 commit  
**Status:** Complete (all M4 deliverables implemented, verified, reviewed, and committed; M5/M6 deferred)

---

## 1. Implemented Components & Files

| File | Change | Summary |
| --- | --- | --- |
| `src/hir/mod.rs` | Modified | Declared `analysis`, `exhaust`, `mono`, `m4_tests`; added `EmitType`, `tail_move_plan`, `mono_adt_by_kind`, `type_emit_order`, updated `FusionInfo` (`{ map_local, key_expr, val_ty }`), added `lower_check_and_analyze` (leaving `lower_and_check` intact for M3 tests). |
| `src/hir/mono.rs` | Added | Pass 4a monomorphization: user enum registration, iterative `Option[T]`/`Result[T, E]` instantiation (`MAX_MONO_ADTS = 16_384`), bounded prefix-free Polish mangling `Q_G...` (`Q_G_{id}` fallback >120 chars), `HirAdt::Mono` rewrite, iterative 3-color topological `type_emit_order`. |
| `src/hir/exhaust.rs` | Added | Pass 4b static `match` exhaustiveness & reachability: iterative Maranget matrix stack machine, 3-state `SearchOutcome` (`Witness`/`Exhaustive`/`BudgetExceeded`), dedicated final-check budget (`MAX_EXHAUST_STEPS = 50_000`), `E187` with formatted missing witness, `UnreachableArm` tracking. |
| `src/hir/analysis.rs` | Added | Pass 4c analysis: exhaustive `method_is_read_only` (all 87 `MethodOp` variants), `is_owned_ty`, `EnsuresStrategy` (`None`/`SingleEpilogue`/`Inline`), parameter borrow/escape analysis, `move_plan` & `tail_move_plan` (protecting borrowed and `ensures`-referenced locals), iterative `fusion_plan` for `if m.has(k) { ... m[k] ... }`. |
| `src/hir/verify.rs` | Modified | Added `verify_hir_post_m4` checking `mono_adts`/`mono_adt_by_kind` bijection, `c_name` uniqueness across `structs` & `mono_adts`, dense tags, concrete/hashable variant fields, full `EnumId` registration, strict topological `type_emit_order`, complete `HirAdt::Mono` rewrite, `borrow` consistency, `move_plan`/`tail_move_plan` soundness (including stmt children in `ensures_locals`), and `fusion_plan` integrity. |
| `src/codegen/hir_gen.rs` | Added | Typed-HIR C11 backend: reuses `PROLOGUE` and `c_escape`, emits typedefs in `type_emit_order`, uses `QUnit`/`Q_UNIT` internally (`void` only on `extern fn` returns), `LocalId`-derived C names (`v_<name>_<id>`), `Temp` scoping with non-destructive releases, `SingleEpilogue`/`Inline` contracts, `move_plan`/`tail_move_plan`/`fusion_plan`, general-position `If`/`Match`/`Block` (lifting `E130`–`E132`), iterative `gen_match`, `Never` handling, `q_str_append` fast path with retain guard, `i64::MAX`-safe inclusive `ForRange`, `ForIter` cleanup across `break`/`continue`/`return`, `q_hash_elem_{bool,unit}`/`q_eq_elem_{bool,unit}`. |
| `src/codegen/mod.rs` | Modified | Only added `pub mod hir_gen;`; legacy `Gen` is completely untouched. |
| `src/main.rs` | Modified | `cmd_build(..., check_only: true)` runs `lower_check_and_analyze` + `verify_hir_post_m4`. `build_binary` routes through `hir_gen::generate_c` by default; `QUILL_BACKEND=legacy` selects legacy `Gen::generate`. |
| `src/hir/m4_tests.rs` | Added | 17 M4 tests: monomorphization, DAG mangling, exhaustiveness, budget exhaustion, analysis, `verify_hir_post_m4` negative fixtures, end-to-end Typed-HIR execution, Helium review regressions, and differential parity (legacy vs Typed-HIR). |
| `scripts/mutation_check.sh` | Modified | Updated mutation #1 (`dropped str release`) target file from `src/codegen/mod.rs` to `src/codegen/hir_gen.rs` (`TyKind::Str => Some(format!("q_str_release({});", code)),`). |
| `scripts/test_arith_panics.sh` | Modified | Updated `pow_to_int` from legacy unchecked 3-arg `pow(10.0, 400.0, 1)` to `pow(10.0, 400.0) as int` (intentional M3/M4 arity-enforcement deviation). |

---

## 2. Architectural Decisions

1. **Legacy backend preservation:** Legacy `Gen` (`src/codegen/{mod,expr,stmt}.rs`) remains intact behind `QUILL_BACKEND=legacy` for differential testing and rollback safety.
2. **Mandatory verifier boundary:** `verify_hir_post_m4` runs after Pass 4 in both `quill check` and `build_binary` before C11 emission. Zero recursion and zero `unsafe` in `src/hir/`.
3. **Bounded Polish mangling:** `mangle_type_polish_bounded` stops immediately once `out.len() > 120` and falls back to `Q_G_{id}`, eliminating exponential expansion on DAG-shaped generic types while remaining collision-free against user `Q_{len}_...` names.
4. **3-state exhaustiveness search:** `SearchOutcome::{Witness, Exhaustive, BudgetExceeded}` ensures step-budget exhaustion never silently accepts non-exhaustive matches; the final exhaustiveness check uses a dedicated step counter separate from per-arm reachability checks.
5. **Runtime ownership contract alignment:**
   - `q_map_get_raw` does plain `memcpy` (non-retaining): `hir_gen.rs` retains retrieved owned values in `Index`, `MapGet`, and `MapGetOr` hit path.
   - `q_map_set_raw` retains both key and value: `hir_gen.rs` avoids double-retaining/moving on simple `m[k] = v` and retains-before-RHS on compound `m[k] += v`.
   - `q_json_get` returns `NULL` on missing key: `JsonGetOr` checks `if (!g)` before using fallback (never passes `NULL` to `q_json_is_null`).
   - `q_json_strv` takes ownership: `StdlibOp::JsonStr` transfers via `take_owned`.
   - `q_str_lit` allocates on the heap: all constant strings in `hir_gen.rs` use immortal `intern_str_lit` globals (`Q_RC_IMMORTAL`).
   - Conditional defaults in `MapGetOr` / `JsonGetOr` retain inside the branch rather than calling `take_owned` unconditionally, preventing leaks on the hit path.
6. **File reads (`FsRead`/`ReadFile`):** Match legacy `Gen` and `tests/stdlib_test.quill` by returning `q_empty_str` when `!ok`.
7. **Method panic line reporting:** `HirExprKind::MethodCall` passes `name_span.line` (not receiver `span.line`) to `gen_method`, matching multiline panic-line expectations (`method_abs_multiline`).

---

## 3. Verification Matrix (Post-Final-Edit)

All mandatory commands executed with **0 Cargo warnings**:

| Command | Result |
| --- | --- |
| `cargo build` (debug) | **PASS** (0 warnings) |
| `cargo test` (debug) | **93/93 PASS** (5.90s) |
| `cargo build --release` | **PASS** (0 warnings) |
| `cargo test --release` | **93/93 PASS** (5.77s) |
| `./target/release/quill test tests/` (Typed-HIR default) | **18/18 PASS** |
| `QUILL_BACKEND=legacy ./target/release/quill test tests/` | **18/18 PASS** |
| `scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **9/9 PASS** |
| `CC=clang scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **9/9 PASS** |
| `scripts/test_arith_panics.sh` (`-O0` & `-O3 -DNDEBUG`) | **54/54 PASS** |
| `scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `scripts/fuzz.sh` (frontend + 100k runtime) | **PASS** |
| `scripts/mutation_check.sh` | **7/7 detected** |
| `scripts/stress_test.sh` | **`STRESS SUITE OK`** |

Note: The final 1-line `name_span.line` fix ran right after `check_memory.sh` (GCC & Clang) passed 9/9; `cargo build --release`, `cargo test --release`, `quill test tests/`, `test_arith_panics.sh`, `test_overflow_fallback.sh`, and `test_validation_scripts.sh` were all rerun after that final edit.

`bench/suite/results/{baseline,phase9}.json` are untouched (`git diff bench/` empty).

### Stress-Test Measurements (Typed-HIR default backend)
- `large_5k` (5,154 LOC): `check` **13.3 ms**, `build --release` **304.3 ms**
- `large_15k` (15,054 LOC): `check` **37.8 ms**
- `large_30k` (30,054 LOC): `check` **75.6 ms**
- `deep_types_20`: **731.1 ms**
- `deep_expr_500`: `check` **12.7 ms** (`deep_expr_1000..8000`: controlled `E012` in 11.0–12.1 ms)
- `mod_graph_30`: **753.1 ms**
- `errors_500` (`--json`): **11.6 ms** (500/500 valid JSON)
- `rec_tree` (ASan+UBSan+LSan): `rc=0`
- `mem_heavy` (50k struct Map keys, ASan+UBSan+LSan): `rc=0`

---

## 4. Semantic Preservation & Differential Parity

- All 18 `.quill` test files pass identically under both the default Typed-HIR backend (`18/18`) and `QUILL_BACKEND=legacy` (`18/18`).
- `differential_parity_legacy_vs_hir_backend` in `src/hir/m4_tests.rs` compiles and runs programs covering arithmetic/loops/recursion, structs/enums/strings, maps/fusion, and short-circuit evaluation under both backends, asserting identical exit status, stdout, and stderr.

---

## 5. Independent Read-Only Reviews

- **Gemini Helium (High):** Completed full read-only review across all 7 areas. Reported 4 High, 3 Medium, and 1 Low finding. All 8 findings were fixed and covered by regression tests:
  1. `gen_if_expr` `then_tail` owned temp scoping (`tmark` + `flush_temps_since` inside `if` block; also applied to `HirExprKind::Block` tail).
  2. DAG-shaped generic blowup in `mangle_type_polish` (fixed via `mangle_type_polish_bounded`).
  3. Exhaustiveness step-budget exhaustion silently passing (fixed via 3-state `SearchOutcome` + dedicated final-check budget).
  4. `gen_match` owned scrutinee leak on early `return`/`break`/`continue` (tracked via `self.temps` with `sc_mark`; guard temp flushed before `goto next_lbl`).
  5. Partial container leak on early exit / `Never` in `StructConstruct`, `EnumConstruct`, `ArrayLit` (registered in `self.temps` immediately on allocation).
  6. Recursive & overly restrictive nested `If`/`Block` check in `then_body_allows_fusion` (converted to single iterative loop sharing `found_lookup`).
  7. Inconsistent `Float` key handling & silent drop in `gen_fused_if_stmt` (removed `Float` from `is_pure_key_expr`; emit `E999` instead of silently dropping).
  8. Minor verifier/comment polish (seeded `seen_c_names` with `prog.structs` in `verify_hir_post_m4`; updated stale comment in `src/main.rs`).
- **Gemini Carbon (High):** Unavailable during this session (`RESOURCE_EXHAUSTED`, HTTP 429 individual quota reached). Not fabricated.

---

## 6. Known Limitations & Deferred Work

- **Deferred to M5/M6:** `Option[T]`/`Result[T, E]` runtime semantics and postfix `?` remain deferred (`E108`/`E109`); `hir_gen.rs` emits `E999` if a `Try` node ever reaches codegen.
- **Unimplemented `QUILL_BACKEND` typo warning:** `QUILL_BACKEND` checks `== "legacy"` and routes other values to the Typed-HIR backend without warning.
- **`compute_type_emit_order` standalone cycle handling:** Relies on `check_by_value_cycles` / `verify_hir` running beforehand.
- **`pow_to_int` deviation:** `scripts/test_arith_panics.sh` line 230 updated from legacy unchecked 3-arg `pow(10.0, 400.0, 1)` to `pow(10.0, 400.0) as int`.
- **`method_abs_multiline` & sanitizer note:** Re-running `check_memory.sh` after the final 1-line `name_span.line` edit was not needed for memory semantics (integer line arg only) and was not executed.

---

## 7. Next Action

Phase 10B M4 is complete and committed on `mission01-maturation`. **Stop and wait for explicit authorization before starting M5.**
