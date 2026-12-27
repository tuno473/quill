# Quill — Typed HIR Architecture & Lowering Design (Phase 10A)

**Status:** Approved Architecture Blueprint (Design Only — Not Implemented)  
**Baseline commit:** `e1515c8` (`mission01-maturation`, compiler/runtime `619f306` / `d8c03ec`)  
**Companion docs:** [`QUILL_OPTION_RESULT_DESIGN.md`](QUILL_OPTION_RESULT_DESIGN.md), [`QUILL_PHASE10A_REPORT.md`](QUILL_PHASE10A_REPORT.md), [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md)

---

## 1. Current Compiler Pipeline & Diagnosed Ceiling (Code-Verified)

Quill (`Cargo.toml`, edition 2024, **0 external dependencies**, ~7.3 kLOC Rust + ~2.3 kLOC C runtime/header) currently compiles in a single fused semantic + codegen pass:

```text
source (.quill)
  -> src/main.rs::load_programs        (DFS module loader, stem identity, E020/E021)
  -> src/lexer.rs                      (UTF-8 byte lexer, Span, Tok::Question already lexed)
  -> src/parser.rs                     (Pratt parse_expr_bp, MAX_NESTING_DEPTH = 512, E012)
  -> src/ast.rs                        (untyped syntax tree, 193 LOC)
  -> src/codegen/{mod,expr,stmt}.rs    (Gen::generate: registration, types, inference,
                                        ownership/RC, borrow/move/fusion, C11 emission)
  -> cc -std=c11 (-O2 | -O3 -DNDEBUG -flto) + cached quill_rt_{obj|lto}_{cc}_{hash}.o
  -> native binary
```

### 1.1 What Exists Today vs. What Does Not

| Capability | Verified Status in `HEAD e1515c8` | Evidence |
| --- | --- | --- |
| Built-in parameterized types | `[T]` (`Ty::Array`) and `Map[K, V]` (`Ty::Map`) only | `src/parser.rs:208-249`, `src/ast.rs:24-26` |
| User generics | **Not implemented** | No type params on `struct`/`enum`/`fn` (`src/parser.rs:104-197`) |
| Traits / `impl` / user methods | **Not implemented** | `Derive::Eq` dead code (`src/ast.rs:135-137`); `QT::Named` methods emit `E169` (`src/codegen/expr.rs:1551-1554`) |
| Closures / function types | **Not implemented** | Absent from lexer, parser, AST, codegen |
| `Option[T]`, `Result[T, E]` | **Not implemented** | Absent from parser, AST, codegen, runtime |
| `?` propagation operator | **Lexed only** | `Tok::Question` at `src/lexer.rs:29, 332`; never parsed |
| `()` unit expression & pattern | **Not implemented** | `parse_primary` (`src/parser.rs:563-572`) rejects `()` with `E008`; `QT::Unit` maps to C `void` (`src/codegen/mod.rs:52`) |
| `quill ast --full` / `quill symbols` | Bypass `Gen` completely | `src/main.rs:728-770, 1019-1344` (`quill-ast/1`, `quill-symbols/1`) |
| `quill check` | Runs full C emission and discards `_src` | `src/main.rs:488-491` |

### 1.2 Duplicated Semantic Logic Currently in `src/codegen/`

Because there is no dedicated semantic pass, type rules and name resolution are duplicated across AST inspection tables and C emitters:

| Duplicated Function / Heuristic | Location | Problem |
| --- | --- | --- |
| `infer_expr` vs `gen_expr` | `src/codegen/expr.rs:161-303` vs `317-515` | Divergent bottom-up inference; misses `Map.new()`, empty `[]`, `If`/`Match`/`Block` |
| `method_ret` vs `gen_method` | `src/codegen/expr.rs:1791-1848` vs `1037-1556` | Separate hardcoded return-type table |
| `builtin_ret_type` vs `gen_builtin` | `src/codegen/expr.rs:1850-1874` vs `849-1017` | Separate table; global builtins also hijack qualified `my_mod.len()` (`expr.rs:227, 752`) |
| `stdlib_ret` vs `gen_stdlib` | `src/codegen/expr.rs:1876-1922` vs `1560-1741` | Separate table |
| `resolve_ty_quiet` vs `resolve_ty` | `src/codegen/mod.rs:1133-1144` vs `348-395` | Quiet path omits qualification (breaks `x as Foo` with `E124`) and silently erases unimplemented `i32`/`u64`/`u32`/`u8`/`f32`/`[T; N]` |
| `is_map_new` | `src/codegen/stmt.rs:942-950` | Syntactic hack tying `Map.new()` to annotated `let` (`E320`) |
| `find_fn_key` / `real_module` | `src/codegen/expr.rs:305-315, 734-740` | Repeated string-based lookup during codegen |
| `Upper.Variant` & qualifier stripping | `src/parser.rs:650-666, 732-736` | Parser guesses enum constructors from capitalization (breaks uppercase locals/module aliases) and strips `Enum.` in patterns |
| String-based AST analyses | `src/codegen/mod.rs:1243-1973` | `param_escapes_in_fn`, `block_may_mutate_var`, `block_unsafe_for_fusion`, `may_mutate`, `mentions_count_*`, `expr_is_straight_line`, `block_always_returns` lack binding IDs |

### 1.3 Errors Currently Surviving Semantic Checks and Reaching C Codegen

