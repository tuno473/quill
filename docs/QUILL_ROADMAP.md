# Quill Maturation Roadmap (Mission 01)

Prioritized from P0 (critical safety/soundness) through P5 (optional experimental research). Historical phases 1–8 are archived in [`ROADMAP.md`](ROADMAP.md).

---

## P0 — Critical Safety & Soundness (Essential — Executing Now)

### P0.1 — Scoped Temporary Flushing (`BUG-01`)
- **Problem:** `&&`/`||` and `gen_bool` call global `flush_temps()`, causing ASan UAF and LSan leaks on outer temporaries.
- **Root cause:** `Gen::temps` has no mark/drain boundary.
- **Proposed solution:** Add `flush_temps_since(mark)` in `src/codegen/mod.rs`; use in `gen_binary` (`&&`/`||`, also checking `lv.ty == QT::Bool`) and `gen_bool`.
- **Dependencies:** None.
- **Expected benefits:** Eliminates a class of silent UAF/leak bugs in expressions with short-circuit logic.
- **Risks:** Low; must preserve release order (LIFO) for inner temps.
- **Validation criteria:** ASan+UBSan+LSan clean on `tests/memory/short_circuit.quill` (GCC & Clang).
- **Complexity:** Small.

### P0.2 — Runtime UB/Memory Hardening & Immortal Static String Literals (`BUG-02`, `BUG-11`, `q_mul_checked`, `q_read_file`)
- **Problem:** `q_arr_remove_raw(-1)` heap-buffer-overflow; `q_random_i64` signed overflow UB; `q_mul_checked` UB at `a == -1`; `q_str_append` NULL/add-overflow; `q_arr_insert_raw` self-insert aliasing; `q_read_file` fails on `/proc`/pipes; literals heap-allocated at startup.
- **Root cause:** Missing index normalization, signed arithmetic in bounds/RNG, `fseek`/`ftell` assumption, runtime `malloc` for constant strings.
- **Proposed solution:** Normalize index in `q_arr_remove_raw`; use `__builtin_mul_overflow` + exact portable fallback in `q_mul_checked`; unsigned span in `q_random_i64`; copy `elem` before growing in `q_arr_insert_raw`; streaming `fread` in `q_read_file`; define `Q_RC_IMMORTAL` and emit static compile-time literal structs; add `q_str_trim_start`/`q_str_trim_end`.
- **Dependencies:** None.
- **Expected benefits:** Zero sanitizer findings across container/string/RNG/IO edge cases; zero startup literal mallocs.
- **Risks:** Medium (literal representation touches `q_str_retain`/`q_str_release` and codegen); verify with LTO and `fuzz_runtime.c`.
- **Validation criteria:** ASan+UBSan+LSan clean on `tests/memory/` and `fuzz.sh`, mutation checks 7/7 pass.
- **Complexity:** Medium.

### P0.3 — Definite-Return Checking, `Stmt::Return` Scope Fix & Duplicate Checks (`BUG-03`, `BUG-04`, `BUG-10`)
- **Problem:** Missing returns fall through to `NULL`; `Stmt::Return` leaks a scope frame for `if`/`match`/`block`; duplicate struct/enum/param names silently overwrite/leak.
- **Root cause:** No definite-return analysis, missing `scopes.truncate(mark)`, missing `HashSet` uniqueness checks.
- **Proposed solution:** Implement `block_always_returns`; emit `E145` on missing return and `q_panic_c` fallback; truncate scope after `Stmt::Return`; reject duplicate fields (`E025`/`E127`), variants (`E026`), and params (`E027`).
- **Dependencies:** None.
- **Expected benefits:** Eliminates NULL deref on missing returns and scope corruption/leaks.
- **Risks:** Low; verify no existing test intentionally omits a return.
- **Validation criteria:** All existing tests pass; new negative/ASan tests pass.
- **Complexity:** Small–Medium.

---

## P1 — Compiler Correctness, M1, U2 & Diagnostics (Essential — Executing Now)

