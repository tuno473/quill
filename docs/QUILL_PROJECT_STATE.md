# Quill Project State (Mission 01 Recovery)

**Baseline commit:** `6ae6de9` (`phase8-perf`)  
**Working branch:** `mission01-maturation`  
**Audit date:** 2026-12-21  
**Last verified:** 2026-12-26 (Quill Stable hito 1: M-3/M-5/M-6/M-7 clasificados/corregidos; ver [`QUILL_STABLE_REPORT.md`](QUILL_STABLE_REPORT.md); base `f9c09d4`; validación previa [`QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md`](QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md) y auditoría [`QUILL_POST_M6_ARCHITECTURE_AUDIT.md`](QUILL_POST_M6_ARCHITECTURE_AUDIT.md))  
**External dependencies (`Cargo.toml`):** 0 (`edition = "2024"`)

Historical phase logs remain in [`AUDIT.md`](AUDIT.md), [`MEMORY_MODEL.md`](MEMORY_MODEL.md), [`COMPILER_ARCH.md`](COMPILER_ARCH.md), [`STDLIB.md`](STDLIB.md), and [`ROADMAP.md`](ROADMAP.md). This document consolidates the **current verified state** recovered directly from source inspection and empirical probes.

> **Nota de vigencia (2026-12-30):** este documento es un registro histórico de la recuperación `mission01-maturation` (base `6ae6de9`). El estado actual está en `main` (fases 13–15, con evidencia final en [`PERFORMANCE_REPORT.md`](PERFORMANCE_REPORT.md) §16): backend typed-HIR por defecto, caché de compilación incremental, LSP, guard opt-in de ciclos indirectos en `QArr`/`QMap` y pool HTTP de 64 workers. Ver [`PERFORMANCE_REPORT.md`](PERFORMANCE_REPORT.md), [`PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md) y el [`README`](../README.md); las secciones históricas no se reescriben.

---

## 1. Repository Map

| Area | Files | Lines | Responsibility |
| --- | --- | ---: | --- |
| Manifest | `Cargo.toml` | 6 | Package metadata, 0 deps |
| CLI & driver | `src/main.rs` | 1,704 | Commands, module loader, C backend invocation, `ast --full`, `symbols`, test-harness signature policy, frontend fuzz test |
| Lexer | `src/lexer.rs` | 391 | UTF-8 tokenization with `Span { start, end, line, col }`, `BigInt(u64)` |
| AST | `src/ast.rs` | 238 | `Ty`, `Expr`, `Stmt`, `Pat`, `Program`, unused `Derive`/`Item` |
| Parser | `src/parser.rs` | 854 | Pratt/recursive descent, `MAX_NESTING_DEPTH = 512`, single-error fail-fast (no recovery) |
| Formatter | `src/fmt.rs` | 170 | Token-agnostic brace-based formatter |
| Typed HIR front end | `src/hir/{mod,collect,resolve,check,mono,exhaust,analysis,verify,ty}.rs` | 14,118 | Arenas/types, Passes 1–4, independent verifiers |
| Typed HIR tests | `src/hir/{tests,check_tests,m4_tests,m5_tests,m6_tests}.rs` | 5,122 | 96 HIR Rust tests |
| Typed-HIR C11 backend (default) | `src/codegen/hir_gen.rs` | 3,691 | Default `build`/`run`/`test` backend since M4 |
| Legacy C11 backend (opt-in) | `src/codegen/{mod,expr,stmt}.rs` | 5,330 | Only with `QUILL_BACKEND=legacy`; lacks `Option`/`Result`/`?` |
| Runtime | `runtime/quill_rt.{h,c}` | 4,709 (4,393 + 316) en `b74182e` (2,290 en `mission01-maturation`) | `QStr`, `QArr`, `QMap`, `QJson` con rc atómico, IO, `fs` (incl. `write_atomic`), `os`, `time`, math helpers, `thread`, `net` TCP |
| Tests | `tests/*.quill`, `tests/memory/*.quill`, `tests/modules/*.quill`, `tests/*.c` (24 tracked files) | 3,420 | Unit, regression, ASan/UBSan/LSan memory, modules, fuzz, fallback harness |
| Scripts | `scripts/*.sh`, `scripts/gen_stress.py` | 1,299 | `validate.sh`, `check_memory.sh`, `fuzz.sh`, `mutation_check.sh`, `test_arith_panics.sh`, `test_overflow_fallback.sh`, `test_validation_scripts.sh`, `m5_main_result_probe.sh`, `stress_test.sh` |
| Benchmarks | `bench/**` (source `.quill/.c/.rs/.sh`; 98,961 tracked incl. results) | 930 source | Scalar, RC, map_ops, containers, 5-language suite |

Total Rust source (including tests): **31,618 lines** (at `15c9aef`). Total C runtime source: **2,290 lines** at `15c9aef`; **4,709 lines** at `b74182e`. Total tracked test sources: **3,420 lines**. Total tracked scripts: **1,299 lines**. (Line counts verified at HEAD `15c9aef`, 2026-12-23.)

---

## 2. Pipeline & Toolchain

```
source (.quill)
  -> lexer.rs (tokens + spans)
  -> parser.rs (AST, single-error fail-fast)
  -> hir: collect -> resolve -> check -> mono -> exhaust -> analysis
  -> verify.rs: verify_hir_post_m4 (independent; E999 on invariant break)
  -> codegen/hir_gen.rs: generate_c (default since M4)
  -> cc -std=c11 (-O2 | -O3 -DNDEBUG -flto) + cached runtime object
  -> native binary
```

`QUILL_BACKEND=legacy` routes `build`/`run`/`test` through the legacy `codegen::Gen` path (`codegen/{mod,expr,stmt}.rs`); `quill check` always uses the Typed-HIR path regardless of the variable. The legacy path does not implement `Option`/`Result`/`?`.

CLI commands: `new`, `build`, `run`, `check`, `test`, `fmt`, `ast [--full]`, `symbols`, `clean`, `version`, `help`.  
Flags: `--json`, `--full`, `--release`, `--emit-c`, `--cc <compiler>`, `--link <file|lib>`.

Git branches at recovery: `main` (`810a22d`), `audit-baseline`, `fix/memory-safety`, `phase2-memory`, `phase3-perf`, `phase4-stdlib`, `phase5-map-runtime`, `phase6-compiler-construction`, `phase7-closure*`, `phase7-handoff`, `phase7-integration*`, `u1-arith`, `phase8-perf` (`6ae6de9`).

Reference repos (read-only, untouched):

---

## 3. Complete Capability Matrix

| Feature | Classification | Evidence / Notes |
| --- | --- | --- |
| Core types (`int`/`i64`, `float`/`f64`, `bool`, `str`, `()`) | Fully implemented and validated | Covered by `basics_test`, `types_test`, `regression_test` |
| Checked `int` arithmetic (`+ - * / %`, neg, `abs`, `float as int`) | Fully implemented and validated | `test_arith_panics.sh` (54 checks, `-O0` & `-O3 -DNDEBUG`), `test_overflow_fallback.sh` (5,819 cases) |
| Constant overflow/div-zero diagnostics (`E143`/`E144`) | Fully implemented and validated | Verified in `test_arith_panics.sh` |
| `let`/`var`, loops (`while`, `loop`, `for a..b`, `for a..=b`, `for x in arr`) | Fully implemented and validated | `i64::MAX` inclusive range guarded |
| Structs & enums (unit, tuple, named) + field-wise RC | Fully implemented and validated | `q_ret_<T>` / `q_drop_<T>` + container element hooks |
| Hashable user-type `Map` keys | Fully implemented and validated | `E103` rejects non-hashable types |
| Runtime `requires`/`ensures` contracts | Fully implemented and validated | Checked at entry/return; `result` bound; post-M6 remediation: hoisted contract-visible root locals initialized to canonical valid zeros (`q_empty_str`, hooked empty `QArr`/`QMap`, `q_json_nullv`, recursive struct/ADT tag-0 zeros), overwrite releases the old zero, verifier restricts `ensures` locals to params/result/root `let`/clause-internal binders |
| Module imports (`import foo [as f];`) & namespaced types | Fully implemented and validated | `Q_mod__T` resolution, `E021`/`E104`; mangling collision tracked under U2 |
| `quill fmt`, `quill ast --full`, `quill symbols` | Fully implemented and validated | `quill-ast/1` and `quill-symbols/1` JSON schemas |
| Validation scripts (`validate.sh`, ASan/UBSan/LSan, fuzz, mutation) | Fully implemented and validated | 18 meta-tests, 17 mutation checks (post-M6 remediation), separate GCC and Clang memory steps |
| `extern fn` C ABI interop | Implemented but insufficiently tested | Non-root module struct prototypes use `resolve_ty_quiet` instead of qualified `sig.params` |
| UTF-8 string ops (`char_at`, `chars`, `char_len`) | Implemented and tested | Unicode 16 `upper`/`lower`; no grapheme tables |
| `if m.has(k) { ... m[k] ... }` fusion | Implemented but insufficiently tested | Conservative mutation gate; Typed-HIR `analysis.rs` `fusion_plan` (M4) is the default path; legacy gate in `stmt.rs`/`mod.rs` |
| Move & borrowed-param analysis | Implemented (Typed-HIR default) | `analysis.rs` `move_plan`/`tail_move_plan`/`param_borrows` (straight-line root `Let`/`Return` only); legacy escape analysis remains behind `QUILL_BACKEND=legacy`; `move_opt.quill` & `borrow_params.quill` pass ASan/UBSan/LSan |
| Windows `_WIN32` paths | Implemented but insufficiently tested | Untested on Windows; `q_fs_list_dir` stubbed |
| `match` expressions & patterns | Implemented and validated (Typed-HIR default) | General-position `if`/`match`/`block`, nested patterns, static exhaustiveness `E187` with witnesses, `Pat::Int`/`Pat::Bool` checks; `unreachable_arms` computed but not surfaced (Low audit finding); legacy backend retains older limitations |
| `if` / block expressions | Implemented and validated (Typed-HIR default) | General-position expressions; legacy backend restricts to `let`/`var`/`return` (`E130`/`E131`) |
| Type inference | Implemented and validated (Typed-HIR default) | Bidirectional checking + transactional `Unifier`; `1 + 2.5` and `int.wrapping_*`/`saturating_*` handled on HIR |
| `json` module | Partially implemented | M1 hardened number/surrogate validation and `pretty()`; remaining gaps tracked in audit (`tests`/fixtures only). Since `eda209f`, `QStr/QArr/QMap/QJson` have atomic refcounts; `get/at/as_str` are safe for concurrent read-only access to a shared graph, concurrent mutation is not supported |
| `fs` module | Partially implemented | `q_read_file` streaming (BUG-05-era fix in `390bc29`); pipe/`/proc` behavior hardened. `fs.write_atomic` added publicly in `a5d1e85` (HIR `FsWriteAtomic`, runtime `q_write_file_atomic`: temp in same dir + `fsync` + `rename`/`_commit`+`MoveFileExA`); no read-modify-write lock |
| Diagnostics | Implemented (Typed-HIR default) | HIR per-file attribution; legacy diagnostics remain root-attributed; audit found Low diagnostic-quality issues (never-`let`, unresolved `?` chains, false `E145` on exhaustive statement `match`) |
| Generics, traits, user methods, closures | Implemented (experimental, validated by `scripts/test_features.sh`) | Macros, generics (fn/struct/enum + inference), traits/bounds, closures with capture and passing to functions; `thread.spawn` rejects variable capture (`E267`) and nested closures (`E269`); no channels |
| `Result[T, E]`, `Option[T]` (Typed-HIR backend) | Implemented and validated (M5 + M5.1 + M6) | Constructors, patterns, methods, RC semantics, structural eq/hash, receiver snapshot before argument evaluation, `never`-receiver method calls, `ok_or` expected-type mismatch diagnostics, `main`/`quill test` Result handling with unsupported `test_*` signatures rejected before build/run; postfix `?` propagation with structured early-return cleanup, `ensures` on `?`, diagnostics `E182`–`E186`, chained `??`; `tests/option_result_test.quill`, `tests/memory/option_result.quill`, `tests/try_test.quill`, `tests/memory/try_propagation.quill`; legacy backend skips HIR-only tests |
| `?` propagation operator | Implemented and validated (M6 + post-M6 P0–P2 remediation) | Postfix `Option`/`Result` propagation, diagnostics `E182`–`E186`, chained `??` inference, structured early-return cleanup and `ensures`; `tests/try_test.quill`, `tests/memory/try_propagation.quill`, 10 `m6_tests`. Post-M6 audit High findings H-1..H-4 are fixed and regression-tested (`tests/memory/remediation_*.quill`, `src/hir/regression_tests.rs`); see [`QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md`](QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md). Strict left-to-right evaluation incl. eager method defaults; `?` failure occurs after earlier subexpressions and releases pending temps |
| Bitwise operators | Planned but not implemented | `&`/`|` lexed only |
| `Weak[T]` / cycle collector | `Weak` planificado; detección opt-in implementada | `QArr`/`QMap`/`Json` rechazan la auto-inserción directa; `q_cycle_check_set(true)` (apagado por defecto) activa DFS iterativo sobre `QArr`/`QMap` built-in y paniquea `cycle:` ante ciclos indirectos; structs/enums/hooks siguen opacos y `Weak[T]` no existe |
| Concurrency / atomic RC / `Shared[T]` / networking | Implemented (experimental; `Shared[T]` still absent) | Pools TLS por hilo (`b5dc651`, sin mutex global); refcounts atómicos `q_rc_*` (`eda209f`); `thread.spawn`/`join` con handles consumibles y RNG por hilo (`ba7e96c`/`429d639`); `net` TCP bloqueante con `tcp_listen_shared`, timeouts (`q_tcp_connect_timeout` con `poll()` POSIX en `eda209f`), `try_recv`, `shutdown`, `close`; validado por `scripts/test_features.sh` y `scripts/check_concurrency.sh` (ASan/UBSan/LSan + TSan). El coste de los refcounts atómicos es ~2× en el SSG y ~6–8 % en el procesador JSON/CLI |
| Static contract verification | Planned but not implemented | Runtime-only today |
| `quill.toml` manifest & dependencies | Planned but not implemented | Generated by `quill new`, never parsed |
| Incremental build cache, LSP, REPL, MCP | Caché y LSP implementados; REPL/MCP ausentes | Caché privada SHA-256 de objetos (`src/cache.rs`), split de módulos con compilación paralela y runtime ThinLTO (clang) o LTO (gcc), `QUILL_TIME=1`; servidor LSP en `src/lsp.rs`; sin REPL ni MCP |
| Baseline BUG-01..BUG-15, structural `==`/`!=`, U2 mangling | Fixed and committed (see §4) | All 15 baseline bugs plus U2 were fixed on `mission01-maturation` in `1ef9eb9`, `390bc29`, `5615b95`, `40ff29f`, `41e9075`, `9f4f38b`; original descriptions remain in §4b. No longer current defects. |

---

## 4. Post-Hardening Status (Branch `mission01-maturation`)

All 15 baseline bugs (BUG-01 through BUG-15) plus 4 additional findings surfaced by the independent SubQ/REA audit were **fixed and committed** on `mission01-maturation`:

| Commit | Summary |
| --- | --- |
| `6ae6de9` | Phase 8 checkpoint on `phase8-perf` |
| `f80166e` | Five canonical Mission 01 reports |
| `1ef9eb9` | **BUG-01**: scoped `flush_temps_since(mark)` in `&&`/`||` and `gen_bool` |
| `390bc29` | **BUG-02 / BUG-11**: runtime hardening (`remove`, `insert`, `mul_checked`, `append`, `random`, streaming `read_file`, `trim_start`/`trim_end`) + static `Q_RC_IMMORTAL` string literals |
| `5615b95` | **BUG-03 / BUG-04 / BUG-10**: `block_always_returns` (`E145`), `Stmt::Return` scope truncation, duplicate field/variant/param errors (`E025`/`E026`/`E027`/`E127`) |
| `40ff29f` | **BUG-05**: M1 defined numeric parsing (`errno == ERANGE` for int, `isfinite` for float), hardened RFC 8259 JSON parser, 2-space `pretty()`, `"null"` for non-finite floats |
| `41e9075` | **BUG-14**: U2 length-prefixed injective mangling, `E028` duplicate export check, qualified `extern fn` prototypes, `Diagnostic.file` attribution, `E020` import line spans |
| `9f4f38b` | **BUG-06..09 / BUG-12 / BUG-13 / BUG-15**: `match` stmt/pat checks + `i64::MIN`, `s += r` check, `trim_start`/`trim_end` dispatch, `wrapping_*`/`1 + 2.5` inference, `fs.write`/`append` arity, `E106` unimplemented fixed types, structural `==`/`!=` on equatable structs/enums, `gen_index` borrow safety, **0 Cargo warnings** |
| `9a4910f` / `6db632f` | 5-language benchmark suite (`bench/suite/`) with true child Peak RSS (`posix_spawn` + `wait4`) |
| `1f690d6` | Phase 10B M0: temporary-lifetime hardening & `QUnit` |
| `d67f78a` | Phase 10B M1: AST & parser generalization |
| `2c93b09` | Phase 10B M2: Typed HIR core (arenas, `TyInterner`, Passes 1–2, `verify_hir_headers`) |
| `f5ccffd` | Phase 10B M3: Typed HIR Pass 3 (`check.rs`, `verify_hir`) |
| `a561e26` | Phase 10B M3 Hardening: D1–D7 fixes, P1–P5 investigation, independent reviews |
| `9d75276` | Phase 10B M4: `mono.rs`, `exhaust.rs`, `analysis.rs`, `verify_hir_post_m4`, Typed-HIR C11 backend `hir_gen.rs` (default; legacy `Gen` kept behind `QUILL_BACKEND=legacy`) |
| `1606d87` | Phase 10B M5: `Option[T]`/`Result[T, E]` runtime semantics (constructors, patterns, methods, RC rules, structural eq/hash, `main`/`quill test` Result handling); legacy skips HIR-only tests |
| M5.1 | Phase 10B M5.1 hardening: receiver snapshot before argument evaluation, test-harness unsupported-signature rejection, `never`-receiver and `ok_or` diagnostics, exact/sanitized/legacy tests, 10 mutations, `m5_main_result_probe.sh` |
| M6 | Phase 10B M6: postfix `?` propagation (`TryKind` fieldless), diagnostics `E182`–`E186`, chained `??` inference, early-return cleanup/ownership/`ensures`, hoisted root locals + NULL-safe aggregate reads, 10 M6 tests, 11 memory tests, 12 mutations |
| `715d39c` | `check_arity` + coercions across methods/stdlib + permanent regression tests |
| `2de996b` | Phase 5 progressive stress-test suite (`scripts/gen_stress.py`, `scripts/stress_test.sh`) |
| `f95ba28` | Fixed all 4 SubQ/REA audit findings: `q_arr_remove_raw` double-wrap overflow, JSON unescaped control chars (`< 0x20`), valid IEEE-754 subnormal floats (`1e-320`), and `block_has_break` expression recursion |

**Known remaining breaking point (from Phase 5 stress testing):**
- ~~Nested parenthesized expressions: `deep_expr_1000` passes (`rc=0`), `deep_expr_2000` hits stack overflow (`SIGABRT`, `rc=134`) — no parser recursion depth guard yet.~~ **RESOLVED in Phase 9 (`1a6557b`, `d8c03ec`)**: Pratt expression parser with explicit `MAX_NESTING_DEPTH = 512`, `E012` diagnostic with source span, and iterative chain-depth bounds across expressions, postfix/cast chains, unary operators, blocks, `if`/`else if` (statement and expression), types, and patterns. `deep_expr_500` passes (`rc=0`); `1000..8000` fail cleanly with valid JSON `E012` (`rc=1`, never `SIGABRT`).

## 4c. Phase 9 Maturation Summary (Branch `mission01-maturation`, code commit `619f306`)

| Commit | Summary |
| --- | --- |
| `1a6557b` | **P0**: Pratt expression parser (`parse_expr_bp`) with `MAX_NESTING_DEPTH = 512`, `E012`, chain-depth guards, and `no_struct` restoration |
| `1c815f6` | **P1.1**: Release runtime `-O3 -DNDEBUG -flto` + generalized `has`+`get` map fusion (`expr_is_pure_key` + span-insensitive AST equality) — `containers` 49.2 → 25.5 ms |
| `e02dd70` | **P1.2**: SwissTable-style `QMap` (1-byte control bytes, SSE2 16B / SWAR 8B fallback, 16B sentinel mirror, 7/8 load, tombstone-clearing rehash) + specialized `Map[int, int]` API — `containers` 25.5 → 21.8 ms (`phase9.json`), `map_ops` 3M beats Rust on 7/8 ops |
| `faf19f3` | **P2**: `memchr`-based `q_str_find`/`replace`/`split`, exact single-alloc `q_str_join`, 32B initial cap floor in `q_str_append` — `str_ops` 5.28 → 1.98 ms |
| `a2587bd` | **P3**: `QUILL_COLD` / `QUILL_UNLIKELY` on panic, bounds, and overflow paths |
| `7b7b91e` | Shrunk `parse_primary` frame; ran full depth tests on 8 MiB thread so plain debug `cargo test` passes 6/6 (0 warnings) |
| `f8d9529` | Completed 5-language benchmark suite (`str_ops.c`, `json_rt.{c,cpp,rs}`), extended stats/hardware/delta tracking, saved `bench/suite/results/phase9.json` |
| `d8c03ec` | Fixed all Phase 9 independent review findings (fusion shadowing, Pratt cross-precedence cmp chaining, `if`-expr depth guard, `q_map_reserve` overflow guard, `[` span, `q_map_set_key_hooks` guard) |
| `619f306` | Updated `scripts/mutation_check.sh` targets for `QUILL_UNLIKELY` wrappers (7/7 detected) |

---

## 4d. Phase 10A — Architecture & Type-System Design (design only, no code changes)

Phase 10A produced the blueprint for Typed HIR, `Option[T]`, `Result[T, E]` and `?`. Nothing in `src/`, `runtime/`, `tests/`, `scripts/` or `bench/` changed; `baseline.json` and `phase9.json` are untouched.

- Decision: dedicated 4-pass Typed HIR between AST and C11 codegen (Alternative B). SSA MIR deferred.
- `Option`/`Result` are prelude generic sum types lowered as monomorphized tagged structs (`int64_t tag`, no heap allocation), reusing enum RC/eq/hash machinery; `()` becomes a 1-byte `QUnit` in C.
- `?` is postfix, exact error-type match, no `From`/`Try` traits yet, `ensures` runs on early return.
- Pre-existing codegen hazards (destructive `flush_temps`, `break`/`continue` temp leaks, `borrow_root_is_local` vs `var`) must be fixed first (Phase 10B M0).

Docs: [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md), [`QUILL_OPTION_RESULT_DESIGN.md`](QUILL_OPTION_RESULT_DESIGN.md), [`QUILL_PHASE10A_REPORT.md`](QUILL_PHASE10A_REPORT.md), [`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`](QUILL_PHASE10B_IMPLEMENTATION_PLAN.md).

---

## 4b. Original Verified Bugs Summary (Baseline `6ae6de9`)

All bugs below were empirically reproduced against `target/release/quill` with GCC 16.2.1 ASan/UBSan/LSan before making any changes.

1. **BUG-01 (P0, ASan UAF / LSan leak):** `gen_binary` for `&&`/`||` calls `flush_temps()` instead of `flush_temps_since(mark)`, freeing outer call-argument temporaries (`use_both("hello".repeat(3), true && "world".repeat(2).len() > 0)` → `heap-use-after-free`; `false && ...` → 70-byte leak). `gen_bool` has the same global `flush_temps()` hazard.
2. **BUG-02 (P0, ASan heap-buffer-overflow):** `q_arr_remove_raw` does not normalize negative indices before computing `n = (a->len - i - 1) * a->esz`. On an 8-element array, `a.remove(-1)` triggers a 64-byte out-of-bounds read in `memmove`.
3. **BUG-03 (P0, UBSan NULL deref):** Functions with non-`()` return type lack definite-return checking; falling off the end returns `NULL` for arrays/maps, crashing on `.len()`.
4. **BUG-04 (P0, LSan leak):** `Stmt::Return` for `If`/`Match`/`Block` pushes a scope frame and never pops it, leaking variables / corrupting subsequent scope state in the same function.
5. **BUG-05 (P1, M1 silent saturation):** `"9223372036854775808".to_int()` returns `9223372036854775807`; `"1e400".to_float()` returns `inf`; `json.float(0.0/0.0).stringify()` emits `-nan.0`; `pretty()` ignores `pretty` flag.
6. **BUG-06 (P1, C backend error):** `s += 42` hits the string append fast path without checking `rv.ty == QT::Str`, emitting `q_str_append(old, INT64_C(42))`.
7. **BUG-07 (P1, false compile error):** `match` in statement position forces arm bodies to `QT::Int`, rejecting `()` arms (`println(...)`).
8. **BUG-08 (P1, inference):** `let a = 1.wrapping_add(2);` fails with `E300`; `let b = 1 + 2.5;` fails with `E135`.
9. **BUG-09 (P1, UBSan NULL deref):** `fs.write("/tmp/x")` (missing 2nd arg) passes `NULL` as `QStr`, triggering UBSan NULL deref.
10. **BUG-10 (P1, LSan leak):** `S { a: "x".repeat(10), a: "y".repeat(10) }` overwrites field `a` without releasing the first value (35-byte leak).
11. **BUG-11 (P0, UBSan):** `q_random_i64(-9223372036854775800, 9223372036854775800)` triggers signed integer overflow on `hi - lo`.
12. **BUG-12 (P1, type soundness):** Fixed-width numeric types (`i32`, `u64`, `u32`, `u8`, `f32`) and fixed arrays (`[T; N]`) are silently erased to `int`/`float`/`[T]`.
13. **BUG-13 (P1, semantics):** `trim_start` and `trim_end` both dispatch to `q_str_trim`.
14. **BUG-14 (P1, U2 mangling):** `qf_{mod}__{name}` collides between `a.foo()` and root `a__foo()`.
15. **BUG-15 (P1, match soundness):** `match "abc" { 1 => 10, _ => 20 }` emits a C pointer-vs-int comparison instead of `E311`; `Pat::Int(i64::MIN)` emits `INT64_C(-9223372036854775808)` (GCC unsigned warning).

Additional observed issues:
- `fs.read("/proc/version")` returns length 0 due to `fseek`/`ftell`.
- `q_mul_checked` uses `INT64_MIN / a` which is UB when `a == -1`.
- `q_arr_insert_raw` does not copy `elem` before growing, risking dangling self-insert.
- ~~`cargo test --release` emits **9 compiler warnings** (unused vars/variants/fields/methods).~~ **RESOLVED** (0 warnings as of M3–M5.1).
- `src/codegen/mod.rs` initializes string literals via heap `malloc` in `q_init_literals()`, causing LSan leak reports when programs have unfreed globals or early exits in sanitizer probes.

---

## 5. Dependencies Between Unfinished Components

- **M1 (numeric parsing)** -> prerequisite for `Result[T, E]` + `?` and trustworthy JSON parsing.
- **U2 (injective mangling + diagnostic file attribution)** -> prerequisite for multi-module scaling and LSP.
- **Typed HIR / semantic pass** -> prerequisite for bidirectional inference, `Map.new()` without annotation, general `if`/`match`/block expressions, closures, generics, and traits.
- **Generics + Traits** -> prerequisite for `Result[T, E]`/`Option[T]` stdlib APIs, iterators, and `Weak[T]`.
- **Atomic RC / `Shared[T]` / `Send` checking** -> prerequisite for concurrency & networking.

---

## 6. Technical Debt Ledger

1. ~~**9 Cargo warnings** in `src/main.rs`, `src/ast.rs`, `src/codegen/mod.rs`.~~ Resolved: current tree builds with 0 warnings (debug and release).
2. **Duplicated type inference / method-stdlib metadata**: legacy `infer_expr`/`gen_expr`/`method_ret`/`stdlib_ret` and, on Typed-HIR, `MethodOp`/`StdlibOp`/`BuiltinOp` matched independently in checker, verifier, analysis, and `hir_gen` (audit M-7); plus a second live legacy backend (audit M-6).
3. **No parser error recovery** (stops at first syntax error).
4. **`quill.toml` ignored** after `quill new`.
5. **No `extern fn` ownership contract** for C interop strings/containers.
6. ~~**Non-atomic RC** blocks multi-threading.~~ Resolved in `eda209f` (atomic `q_rc_load/store/inc/dec` for `QStr/QArr/QMap/QJson`; ~2× cost on the SSG, ~6–8 % on JSON processor/CLI).


## Phase 10B M0 (done)
Temp-lifetime hardening: non-destructive early-exit releases, mark-scoped flushes, loop temp marks, analysis fixes, `QUnit` in runtime. See `QUILL_PHASE10B_M0_REPORT.md`.

## Phase 10B M1 (done)
Parser & AST generalization: `Ty::Named { name, args, span }` (span-ignoring `PartialEq`/`Eq`), `ExprKind::Unit`, `ExprKind::Try { expr, q_span }`, `Pat::Unit`, `Pat::Variant { qualifier, name, fields }`, `Option[...]`/`Result[...]` expr rejection (`E008`), exhaustive JSON/ref updates, conservative `Try` analysis flags, and `E107`/`E108`/`E109` backend placeholders. Emitted C is 29/29 byte-identical to `1f690d6`. See `QUILL_PHASE10B_M1_REPORT.md`.

## Phase 10B M2 (done)
Typed HIR core: zero-`unsafe`, append-only `Arena<Id, T>` with 11 dense `u32` IDs, canonical `TyInterner` (transitive `flags`, iterative `format_ty` with DAG cap, empty-arg canonicalization), HIR node definitions, Pass 1 (`collect.rs`), Pass 2 (`resolve.rs`, `E030` empty enums, memoized `E188` transitive `extern fn` ban, `E031` `fn main` + `extern fn main`), `verify_hir_headers`, and C11 `(void)` prototype fix for zero-param `extern fn` declarations. Additive to existing pipeline; emitted C is 29/29 byte-identical to `d67f78a`. See `QUILL_PHASE10B_M2_REPORT.md`.

## Phase 10B M3 (done)
Typed HIR Pass 3: bidirectional type checking, local union-find unification (`Unifier` with rollback, iterative occurs check, `poison_infers`, memoized `deep_resolve`), two-pass LUB `IntToFloat`, unannotated `Map.new()` and `[]` inference, module-before-builtin lookup, full builtin/stdlib/method checks, `E102` by-value cycle check, `E103` header hashability check, `E145` definite return, and independent iterative `verify_hir` (`src/hir/verify.rs`). `quill check` is now wired to `lower_and_check` + `verify_hir` (`large_30k` check improved from 70.2 ms to 54.6 ms); `quill build`/`run`/`test` remain on legacy `Gen` until M4. See `QUILL_PHASE10B_M3_REPORT.md`.

## Phase 10B M3 Hardening (done)
Post-M3 audit hardening on top of `f5ccffd`: fixed D1–D7 (short-circuit `&&`/`||` divergence, loop-header `break` detection, local/nested `Map` key hashability + span-safe dedup, cycle-safe `is_valid_assign_target`, verifier completeness for `If` `then_tail`/contract loop control/indexed assign mutability/`TyKind::Param`/by-value cycles/`Map` key hashability, full transactional `Unifier` rollback incl. `poison_infers` and path compression, and local inference/pattern/error-poisoning fixes) plus P1–P5 (order-independent `compute_lub`, P2 intended shared-container mutability documented, unreachable trailing `if`/`match`/block tail guard, qualified variant pattern inference on `Infer`, and `TY_FLAG_HAS_NEVER` / nested `Never` guards). Two independent read-only reviews completed and all concrete findings fixed (72/72 Rust tests, 18/18 Quill tests, all 8 sanitizer/fuzz/mutation/stress scripts green). See `QUILL_PHASE10B_M3_AUDIT_REPORT.md`.

## Phase 10B M6 (done)
Postfix `?` propagation for `Option[T]`/`Result[T, E]`: fieldless `TryKind`, checker `E182`–`E186` with strict error match and discarded-statement `()` default, chained `?` inference resolution from return shape, analysis `Try`/straight-line/fusion/`EnsuresStrategy`, verifier arms, C11 lowering `gen_try`/`emit_try_failure_exit`/`emit_for_iter_releases`, hoisted zero-initialized root locals with NULL-safe array/map reads, two-phase `FnCall` args and compound-assignment temp handling. 10 M6 Rust tests (`119/119` total), `tests/try_test.quill` + `tests/memory/try_propagation.quill` (Typed-HIR `22/22`; GCC/Clang memory `11/11`), mutation `12/12`. Independent read-only reviews fixed chained-`?` inference and early-exit hoisted-aggregate deref. See `QUILL_PHASE10B_M6_REPORT.md`.

## Post-M6 Architecture Audit (2026-12-23)
Read-only adversarial audit at HEAD `15c9aef` (branch `mission01-maturation`); report: [`QUILL_POST_M6_ARCHITECTURE_AUDIT.md`](QUILL_POST_M6_ARCHITECTURE_AUDIT.md). All documented M6 counts reproduced on HEAD (Rust 119/119 debug & release, Typed-HIR `quill test tests/` 22/22 files, legacy 18 passed/0 failed/4 skipped, GCC & Clang memory 11/11, arith 54/54, overflow 5,819, meta-tests 18/18, mutation 12/12, stress OK, fuzz PASS, m5 probe PASS). **Verdict: NOT READY** — four confirmed High-severity defects in the default HIR codegen/contract path (H-1 assignment-place UAF; H-2 owned map-key UAF; H-3 early-exit `ensures` NULL deref/SIGSEGV; H-4 unsequenced C evaluation and side effects skipped by `?`), plus Medium findings M-1..M-9 (SingleEpilogue leak, `ArrayRepeat` re-evaluation, mutability spec contradiction, false `E145`, test-evidence weaknesses, legacy backend duplication, metadata duplication/wrong M7 plan target, stale docs, harness classification). Defects are documented, **not fixed**; M7 awaits fixes and explicit authorization.

## Post-M6 P0–P2 Remediation (2026-12-23)
Full report: [`QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md`](QUILL_POST_M6_P0_P2_REMEDIATION_REPORT.md). Branch `mission01-maturation`, base `1eb0503`; one descriptive remediation commit on `mission01-maturation`. Scope: H-1..H-4 fixed in the default Typed-HIR backend plus M-2 fixed in-scope; legacy backend untouched; M-1/M-3..M-9 and L-1..L-10 deferred.

- **H-1/H-2 (assignment places):** base container/index/key captured left-to-right **before** the RHS; owned base and owned key retained into registered temps (`moved=false`), non-owned components copied into `_mv_N` locals; write goes through the snapshot (to the captured old container even if the RHS rebinds the base); compound ops read the old value before the RHS; `str +=` retains the old value so `q_str_append` copies; simple field assignment keeps re-resolving the root local at write time.
- **H-3 (valid zero):** hoisted root `let` locals referenced by `ensures` are initialized at entry to canonical valid zeros (`q_empty_str`, hooked empty `QArr`/`QMap`, `q_json_nullv`, recursive struct zeros, ADT tag 0 + variant-0 payload). `zero_expr` stays inert for scratch/tag-disciplined slots; hoisted `Let` releases the old zero before overwrite; no-tail fallthrough returns use `valid_zero_expr`; existing NULL runtime guards kept. Verifier rule (`verify.rs`): `ensures` may only read params, the result binding, root `let`/`var` locals, or clause-internal binders (match pattern / nested `let`); otherwise `E999` with `ensures reads local ...`.
- **H-4 (evaluation order):** strict left-to-right at source encounter for function/builtin/stdlib/method args (eager, incl. `get_or`/`unwrap_or`/`ok_or` defaults), non-short-circuit binary operands, `ArrayRepeat` value then count (also fixes **M-2**), `ForRange` from then to, index base then index. `&&`/`||` keep short-circuit. `?` failure happens after earlier subexpressions ran and releases pending temps (`emit_temp_releases_since(0)`).
- **Tests/scripts:** new `src/hir/regression_tests.rs` (10 tests), 7 `tests/memory/remediation_*.quill`, `tests/remediation_eval_order_test.quill`; `check_tests.rs` list +8; `validate.sh` separate CC=gcc/CC=clang memory steps; `mutation_check.sh` 17 anchors (5 new).
- **Verified (2026-12-23):** `cargo build`/`test` debug & release **129/129**; Typed-HIR `quill test tests/` **30/30**; legacy **18 passed/0 failed/12 skipped**; GCC & Clang `check_memory.sh` **18/18** each; arith **54/54**; overflow **5,819/5,819** (621 expected panics); meta-tests **18/18**; fuzz PASS; mutation **17/17**; stress OK; m5 probe PASS; all five original audit repros fixed; all 8 new `.quill` suites fail at base and pass after the fix. Independent Agent F adversarial review: all four High findings genuinely resolved (Low/Info observations only). **Verdict: FULL SUCCESS.** M-1, M-3..M-9, L-1..L-10 deferred; M7 awaits explicit authorization.

## Quill Stable — hito 1 de estabilidad técnica (2026-12-26)
Full report: [`QUILL_STABLE_REPORT.md`](QUILL_STABLE_REPORT.md). Base `f9c09d4` (M-1, M-4, NUL y `\u{...}` ya cerrados); `/path/to/quill-baseline` intacto.
- **M-3 (decisión pendiente):** semántica P2 actual (base `var` para cadenas de campos hasta raíz local; contenedores compartidos mutables; `Map` elemento rechazado) documentada; alternativas A/B/C y consecuencias en el informe. No se cambió código ni especificación.
- **M-5 (resuelto):** matriz M6 corregida (4 plantillas tenían `{{...}}` literal y nunca parseaban): 800/800 parseados, **293 aceptados / 507 rechazados**, contratos `?` exigen `E185` exacto; `quill test` salta módulos sin `main`/`test_*` y reporta `(N tests)`; sanitizers ejecutan probe instrumentado y `QUILL_REQUIRE_SANITIZERS=1` falla en vez de saltar; mutaciones con firma de fallo esperada (17/17) y LSan GCC+Clang; fuzz frontend ejecuta pipeline HIR (20.000 casos, 498 parseados, 496 aceptados); tests de interacción `?` y asserts exactos; nuevo test Rust `m6_main_result_try_failure_contract`.
- **M-6 (limitación aceptada):** legacy congelado, no objetivo estable; `QUILL_BACKEND=legacy` documentado en `--help`; `check` siempre HIR.
- **M-7 (deuda de diseño):** metadatos duplicados requieren tabla declarativa; plan M7/M8 corregido (`src/hir/{mod,check,verify,analysis}.rs` + `src/codegen/hir_gen.rs`; mutación 17/17).
- **Abierto:** M-3, M-7, M-9, L-1..L-10; M7 funcional no iniciado.