1. **Missing arity/type checks in `gen_builtin`** (`src/codegen/expr.rs:849-1017`): `int`, `float`, `len`, `abs`, `panic`, `read_file`, `exit`, `write_file`, `random`, and math builtins (`sqrt`, `pow`, `floor`, `ceil`, `round`, `sin`, `cos`, `tan`, `log`, `exp`) emit invalid C for wrong arity/types (e.g. `sqrt("hi")`, `write_file(1, 2)`). `pow` with >2 args silently switches return type to `int`.
2. **Missing arity/type checks in `gen_stdlib`** (`src/codegen/expr.rs:1560-1741`): `json.{bool,int,float}`, `math.{log2,log10,atan2}`, `os.{env,getenv,exit,sleep_ms}`, `time.sleep_ms`.
3. **Unchecked method args** (`src/codegen/expr.rs:1220-1309, 1403-1469, 1511-1540`): `Arr.{reserve,slice,remove,insert}`, `Map.reserve`, `Json.{get,get_or,has,at}`, `Int.{min,max,wrapping_*,saturating_*}`, `Float.fmt`.
4. **Unchecked `ensures` bool type** (`src/codegen/expr.rs:116-123`): `ensures { 42 }` emits `bool chk_N = INT64_C(42);` with no `E120` (and `ensures` is skipped completely on `-> ()` functions at `expr.rs:57-70`).
5. **Unchecked `ArrayRepeat` count type** (`src/codegen/expr.rs:472-491`, `stmt.rs:510-530`): `[1; "bad"]` emits invalid C.
6. **0-variant enum empty C11 `union {}`** (`src/parser.rs:125`, `src/codegen/mod.rs:770-782`): violates ISO C11 §6.7.2.1p8.
7. **`extern fn f();` K&R prototype** (`src/codegen/mod.rs:938`): emits `extern void f();` instead of `extern void f(void);`.
8. **`QT::Unit` mapped to C `void`** (`src/codegen/mod.rs:52`): cannot be a struct/enum field, local, or parameter, forcing `int64_t ign = 0; (void)ign;` carrier hacks (`src/codegen/stmt.rs:51, 78, 102, 905`).

### 1.4 Implicit Codegen Invariants Broken by Lifting `E130`–`E132` and Adding `?`

Existing C11 codegen silently assumes that *expressions never exit early and never reassign local variables*. Lifting `E130`–`E132` (`Block`/`If`/`Match` as general expressions) and adding mid-expression `?` breaks four concrete invariants:

1. **Destructive `self.flush_temps()` on early exit (`src/codegen/expr.rs:67, 73, 129, 151, 155` → `src/codegen/mod.rs:562-575`)**: `emit_return_value` calls `flush_temps()` which runs `self.temps.drain(..)`. On `foo(make_str(), bar()?)` or `foo(make_str(), if c { return Ok(0) } else { 1 })`, the early-return branch drains `temps[0]` at *compile time*, causing either a compiler panic (`self.temps[0].moved = true` index OOB at `mod.rs:548`) or an LSan leak on the non-returning path. The same bug affects `gen_block_into`, `gen_expr_into`, and `gen_match` (`stmt.rs:459, 483, 508, 516, 538, 543, 810, 910, 923, 926`).
2. **`Stmt::Break` / `Stmt::Continue` leak active temporaries (`src/codegen/stmt.rs:121-136`)**: Both emit `emit_releases_above(mark)` (scopes only) and never release `self.temps` created inside the loop expression.
3. **`stmt_may_mutate` and `borrow_root_is_local` assume expressions cannot reassign `var` locals (`src/codegen/mod.rs:1956`, `src/codegen/expr.rs:669-676`)**: `Stmt::Assign { value, .. } => may_mutate(value)` returns `false` for `{ s = "x"; "y" }`. `borrow_root_is_local` skips retaining borrowed `var` locals (and fields rooted at `var`), causing ASan heap-use-after-free when a later `Block`/`If`/`Match` argument reassigns the variable.
4. **Unregistered `Stmt::Let` destination slot (`src/codegen/stmt.rs:57-67, 502-509`)**: `v_xs` is declared and populated via `gen_expr_into` (`v_xs = q_arr_new(...)`) *before* being pushed to `self.scopes`. If an element expression triggers `?` (e.g., `let xs = [make_str(), fail()?];`), `v_xs` and all already-pushed elements leak.

---

## 2. Architectural Alternatives Evaluated

| Criterion | A: AST + Side Tables | B: Dedicated Typed HIR (**Selected**) | C: HIR + CFG/SSA MIR |
| --- | --- | --- | --- |
| Syntactic ambiguity removal | **Poor** — keeps `MethodCall` for module calls, `Field` for unit enum variants, `Map.new()` hack, stripped `Pat::Variant` | **Complete** — distinct resolved nodes (`FnCall`, `BuiltinCall`, `StdlibCall`, `MethodCall`, `EnumConstruct`, `MapNew`) | Complete |
| Invalid-state prevention | **Weak** — `Option<Ty>` unwraps everywhere; codegen still inspects unresolved strings | **Strong** — immutable, error-free `HirProgram` with zero `Infer`/`Error` types and dense `LocalId`/`TyId` | Strongest (CFG explicit) |
| Duplicated type/dispatch logic | Partially reduced | **Eliminated** — single source of truth; deletes `infer_expr`, `method_ret`, `builtin_ret_type`, `stdlib_ret`, `resolve_ty_quiet` | Eliminated |
| `quill ast --full` / `symbols` impact | Risks polluting `quill-ast/1` | **Zero breakage** — AST stays pure syntax | Zero breakage |
| `quill check` speed | Unchanged (still coupled) | **Faster** — stops after Pass 4 without emitting C string | Slightly slower (MIR lowering) |
| Implementation cost & risk | Low short-term, high long-term churn | **Moderate** — ~1.5–2 kLOC new `src/hir/`, shrinks `src/codegen/` ~50% | **High** — full CFG/SSA builder, verifier, dominance, Perceus |
| Runtime performance vs C11 | Same | **Same** (C11 `-O3 -flto` already beats Rust/Go on `startup`, `mem_rc`, `containers`, 7/8 `map_ops`) | Only justified if global RC elimination beats LTO |
| Phase 11 (generics/traits/closures) | Fragile rewrite required | **Natural extension** — `TyKind::Param`, `CallableCtx` stack, `MonoAdtTable` already designed in | Overbuilt before generics exist |
| External dependencies | 0 | **0** | 0 (high maintenance) |

