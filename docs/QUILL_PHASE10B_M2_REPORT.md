# Quill — Phase 10B M2 Report: Typed HIR Core — Arenas, `TyInterner`, Passes 1 & 2

**Status: M2 COMPLETE**  
**Base commits:** `1f690d6` (M0), `d67f78a` (M1)  
**Branch:** `mission01-maturation`  
**External dependencies:** 0  
**`unsafe` Rust in `src/hir/`:** 0

---

## 1. Scope Alignment

M2 follows [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md) and [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md) (`M2 — Typed HIR Core: Arenas, TyInterner, Passes 1 & 2`):

- Additive `src/hir/` module containing dense typed arenas, `TyInterner`, HIR node definitions, Pass 1 (`collect`), Pass 2 (`resolve`), and `verify_hir_headers`.
- Single 1-line C11 `(void)` prototype fix for body-less zero-param `extern fn` declarations in `src/codegen/mod.rs:987`.
- Existing compiler pipeline (`quill build`, `quill check`, `Gen`) remains unchanged; `Option[T]`, `Result[T, E]`, `?`, Pass 3, Pass 4, and codegen cutover are intentionally deferred to M3–M6.

---

## 2. Arena Design & Ownership Model

- **`ArenaId` trait & 11 dense `u32` newtypes** (`src/hir/mod.rs`): `ModuleId`, `FnId`, `StructId`, `EnumId`, `MonoAdtId`, `LocalId`, `TyId`, `ExprId`, `StmtId`, `PatId`, `InferVarId`. `ArenaId::from_index` asserts `< u32::MAX as usize`.
- **Append-only `Arena<Id, T>`** backed by a single `Vec<T>` + `PhantomData<fn() -> Id>`:
  - No `remove` / `swap_remove`, so every allocated ID stays valid and stable for the entire lifetime of the arena (verified across 10,000+ reallocations).
  - Contiguous flat storage guarantees **$O(1)$ Rust call-stack depth on `Drop`** (verified on a 2,501-node unary chain in unoptimized debug mode).
  - Ownership is explicit: `HirProgram` owns top-level arenas (`modules`, `structs`, `enums`, `mono_adts`, `fns`, and `types: TyInterner`), and each `HirFn` optionally owns its `HirBody` (`locals`, `exprs`, `stmts`, `pats`).
  - Failed lowering simply drops the local `HirProgram` / `HirBody`, releasing all memory immediately with zero shared global state.
  - Zero `unsafe` Rust; no custom allocator framework introduced.

---

## 3. HIR Node Representation

- **Top-level items:** `BuiltinModule`, `ImportTarget`, `HirImport`, `HirModule`, `HirField`, `HirStruct`, `HirVariantFields`, `HirVariant`, `HirEnum`, `MonoAdtKind`, `MonoAdt`, `MainKind`, `EnsuresStrategy`, `HirParamSig`, `HirFn`, `HirProgram`.
- **Per-body arenas (reserved for M3/M4):** `HirBody` (including `ensures_result: Option<LocalId>` for postcondition `result` disambiguation), `LocalInfo`, `HirExpr` / `HirExprKind`, `HirPat` (including `ty: TyId` for zonking and Maranget exhaustiveness), `HirStmt` / `HirStmtKind`, `FusionInfo`, `TryKind`, `BuiltinOp` (including `ReadLine`, `Args`, `ClockMs`), `StdlibOp`, `MethodOp` (including `Bool`).
- **Module-level isolation:** `CollectIndex` borrows source ASTs via `ModuleInput<'a>` and stores `(ModuleId, usize)` indices without cloning AST declarations into `HirProgram`.
- **Deterministic debugging:** `HirProgram::dump_headers(&self)` produces deterministic indented output across runs.

---

## 4. `TyInterner` Architecture (`src/hir/ty.rs`)

