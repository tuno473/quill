# Quill — Phase 10B M5 Implementation Report
## `Option[T]` and `Result[T, E]` Runtime Semantics

**Branch:** `mission01-maturation`  
**Starting commit:** `9d75276` (`feat(hir): implement Phase 10B M4 (mono, exhaustiveness, analysis, typed-HIR C11 backend)`)  
**Parent (M4):** `9d75276`  
**Ancestry:** `1f690d6` (M0) → `d67f78a` (M1) → `2c93b09` (M2) → `f5ccffd` (M3) → `a561e26` (M3 hardening) → `9d75276` (M4) → M5 commit  
**Status:** Complete (all M5 deliverables implemented, verified, reviewed, and committed; M6 postfix `?` deferred)
**Follow-up:** M5.1 hardening (receiver snapshots, harness contract, checker diagnostics, coverage) is recorded in [`QUILL_PHASE10B_M5_1_REPORT.md`](QUILL_PHASE10B_M5_1_REPORT.md) on top of `1606d87`.

---

## 1. Implemented Components & Files

| File | Change | Summary |
| --- | --- | --- |
| `src/hir/mod.rs` | Modified | Added the 14 `Option`/`Result` `MethodOp` variants (`OptIsSome`, `OptIsNone`, `OptUnwrap`, `OptExpect`, `OptUnwrapOr`, `OptOkOr`, `ResIsOk`, `ResIsErr`, `ResUnwrap`, `ResExpect`, `ResUnwrapErr`, `ResUnwrapOr`, `ResOk`, `ResErr`) and registered `#[cfg(test)] mod m5_tests;`. |
| `src/hir/check.rs` | Modified | Unqualified and qualified prelude constructors (`Some`/`None`/`Ok`/`Err`, `Option.Some`/`Option.None`/`Result.Ok`/`Result.Err`), `Option.None {}` / `None {}` struct-lit forms, expected-type propagation and `IntToFloat` widening, inference origins for `E180`/`E181`, `Option`/`Result` methods with `E171`/`E172`, pattern checking (`check_prelude_pat`) for qualified/bare variants and payload binding, invalid-constructor diagnostics (`E111`/`E112`/`E113`, `E312`–`E314`, `E317` dup bindings), `QUnit` payloads, and infer poisoning on malformed patterns/struct literals. |
| `src/hir/analysis.rs` | Modified | Classified all 14 new `MethodOp` variants in `method_is_read_only` (predicates and accessors are read-only; method arguments remain conservatively escaping). |
| `src/hir/verify.rs` | Modified | Exhaustive `verify_method_call` arms for all 14 ops checking receiver kind, argument types, and return type equality. |
| `src/codegen/hir_gen.rs` | Modified | Codegen for all 14 methods with tag checks, exact panic messages (`called unwrap on None`, `called unwrap on Err`, `called unwrap_err on Ok`, `expect` message + `q_panic(msg, line)`), `extract_payload` (moves owned temporary receivers, retains borrowed locals), retain/borrow/move rules for `unwrap_or`/`ok_or`/`ok`/`err`, and `emit_c_main` handling `MainKind::ResultUnitStr` / `ResultIntStr` (`Err` prints `error: <msg>\n` to stderr, releases the result, exits 1; `Ok` returns payload or 0 after release). |
| `src/main.rs` | Modified | `test_source_for` detects `test_*() -> Result[(), str]` and wraps calls in `match` (`Err(msg) => panic(msg)`); `quill test` skips files marked `// quill-test: hir-only` under `QUILL_BACKEND=legacy` (reports skipped count). |
| `src/hir/check_tests.rs` | Modified | Removed two stale M3 E108 assertions (`Some(xs[0])`, `match xs[0] { Some(x) => x }`) that now fail solely because `Option` constructors/patterns are implemented; replaced with assertions that no `E108`/`E100` cascade occurs. |
| `src/hir/m5_tests.rs` | Added | 8 M5 tests: `E180`/`E181` inference, `E187` exhaustiveness, `E188` extern ban + `E029` reserved names, `E317` duplicate bindings, unknown methods/constructors (`E171`/`E172`/`E111`–`E113`/`E312`–`E314` incl. Helium regressions), complete runtime semantics, `main() -> Result` exit codes/stderr, and `quill test` Result harness. |
| `tests/option_result_test.quill` | Added | Positive language suite (303 lines) covering constructors, qualified forms, predicates/accessors, patterns, nested types, container hooks, widening, and unit payloads. Marked `hir-only` for the legacy harness. |
| `tests/memory/option_result.quill` | Added | ASan+UBSan+LSan suite (186 lines): nested `Option[Option[str]]`, `[Option[str]]`, `Map[Option[str], Result[int, str]]`, `Option[()]`, `Result[(), str]`, struct fields, parameter passing, moves/borrows, `unwrap_or` self-aliasing, and `fn main() -> Result[(), str]`. Marked `hir-only`. |