**Decision: Select Alternative B (Dedicated Typed HIR).** Typed HIR becomes the **sole canonical input** to `src/codegen/`. Alternative C (SSA MIR) is deferred to Phase 12+ until profiling demonstrates interprocedural RC optimizations that C11 + GCC/Clang LTO cannot express.

---

## 3. Compilation Pipeline & 4-Pass HIR Architecture

```text
source (.quill)
  -> Lexer (src/lexer.rs)
  -> Parser (src/parser.rs)              [adds Ty::Named{name,args,span}, ExprKind::Unit,
                                          ExprKind::Try, Pat::Unit, Pat::Variant{qualifier,..}]
  -> AST (src/ast.rs)                    [pure syntax; serves quill fmt, ast --full, symbols]
  -> HIR Lowering & Sema (src/hir/)
       Pass 1: Module & Item Collection          (ids, E022/E023/E024/E028/E029)
       Pass 2: Signature & Header Resolution     (TyInterner, E025-E027, E101/E104/E106,
                                                  transitive extern fn check, fn main validation)
       Pass 3: Bidirectional Check + Unification (CallableCtx stack, InferVarId, strict unify,
               & HIR Expression Lowering          two-pass LUB IntToFloat, zonk/finalize)
       Pass 4: Whole-Program Mono & Analysis     (MonoAdtTable, topo_visit, is_equatable vs
                                                  is_hashable, match exhaustiveness E187,
                                                  duplicate pat bindings E317, definite return E145,
                                                  LocalId-based borrow / move / fusion plans)
  -> verify_hir(&HirProgram)             [debug assertion / hard compiler-invariant gate]
  -> [HARD ERROR GATE: if !errors.is_empty() -> emit diagnostics & stop]
     ├── quill check                     [exits 0 here; zero C emitted!]
     └── C11 Codegen (src/codegen/)      [pure mechanical lowering of HirProgram + QUnit]
           -> cc -std=c11 (-O2 | -O3 -DNDEBUG -flto) + quill_rt_{obj|lto}_{cc}_{hash}.o
```

### Pass 1 — Module & Item Collection (`src/hir/collect.rs`)
- Assigns dense `ModuleId`, `StructId`, `EnumId`, `FnId` across all loaded modules (order-independent; handles import cycles).
- Enforces single-module uniqueness: `E022` (duplicate fn), `E023` (duplicate type), `E024` (fn/type collision), `E028` (duplicate `extern fn` export across modules).
- Reserves prelude names (`Option`, `Result`, `Some`, `None`, `Ok`, `Err`) — declaring user types/fns/bindings shadowing them emits `E029`.
- Builds per-module import alias tables (`alias -> ModuleId`).

### Pass 2 — Signature & Nominal Header Resolution (`src/hir/resolve.rs`)
- Resolves struct field types, enum variant payload types, and `fn` param/return types into interned `TyId`s (via `TyInterner`).
- Checks `E025`/`E026`/`E027` (duplicate fields/variants/params), `E101` (unknown type), `E104` (ambiguous type), `E106` (unimplemented fixed-width types / `[T; N]`).
- Rejects 0-variant user enums (`E029` / `E030`) or ensures non-empty C11 layout (no empty `union {}`).
- **Transitive `extern fn` check**: rejects `extern fn` signatures whose param or return types *directly or transitively* (through struct fields or enum variants) contain `Option` or `Result`, preserving full ABI freedom for future niche optimization.
- **Entry-point validation**: checks `fn main` has 0 params and return type in `{ (), int, Result[(), str], Result[int, str] }`.
- Fixes `extern fn f();` prototype generation to emit `(void)`.

### Pass 3 — Bidirectional Checking, Local Unification & HIR Lowering (`src/hir/check.rs`)
- Runs per function body with a **`CallableCtx` stack** (`Vec<CallableCtx { ret_ty: TyId, in_contract: bool }>`), ready for Phase 11 closures without refactoring Pass 3.
- Combines **top-down expected-type checking** (`check_expr(expr, expected)`) with **function-body-scoped Hindley-Milner unification variables** (`InferVarId`, union-find table + occurs check).
  - Unlocks:
    - `var m = Map.new(); m.set("a", 1);` (no annotation required!)
    - `var xs = []; xs.push("hi");`
    - `let xs = [None, Some(1)];`
    - `let r = if c { Ok(1) } else { Err("e") };`
    - `let r: Result[int, str] = None.ok_or("err");`
    - `var x = None; x = Some(1);`
