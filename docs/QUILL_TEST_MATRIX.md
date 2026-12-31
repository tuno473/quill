# Quill Test Matrix (Mission 01)

## 1. Existing Coverage (Baseline `6ae6de9`)

| Layer | Suite / Script | Scope | Status at Baseline |
| --- | --- | --- | --- |
| Rust unit/fuzz | `cargo test --release` | 3 tests (JSON control chars, non-finite float literal, 20k frontend fuzz) | PASS (9 compiler warnings) |
| Language tests | `quill test tests/` | 16 `.quill` files (`basics`, `types`, `stdlib`, `regression`, `map_edge`, `arith_edge`, `memory/*`, `modules/*`) | 16/16 PASS |
| Memory safety | `scripts/check_memory.sh` | 7 `tests/memory/*.quill` under ASan+UBSan+LSan | 7/7 PASS |
| Checked arith | `scripts/test_arith_panics.sh` | 54 panic/diagnostic checks at `-O0` and `-O3 -DNDEBUG` | PASS |
| Overflow fallback | `scripts/test_overflow_fallback.sh` | 5,819 cases comparing builtins vs portable C | PASS |
| Meta-tests | `scripts/test_validation_scripts.sh` | 18 validation harness failure/skip/timeout checks | 18/18 PASS |
| Runtime fuzz | `scripts/fuzz.sh` | 100k container ops under ASan+UBSan+LSan | Not run in `--fast` (scheduled in Stage 6) |
| Mutation testing | `scripts/mutation_check.sh` | 7 injected defects must be caught | Not run in `--fast` (scheduled in Stage 6) |

---

## 2. Coverage Gaps Exposed by Mission 01 Audit

| Gap | Bug(s) | Planned New Test |
| --- | --- | --- |
| Short-circuit `&&`/`||` with owned outer temporaries | BUG-01 | `tests/memory/short_circuit.quill` (ASan+UBSan+LSan) |
| Negative index `arr.remove(-1)` at exact capacity | BUG-02 | `tests/memory/ownership.quill` & `tests/regression_test.quill` |
| Missing return on non-`()` function | BUG-03 | Negative compile test (`E145`) |
| `return if`/`match`/`block` inside branches | BUG-04 | `tests/memory/control_flow.quill` |
| String/JSON numeric overflow, NaN, `inf`, `pretty()` | BUG-05 | `tests/stdlib_test.quill` & panic checks |
| `s += 42` type error | BUG-06 | Negative compile test (`E310`) |
| `match` statement with `()` arms | BUG-07 | `tests/regression_test.quill` |
| `1.wrapping_add(2)` and `1 + 2.5` inference | BUG-08 | `tests/arith_edge_test.quill` & `tests/types_test.quill` |
| Missing method/stdlib args (`fs.write`, `str.find`) | BUG-09 | Negative compile tests (`E113`) |
| Duplicate struct/enum field initializer | BUG-10 | Negative compile test (`E127`) |
| `random` near `INT64_MIN..INT64_MAX` | BUG-11 | `tests/memory/ownership.quill` (UBSan) |
| Unimplemented `u8`/`i32`/`[T; N]` rejection | BUG-12 | Negative compile test (`E106`) |
| `trim_start` / `trim_end` distinct behavior | BUG-13 | `tests/stdlib_test.quill` |
| Module mangling collision `a.foo()` vs `a__foo()` | BUG-14 | `tests/modules/` collision test |
| `match` wrong pattern type & `Pat::Int(i64::MIN)` | BUG-15 | Negative compile test (`E311`) & `tests/regression_test.quill` |
| 32 KiB regular-file streaming + `/proc/version` on Linux only | IO gap | `tests/stdlib_test.quill` |
| Structural `==`/`!=` on structs & enums | Missing feature | `tests/types_test.quill` |

---

## 3. Progressive Stress-Test Suite (Phase 5 — Stage 5)

Implemented in `scripts/stress_test.sh` + `scripts/gen_stress.py`:

1. **Large source files:** 5k, 15k, 30k LOC (up to 3,000 functions) — `check` time, `build` time, C size, binary size, compiler RSS.
2. **Deep nesting:** structs nested 20 levels; `if`/`match`/parens/arithmetic nested 50–150 levels — locate exact recursion/stack breaking point.
3. **Large module graph:** 30 interconnected modules with shared types, aliases, and cross-module calls.
4. **Error-heavy files:** 500 type errors in one file + syntax errors at start/middle/end — diagnostic throughput & JSON validity.
5. **Recursive structures:** `struct Node { val: int, children: [Node] }` tree build & drop under ASan+UBSan+LSan.
6. **Memory-intensive workload:** 500k custom-struct Map keys, heavy string churn, JSON round-trip under ASan+UBSan+LSan.

