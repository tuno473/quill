# Quill — Phase 10A Report: Typed HIR Architecture & Type-System Design

**Branch:** `mission01-maturation`  
**Base commit:** `e1515c8` (compiler/runtime `619f306` / `d8c03ec`)  
**Phase type:** Architecture, Investigation & Design ONLY (zero compiler/runtime code changes)  
**Deliverables:** [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md), [`QUILL_OPTION_RESULT_DESIGN.md`](QUILL_OPTION_RESULT_DESIGN.md), [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md)

---

## 1. Executive Summary

Phase 10A investigated the actual Quill compiler (`HEAD e1515c8`, 0 external deps, ~7.3 kLOC Rust + ~2.3 kLOC C runtime/header, 0 open Mission 01/Phase 9 bugs) and produced an implementation-ready blueprint for **Typed HIR**, **`Option[T]`**, **`Result[T, E]`**, and the **`?` propagation operator**.

Core outcome: **Select Alternative B (Dedicated 4-Pass Typed HIR)** as the sole canonical input to C11 codegen, paired with **unified `MonoAdt` tagged structs** (`int64_t tag`, zero heap allocation), a **1-byte `QUnit` C type**, **function-body `InferVarId` unification with strict equality + two-pass LUB widening**, **postfix `?` with total-postcondition `ensures`**, and **non-destructive temporary cleanup + Two-Phase sequence evaluation**.

No source files under `src/`, `runtime/`, `tests/`, `scripts/`, or `bench/` were modified. Historical benchmark artifacts `bench/suite/results/baseline.json` and `bench/suite/results/phase9.json` are untouched. FerrumLuang and unrelated projects are untouched.

---

## 2. Key Architectural Decisions & Rejected Alternatives

| Area | Selected Design | Rejected Alternative(s) | Primary Reason |
| --- | --- | --- | --- |
| Intermediate representation | **B: Dedicated 4-pass Typed HIR** (arena `Vec`s, $O(1)$ Drop) | A (AST + side tables); C (HIR + CFG/SSA MIR) | A keeps ambiguities/duplication; C is premature while C11 `-O3 -flto` already beats Rust/Go on core workloads |
| Mono registry ordering | **Pass 4** (after Pass 3 typechecking) | Pass 2 (before body inference) | Body expressions like `let x = Some(42);` only exist after Pass 3 |
| Type inference | **Bidirectional + local `InferVarId`**, strict `unify`, two-pass LUB `IntToFloat` | Bottom-up only; widening inside `unify` | Unlocks `Map.new()` without annotation, `[None, Some(1)]`, `if c { Ok(1) } else { Err("e") }` without silent `int`/`float` bit corruption |
| `Option` / `Result` representation | **Unified `MonoAdt` (`int64_t tag`)** + `Q_G...` Polish mangling | 4 bespoke `HirExprKind` variants; forked `uint8_t tag` | Reuses layout, RC, `QArr`/`QMap` hooks, `==`/`!=`, `match`; `uint8_t` still pads to 16B on 8B-aligned payloads |
| Unit type `()` in C11 | **`QUnit` (`struct { uint8_t _0; }`)** internally; `void` only at `extern fn`/`main` | Keeping `QT::Unit -> void` + `E105`/`E319` | Fixes ISO C11 §6.7.2.1 empty unions, enables `Result[(), str]` / `Option[()]`, future-proofs Phase 11 generics |
| Niche optimization | **Deferred to Phase 11+** (transitive `extern fn` ban keeps ABI free) | Immediate `NULL`-pointer niche for `QStr`/`QArr*` | Single-level only (`Option[Option[str]]` still needs tag); wait for `option_container` benchmark data |
| Constructor syntax | `Some(v)`, `None`, `Ok(v)`, `Err(e)` & `Option.Some`/`Result.Ok` | `Option[int].None` / `Result[int, str].Ok(x)` in expressions | `[T]` in expressions collides with indexing and creates an undecidable `f[T](x)` vs `f[i](x)` bomb in Phase 11 |
| `?` error conversion | Exact `E == E` (no `From`/`Try` traits yet) | Speculative `Try`/`From` trait machinery | Keeps Phase 10B focused; reflexive `impl From[E] for E` in Phase 11 is strictly backwards-compatible |
| `?` + `ensures` | **Total postcondition** (`ensures` runs on `?` early return; gated `__q_ret_epilogue:` / inline fallback) | Skipping `ensures` on `Err`/`None` | Preserves exact equivalence with `match e { Ok(v) => v, Err(err) => return Err(err) }` |
| `main` / `test_*` returning `Result` | Validate & handle `Result[(), str]` / `Result[int, str]` (stderr + drop + exit 1) | Silently discard return value | Current `main` wrapper (`mod.rs:996-1000`) & `test_source_for` (`main.rs:588-600`) would silently exit `0` and leak `Err` |
| `eq` vs `hash` | Split `is_equatable` (allows `float`) from `is_hashable` (forbids `float` at all depths) | Single `is_hashable` check | Prevents `NaN` corrupting `QMap` while allowing `Option[float] == Option[float]` |