- **The Golden Rule for `int -> float` Widening + Unification:**
  1. **`unify(a, b)` is STRICT EQUALITY.** It never widens `int -> float`, keeping `Option[T]`, `Result[T, E]`, `[T]`, and `Map[K, V]` strictly invariant.
  2. **`HirExprKind::IntToFloat` is inserted ONLY at:**
     - **Known-target coercion sites** (`let`/`var` annotation, `return`, call arguments, struct/enum/`Some`/`Ok`/`Err` payloads when expected type is already resolved to `Float`); and
     - **Two-pass join sites** (`if`/`else` branches, `match` arms, `ArrayLit` elements, numeric binary ops): first synthesize all arms/elements, compute `lub_ty` (`lub(Int, Float) = Float`, `lub(Never, T) = T`, invariant inside `Option`/`Result`/`Array`/`Map`), then wrap every arm/element with `coerce(hir_id, lub_ty)`. This guarantees `[1, 2.5]` and `[2.5, 1]` produce identical HIR and never silently reinterpret `int64_t` bits as `double`.
- **Zonk / Finalize at end of Pass 3:**
  - Substitute every `InferVarId` with its resolved `TyId`.
  - If a `Try` (`?`) expression sits in a **discarded statement position** (`Err("boom")?;` / `None?;`), default its statically unreachable unwrapped payload `T` to `Unit` (`()`).
  - Every other remaining unbound `InferVarId` emits a targeted diagnostic (`E180`/`E181`/`E300`/`E320`) pointing at the constructor span.
  - **Hard invariant: zero `TyKind::Infer` survive Pass 3.**
- Checks `requires` and `ensures` clauses as `bool` (with `result: ret_ty` in scope inside `ensures`, and `in_contract = true` forbidding `?` with `E185`). Also enforces `ensures` on `-> ()` functions.
- Checks exact arity and argument types for all builtins, stdlib functions, and methods (eliminating all unchecked-C-emission bugs listed in §1.3).

### Pass 4 — Whole-Program Mono Instantiation, Validation & Optimization Analysis (`src/hir/{mono,exhaust,analysis}.rs`)
- Runs **after** Pass 3 so all instantiations synthesized inside function bodies (e.g., `let x = Some(42); let y = x.ok_or("err");`) are visible!
- **Unified `MonoAdtTable`**: registers every user enum and every concrete `Option[T]`/`Result[T, E]` instantiation as a `MonoAdtId`. Assigns prefix-free, injective Polish C names prefixed with `Q_G` (impossible to collide with digit-prefixed user names `Q_<modlen>_<mod>_<name>`):
  - `i` = `int`, `f` = `float`, `b` = `bool`, `s` = `str`, `u` = `()`, `j` = `Json`
  - `O<T>` = `Option[T]`
  - `R<T><E>` = `Result[T, E]`
  - `A<T>` = `[T]`
  - `M<K><V>` = `Map[K, V]`
  - `N<mlen>_<mod>_<nlen>_<name>_` = user struct/enum
  - Note: For deeply nested generics exceeding a readability threshold (e.g. >120 chars), deterministically append a stable `MonoAdtId` suffix (`Q_G_<id>`) to avoid $O(2^d)$ C identifier blowup.
- **By-value cycle detection (`topo_visit`)**: visits **user structs/enums BEFORE mono instantiations** so `struct Node { next: Option[Node] }` attributes `E102` directly to `struct Node`'s span (not `Option[Node]` at line 1 col 1). `Array(TyId)` (`QArr*`) and `Map(TyId, TyId)` (`QMap*`) do **not** add edges, so `struct Node { next: [Option[Node]] }` is accepted.
- **Split `is_equatable` vs `is_hashable`**:
  - `is_equatable(ty)`: `Int`, `Float`, `Bool`, `Str`, `Unit`, and structs/enums/`Option`/`Result` whose fields are all equatable. Used by `==`/`!=` and `Arr.contains`/`index_of`.
  - `is_hashable(ty)`: `Int`, `Bool`, `Str`, `Unit`, and structs/enums/`Option`/`Result` whose fields are all hashable — **excludes `Float` at all depths** (eliminating the `NaN` `QMap` slot-corruption hazard where `q_hash_f64` hashes NaN while `q_eq_f64(NaN, NaN)` is `false`).
  - Only emits `q_hash_elem_*` / `q_eq_elem_*` when justified (`is_hashable` / `is_equatable`).
- **Static `match` exhaustiveness (`E187`)**:
  - Maranget-style usefulness/coverage check over recursive `HirPat`.
  - Guarded arms (`arm.guard.is_some()`) contribute **zero** coverage.
  - Rejects duplicate binding names within a single pattern (`E317`, e.g., `Op.Add(x, x)`).
  - Handles `TyKind::Never` (vacuously exhaustive) and `Pat::Unit`.
  - Verified against existing `tests/`, `examples/`, and `bench/` (all existing `match` expressions are already exhaustive).
- **Definite-return checking (`E145`)**: propagates `TyKind::Never` through blocks, `if`/`else`, `match`, and unconditional `loop` without reachable `break`.
- **`LocalId`-based analyses** (replacing every string heuristic in `src/codegen/mod.rs`):
  - `FnSig.borrow: Vec<bool>` (escape analysis over `LocalId`; handles `unwrap_or` arg 0 and `ok_or` arg 0 as escaping, matching `Map.get_or`).
  - `MovePlan` (per-statement last-use move candidates over `LocalId`; excludes any `LocalId` referenced in `ensures`; marks `Try`, `If`, `Match`, `Block`, `&&`, `||` as non-straight-line).
  - `FusionPlan` (`if m.has(k) { ... m[k] ... }` using resolved `LocalId`s; rejects any body containing `Return` or `Try`).
  - `EnsuresStrategy` (`SingleEpilogue` when `ensures` references only params + `result`, `Inline` when `ensures` references function-body locals such as `tests/memory/move_opt.quill:29, 49`).

