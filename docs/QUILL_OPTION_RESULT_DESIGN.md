# Quill — `Option[T]`, `Result[T, E]` & `?` Operator Design (Phase 10A)

**Status:** Approved Architecture Blueprint (Design Only — Not Implemented)  
**Baseline commit:** `e1515c8` (`mission01-maturation`, compiler/runtime `619f306` / `d8c03ec`)  
**Prerequisite:** [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md)  
**Companion docs:** [`QUILL_PHASE10A_REPORT.md`](QUILL_PHASE10A_REPORT.md), [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md)

---

## 1. Guiding Principles

1. **Three distinct failure tiers** (never conflated):
   - **Compiler Diagnostics:** lex, parse, type, exhaustiveness, contract, and `?` errors reported at compile time with source spans (`E000`–`E399`, `--json`).
   - **Recoverable Application Errors:** `Option[T]` (absence) and `Result[T, E]` (typed failure) propagated explicitly via `?` or `match`. Zero hidden global error state; zero exceptions; zero heap allocation for error return.
   - **Unrecoverable Bugs / Contract Violations:** `panic(...)`, `assert(...)`, checked arithmetic overflow, div-zero, OOB array index, OOM, and `requires`/`ensures` failures abort cleanly via `QUILL_COLD q_panic_c(msg, line)`.
2. **Explicit over magical:** no implicit `T -> Option[T]` lifting, no implicit `Option[int] -> Option[float]` covariance, no implicit `From` conversions, no swallowing errors.
3. **Reuse existing mechanisms coherently:** concrete `Option[T]` and `Result[T, E]` instantiate through the unified `MonoAdtTable` alongside user enums (reusing `topo_visit`, `q_ret_*`, `q_drop_*`, `q_hash_elem_*`, `q_eq_elem_*`, `QArr`/`QMap` hooks, `==`/`!=`, and `match`).

---

## 2. `Option[T]` — Language & Runtime Design

### 2.1 Classification: Hybrid Prelude Built-in Generic Sum Type

```quill
// Conceptual prelude definition (built-in until Phase 11 adds user generic enums):
enum Option[T] {
    None,
    Some(T),
}
```

- **Why hybrid prelude built-in (not pure stdlib, not opaque runtime magic):** Quill has no user generics today, so a pure-stdlib enum is impossible; keeping it structurally identical to an enum (`MonoAdt`) avoids opaque runtime boxing and lets Phase 11 generalize it cleanly.
- **Reserved prelude names (`E029`):** `Option`, `Result`, `Some`, `None`, `Ok`, `Err` cannot be shadowed by user `struct`, `enum`, `fn`, or `let`/`var` bindings. This keeps bare `None` unambiguous everywhere.

### 2.2 Surface Syntax & Parser Disambiguation

- **Type syntax:** `Option[T]` parsed via general `Ty::Named { name, args, span }` (replacing hardcoded `Ty::Map` in `src/ast.rs` and `src/parser.rs:240`).
- **Expression & pattern constructors:**
  - Unqualified: `Some(expr)`, `None` (expressions and patterns).
  - Qualified: `Option.Some(expr)`, `Option.None` (expressions and patterns).
  - **Explicitly rejected:** `Option[int].None` / `Result[int, str].Ok(x)` in **expression position**. Using `[T]` in expressions collides directly with array/map indexing (`arr[MyType].field`, `Option[[int]].None`) and creates an undecidable `f[T](x)` vs `f[i](x)` grammar bomb for Phase 11 generics/closures. Use type annotations (`let x: Option[int] = None;`) or `as` (`None as Option[int]`). If inline turbofish is ever needed in Phase 11, reserve `::[T]` (`Option::[int].None`).

### 2.3 Semantics & Type Rules