---

## 2. Architectural Decisions

1. **Invariant prelude types:** `Option[T]` is invariant in `T`; `Result[T, E]` is invariant in both `T` and `E` (all parameter positions, including function parameters). Constructor arguments still use expected-type checking with `IntToFloat` widening (`let x: Option[float] = Some(1)`).
2. **Layout:** `QUnit` (`typedef struct { uint8_t _0; } QUnit;`, `Q_UNIT`) carries `()` payloads. `Option` tag 0 = `None` (no fields), tag 1 = `Some` (single `T` field); `Result` tag 0 = `Ok` (single `T` field), tag 1 = `Err` (single `E` field). `int64_t tag` with zero-initialized `{0}` is safe.
3. **Inference origins:** `None` produces `Option[?T]`; `Ok(v)` produces `Result[T, ?E]`; `Err(e)` produces `Result[?T, E]`. Zonk emits `E180` (Option) / `E181` (Result) for each unresolved variable with origins `None`/`Ok`/`Err`, deduplicated by `reported_vars`. Plain discarded bare constructors that cannot be inferred still emit `E180`/`E181` (the design's discarded-expression exception applies to `?` statements, which are M6).
4. **RC rules:** Tag tests are read-only. `unwrap`/`expect`/`unwrap_err` move the payload from an owned temporary receiver and retain when the receiver is borrowed. `unwrap_or` returns the payload or argument 0 with the selected value retained. `ok_or(err)` produces `Ok(v)`/`Err(err)` retaining the payload when the receiver is borrowed and argument 0 escapes. `ok()`/`err()` retain when the receiver is borrowed and construct an owned `Option` for owned receivers.
5. **`main` / test harness semantics:** `fn main() -> Result[(), str]` and `fn main() -> Result[int, str]` print `error: <msg>` to stderr, drop the result, and exit 1 on `Err`; on `Ok` they release the result and exit with the payload (`int`) or 0 (`()`). `quill test` wraps `test_*() -> Result[(), str]` in `match` and turns `Err(msg)` into a panic.
6. **Legacy boundary:** Legacy `Gen` (`src/codegen/{mod,expr,stmt}.rs`) has zero diff and no `Option`/`Result` support. Under `QUILL_BACKEND=legacy`, `quill test` skips files explicitly marked `// quill-test: hir-only` and reports them as skipped, keeping the legacy suite green (`18 passed, 0 failed, 2 skipped`). Differential parity test `differential_parity_legacy_vs_hir_backend` remains unchanged and passing.
7. **M6 boundary:** Postfix `?` / `E182`–`E186` are not implemented. `Try` still emits `E109` in `check.rs` and `E999` in `hir_gen.rs`.
8. **Structural hooks:** `==`/`!=` structural equality, `Map` key hashing, and `QArr`/`QMap` element hooks reuse the existing monomorphized ADT (`MonoAdtId`) machinery from M4.

---

## 3. Verification Matrix (Post-Final-Edit)

All mandatory commands executed on the final tree with **0 Cargo warnings**:

| Command | Result |
| --- | --- |
| `cargo build` (debug) | **PASS** (0 warnings) |
| `cargo test` (debug) | **101/101 PASS** |
| `cargo build --release` | **PASS** (0 warnings) |
| `cargo test --release` | **101/101 PASS** |
| `./target/release/quill test tests/` (Typed-HIR default) | **20/20 PASS** |
| `QUILL_BACKEND=legacy ./target/release/quill test tests/` | **18 passed, 0 failed, 2 skipped** (HIR-only files) |
| `scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **10/10 PASS** |
| `CC=clang scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **10/10 PASS** |
| `scripts/test_arith_panics.sh` (`-O0` & `-O3 -DNDEBUG`) | **54/54 PASS** |
| `scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `scripts/fuzz.sh` (frontend + 100k runtime) | **PASS** (100,000 iterations) |
| `scripts/mutation_check.sh` | **7/7 detected** |
| `scripts/stress_test.sh` | **`STRESS SUITE OK`** (`rec_tree` and `mem_heavy` rc=0 under sanitizers) |

`bench/suite/results/{baseline,phase9}.json` are untouched (`git diff bench/` empty).  
Legacy backend files (`src/codegen/{mod,expr,stmt}.rs`) have zero diff.

Additional targeted verification:
- Manual `quill check` probes confirmed `E135` for constructors/methods with wrong types (no spurious cascades), `E172` for `Result.ok_or`, `E180`/`E181` for unresolved constructors, `E187`, `E188`, `E029`, `E317`, `E171`, `E111`–`E113`, `E312`–`E314`.
- `Option[float] = None` with `unwrap_or(2)` and `Result[float, str] = Err("e")` with `unwrap_or(3)` run correctly (widen to `2.0`/`3.0`).
- `tests/memory/option_result.quill` passes under both GCC and Clang ASan+UBSan+LSan at `-O1`.
- `fn main() -> Result[(), str]` returning `Err("boom".upper())` exits 1 and prints `error: BOOM` to stderr with zero sanitizer reports.

---

## 4. Independent Read-Only Reviews

- **Gemini Helium (High):** Completed full read-only review of the uncommitted M5 diff. Reported 1 High and 4 Low findings:
  1. **High — silent `Error` for dotted prelude struct literals** (`Some.Foo {}`, `None.Foo {}`, `Ok.Foo {}`, `Err.Foo {}`): fixed in `check_struct_lit` (`_` arm now emits `E112`), covered by negative tests in `src/hir/m5_tests.rs`.
  2. **Low — cascading `E180`/`E181` on malformed `Some`/`Ok`/`Err` patterns over an inferred scrutinee:** fixed by calling `poison_infers` on `E314` path violation sites in `check_prelude_pat`, covered by four regression cases in `m5_tests.rs` asserting no `E180`/`E181` cascade.
  3. **Low — `None.<method>(...)` uses full-call span as `name_span`:** accepted as a minor diagnostic-span limitation (parser routes dotted prelude calls with a single span); no semantic impact.
  4. **Low — redundant retains and live-local re-read in `unwrap_or`/`ok_or`/`ok`/`err`:** noted as extra RC traffic / evaluation-order quirk when a mutating argument mutates the receiver local; no leak or UAF (verified; takes a snapshot follow-up only if needed later).
  5. **Low — `test_*` harness ignores non-`Result[(), str]` return types:** contract restricts Result tests to `Result[(), str]`; other `Result` signatures are not supported by the harness (documented limitation; M5.1 now rejects them instead of silently discarding).
- **Gemini Carbon (High):** Unavailable during this session (`RESOURCE_EXHAUSTED`, HTTP 429 individual quota reached). Not fabricated.

---

## 5. Known Limitations & Deferred Work

- **M6 deferred:** Postfix `?` (`E182`–`E186`) is not implemented. `Try` still produces `E109` in `check.rs` and `E999` in `hir_gen.rs`.
- **Legacy backend:** Does not support `Option`/`Result` syntax or semantics. New HIR-only test files are skipped under `QUILL_BACKEND=legacy` via the explicit `// quill-test: hir-only` marker.
- **Test harness signature:** `quill test` handles `test_*()` and `test_*() -> Result[(), str]`; other return types are rejected before build/run as of M5.1 (previously they were called as statements and their result discarded).
- **Discarded bare constructors:** A discarded `None;`, `Ok(1);`, or `Err("e");` statement without an expected type emits `E180`/`E181` (the design's discarded-expression exception is scoped to `?` statements in M6).
- **Minor RC/span polish:** `unwrap_or`/`ok_or`/`ok`/`err` retain payloads even for owned temporary receivers (harmless extra RC traffic); `None.<method>()` `E171` spans cover the whole call.

---

## 6. Next Action

Phase 10B M5 is complete and committed on `mission01-maturation`. **Stop and wait for explicit authorization before starting M6 (`?` propagation).**