---

## 3. Performance & Memory Implications

All historical measurements below come verbatim from untouched `bench/suite/results/baseline.json` and `bench/suite/results/phase9.json` (2 warmups + 7 interleaved rounds, GCC 16.2.1 `-O3 -DNDEBUG -flto` for Quill, 100% stdout parity across all 5 languages):

| Workload | Quill Baseline | Quill Phase 9 | C (`gcc -O3`) | C++ (`g++ -O3`) | Rust (`rustc -O`) | Go (`go 1.27.4`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `startup` | 0.294 ms | **0.288 ms** | 0.290 ms | 0.725 ms | 0.377 ms | 0.740 ms |
| `scalar` | 183.930 ms | **183.821 ms** | 168.621 ms | 168.950 ms | 173.020 ms | 161.407 ms |
| `mem_rc` | 2.455 ms | **2.441 ms** | 12.869 ms | 8.265 ms | 5.688 ms | 2.679 ms |
| `containers` | 49.201 ms | **21.806 ms** | 8.132 ms | 10.125 ms | 38.273 ms | 37.525 ms |
| `str_ops` | 5.281 ms | **1.976 ms** | 1.606 ms | 2.597 ms | 1.219 ms | 1.865 ms |
| `json_rt` | 14.458 ms | **13.122 ms** | 7.456 ms | 6.588 ms | 8.200 ms | 52.000 ms |

*(Stress-test frontend baselines from `QUILL_TEST_MATRIX.md` §3: `large_5k` 13.2 ms, `large_15k` 36.7 ms, `large_30k` 79.3 ms; `cc` accounts for ~97% of full build time.)*

**Expected implications (no unmeasured speedup claims):**
- **Compile-time overhead:** Typed HIR adds a lightweight linear 4-pass walk inside the ~3% frontend budget. `quill check` is expected to *drop* slightly because it stops formatting the C output string, while full builds remain dominated by `cc`.
- **Compiler memory:** Flat `Vec` arenas per `HirBody` are compact and drop with $O(1)$ stack depth (safe at `MAX_NESTING_DEPTH = 512`).
- **Runtime representation:** `Option[T]` and `Result[T, E]` perform **zero heap allocation**, return in 2 registers (16B) on SysV x86-64 / AArch64 for scalar/pointer payloads, and compile `q_ret_*`/`q_drop_*` down to inline instructions under `--release` (`-O3 -flto`).
- **ABI freedom:** Transitive `extern fn` banning preserves full freedom to adopt single-level pointer niche optimization in Phase 11+ without breaking C ABI.

**New benchmarks to add in Phase 10B (Milestone M8):**
1. `result_prop` — hot-loop `?` propagation vs explicit `match` vs panic/sentinel (validates zero-allocation & LTO inlining).
2. `option_container` — `[Option[int]]` and `[Option[str]]` throughput & Peak RSS (empirical test for whether niche optimization is worthwhile).
3. `hir_check_30k` — `quill check` wall-clock time & Peak RSS on 30k LOC (measures HIR frontend cost vs 79.3 ms pre-HIR baseline).

---

## 4. Independent Architectural Reviews & Reconciliation

Four distinct roles reviewed the design independently against `<baseline-repo>` (`HEAD e1515c8`):

| Role | Model Used | Note |
| --- | --- | --- |
| Lead Architect & Coordinator | **Gemini Neon (High)** | Owned synthesis, source verification, final decisions, and docs |
| Pipeline & Integration Risk Inspector | **Gemini Helium (High)** | Independent read-only inspection of full compiler & runtime |
| Architecture Challenger *(Sonnet 5.5 review role)* | **Gemini Carbon (High)** | Sonnet 5.5 is not in the harness model roster; Carbon performed the adversarial challenge (verdict: **ITERATE**) |
| Consistency & Edge-Case Auditor *(SubQ/REA role)* | **Gemini Hydrogen (High)** | Formal corner-case, UB, RC, and parser-ambiguity audit |

### Key Disagreements & Reconciliations (Grounded in Source)

1. **`ensures` referencing function-body locals (Carbon claimed it cannot):**
   - Carbon recommended emitting a single `__q_ret_epilogue:` label unconditionally, claiming `ensures` can only reference parameters and `result`.
   - **Source verification refuted this:** `tests/memory/move_opt.quill:29` (`ensures { local.len() == 4 && result == 4 }`) and `:49` (`ensures { three(keep) && ... }`) explicitly reference function-body locals!
   - **Resolution:** Pass 4 computes `EnsuresStrategy`: `SingleEpilogue` when `ensures` references only params + `result`; `Inline` fallback when `ensures` references body locals.
2. **Mono Instantiation Registry pass ordering (initial draft had Pass 2):**
   - Carbon rightly flagged that `let x = Some(42); let y = x.ok_or("err");` creates instantiations invisible until Pass 3.
   - **Resolution:** Moved `MonoAdtTable` + `topo_visit` + `is_equatable`/`is_hashable` into **Pass 4**.
3. **Separate `HirExprKind::OptionSome`/`ResultOk` vs unified `EnumConstruct` & `uint8_t` vs `int64_t` tag:**
   - Carbon and Hydrogen both showed 4 separate HIR variants duplicate every downstream pass, and `uint8_t tag` still pads to 16B on 8B-aligned payloads.
   - **Resolution:** Unified into `MonoAdtId` + `EnumConstruct` + `int64_t tag` + injective `Q_G...` Polish mangling.
4. **`Option[int].None` expression syntax:**
   - Both Carbon and Hydrogen verified the `[T]` indexing collision and Phase-11 `f[T](x)` undecidability.
   - **Resolution:** Dropped `Option[T].None` in expression position; kept `Some`/`None`/`Ok`/`Err` and `Option.Some`/`Option.None`/`Result.Ok`/`Result.Err`.
5. **Two-Phase call evaluation vs borrowed `var` reassignment:**
   - Hydrogen caught that deferring `take()` to Phase 2 without eagerly retaining borrowed args lets `arg1` reassign `var s` or clear `arr` before Phase 2 retains `arg0`.
   - **Resolution:** Unified Two-Phase evaluation eagerly retains borrowed-and-consumed or mutation-exposed args into unmoved temps in Phase 1, then flips `moved = true` atomically in Phase 2.
6. **Codegen `QT::Str` mutation check:**
   - Both Carbon and Hydrogen spotted `scripts/mutation_check.sh:67-71` grepping the literal string `'QT::Str => Some(format!("q_str_release({});", code)),'`.
   - **Resolution:** Explicitly tracked in Phase 10B Milestone M4 + added a new `?` early-return temp-release mutation target in M6.

---

## 5. Pre-Existing Latent Bugs Discovered (Documented Only — Not Fixed in Phase 10A)

| # | Urgency | Location | Defect | Fixed in 10B |
| --- | --- | --- | --- | --- |
| 1 | **P0** | `src/codegen/mod.rs:1371-1372` | `expr_mentions_ident` calls `block_may_mutate_var` instead of checking mentions | **M0** |
| 2 | **P0** | `src/codegen/stmt.rs:121-136` | `Stmt::Break`/`Continue` never release active `self.temps` | **M0** |
| 3 | **P0** | `src/codegen/expr.rs:67,73,129,151,155` | `emit_return_value` calls destructive `flush_temps()` (`drain(..)`) | **M0** |
| 4 | **P0** | `src/codegen/stmt.rs:572-602, 657-674` | `gen_assign` misses container/old-string retain guards and double-evaluates index on `+=` | **M0 / M4** |
| 5 | **P1** | `src/codegen/expr.rs:472-491` | `ArrayRepeat` eval order mismatch (`gen_expr` vs `gen_expr_into`) & missing `count: int` check | **M3 / M4** |
| 6 | **P1** | `src/codegen/mod.rs:1133-1144` | `resolve_ty_quiet` unqualified -> `x as Foo` fails `E124`; silently erases `i32`/`u64`/`[T; N]` | **M4** |
| 7 | **P1** | `src/codegen/expr.rs:227, 752` | Global builtins hijack qualified module calls (`my_mod.len()`) | **M3** |
| 8 | **P1** | `src/codegen/mod.rs:1213` | Implicit tail `if`/`match`/block fails in `gen_fn` (`E131`/`E132`) | **M4** |
| 9 | **P1** | `src/codegen/stmt.rs:489-493` | Unit-position `if` without `else` falsely emits `E306` | **M3 / M4** |
| 10 | **P1** | `src/codegen/stmt.rs:475-485` | `else match` / `else [1]` rejected in `gen_expr_into` | **M4** |
| 11 | **P1** | `src/codegen/expr.rs:849-1017, 1560-1741` | Missing arity/type checks in builtins/stdlib/methods let invalid C reach `cc` | **M3** |
| 12 | **P1** | `src/codegen/expr.rs:116-123, 57-70` | `ensures` lacks `bool` check and is skipped on `-> ()` functions | **M3 / M4** |
| 13 | **P1** | `src/parser.rs:732-736`, `stmt.rs:861-884` | `Pat::Variant` strips enum qualifier; unchecked variant field arity & duplicate bindings | **M1 / M4** |
| 14 | **P1** | `src/parser.rs:125`, `mod.rs:770-782` | `enum Empty {}` emits illegal empty C11 `union {}` | **M2** |
| 15 | **P1** | `runtime/quill_rt.c:1284-1288` | `NaN` inside struct/enum `Map` key breaks lookup equality (`q_eq_f64`) | **M4** |
| 16 | **P2** | `src/codegen/mod.rs:938` | `extern fn f();` emits K&R prototype instead of `(void)` | **M2** |
| 17 | **P2** | `src/codegen/stmt.rs:134` vs `803` | Duplicate error code `E302` | **M4** |
| 18 | **P2** | `src/parser.rs:650-666` | Uppercase local / module alias mis-parsed as enum constructor | **M3** |
| 19 | **P2** | `src/codegen/mod.rs:1557` | `expr_param_escapes` ignores `direct` on `Cast` | **M4** |
| 20 | **P2** | `src/main.rs:1248` | `collect_refs` has silent `_ => {}` wildcard | **M0** |

---

## 6. Unresolved Questions & Go/No-Go Verdict

**Unresolved / intentionally deferred to later phases:**
1. Exact UX for `Option[T]` / `Result[T, E]` formatting in `str(x)` / `println(x)` (defer until traits/`Display` or add minimal built-in debug string later).
2. Negative count in `[val; -1]` (`ArrayRepeat`): decide in M3 whether to panic (consistent with checked sizing) or return `[]`.
3. Whether `json.parse` gains a `try_parse -> Result[Json, str]` companion in M7 or M8.

**Verdict: GO for Phase 10B.** Execute [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md) starting strictly at Milestone `M0` (pre-HIR codegen safety hardening + `QUnit`).