- **Invariance:** `Option[T]` is **invariant** in `T`. `Option[int]` is never implicitly converted to `Option[float]` (bit-incompatible C payloads).
- **Expected-type coercion:** `let x: Option[float] = Some(1);` widens `1` to `1.0` via `HirExprKind::IntToFloat` at the `Some(_)` coercion site.
- **Two-pass join:** `let x = if c { Some(1) } else { Some(2.5) };` **fails** with `E135` because `Option` is invariant; `let x: Option[float] = if c { Some(1) } else { None };` **succeeds**.
- **Nested options:** `Option[Option[T]]` is fully supported with distinct `None`, `Some(None)`, and `Some(Some(v))` values and nested pattern matching (`Some(Some(x)) => ...`).
- **Unit payload (`Option[()]`):** Enabled by `QUnit` (`typedef struct { uint8_t _0; } QUnit;`) + `ExprKind::Unit` (`()`) + `Pat::Unit` (`()`).
- **Equality & Hashing:**
  - `==` / `!=` supported when `is_equatable(T)` (includes `float`, `str`, `int`, `bool`, `()`, and equatable structs/enums/`Option`/`Result`).
  - `Map[Option[K], V]` key hashing supported when `is_hashable(K)` (**excludes `float`** at all depths to prevent `NaN` corruption).
- **Inference for `None`:** Synthesizes `Option[?T]`. Unified by surrounding context (`let x: Option[int] = None;`, `return None;`, `[None, Some(1)]`, `var x = None; x = Some(1);`, `f(None)`). If `?T` remains unbound at end of Pass 3 (except discarded `None?;`), emit `E180: cannot infer type parameter T for None`.

### 2.4 C11 Runtime Layout & Niche Optimization Analysis

```c
// Unified MonoAdt layout (matches user enums; Q_G... Polish prefix mangling):
typedef struct Q_GOi {
    int64_t tag;            // 0 = None, 1 = Some
    union {
        char u_None[1];
        struct { int64_t f_0; } u_Some;
    } u;
} Q_GOi;
```

- **Tag width (`int64_t` vs `uint8_t`):** Every Quill payload except `bool`/`QUnit` is 8-byte aligned (`int64_t`, `double`, `QStr`, `QArr*`, `QMap*`, `QJson*`). A `uint8_t tag` still pads to 16 bytes on x86-64/AArch64. Using `int64_t tag` uniformly with user enums saves 0 bytes on 99% of types while unifying all enum codegen.
- **Zero heap allocation:** Stored and returned by value (16 bytes = 2 registers on SysV x86-64 / AArch64; hidden pointer on Win64).
- **Zero-init drop safety:** `tag == 0` is `None` (no payload), so `{0}` is a valid `None` and trivially safe under `q_drop_*`.
- **Niche optimization (evaluated and deferred to Phase 11+):**
  - Source check of `runtime/quill_rt.c` confirms `QStr`, `QArr*`, `QMap*`, and `QJson*` are never legitimately `NULL` (`q_empty_str` is immortal non-null; OOM aborts).
  - Single-level `Option[QStr]` / `Option[QArr*]` could theoretically use `NULL` as `None` (8B instead of 16B). However, `Option[Option[str]]` still needs a tag (or sentinel pointer), and C11 `NULL` niche complicates uniform `MonoAdt` layout and `q_drop_elem_*` hooks.
  - **Future-proofing:** Banning `Option`/`Result` **transitively** in `extern fn` signatures keeps the layout 100% internal so Phase 11+ can enable single-level pointer niche optimization if `option_container` benchmarks demonstrate meaningful savings.

### 2.5 Non-Closure Methods on `Option[T]`