### Measured Stress-Test Results (Branch `mission01-maturation`)

| Test | Scale | Result | Time | Notes |
| --- | --- | --- | ---: | --- |
| `large_5k` | 5,154 LOC (850 fns) | PASS (`rc=0`) | `check` 13.2 ms / `build --release` 594.3 ms | Linear frontend scaling |
| `large_15k` | 15,054 LOC (2,500 fns) | PASS (`rc=0`) | `check` 36.7 ms | Linear frontend scaling |
| `large_30k` | 30,054 LOC (5,000 fns) | PASS (`rc=0`) | `check` 79.3 ms | Linear frontend scaling |
| `deep_types_20` | 20 nested structs | PASS (`rc=0`) | 641.3 ms | Build + run |
| `deep_expr_50` | 50 nested parens | PASS (`rc=0`) | 39.4 ms | Build + run |
| `deep_expr_150` | 150 nested parens | PASS (`rc=0`) | 37.3 ms | Build + run |
| `deep_expr_250..1000` | 250 / 500 / 1,000 nested parens | PASS (`rc=0`) | — | `check` succeeds (pre-Phase 9) |
| ~~**`deep_expr_2000`**~~ | ~~**2,000 nested parens**~~ | ~~**BREAKING POINT (`SIGABRT`, `rc=134`)**~~ | — | Fixed in Phase 9 (`1a6557b`) |
| `deep_expr_500` (Phase 9) | 500 nested parens | PASS (`rc=0`) | 12.2 ms | Within `MAX_NESTING_DEPTH = 512` |
| `deep_expr_1000..8000` (Phase 9) | 1,000 / 1,500 / 2,000 / 4,000 / 8,000 nested parens | PASS (`rc=1`, `valid_E012=1`) | 10.1–11.2 ms | Controlled JSON `E012` diagnostic, never `SIGABRT` |
| `mod_graph_30` | 30 chained modules | PASS (`rc=0`) | 780.3 ms | Build + run |
| `errors_500` | 500 type errors (`--json`) | PASS (`rc=1`) | 12.2 ms | 500/500 valid JSON diagnostics |
| `rec_tree` | Recursive `Node { children: [Node] }` (depth 8) | PASS (`rc=0`) | — | ASan+UBSan+LSan clean (0 leaks, 0 UAF) |
| `mem_heavy` | 50k custom struct `Map` keys + concat + JSON pretty | PASS (`rc=0`) | — | ASan+UBSan+LSan clean |

## 4. Phase 9 Final Dual-Toolchain Verification (`619f306` / compiler `d8c03ec`)

| Suite | GCC 16.2.1 | Clang 23.1.5 |
| --- | --- | --- |
| `cargo test` (debug) | 6/6 PASS (0 warnings) | — |
| `cargo test --release` | 6/6 PASS (0 warnings) | — |
| `quill test tests/` | 17/17 PASS | 17/17 PASS (`--cc clang`) |
| `scripts/check_memory.sh` (ASan+UBSan+LSan) | 8/8 PASS | 8/8 PASS |
| `scripts/test_arith_panics.sh` (`-O0`, `-O3 -DNDEBUG`) | 54/54 PASS | 54/54 PASS |
| `scripts/test_overflow_fallback.sh` | 5,819/5,819 PASS | 5,819/5,819 PASS |
| `scripts/test_validation_scripts.sh` | 18/18 PASS | — |
| `scripts/fuzz.sh` (20k frontend + 100k runtime w/ `fuzz_map_ii`) | PASS | PASS |
| Portable SWAR `QMap` fallback fuzz (20k ASan+UBSan+LSan) | PASS | — |
| `scripts/mutation_check.sh` | 7/7 detected | — |
| `scripts/stress_test.sh` | `STRESS SUITE OK` | — |


## 5. Planned Phase 10B Test Gates