- **Pre-interned constants (`TyId(0)..TyId(7)`):** `int`, `float`, `bool_`, `str_`, `unit`, `json`, `never`, `error`.
- **`TyKind` variants:** primitives (`Int`, `Float`, `Bool`, `Str`, `Unit`, `Json`), built-in parameterized types (`Array(TyId)`, `Map(TyId, TyId)`, `Option(TyId)`, `Result(TyId, TyId)`), nominal types (`Struct(StructId)`, `Enum(EnumId)`), future extensions (`Fn { params, ret }`, `GenericStruct { id, args }`, `GenericEnum { id, args }`, `Param(u32)`), control/inference sentinels (`Never`, `Infer(InferVarId)`, `Error`).
- **Key properties:**
  - Span-independent structural equality (no `Span` stored in `TyKind`).
  - Canonical empty-arg normalization directly inside `TyInterner::intern` (`GenericStruct { id, args: [] }` -> `Struct(id)` and similarly for `GenericEnum`).
  - Distinct nominal `StructId` / `EnumId` prevent collapsing structurally identical structs/enums across or within modules.
  - Child references are dense `TyId(u32)` values, so `Hash`/`Eq` are $O(1)$ / $O(\text{arity})$ with no recursive hashing or quadratic blowup on deep nesting.
  - Parallel 1-byte `flags: Vec<u8>` (`TY_FLAG_HAS_INFER`, `TY_FLAG_HAS_ERROR`, `TY_FLAG_HAS_PARAM`) computed in $O(\text{arity})$ on intern, enabling $O(1)$ concreteness checks in `verify_hir_headers` and fast M3 zonking.
  - `InternerStats` tracks `lookups`, `hits`, and `misses`.
  - Iterative `format_ty` / `debug_ty` uses an explicit work stack ($O(1)$ call-stack depth) and a `FORMAT_MAX_CHARS = 65_536` cap to prevent exponential DAG unfolding.
  - Quill has no surface `&T`/`&mut T` reference types; RC handles and owned aggregates are classified via `is_ref` and `is_owned`.

---

## 5. Pass 1 & Pass 2 Responsibilities

### Pass 1 — `src/hir/collect.rs` (`collect_items`)
- **Sub-pass 1a (modules):** Assigns dense `ModuleId`s; rejects duplicate module names (`E021`) and reserved prelude module names (`E029`).
- **Sub-pass 1b (imports):** Resolves builtin and user module targets (order-independent; handles mutual import cycles). Rejects reserved prelude aliases (`E029`), duplicate aliases in the same module (`E021`), empty stems (`import "";`, `import ".quill";`, `import "dir/";` -> `E020`), and missing modules (`E020`). Does not insert raw `path` into `import_aliases`.
- **Sub-pass 1c (items):** Allocates `StructId`, `EnumId`, `FnId` (names and IDs only; no type resolution). Enforces `E029` (`Option`, `Result`, `Some`, `None`, `Ok`, `Err`), `E022` (duplicate fn), `E023` (duplicate type), `E024` (fn/type collision), and `E028` (cross-module duplicate `extern fn` export, keeping the duplicate registered as non-exported to avoid cascading `E110`).

### Pass 2 — `src/hir/resolve.rs` (`resolve_headers`)
- Resolves struct field types, enum variant payloads, and function parameter/return signatures into `TyId`s (`E101`, `E104`, `E106`, `E107`, `E025`, `E026`, `E027`, param `E029`).
- Allows `()` (`TyKind::Unit`) in structs, enums, params, arrays, maps, `Option`, and `Result` (backed by M0 `QUnit`).
- Rejects 0-variant enums (`E030`) to prevent illegal empty C11 `union {}`.
- Enforces transitive `extern fn` ban on `Option`/`Result` (`E188`) using an iterative, cycle-safe, memoized worklist (`contains_option_or_result_memo`).
- Rejects `extern fn main` in any module (`E031`) to prevent colliding with the generated C entry point.
- Validates root-module `fn main` (`E031`): requires body, zero params, and return type in `{ (), int, Result[(), str], Result[int, str] }`; resets `main_kind = MainKind::None` on any `E031`.
- Skips contradictory `E101` for reserved prelude names already diagnosed with `E029`.

---

## 6. Invariants Classification