| Method | Signature | Behavior | Receiver / Arg RC Rule |
| --- | --- | --- | --- |
| `is_some()` | `() -> bool` | `tag == 1` | Read-only borrow |
| `is_none()` | `() -> bool` | `tag == 0` | Read-only borrow |
| `unwrap()` | `() -> T` | Returns payload or panics `"called unwrap on None"` | Retain if `recv` borrowed; move if `recv` owned temp |
| `expect(msg)` | `(str) -> T` | Returns payload or panics with `msg` | Same as `unwrap()`; `msg` borrowed |
| `unwrap_or(default)` | `(T) -> T` | Returns payload or `default` | **Arg 0 escapes** (like `Map.get_or` at `mod.rs:1569`) |
| `ok_or(err)` | `(E) -> Result[T, E]` | `Some(v) -> Ok(v)`, `None -> Err(err)` | **Arg 0 escapes**; payload retained if `recv` borrowed |

*(Closure-based combinators like `map`, `and_then`, `unwrap_or_else` are deferred to Phase 11 closures.)*

---

## 3. `Result[T, E]` — Error-Handling Architecture

### 3.1 Classification & Layout

```quill
// Conceptual prelude definition:
enum Result[T, E] {
    Ok(T),
    Err(E),
}
```

```c
// Unified MonoAdt layout (Q_G... Polish prefix mangling):
typedef struct Q_GRis {
    int64_t tag;            // 0 = Ok, 1 = Err
    union {
        struct { int64_t f_0; } u_Ok;
        struct { QStr f_0; } u_Err;
    } u;
} Q_GRis;
```

- **Zero heap allocation:** 16 bytes (2 registers) for `Result[int, str]`, `Result[(), str]`, `Result[str, str]`.
- **Zero-init drop safety:** `{0}` sets `tag = 0` (`Ok`) with zeroed payload. All `q_*_release(NULL)` in `runtime/quill_rt.c` are safe no-ops (`:89-92, :512-514, :1267-1269, :1541-1543`). For nested `Result[UserStruct, E]`, `{0}` is safe as long as `q_drop_*` is never called on a partially initialized value (guaranteed by eager `{0}` temp registration).
- **Invariance & `QUnit`:** Invariant in both `T` and `E`. `Result[(), str]` and `Result[T, ()]` work cleanly via `QUnit` (`char u_Ok[1];` placeholder inside `union u`).
- **Transitive `extern fn` ban:** Neither `Result[T, E]` nor any struct/enum transitively containing it may appear in `extern fn` signatures.
- **Inference for `Ok`/`Err`:** `Ok(v)` synthesizes `Result[T, ?E]`; `Err(e)` synthesizes `Result[?T, E]`. Unbound `?T`/`?E` at end of Pass 3 emits `E181` (except discarded `Err(e)?;`).
- **Equality & Hashing:** `==`/`!=` when `is_equatable(T) && is_equatable(E)`; `Map` keys when `is_hashable(T) && is_hashable(E)`.
- **Nested results:** `Result[Result[T, E1], E2]` and `Result[Option[T], E]` work naturally via `MonoAdtTable`.

### 3.2 Non-Closure Methods on `Result[T, E]`

| Method | Signature | Behavior | Receiver / Arg RC Rule |
| --- | --- | --- | --- |
| `is_ok()` | `() -> bool` | `tag == 0` | Read-only borrow |
| `is_err()` | `() -> bool` | `tag == 1` | Read-only borrow |
| `unwrap()` | `() -> T` | Returns `Ok` payload or panics | Retain if borrowed; move if owned temp |
| `expect(msg)` | `(str) -> T` | Returns `Ok` payload or panics with `msg` | Same as `unwrap()`; `msg` borrowed |
| `unwrap_err()` | `() -> E` | Returns `Err` payload or panics | Retain if borrowed; move if owned temp |
| `unwrap_or(default)` | `(T) -> T` | Returns `Ok` payload or `default` | **Arg 0 escapes** |
| `ok()` | `() -> Option[T]` | `Ok(v) -> Some(v)`, `Err(_) -> None` | Retain if borrowed; move if owned temp |
| `err()` | `() -> Option[E]` | `Err(e) -> Some(e)`, `Ok(_) -> None` | Retain if borrowed; move if owned temp |

### 3.3 `fn main() -> Result[...]` & `quill test` Integration