| Gate | Scope |
| --- | --- |
| `verify_hir` | No `Infer`/`Error` types, valid arena IDs, `Try` outside contracts, exact arity |
| Negative diagnostics | `E029`, `E180`–`E188`, `E317` (one test each) |
| `tests/memory/option_result.quill` | ASan+UBSan+LSan: nested options, `[Option[str]]`, `Map[Option[str], Result[int, str]]`, `Option[()]`, `Result[(), str]` |
| `tests/memory/try_propagation.quill` | ASan+UBSan+LSan: `?` inside call args, array/struct/enum literals, match guards, `&&`/`||`, loops, `ensures`, borrowed vs owned operands |
| `fn main() -> Result` / `test_*() -> Result` | `Err` must exit non-zero, print to stderr, leak nothing |
| Debug `cargo test` stack | `MAX_NESTING_DEPTH = 512` through parse + HIR + codegen on the 2 MiB/8 MiB threads |
| `scripts/mutation_check.sh` | Update the `QT::Str` literal target after the cutover; add a mutation that drops `?` early-return temp release |


## Phase 10B M0 additions
`tests/memory/lifetime_m0.quill` (ASan+UBSan+LSan, gcc+clang) and `codegen::lifetime_tests` (7 unit tests).

## Phase 10B M1 additions
`ast_generalization_tests` (10 unit tests in `src/main.rs`) covering `?` precedence/spans/depth boundary (`E012`), generic type syntax/trailing commas/span-ignoring `PartialEq`, `Option[...]`/`Result[...]` expr rejection (`E008`), `()` expr/pattern spans, `Pat::Variant` qualifiers (incl. `Mode.fast`/`Option.none`), `ast_json_full`/`symbols_json`/`collect_refs`, conservative `Try` analysis predicates, and `E107`/`E108`/`E109` backend rejections; plus deep `Option[...]` nesting (depth 4000) in `parser_deep_nesting_never_overflows`.

## Phase 10B M2 additions
`hir::tests` (18 unit, integration, and perf tests in `src/hir/tests.rs`): arena stability and O(1)-stack `Drop`, `TyInterner` dedup/nominal distinctness/flags/DAG cap/depth-4000 linear scaling, Pass 1 (`E020`–`E024`, `E028`, `E029`, mutual import cycles, alias/empty-stem guards), Pass 2 (`E025`–`E027`, `E029`–`E031`, `E101`/`E104`/`E106`/`E107`, memoized transitive `E188`, `extern fn main` ban), `verify_hir_headers` negative checks, C11 `(void)` prototype test, and integration across 16 existing `.quill` suites.

## Phase 10B M3 additions
`hir::check_tests` (currently **31** unit, integration, verifier, review-regression, and perf tests in `src/hir/check_tests.rs`): `Unifier` (strict equality, nested composite, occurs check, nominal/generic mismatch, error suppression, `Never`, rollback), bidirectional checking, unannotated `Map.new()`/`[]`, two-pass LUB symmetry, module-before-builtin lookup, uppercase import aliases, 15 formerly unchecked backend errors, nested patterns/`E317`/`()`/`E109`/`E145`/`x as Foo`, 13 malformed-HIR `verify_hir` fixtures, `deep_expr_500`, the hardcoded 24-file integration list passing `lower_and_check` + `verify_hir`, and `m3_perf_and_memory_measurements`. *(Post-M6 audit: the repository now has 33 tracked `.quill` files; the hardcoded list at `src/hir/check_tests.rs:1339-1365` still covers 24.)*

## Phase 10B M3 Hardening additions
`hir::check_tests` extended by **13** tests (total Rust tests: **72/72** debug & release, 0 warnings): `d1_short_circuit_divergence_regression`, `d2_loop_header_break_detection`, `d3_local_map_annotations_and_nested_hashability`, `d4_verifier_cyclic_field_access_assign_target_terminates`, `d5_independent_verifier_completeness`, `d6_unifier_transactional_rollback_with_poison_infers`, `d7_local_inference_pattern_bindings_and_error_poisoning`, `p1_order_independent_compute_lub`, `p2_indexed_assignment_mutability_rules`, `p3_unreachable_trailing_if_not_promoted_to_return_tail`, `p4_qualified_variant_pattern_infers_scrutinee`, `p5_unifier_forbids_nested_never_binding`, and `review_hardening_regressions` (covering independent-review fixes including 40-level diamond-DAG verifier linearity and nested `Never` rejection). Full 13-command regression suite green.