---

## 4. Proposed Typed HIR Data Structures

All expression, statement, and pattern nodes live in flat `Vec` arenas per function body (`HirBody`). This guarantees **$O(1)$ stack depth on Rust `Drop`**, protecting debug `cargo test` at `MAX_NESTING_DEPTH = 512`.

```rust
// src/hir/mod.rs (illustrative blueprint)

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct ModuleId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct FnId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct StructId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct EnumId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct MonoAdtId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct LocalId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct TyId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct ExprId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct StmtId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct PatId(pub u32);
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)] pub struct InferVarId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyKind {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    Json,
    Array(TyId),
    Map(TyId, TyId),
    Option(TyId),
    Result(TyId, TyId),
    Struct(StructId),
    Enum(EnumId),
    Never,
    /// Reserved for Phase 11 user generics (unused in Phase 10B).
    #[allow(dead_code)]
    Param(u32),
    /// Exists ONLY during Pass 3. Forbidden after zonk/finalize.
    Infer(InferVarId),
    /// Poison type for error recovery during checking; never reaches codegen.
    Error,
}

pub struct HirProgram {
    pub types: TyInterner,
    pub modules: Vec<HirModule>,
    pub structs: Vec<HirStruct>,
    pub enums: Vec<HirEnum>,
    pub mono_adts: Vec<MonoAdt>, // unified user enums + concrete Option/Result
    pub fns: Vec<HirFn>,
    pub main_fn: Option<FnId>,
    pub main_kind: MainKind,     // Unit | Int | ResultUnitStr | ResultIntStr
}

pub struct HirFn {
    pub id: FnId,
    pub module: ModuleId,
    pub name: String,
    pub c_name: String,          // injective qf_{len}_{mod}_{name} or extern symbol
    pub export: bool,
    pub params: Vec<LocalId>,
    pub ret: TyId,
    pub borrow: Vec<bool>,       // computed in Pass 4
    pub ensures_strategy: EnsuresStrategy, // None | SingleEpilogue | Inline
    pub body: Option<HirBody>,   // None for extern declarations
    pub requires: Vec<ExprId>,
    pub ensures: Vec<ExprId>,    // references LocalId of params / result / (inline) locals
    pub span: Span,
}

pub struct HirBody {
    pub locals: Vec<LocalInfo>,
    pub exprs: Vec<HirExpr>,
    pub stmts: Vec<HirStmt>,
    pub pats: Vec<HirPat>,
    pub root_stmts: Vec<StmtId>,
    pub tail: Option<ExprId>,
    pub move_plan: HashMap<StmtId, Vec<LocalId>>,
    pub fusion_plan: HashMap<StmtId, FusionInfo>,
}

pub struct LocalInfo {
    pub id: LocalId,
    pub name: String,
    pub ty: TyId,
    pub mutable: bool,
    pub is_param: bool,
    pub borrowed: bool,
    pub span: Span,
}

pub struct HirExpr {
    pub kind: HirExprKind,
    pub ty: TyId,
    pub span: Span,
}

pub enum HirExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Unit,
    Local(LocalId),
    Unary { op: UnOp, expr: ExprId },
    Binary { op: BinOp, lhs: ExprId, rhs: ExprId, op_span: Span },
    /// Explicit implicit widening inserted only by Pass 3 coercion/LUB join.
    IntToFloat(ExprId),
    Cast { expr: ExprId, target: TyId, op_span: Span },
    FnCall { callee: FnId, args: Vec<ExprId> },
    BuiltinCall { op: BuiltinOp, args: Vec<ExprId> },
    StdlibCall { op: StdlibOp, args: Vec<ExprId> },
    MethodCall { recv: ExprId, op: MethodOp, args: Vec<ExprId>, name_span: Span },
    StructConstruct { struct_id: StructId, fields: Vec<(u32, ExprId)> },
    /// Unified constructor for user enums AND monomorphized Option[T] / Result[T, E].
    EnumConstruct { adt: MonoAdtId, variant_idx: u32, fields: Vec<(u32, ExprId)> },
    ArrayLit { elems: Vec<ExprId>, elem_ty: TyId },
    ArrayRepeat { value: ExprId, count: ExprId, elem_ty: TyId },
    MapNew { key_ty: TyId, val_ty: TyId },
    FieldAccess { base: ExprId, field_idx: u32 },
    Index { base: ExprId, index: ExprId },
    If { cond: ExprId, then_stmts: Vec<StmtId>, then_tail: Option<ExprId>, else_expr: Option<ExprId> },
    Match { scrutinee: ExprId, arms: Vec<HirArm> },
    Block { stmts: Vec<StmtId>, tail: Option<ExprId> },
    /// Retained explicitly so codegen can emit zero-retain owned-temp unwrapping
    /// and precise early-return RC cleanup with source span `q_span`.
    Try { expr: ExprId, kind: TryKind, q_span: Span },
}

pub enum TryKind {
    /// Option[T]? inside -> Option[U] (fieldless: the prelude Option is unique)
    Option,
    /// Result[T, E]? inside -> Result[U, E] (fieldless: checked by the verifier)
    Result,
}

pub enum HirPat {
    Wildcard,
    Unit,
    Bind(LocalId),
    Int(i64),
    Str(String),
    Bool(bool),
    /// Unified for user enums, Option[T], and Result[T, E]; supports arbitrary nesting.
    Variant { adt: MonoAdtId, variant_idx: u32, fields: Vec<(u32, PatId)> },
}
```