Today `src/codegen/mod.rs:996-1000` discards non-`int` `main` returns and exits `0`, and `src/main.rs:588-600` discards `test_*` returns. Without updating both, returning `Err("failed")` from `main` or `test_*` would **silently exit `0` and leak the `Err` string**.

- **`fn main()`:** Allowed signatures validated in Pass 2:
  - `fn main()` -> returns `0`.
  - `fn main() -> int` -> returns exit code.
  - `fn main() -> Result[(), str]` -> on `Ok`, returns `0`; on `Err(msg)`, prints `error: <msg>\n` to `stderr`, drops `r`, returns `1`.
  - `fn main() -> Result[int, str]` -> on `Ok(code)`, returns `code`; on `Err(msg)`, prints to `stderr`, drops `r`, returns `1`.
- **`quill test`:** `test_source_for` / harness handles `fn test_*() -> Result[(), str]` by checking `tag == 1`, printing the `Err` message, dropping `r`, and panicking so the test fails loudly.

### 3.4 Additive M1 Fallible Stdlib Producers (Phase 10B Milestone M7)

Existing `runtime/quill_rt.h` already implements `q_str_to_int(s, &ok)`, `q_str_to_float(s, &ok)`, and `q_read_file(p, &ok)` (M1 hardened in `40ff29f`). To make `Result`/`Option`/`?` immediately useful **without breaking any existing code**, add non-breaking fallible methods:

| New Method / Fn | Return Type | Existing API (Preserved Unchanged) |
| --- | --- | --- |
| `str.try_to_int()` | `Result[int, str]` | `str.to_int()` (panics) |
| `str.try_to_float()` | `Result[float, str]` | `str.to_float()` (panics) |
| `fs.try_read(path)` | `Result[str, str]` | `fs.read(path)` (returns `""`) |
| `os.lookup_env(name)` | `Option[str]` | `os.env(name)` (returns `""`) |
| `Map.try_get(key)` | `Option[V]` | `Map.get(key)` (panics) |
| `Array.try_pop()` | `Option[T]` | `Array.pop()` (panics) |
| `Array.try_get(idx)` | `Option[T]` | `Array.get(idx)` (panics) |

---

## 4. The `?` Propagation Operator — Exact Semantics

### 4.1 Syntax, Precedence & AST/HIR Representation

- **Lexing:** Already lexed as `Tok::Question` (`src/lexer.rs:29, 332`).
- **Precedence & associativity:** Postfix operator in `parse_postfix_suffix` (`src/parser.rs:513-542`), same tier as `.field`, `.method()`, and `[index]`; left-associative; tighter than `as` and unary `-`/`!`.
  - `a.b()?.c[0]? as float` parses as `((((a.b())?).c)[0]?) as float`.
  - `f()??` parses as `(f()?)?`.
  - `-f()?` parses as `-(f()?)`.
  - Increments `chain_depth` and enforces `MAX_NESTING_DEPTH = 512` (`E012`).
- **AST:** `ExprKind::Try { expr: Box<Expr>, q_span: Span }`.
- **HIR:** `HirExprKind::Try { expr: ExprId, kind: TryKind, q_span: Span }`.

### 4.2 Typing & Propagation Rules

| Operand Type | Enclosing Return Type | Result Type | Allowed? |
| --- | --- | --- | --- |
| `Option[T]` | `Option[U]` | `T` | **Yes** |
| `Result[T, E1]` | `Result[U, E2]` with `E1 == E2` | `T` | **Yes** (exact `E`; no `int -> float` widening on `E`) |
| `Option[T]` | `Result[U, E]` | — | **No (`E183`)** — hint: use `.ok_or(err)?` |
| `Result[T, E]` | `Option[U]` | — | **No (`E183`)** — hint: use `.ok()?` |
| `Result[T, E1]` | `Result[U, E2]` with `E1 != E2` | — | **No (`E184`)** — incompatible error types |
| `Option[T]` / `Result[T, E]` | Non-`Option` / non-`Result` | — | **No (`E182`)** |
| Any other type | Any | — | **No (`E186`)** |
| Any `?` inside `requires` / `ensures` | Any | — | **No (`E185`)** |