## Phase 10B M4 additions
`hir::m4_tests` (**21** tests; total Rust tests: **93/93** debug & release, 0 warnings):
- Monomorphization: user enums & `HirAdt::Mono` rewrite, nested `Option`/`Result` & Polish mangling injectivity (>120-char fallback), topological emit order with indirect recursion, non-concrete type rejection, 30-level DAG `Result[T, T]` bounded mangling.
- Exhaustiveness: complete/incomplete enum `E187` witness, `bool`/`()`/`int`/`str`/guards, nested patterns & `unreachable_arms`, named omitted fields, budget exhaustion emitting `E187`.
- Analysis: `method_is_read_only`, `borrow`/`escape` (incl. `get_or`), `EnsuresStrategy`, `move_plan`/`tail_move_plan` (`ensures` protection), `fusion_plan` (incl. nested pure `if`/`block`).
- `verify_hir_post_m4`: 7 negative malformed-HIR fixtures.
- Backend & parity: general-position `if`/`match`/`block` & `QUnit`, `Map[bool, int]`/`Map[(), int]`/`[Point].contains`, `if` `then_tail` owned temps, early exits & `i64::MAX` inclusive `ForRange` & compound index assigns, and differential parity (`QUILL_BACKEND=legacy` vs default Typed-HIR).
- Full 14-command matrix green: `quill test tests/` 18/18 (Typed-HIR & legacy), GCC & Clang `check_memory.sh` 9/9 each, `test_arith_panics.sh` 54/54, `test_overflow_fallback.sh` 5,819/5,819, `test_validation_scripts.sh` 18/18, `fuzz.sh` PASS, `mutation_check.sh` 7/7, `stress_test.sh` `STRESS SUITE OK`.

## Phase 10B M5 / M5.1 additions
`hir::m5_tests` (**16** tests; total Rust tests: **109/109** debug & release, 0 warnings):
- Diagnostics: `E180`/`E181` inference origins, dedupe and distinct-variable cases; `E187` exhaustiveness; `E188` extern ban + `E029` reserved prelude shadowing; `E317` duplicate pattern bindings; unknown methods (`E171`/`E172`) and invalid constructors with exact assertions (`E111`–`E113`, `E312`–`E314`, incl. dotted prelude struct literals and malformed-pattern no-cascade regressions); never-receiver method calls and `ok_or` expected-`Result` mismatch (`E135`); `unsupported_test_fns` helper contract.
- Runtime/backend: complete `Option`/`Result` semantics (constructors, qualified forms, methods, patterns, nested types, `Option[()]`/`Result[(), str]`, widening, structural eq/hash); receiver snapshot before argument evaluation (`unwrap_or`/`ok_or`/`expect` on Option and Result with mutating argument blocks); exact panic messages/exit for all five panic paths (plain + ASan/UBSan before abort); `main() -> Result` exit codes/stderr with sanitized Ok/Err paths including heap-owned `Err` payloads (LSan); `quill test` `test_*() -> Result[(), str]` harness; unsupported-return rejection; legacy-skip/default CLI subprocess test; harness tests run `verify_hir` + `verify_hir_post_m4`.
- Language tests: `tests/option_result_test.quill` (336 lines; positive suite + receiver snapshot cases), `tests/memory/option_result.quill` (220 lines; nested `Option[Option[str]]`, `[Option[str]]`, `Map[Option[str], Result[int, str]]`, `Option[()]`, `Result[(), str]`, struct fields/params, move/borrow RC, `unwrap_or` self-aliasing, receiver snapshot with heap strings, `main() -> Result[(), str]`). Both marked `// quill-test: hir-only` and skipped by `QUILL_BACKEND=legacy`.
- Scripts: `scripts/mutation_check.sh` now has **10** mutations (3 M5: `ResIsOk` flip, `OptIsNone` flip, `emit_c_main` error prefix); new `scripts/m5_main_result_probe.sh` verifies the `main() -> Result` exit/stderr contract (including exact trailing newline).
- Reports: M5 at `1606d87` (`docs/QUILL_PHASE10B_M5_REPORT.md`) and M5.1 hardening (`docs/QUILL_PHASE10B_M5_1_REPORT.md`).
- Full matrix green (M5.1): `quill test tests/` **20/20** (Typed-HIR), legacy **18 passed, 0 failed, 2 skipped**, GCC & Clang `check_memory.sh` **10/10** each, `test_arith_panics.sh` 54/54, `test_overflow_fallback.sh` 5,819/5,819, `test_validation_scripts.sh` 18/18, `fuzz.sh` PASS, `mutation_check.sh` **10/10**, `stress_test.sh` `STRESS SUITE OK`, `m5_main_result_probe.sh` PASS.