### P1.1 — M1: Defined String/JSON Numeric Parsing & JSON Serializer Hardening (`BUG-05`)
- **Problem:** `q_str_to_int`/`q_str_to_float`/`qjp_value` saturate/return `inf` silently; `q_json_as_int`/`as_float` ignore errors; `q_json_stringify` emits `-nan.0`; `pretty()` is a no-op; embedded `\0` and bad surrogates mishandled.
- **Root cause:** Missing `errno = 0`/`ERANGE`/`isfinite` checks and incomplete RFC 8259 parser.
- **Proposed solution:** Harden `q_str_to_int`, `q_str_to_float`, `qjp_string`, `qjp_value`, `q_json_parse` (with `end`), `q_json_as_int`/`as_float`, and implement 2-space `pretty()` + `"null"` for non-finite floats.
- **Dependencies:** None.
- **Expected benefits:** Sound numeric parsing prerequisite for `Result[T, E]`.
- **Risks:** Low.
- **Validation criteria:** Boundary tests for `±2^63`, `±(2^63+1)`, 40 digits, `"1e400"`, `"inf"`, `"nan"`, RFC 8259 invalid numbers, and pretty JSON.
- **Complexity:** Medium.

### P1.2 — U2: Injective Mangling, Export Collision Check & Multi-File Diagnostics (`BUG-14`)
- **Problem:** `qf_{mod}__{name}` collides; duplicate `extern fn` exports silently collide; non-root `extern fn` prototypes drop module qualification; all errors blame the root file; `E020` reports line 1 col 1.
- **Root cause:** Non-injective delimiter mangling and missing `file`/`span` fields.
- **Proposed solution:** Length-prefixed mangling (`qf_{len}_{mod}_{name}`, `0_{name}` for root); `E028` for duplicate exports; use `sig.params` for prototypes; store import `Span` and `Diagnostic.file`.
- **Dependencies:** None.
- **Expected benefits:** Reliable multi-module builds and accurate diagnostics.
- **Risks:** Low.
- **Validation criteria:** `a.foo()` + root `a__foo()` both compile and run; multi-file error reports exact module path.
- **Complexity:** Small–Medium.

### P1.3 — Match, Inference, Arity/Type Checks, Structural Equality & Zero Warnings (`BUG-06`–`BUG-09`, `BUG-12`, `BUG-13`, `BUG-15`)
- **Problem:** `s += 42` C error; `match` stmt rejects `()`; `wrapping_*` and `1 + 2.5` inference failures; missing args pass `NULL`; unimplemented `u8`/`i32`/`[T; N]` silently erased; `trim_start`/`trim_end` wrong; `match` missing `Pat::Int`/`Bool` type check & `i64::MIN` warning; missing `==`/`!=` on structs/enums; 9 Cargo warnings.
- **Root cause:** Single-pass ad-hoc checks without centralized validation.
- **Proposed solution:** Fix `Stmt::Expr` `Match`/`If`/`Block`, `Pat::Int`/`Bool` checks and `i64::MIN`, `s += r` type check, `trim_start`/`trim_end`, `method_ret` for `wrapping_*`/`saturating_*`, `infer_expr` int/float promotion, `stdlib_ret("math", ...)`, arity/coerce checks across builtins/stdlib/methods, reject `i32`/`u64`/`u32`/`u8`/`f32`/`[T; N]` with `E106`, wire `==`/`!=` to `q_eq_elem_*`, retain borrowed `b` in `gen_index` when `may_mutate(index)`, eliminate all 9 warnings.
- **Dependencies:** P0.2 (`q_str_trim_start`/`end`).
- **Expected benefits:** Clean, warning-free compiler with no silent type erasure or C backend crashes on user errors.
- **Risks:** Low–Medium.
- **Validation criteria:** 0 Cargo warnings; full test suite + regression tests for every bug.
- **Complexity:** Medium.

---

## P2 — Architectural Foundation & Core Language Usability (Essential — Next)

### P2.1 — Typed HIR / Semantic Pass
- **Problem:** Duplicated inference/codegen logic blocks general expressions, closures, generics, and traits.
- **Root cause:** Single-pass architecture.
- **Proposed solution:** Introduce a compact typed HIR between `parser` and `codegen`; move type checking, bidirectional inference, definite-return, and `match` exhaustiveness into HIR.
- **Dependencies:** P0, P1.
- **Expected benefits:** Single source of truth for types; unlocks general `if`/`match`/block expressions and `Map.new()` inference.
- **Risks:** Large refactor; execute behind full regression/fuzz/mutation suite.
- **Validation criteria:** Zero behavior regressions, `E130`–`E132` lifted.
- **Complexity:** Large.
- **Design completed in Phase 10A:** [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md); execution plan in [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md) (M0–M4).