| Category | Invariants |
| --- | --- |
| **Rust type system** | Distinct `Id` newtypes prevent mixing `ExprId`/`StmtId`/`PatId`/`LocalId`/`TyId`/`FnId`/`StructId`/`EnumId`/`ModuleId`; zero `unsafe` enforces memory safety and lifetime validity; borrowing `CollectIndex` ties AST access to input lifetime. |
| **By construction** | Append-only `Arena` ensures stable IDs; `TyInterner::intern` canonicalizes empty-arg generics, asserts child `TyId` bounds, maintains bijection and transitive `flags`; `HirVariant.tag` is dense `0..`. |
| **Dynamically checked (`verify_hir_headers`)** | `TyInterner` bijection, flags consistency, DAG ordering (`child < id`), empty-arg check, and nominal ID bounds; module `*_by_name` bijections, `E024` disjointness, import bounds, and prelude reservation; non-empty enums with dense tags; unique fields/variants/params; no transitive `Infer`/`Error` in headers; unique `extern fn` exports, no `extern fn main`, and transitive `E188`; `root_module`/`main_fn`/`main_kind` consistency; and `HirBody` arena bounds (locals, exprs, stmts, pats, `ensures_result`, contracts). |

---

## 7. Modified & Added Files

| File | Summary |
| --- | --- |
| `src/hir/mod.rs` | New: `ArenaId`, 11 dense IDs, `Arena<Id, T>`, HIR program & body nodes, `lower_headers`, `verify_hir_headers`, `dump_headers`, `approx_heap_bytes`. Module-scoped `#![allow(dead_code)]` until M3/M4 wiring. |
| `src/hir/ty.rs` | New: `TyKind`, `TyInterner`, `InternerStats`, transitive `flags`, iterative `format_ty`/`debug_ty` with `FORMAT_MAX_CHARS` cap, `verify_invariants`. |
| `src/hir/collect.rs` | New: Pass 1 (`collect_items`, `ModuleInput`, `CollectIndex`, `RESERVED_PRELUDE_NAMES`). |
| `src/hir/resolve.rs` | New: Pass 2 (`resolve_headers`, `contains_option_or_result`, `contains_option_or_result_memo`). |
| `src/hir/tests.rs` | New: 18 unit, integration, and performance tests covering arenas, `TyInterner`, Pass 1, Pass 2, `verify_hir_headers`, `(void)` prototype fix, and 16 repo `.quill` suites. |
| `src/main.rs` | Added `mod hir;`. |
| `src/codegen/mod.rs` | 1-line fix on line 987: emit `(void)` for body-less zero-param `extern fn` declarations. |

---

## 8. Tests & Verification Matrix

| Check | Result |
| --- | --- |
| `cargo build && cargo test` (debug, 0 warnings) | **41/41 PASS** |
| `cargo build --release && cargo test --release` (0 warnings) | **41/41 PASS** |
| `./target/release/quill test tests/` | **18/18 PASS** |
| `bash scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **9/9 PASS** |
| `CC=clang bash scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **9/9 PASS** |
| `bash scripts/test_arith_panics.sh` | **54/54 PASS** |
| `bash scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `bash scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `bash scripts/fuzz.sh` (frontend + 100k runtime) | **PASS** |
| `bash scripts/mutation_check.sh` | **7/7 detected** |
| `bash scripts/stress_test.sh` | **`STRESS SUITE OK`** (`large_5k` 13.4 ms, `large_15k` 38.4 ms, `large_30k` 70.2 ms, `mod_graph_30` 789.1 ms, `errors_500` 12.4 ms) |
| Emitted-C parity vs `d67f78a` | **29/29 compiled `.quill` files byte-identical** (`diff=0`) |
| `git diff bench/` | Empty (`baseline.json` and `phase9.json` untouched) |

---

## 9. Performance & Memory Observations

Measured in unoptimized debug mode (`src/hir/tests.rs::perf_and_memory_measurements`):