## Phase 10B M6 additions
`hir::m6_tests` (**10** tests; total Rust tests: **119/119** debug & release, 0 warnings):
- Diagnostics: `E182`–`E186` precedence, no `E109`/`E129`/`E300` cascades, `E185` before operand typing in contracts, discarded `None?;`/`Err(e)?;` default-to-`()`, value-position `E180`/`E181` retained, `E145` unaffected by `?`, chained `None??`/`Err("x")??`/`Some(None)??` inference resolution.
- Analysis: `EnsuresStrategy` SingleEpilogue vs Inline with `?`, `E145` interplay.
- Runtime: Option/Result propagation through calls, arrays/fields/options, `match` guards, `&&`/`||` short-circuit, `while`/`for-in` loops, discarded forms, nested `??`; owned string payloads, borrowed locals, call args, method receiver+arg, struct/array/repeat literals, compound array/map assignment; `ensures` on `?` success/failure (SingleEpilogue + Inline, failure panic); chained constructor propagation.
- Deterministic matrix fuzz: 5 return types × 16 operand expressions × 10 templates + contract `?` forms never panic, keep `verify_hir`/`verify_hir_post_m4`/C emission clean. *(Post-M6 audit caveat: parse errors are silently skipped and `verify_hir`/emission run only for accepted cases; an agent proxy estimated only 239/800 combos are accepted and reach codegen, and contract-loop diagnostics are discarded. The test therefore does not fail on coverage regression; see audit M-5a.)*
- Sanitized cleanup: owned args/methods/struct/array/repeat/compound assignment, for-in iterator cleanup, SingleEpilogue/Inline ensures, early-exit hoisted array/map reads under ASan+UBSan+LSan. *(Audit caveat M-5c: these tests print "skip" and return when sanitizers are unsupported, so `cargo test` can still report 119/119 without running them.)*
- Language tests: `tests/try_test.quill` (HIR-only) and `tests/memory/try_propagation.quill` (HIR-only). *(Audit caveat M-5b: `quill test tests/` reports **22 passed** as a file count; `tests/modules/a.quill` and `b.quill` are assertion-free helper modules, so 22/22 corresponds to 22 files, 20 of them test-bearing.)*
- Scripts: `scripts/mutation_check.sh` now **12** mutations (2 M6: Option success-tag flip, `?` failure-branch temp-release drop detected via LSan).
- Full matrix green (M6): `cargo test` debug & release 119/119; `quill test tests/` **22/22**; legacy **18 passed, 0 failed, 4 skipped**; GCC & Clang `check_memory.sh` **11/11** each; `test_arith_panics.sh` 54/54; `test_overflow_fallback.sh` 5,819/5,819; `test_validation_scripts.sh` 18/18; `fuzz.sh` PASS; `mutation_check.sh` **12/12**; `stress_test.sh` `STRESS SUITE OK`; `m5_main_result_probe.sh` PASS. *(All counts independently reproduced by the post-M6 architecture audit on HEAD `15c9aef`; see audit §2.2 and §10.2 for evidence caveats. The suite is green but did not cover the audit's High defects H-1..H-4.)*

## Post-M6 P0–P2 remediation additions (2026-12-23)

Branch `mission01-maturation`, base `1eb0503`. Report: [`QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md`](QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md).

- `hir::regression_tests` (**10** tests; total Rust tests: **129/129** debug & release):
  `remediation_h1_h2_sanitized_gcc_clang`, `remediation_h3_safe_zero_paths_gcc_clang`,
  `remediation_h3_contract_failure_panics_cleanly_gcc_clang`, `remediation_h4_eval_order_gcc_clang_parity`,
  `remediation_h4_try_effects_and_owned_cleanup_gcc_clang`, `remediation_m2_array_repeat_single_evaluation_gcc_clang`,
  `remediation_clean_panics_defined_behaviour_gcc_clang`, `remediation_verifier_rejects_ensures_reading_nested_let`,
  `remediation_verifier_accepts_match_binder_in_ensures`, `remediation_h4_try_failure_releases_owned_temps_gcc_clang`.
- New `.quill` suites (all `// quill-test: hir-only`; integrated in `check_tests.rs`):
  `tests/memory/remediation_h1_place_lifetime.quill` (101), `remediation_h2_key_lifetime.quill` (130),
  `remediation_h3_contract_zero.quill` (191), `remediation_h4_eval_order.quill` (230),
  `remediation_h4_try_effects.quill` (132), `remediation_m2_array_repeat.quill` (71),
  `remediation_combined.quill` (86); plus `tests/remediation_eval_order_test.quill` (361). 8 new files total.
- Pre-fix evidence (base worktree at `1eb0503`): all 8 new `.quill` files fail (4 sanitizer diagnostics: `remediation_combined`, `h1`, `h2`, `h3`; 3 exit 134: `h4_eval_order`, `h4_try_effects`, `m2_array_repeat`; `remediation_eval_order_test` assertion panic). Base GCC `check_memory.sh`: 11 existing pass, all 7 new memory files fail.
- Scripts: `scripts/mutation_check.sh` now **17** anchors (5 new: array-repeat materialization, `eval_args` materialization, index-read base snapshot, ensures hoist valid zero, valid-zero struct/array shape); `scripts/validate.sh` runs separate GCC and Clang memory steps.
- Full matrix green (2026-12-23): `cargo test` debug & release **129/129**; Typed-HIR `quill test tests/` **30/30** (30 files incl. 2 assertion-free helper modules); legacy **18 passed, 0 failed, 12 skipped**; GCC & Clang `check_memory.sh` **18/18** each; `test_arith_panics.sh` 54/54; `test_overflow_fallback.sh` 5,819/5,819 (621 expected panics); `test_validation_scripts.sh` 18/18; `fuzz.sh` PASS; `mutation_check.sh` **17/17**; `stress_test.sh` `STRESS SUITE OK`; `m5_main_result_probe.sh` PASS; original audit repros H-1..H-4 fixed (§3 of the report). All counts reproduced independently by Agent E; Agent F adversarial review approves (Low/Info observations only).

## Quill Stable — hito 1 de estabilidad técnica (2026-12-26)

Full report: [`QUILL_STABLE_REPORT.md`](QUILL_STABLE_REPORT.md). Base `f9c09d4`; `/path/to/quill-baseline` intacto.

- **M-5a M6 matrix fix:** four templates (`if`, `match`, `for`, `while`) contained literal `{{...}}` and never parsed; corrected to single braces. Matrix now asserts `parsed == 800/800`, **293 accepted / 507 rejected**, and checks `E185`/no-`E186` exactly for `?` contract forms.
- **M-5b harness:** `quill test` skips files with no `main`/`test_*` (helper modules) and prints `(N tests)`. `tests/` result: **33 passed, 0 failed, 3 skipped** (`tests/modules/a.quill`, `tests/modules/b.quill`, `tests/try_helper_mod.quill`).
- **M-5c sanitizers:** probe executes the instrumented binary with ASan/UBSan/LSan; `QUILL_REQUIRE_SANITIZERS=1` fails instead of skipping; `validate.sh` runs cargo tests in that mode.
- **M-5d mutations:** each of the **17** mutations requires an expected failure signature; memory mutation runs `check_memory.sh` under GCC and Clang.
- **M-5e fuzz:** frontend fuzz runs the HIR pipeline (lower/check/analyze, both verifiers, HIR C emission) plus legacy; 20,000 cases → **498 parsed / 496 accepted**; tautological assert removed.
- **M-5f tests:** new `tests/try_helper_mod.quill`, `tests/try_main_result_test.quill`; `tests/try_test.quill` gains `test_try_interactions` and `test_try_in_result_returning_test`, exact asserts; `tests/memory/try_propagation.quill` exact asserts; Rust `m6_main_result_try_failure_contract`; `m5_main_result_probe.sh` added to `validate.sh`.
- **Verified (2026-12-26):** `QUILL_REQUIRE_SANITIZERS=1 cargo test --release` **138/138**; `quill test tests/` **33 passed / 0 failed / 3 skipped**; GCC & Clang memory **19/19** each; arith 54/54; overflow 5,819/5,819; meta-tests 18/18; fuzz PASS (HIR 498 parsed/496 accepted + runtime 100k); mutation **17/17**; benchmarks PASS (see report §9 for the final validate log path).