### 4.1 HIR Verification Rules (`verify_hir(&HirProgram)`)

Before codegen starts (always in debug builds and `cargo test`; optional flag in release):

1. Every `TyId` in `HirProgram` resolves to a concrete type: **zero `TyKind::Infer` and zero `TyKind::Error`**.
2. Every arena ID (`LocalId`, `ExprId`, `StmtId`, `PatId`, `FnId`, `MonoAdtId`, `StructId`, `EnumId`) is in bounds.
3. Every `IntToFloat(e)` has `exprs[e].ty == Int` and result `ty == Float`.
4. Every `Try` sits outside `requires`/`ensures` (`!in_contract`) and matches its enclosing function's return type (`Option`↔`Option`, `Result[_, E]`↔`Result[_, E]` with exact `E`).
5. Every `EnumConstruct` and `HirPat::Variant` has `variant_idx < adt.variants.len()` and exact field count matching the variant definition.
6. Every `FnCall`, `BuiltinCall`, `StdlibCall`, `MethodCall` has exact arity matching its callee signature.
7. Every `If` with non-`Unit` type has `else_expr.is_some()`.
8. Every `MapNew { key_ty, .. }` satisfies `is_hashable(key_ty)`.
9. No `extern fn` param or return type transitively contains `Option` or `Result`.

### 4.2 Debugging & Tooling

- Optional `--emit-hir` / `QUILL_DUMP_HIR=1` prints a readable indented text dump of `HirProgram` for compiler debugging.
- `quill ast --full` (`quill-ast/1`) and `quill symbols` (`quill-symbols/1`) continue reading pure `ast::Program` (updated cleanly for `Ty::Named { args }`, `ExprKind::Unit`, `ExprKind::Try`, `Pat::Unit`, `Pat::Variant { qualifier }`). A future `quill ast --types` can project `HirProgram` without breaking existing schemas.

---

## 5. Ownership, RC, `QUnit`, and C11 Lowering Contract

### 5.1 `QUnit` — Eliminating C `void` Hazards

Add to `runtime/quill_rt.h`:
```c
typedef struct { uint8_t _0; } QUnit;
#define Q_UNIT ((QUnit){0})
```
- `TyKind::Unit` lowers to `QUnit` **everywhere internally** (locals, params, returns, struct/enum/`Option`/`Result` fields, `[()]`, `Map[K, ()]`).
- C `void` is used **only** at `extern fn` C ABI boundaries and the generated C `main()` wrapper.
- Under GCC/Clang `-O2`/`-O3`, `QUnit` is optimized away completely.
- Eliminates ISO C11 §6.7.2.1 empty-union UB in `Option[()]` / `Result[(), ()]` and deletes all `int64_t ign = 0; (void)ign;` hacks (`src/codegen/stmt.rs:51, 78, 102, 905`).
- Lifts `E105` and `E319` for `()` in user containers/structs/enums/params.

### 5.2 Non-Destructive Temporary Cleanup

1. Replace `self.flush_temps()` in `gen_block_into`, `gen_expr_into`, `gen_match`, `Stmt::Expr`, `ArrayLit`, and `ArrayRepeat` with `let mark = self.temps.len(); ... self.flush_temps_since(mark);`.
2. Add non-mutating `emit_temp_releases_since(&mut self, mark: usize)` (mirroring `emit_return_releases(depth)` at `src/codegen/mod.rs:469`): emits release statements for every `!t.moved && !t.released` temp in `mark..` **without draining `self.temps`**.
3. `return` and `?` call `emit_temp_releases_since(0)` + `emit_return_releases(0)`.
4. `break` and `continue` track `loop_temp_mark: Vec<usize>` alongside `loop_mark` and call `emit_temp_releases_since(tmark)` + `emit_releases_above(smark)`.

### 5.3 Unified Two-Phase Sequence Evaluation & Eager Temp Registration

To prevent leaks and UAF on `foo(a, b?)`, `[a, b?]`, `S { x: a, y: b? }`, `E.Pair(a, b?)`, and `arr[0]` paired with `{ arr.clear(); }`:

1. **Fix `stmt_may_mutate`** so `Stmt::Assign` always returns `true`.
2. **Fix `expr_mentions_ident`** (`src/codegen/mod.rs:1371-1372`) to check mentions rather than calling `block_may_mutate_var`.
3. **Restrict `borrow_root_is_local`** to **immutable `let` locals** (never `var` locals, and never struct fields rooted at a `var`).
4. **Two-Phase evaluation** for calls, struct/enum construction, and array literals:
   - **Phase 1 (left-to-right):** evaluate each subexpression `e_i`. If `e_i` is borrowed (`owned: None && ty.is_owned() && !is_lit`) and either (a) `e_i` will be consumed (not a borrowed param and not a move candidate) or (b) any later `e_j` (`j > i`) may mutate or early-exit, **immediately retain `e_i` into an unmoved temp (`moved: false`)**.
   - **Phase 2 (atomic commit, after all `e_i` finish without `?`):** flip consumed temps to `moved = true`, construct/call, and hand off ownership.