- **No custom `Try` or `From` traits in Phase 10B:** Deferred to Phase 11+. Future `impl[E] From[E] for E` makes exact-`E` matching strictly backwards-compatible.
- **Discarded `Err(e)?;` / `None?;` rule:** When `?` appears directly as a discarded expression statement (`Err("x")?;`), its statically unreachable unwrapped `T` defaults to `Unit` (`()`). In value positions (`let x = Err("x")?;`), unbound `T` reports `E180`/`E181`.
- **Generic functions (Phase 11 ready):** Inside `fn f[T, E](r: Result[T, E]) -> Result[T, E]`, `?` matches `TyKind::Param(E)` against `TyKind::Param(E)` parametrically.
- **Nested propagation:** `f()??` unwraps `Result[Result[T, E], E]` or `Option[Option[T]]` cleanly inside matching return type. Chained `?` over an unresolved constructor payload (`None??`, `Err("x")??`) constrains the operand's inference variable from the enclosing return shape (`Option[?U]` / `Result[?U, E]`) before matching, and discarded forms still default an unbound payload to `()`.
- **Implementation note (M6):** `TryKind` is fieldless (`Option`/`Result`); the checker/verifier enforce operand/return shape and exact error unification. Root-scope locals are hoisted and zero-initialized at function entry so `?`/early `return` cleanup and inline `ensures` can always reference them; array/map length and read helpers are NULL-safe for not-yet-initialized aggregates.
- **Control flow & `ensures` policy:**
  - `?` does **not** count as definitely returning (`block_always_returns` = `false`).
  - `?` is **not** straight-line (`expr_is_straight_line` = `false`), preventing premature `move_candidates` consumption of sibling locals.
  - `has+get` map fusion rejects blocks containing `Try`.
  - **`ensures` runs on `?` early return** with `result` bound to the propagated `Err(e)` / `None` — preserving exact equivalence with `match e { Ok(v) => v, Err(err) => return Err(err) }` (total postcondition invariant). Uses a single `__q_ret_epilogue:` label when `ensures` mentions only params + `result`, and inline emission when `ensures` mentions function locals.

### 4.3 Desugaring & RC-Safe C11 Lowering Examples

**Quill desugaring (`Result[T, E]`):**
```quill
fn load(s: str) -> Result[int, str] {
    let n = s.try_to_int()?;
    return Ok(n + 1);
}
// Desugars semantically to:
fn load(s: str) -> Result[int, str] {
    let n = match s.try_to_int() {
        Ok(v) => v,
        Err(e) => { return Err(e); },
    };
    return Ok(n + 1);
}
```

**C11 lowering — Owned Temporary (`foo()?`) — NO branch-asymmetric `moved` flag:**
```c
Q_GRis t_1 = qf_0_foo();       // temps[1], moved = false
int64_t t_2;                   // unwrapped Ok value
if (t_1.tag == 1) {            // Err branch
    Q_GRis t_err = { .tag = 1, .u.u_Err.f_0 = q_str_retain(t_1.u.u_Err.f_0) };
    // non-destructive release of ALL active temps (including t_1) and scopes:
    emit_temp_releases_since(0);
    emit_return_releases(0);
    // (or store __q_ret_val = t_err; goto __q_ret_epilogue; if SingleEpilogue ensures)
    return t_err;
}
t_2 = t_1.u.u_Ok.f_0;          // for owned T, retain before t_1 drops (or move both branches)
// t_1 stays moved = false; released cleanly at flush_temps_since(mark)!
```