| Workload | Time / Size | Interner Stats |
| --- | --- | --- |
| `nested_option depth=500` | intern 715 µs, fmt 85 µs | 508 types, 49,536 B |
| `nested_option depth=1000` | intern 1.57 ms, fmt 178 µs | 1,008 types, 99,072 B |
| `nested_option depth=2000` | intern 2.82 ms, fmt 328 µs | 2,008 types, 198,144 B |
| `nested_option depth=4000` | intern 5.77 ms, fmt 656 µs | 4,008 types, 396,288 B |
| Synthetic `5,000` fns (30k-LOC scale) | Pass 1: 6.92 ms, Pass 2: 13.83 ms | 12 types, **19,996/20,000 hits (100.0%)**, ~4.53 MB |

Deep-nesting interning and formatting scale linearly ($O(N)$) with zero stack growth. No new benchmark JSON was generated because emitted C is byte-identical to `d67f78a`.

---

## 10. Independent Review

- **Gemini Helium (High)** (HIR invariants, ownership, Pass 1/2 contracts) and **Gemini Carbon (High)** (architecture challenge) independently reviewed `src/hir/`, `src/main.rs`, and `src/codegen/mod.rs` read-only.
- **Claude Sonnet 5.5** was unavailable in this session (not claimed).
- Concrete findings fixed before final verification:
  1. Canonicalized empty-arg `GenericStruct`/`GenericEnum` directly inside `TyInterner::intern`.
  2. Added parallel transitive 1-byte `flags` (`HAS_INFER | HAS_ERROR | HAS_PARAM`) and DAG-order/flag verification in `TyInterner`.
  3. Added `FORMAT_MAX_CHARS = 65_536` cap in `TyInterner::format_ty` against exponential DAG unfolding.
  4. Removed raw `path` insertion from `import_aliases` (closes `import Option as opt;` `E029` bypass and alias clobbering), rejected empty import stems (`E020`), and rejected duplicate explicit aliases (`E021`).
  5. Rejected `extern fn main` in any module (`E031`) and reset `main_kind = MainKind::None` on any `E031`.
  6. Memoized `contains_option_or_result_memo` for linear `E188` checking.
  7. Fixed `E029` parameter span to avoid pointing at the parameter's type; skipped contradictory `E101` for reserved prelude names; kept `E028` duplicate `extern fn` registered as non-exported.
  8. Added `MethodOp::Bool`, `BuiltinOp::{ReadLine, Args, ClockMs}` (removed unused `Eprintln`), `HirPat.ty`, and `HirBody.ensures_result` ahead of M3.
  9. Tightened `verify_hir_headers` (transitive `has_infer`/`has_error`, owner-module bounds, `*_by_name` bijections, `E024`, imports/aliases, `root_module`, `extern fn main`, and `body.stmts`/`pats`/`params`/`contracts`).
  10. Expanded `src/hir/tests.rs` with targeted tests for all fixes.

---

## 11. Deviations & Remaining Limitations

- **`TyKind` retains `Fn`, `GenericStruct`, and `GenericEnum`** (requested explicitly in the M2 mission statement to represent function types and instantiated generic types). This increases `TyKind` size from 12B (`Copy`) to 32B (`!Copy`), noted as a conscious tradeoff against the Phase 10A blueprint.
- **`RESERVED_PRELUDE_NAMES` stays the approved 6 names** (`Option`, `Result`, `Some`, `None`, `Ok`, `Err`); `Map` and `Json` remain unreserved as in legacy `codegen/mod.rs`.
- **AST spans for field/variant/param names:** `ast::StructDecl.fields`, `VariantDecl`, and `FnDecl.params` do not yet store identifier `Span`s, so `E025`–`E027` and parameter `E029` point to `decl.span`.
- **`src/hir/` imports `Diagnostic` and manglers from `crate::codegen`:** decoupling into a neutral module is deferred to M4 cutover.
- **Unwired in M2:** `src/hir/` is not yet called by `quill check` or `Gen`; Pass 3 (`check.rs`, `verify.rs`) is M3, and Pass 4 (`mono.rs`, `exhaust.rs`, `analysis.rs`) + codegen cutover are M4.