### P2.2 — `Result[T, E]`, `Option[T]` & `?` Operator
- **Problem:** Errors either panic or return sentinel values (`""`/`bool`).
- **Root cause:** No standard sum types or propagation operator.
- **Proposed solution:** Builtin `Option[T]` / `Result[T, E]` + `?` desugaring over `match`.
- **Dependencies:** P1.1 (M1), P2.1 (or P2.3 generics).
- **Expected benefits:** Ergonomic, explicit error handling.
- **Risks:** Interacts with RC release on early return.
- **Validation criteria:** ASan-clean early-return tests with owned values.
- **Complexity:** Medium.
- **Design completed in Phase 10A:** [`QUILL_OPTION_RESULT_DESIGN.md`](QUILL_OPTION_RESULT_DESIGN.md); implementation in Phase 10B M5–M7. Depends on the HIR (P2.1) rather than generics (P2.3).

### P2.3 — Generics, Traits & Closures
- **Problem:** No parametric polymorphism, user-defined methods/interfaces, or lambdas.
- **Root cause:** Not implemented yet.
- **Proposed solution:** Monomorphized generics + nominal `trait`/`impl` + closures with explicit capture ownership (RC-safe).
- **Dependencies:** P2.1.
- **Expected benefits:** Enables real stdlib collections, iterators, and reusable libraries.
- **Risks:** Compile time / C code bloat under heavy monomorphization.
- **Validation criteria:** Stress tests for generic-heavy programs & captured references under ASan.
- **Complexity:** Large.

---

## P3 — Standard Library & Tooling (Essential)

- **P3.1 — `quill.toml` manifest & path dependencies** (dependencies: P1.2; complexity: Medium).
- **P3.2 — Incremental content-hash build cache** (invalidate on imports, runtime, flags, compiler version; target: no-op build < 30 ms; complexity: Medium).
- **P3.3 — Parser error recovery & richer diagnostics** (spans/notes for LSP/AI agents; complexity: Medium).
- **P3.4 — LSP server (`quill lsp`) & `quill mcp`** (dependencies: P2.1, P3.3; complexity: Large).
- **P3.5 — Complete Unicode (`upper`/`lower`, grapheme clusters) & Windows CI** (complexity: Medium).

---

## P4 — Runtime & Performance (Essential after P1/P2)

- **P4.1 — `QMap` insertion & scan density:** **Completed in Phase 9 (`e02dd70`)** — SwissTable-style 1-byte control bytes + `Map[int, int]` fast path beat Rust `HashMap` on 7/8 operations (`insert` 79 vs 105 ms, `update` 65 vs 129 ms, `hit has+get` 61 vs 212 ms, `keys()` 9 vs 6 ms). Remaining micro-gap: `keys()` 9 vs 6 ms.
- **P4.2 — Fixed-width integer & fixed-array types** (true `u8`/`i32`/`u32`/`u64`/`f32` and `[T; N]` semantics once P2.1 HIR exists; complexity: Medium).
- **P4.3 — Zero-copy string views / small-string optimization** (optional follow-up to Phase 9 `memchr` + exact-size `join` optimizations to close the remaining `str_ops` gap: Quill 1.98 ms vs Rust 1.22 ms).

---

## P5 — Optional Experimental Research (Isolated Branches Only)

- **P5.1 — `Weak[T]` and/or trial-deletion cycle collector** (requires child-traversal hooks).
- **P5.2 — Thread-local RC + move-only transfer + explicit `Shared[T]`** (prerequisite for `spawn`, channels, TCP/UDP networking).
- **P5.3 — Arena / region allocation** for tree/compiler workloads (inspired by FL benchmark findings without forcing Rust lifetimes).
- **P5.4 — Perceus-style RC reuse / escape interprocedural analysis** (only after P2.1 HIR proves C codegen cannot express the wins).
- **P5.5 — Static verification of `requires`/`ensures` contracts** (interval/range analysis before considering SMT).