**C11 lowering — Borrowed Local / Field / Element (`r?`):**
- On `Err` branch: **retain** `r.u.u_Err.f_0` before `emit_return_releases(0)` drops `r` (prevents UAF / double-free!).
- On `Ok` branch: **retain** `r.u.u_Ok.f_0` if `T` is owned (so `r` and the unwrapped binding hold independent references!).

### 4.4 Diagnostic Catalog

| Code | Condition | Primary Span |
| --- | --- | --- |
| `E029` | Shadowing or redefining reserved prelude name (`Option`, `Result`, `Some`, `None`, `Ok`, `Err`) | Declaration / binding name |
| `E180` | Cannot infer type parameter `T` for `None` | `None` token |
| `E181` | Cannot infer missing type parameter for `Ok`/`Err` | `Ok`/`Err` token |
| `E182` | `?` used in function whose return type is not `Option` or `Result` | `?` token |
| `E183` | Cross-type propagation (`Option?` in `Result` fn or vice versa) | `?` token (hint: `.ok_or(e)?` / `.ok()?`) |
| `E184` | Incompatible error types in `Result[T, E1]?` vs `-> Result[U, E2]` | `?` token |
| `E185` | `?` used inside `requires` or `ensures` contract | `?` token |
| `E186` | `?` applied to non-`Option`/non-`Result` expression | `?` token |
| `E187` | Non-exhaustive `match` expression (guarded arms cover nothing) | `match` keyword |
| `E188` | `Option`/`Result` used directly or transitively in `extern fn` | `extern fn` signature |
| `E317` | Duplicate binding name in a single pattern (e.g. `Op.Add(x, x)`) | Duplicate ident |

*(Also resolve pre-existing duplicate `E302`: keep `E302` for `continue` outside loop, assign `E318` to uninferrable match scrutinee if ever still reachable.)*

---

## 5. Cross-Feature Compatibility Matrix

| Quill Feature | Compatibility & Integration Details |
| --- | --- |
| **Generics (Phase 11)** | `Ty::Named { name, args }` in AST and reserved `TyKind::Param(u32)` in HIR mean zero parser/AST rewrite later. `MonoAdtTable` generalizes directly to user generic enums/structs. |
| **Traits (Phase 11)** | Exact-`E` `?` becomes `From[E]` with reflexive `impl[E] From[E] for E`. `is_equatable`/`is_hashable` map naturally to `Eq`/`Hash` traits. |
| **Structs & Enums** | Unified `MonoAdt` layout (`int64_t tag`), `topo_visit` with user types first, `q_ret_*`/`q_drop_*` reused directly. |
| **Pattern Matching** | Recursive nested `HirPat` + `Pat::Unit` + static exhaustiveness (`E187`) + `E317`. All existing tests verified exhaustive. |
| **Type Inference** | Function-body `InferVarId` + strict `unify` + two-pass LUB `IntToFloat`. Zero silent bit reinterpretation. |
| **Closures (Phase 11)** | `CallableCtx` stack ensures `?` binds to innermost closure without refactoring Pass 3. |
| **Modules & Imports** | `Q_G...` Polish mangling is disjoint from user `Q_<len>_<mod>_<name>`. Prelude names reserved (`E029`). |
| **Ownership & RC** | Non-atomic RC unchanged. Borrowed `x?` retains both `Ok` and `Err`; owned `foo()?` avoids branch-asymmetric `moved`. `unwrap_or`/`ok_or` mark arg 0 escaping. |
| **Runtime Allocation** | Zero heap allocation for `Option`/`Result` itself. `QArr`/`QMap` hooks attached uniformly via `MonoAdtId`. |
| **C11 Codegen & `QUnit`** | `QUnit` eliminates `void` struct fields and empty C11 unions. `Never` skips `dest = ...;`. |
| **Checked Arith & Panics** | Completely orthogonal: checked arith panics; M1 `try_to_int`/`try_to_float` return `Result`. |
| **`scripts/mutation_check.sh`** | Must update literal string target when `QT` moves to `TyId` + add a new `?` temp-release mutation check. |