5. **Eager `{0}` temp registration**: `ArrayLit`, `StructConstruct`, and `EnumConstruct` allocate/register their container/struct in `self.temps` **before** evaluating fields/elements (never writing directly into an unregistered `Stmt::Let` destination slot `v_xs`).
6. **`gen_assign` hardening**: retain container `b` when `index` or `value` may mutate `b`; materialize `index` into a single C temp on `+=`; retain `old` in `s += r` when `may_mutate(r)`.
7. **`Never` in `gen_expr_into`**: if `expr.ty == Never`, emit the expression and **skip** `dest = ...;`.
8. **`ensures` epilogue strategy**:
   - When `ensures_strategy == SingleEpilogue` (all `ensures` clauses reference only function parameters and `result`), emit **one** `__q_ret_epilogue:` label per function; every `return` and `?` releases inner scopes `>= 2` and temps, assigns `__q_ret_val`, and `goto __q_ret_epilogue;`.
   - When `ensures_strategy == Inline` (`ensures` references function-body locals, as verified in `tests/memory/move_opt.quill:29, 49`), emit `ensures` checks inline before releasing locals.

> **Post-M6 P0–P2 remediation note (2026-12-23, implemented in the default `hir_gen.rs` backend):** the plan above targets the legacy backend (`src/codegen/{mod,expr,stmt}.rs`, untouched). In the default backend the unified model is:
> 1. **Strict left-to-right evaluation** at source encounter via `materialize_value` (owned locals retained into registered temps; non-owned non-atoms copied into `_mv_N` C locals; atoms skipped) applied to function/builtin/stdlib/method arguments (eager defaults included), non-short-circuit binary operands, `ArrayRepeat` value then count (single evaluation, M-2), `ForRange` `from` before `to`, and index reads (base then index). `&&`/`||` keep short-circuit. `?` failure happens after all earlier subexpressions ran and releases pending temps (`emit_temp_releases_since(0)`).
> 2. **Assignment places captured before the RHS:** owned base/key retained into registered snapshot temps, non-owned components copied; the write goes through the snapshot (captured old container/key) even if the RHS rebinds the base; compound ops read the old value before the RHS; `str +=` retains the old value so `q_str_append` copies; simple field assignment re-resolves the root local at write time.
> 3. **`ensures` valid zeros (`H-3`):** hoisted root `let` locals referenced by `ensures` are initialized at entry to canonical valid zeros (`q_empty_str`, hooked empty `QArr`/`QMap`, `q_json_nullv`, recursive struct zeros, ADT tag 0 + variant-0 payload); `zero_expr` stays inert for scratch/tag-disciplined slots; hoisted `Let` releases the old zero before overwrite; no-tail fallthrough returns use `valid_zero_expr`. Verifier rule: `ensures` may read only params, the result binding, root `let`/`var` locals, or clause-internal binders (match pattern / nested `let` inside the clause).
> Details, invariants and verification evidence: [`QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md`](QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md); semantics summary in [`MEMORY_MODEL.md`](MEMORY_MODEL.md) §6.1–6.3.

---

## 6. Representative Typed HIR Examples (10 Constructs)

### 6.1 Integer Arithmetic & Implicit Widening (`1 + 2.5`)
```quill
let a = x + y * 2;
let b = 1 + 2.5;
```
```text
Stmt::Let(L0: int,   Bin(Add, Local(x), Bin(Mul, Local(y), Int(2))))
Stmt::Let(L1: float, Bin(Add, IntToFloat(Int(1)), Float(2.5)))
```
C11: `q_add_i(v_x, q_mul_i(v_y, INT64_C(2), line), line)` and `((double)(INT64_C(1)) + 2.5)`.

### 6.2 Variable Access & Shadowing
```quill
let x = 1;
let x = x + 2;
```
```text
Stmt::Let(L0: int, Int(1))
Stmt::Let(L1: int, Bin(Add, Local(L0), Int(2)))
```
Shadowing produces distinct `LocalId`s; codegen never looks up variables by string name.

### 6.3 Function Calls (User + Module + Borrowed Param)
```quill
import helper;
fn total(s: str) -> int { return helper.measure(s) + s.len(); }
```
```text
FnCall { callee: FnId(helper::measure), args: [Local(L0)] }   // borrow: [true]
MethodCall { recv: Local(L0), op: MethodOp::StrLen, args: [] }
```
No `gen_method` -> `gen_call` re-dispatch; no global builtin hijacking of `helper.len()`.

### 6.4 Generic Function Calls (Phase 10B Prelude vs. Phase 11 User Generics)
```quill
// Phase 10B (no annotation on Map.new; local InferVar resolved by m.set):
var m = Map.new();
m.set("k", Some(42));
let r: Result[int, str] = m["k"].ok_or("missing");

// Phase 11 (forward-compatible reserved TyKind::Param(0)):
fn id[T](x: T) -> T { return x; }
```
Phase 10B HIR:
```text
Stmt::Let(L0: Map[str, Option[int]], MapNew { key_ty: Str, val_ty: Option(Int) })
MethodCall { recv: Local(L0), op: MethodOp::MapSet, args: [Str("k"), EnumConstruct(MonoAdt(Option[int]), Some=1, [(0, Int(42))])] }
MethodCall { recv: Index(Local(L0), Str("k")), op: MethodOp::OptOkOr, args: [Str("missing")] } : Result[int, str]
```

### 6.5 Struct Construction & Field Access
```quill
let p = Point { y: 4, x: 3 };
let n = p.x;
```
```text
Stmt::Let(L0: Struct(Point), StructConstruct { struct_id: Point, fields: [(1, Int(4)), (0, Int(3))] })
Stmt::Let(L1: int, FieldAccess { base: Local(L0), field_idx: 0 })
```
Fields keep source evaluation order (`y` before `x`) while resolving to canonical numeric indices.

### 6.6 Enum Construction & Nested Pattern Matching
```quill
let o: Option[Option[int]] = Some(Some(7));
let v = match o {
    Some(Some(x)) => x,
    Some(None) => 0,
    None => -1,
};
```
```text
EnumConstruct { adt: Mono(OptOptInt), variant_idx: 1, fields: [(0, EnumConstruct { adt: Mono(OptInt), variant_idx: 1, fields: [(0, Int(7))] })] }
Match {
  scrutinee: Local(L0),
  arms: [
    Variant(OptOptInt, 1, [Variant(OptInt, 1, [Bind(L2: int)])]) => Local(L2),
    Variant(OptOptInt, 1, [Variant(OptInt, 0, [])])               => Int(0),
    Variant(OptOptInt, 0, [])                                     => Int(-1),
  ]
} // Pass 4 proves exhaustive!
```

### 6.7 Method Calls (`trim`, `get_or`, `unwrap_or`)
```quill
let t = s.trim();
let d = opt.unwrap_or("fallback");
```
```text
MethodCall { recv: Local(L0), op: MethodOp::StrTrim, args: [] } : Str
MethodCall { recv: Local(L1), op: MethodOp::OptUnwrapOr, args: [Str("fallback")] } : Str
```
`MethodOp` encodes exact receiver ownership and argument escape flags (no string `method_is_read_only`).

### 6.8 Conditional Expressions (General Position & Two-Pass LUB)
```quill
let n = add(1, if c { 2 } else { 3 });
let f = if c { 1 } else { 2.5 };
```
```text
FnCall { callee: add, args: [Int(1), If { cond: Local(c), then: Int(2), else: Int(3) } : Int] }
Stmt::Let(L1: float, If { cond: Local(c), then: IntToFloat(Int(1)), else: Float(2.5) } : Float)
```
`E130`–`E132` lifted cleanly; `IntToFloat` guaranteed on branch 0 regardless of order.

### 6.9 Loops & Early Returns
```quill
for i in 0..n {
    if check(make_str(), i) { break; }
}
```
```text
Stmt::ForRange { local: L1(int), lo: Int(0), hi: Local(n), inclusive: false, body: [
  Stmt::If { cond: FnCall(check, [MethodCall(...), Local(L1)]), then: [Stmt::Break] }
] }
```
C11 lowers `break;` with `emit_temp_releases_since(loop_temp_mark); emit_releases_above(loop_mark); break;`.

### 6.10 Error-Producing Operations (`?` Inside Multi-Argument Call)
```quill
fn combine(a: str, b: int) -> Result[int, str] {
    return Ok(use_both(make_str(), parse(a)?) + b);
}
```
```text
Try {
  expr: FnCall(parse, [Local(L0: str)]) : Result[int, str],
  kind: TryKind::Result,
  q_span: ...,
} : int
```
C11 Two-Phase lowering retains/registers `make_str()` in `t_0` (`moved = false`) *before* evaluating `parse(a)?`. If `parse(a)` returns `Err`, `emit_temp_releases_since(0)` releases `t_0`, releases live locals, runs `ensures` (via `__q_ret_epilogue:` if applicable), and returns `Err(err)`. If `Ok`, Phase 2 marks `t_0.moved = true` and calls `use_both(t_0, unwrapped)`.

---

## 7. How Typed HIR Eliminates Duplication & Invalid States

| Current Problem / Bug Class | Structural Prevention in Typed HIR |
| --- | --- |
| `infer_expr` / `method_ret` / `stdlib_ret` / `builtin_ret_type` drift | Deleted; single `check_expr` produces canonical `HirExpr.ty` |
| Unchecked arity/types reaching `cc` | `BuiltinOp`/`StdlibOp`/`MethodOp` validated in Pass 3 + `verify_hir` |
| `my_mod.len()` hijacked by global `len` | Pass 3 resolves `module.name` before global builtins |
| `x as Foo` failing due to unqualified `resolve_ty_quiet` | `resolve_ty_quiet` deleted; `TyInterner` is always qualified |
| `E130`–`E132` (`if`/`match`/`block` restricted to `let`/`return`) | `If`/`Match`/`Block` are first-class HIR expressions lowered with scoped temps |
| `Map.new()` annotation-only hack (`E320`) | Function-body `InferVarId`s resolved by subsequent `m.set(...)` |
| String-based shadowing bugs in fusion/move/borrow | `LocalId` uniquely identifies every binding |
| `NaN` corrupting `QMap` keys | `is_hashable` separated from `is_equatable` (forbids `float` at all depths) |
| Empty C11 union / `void` field errors | `QUnit` (1-byte struct) replaces `void` internally everywhere |
| Uncaught non-exhaustive `match` panics at runtime | Pass 4 static exhaustiveness (`E187`) |
| `flush_temps()` ICE/leak on mid-expression `?` | Non-destructive `emit_temp_releases_since` + Two-Phase evaluation |
