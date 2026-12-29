# Quill — Phase 9 Report: Robustness, Performance & Compiler Maturation

**Branch:** `mission01-maturation`  
**Starting commit:** `82b9089`  
**Final code commit:** `619f306` (compiler/runtime identical to `d8c03ec`)  
**Date:** 2026-12-21  

---

## 1. Executive Summary

Phase 9 eliminated Quill's only known crash defect (uncontrolled parser/compiler stack overflow), redesigned `QMap` into a SwissTable-style control-byte hash table with a specialized `Map[int, int]` fast path, generalized `has`+`get` map fusion, accelerated core string operations with `memchr` and exact-size allocation, completed all 5-language benchmark workloads (`30/30` cells with verified stdout parity), passed independent code review (all genuine defects fixed), and validated both **GCC 16.2.1** and **Clang 23.1.5** against the same final compiler/runtime commit.

Headline improvements vs preserved `bench/suite/results/baseline.json`:
- **`containers`**: **49.201 ms → 21.806 ms** (**2.26× faster**, beating Rust `38.273 ms` and Go `37.525 ms`).
- **`str_ops`**: **5.281 ms → 1.976 ms** (**2.67× faster**, beating C++ `2.597 ms` and close to Go `1.865 ms` / C `1.606 ms`).
- **`json_rt`**: **14.458 ms → 13.122 ms** (**1.10× faster**, **3.96× faster** than Go `52.000 ms`).
- **`map_ops` (3M `int -> int`)**: insert **290 ms → 79 ms** (beats Rust `105 ms`), update **141 ms → 65 ms** (beats Rust `129 ms`), hit `has+get` **106 ms → 61 ms** (beats Rust `212 ms`), `keys()` **35 ms → 9 ms** (vs Rust `6 ms`).
- **Parser robustness**: `deep_expr_2000` (`SIGABRT`, exit 134) eliminated; `deep_expr_500` compiles cleanly (`rc=0`), and `1000..8000` fail gracefully with valid JSON `E012` diagnostics (`rc=1`).

---

## 2. Root-Cause Investigations & Profiling

### 2.1 Parser & Compiler Recursion Breaking Points
Probing 12 constructs revealed three distinct failure mechanisms:
1. **Parser expression recursion (`parens`, `array_lit`, `call_chain`)**: `SIGABRT` between depths 1,500 and 2,000 due to the 10-function recursive descent chain.
2. **Parser block recursion (`{{...}}`)**: `SIGABRT` between 4,000 and 8,000.
3. **Codegen AST-depth recursion (`unary_neg`, `else if` ladders, flat `1 + 1 + ...` chains)**: survived parsing, crashed `check`/`codegen` at 4,000–8,000.

### 2.2 `containers.quill` Breakdown (2M iterations, baseline 48.3 ms)
| Component | Time | Share |
| --- | ---: | ---: |
| `only_map` (`m.set` + `m.has` + `m[i % 1000]`) | **47.075 ms** | ~97% |
| `only_map_fused` (`let k = i % 1000; ...`) | 29.836 ms | — |
| `only_str` | 2.120 ms | ~4% |
| `only_enum` | 2.106 ms | ~4% |
| `only_arr` | 1.515 ms | ~3% |

### 2.3 `str_ops.quill` Breakdown (baseline 5.36 ms)
- `only_build` (20k appends): `0.641 ms`
- `build_split`: `2.385 ms` (`split` = ~1.74 ms)
- `build_replace`: `3.394 ms` (`replace` = ~2.75 ms)
- `build_split_join`: `2.709 ms` (`join` = ~0.32 ms)

### 2.4 `scalar` Breakdown & GCC vs Clang Disassembly
- `fib(34)`: Quill (`1.666 ms`) is **4.2× faster** than C (`7.067 ms`) under GCC `-O3 -flto`.
- 200M `s += i % 7`: Quill (`195.6 ms` standalone) vs C (`162.7 ms`). `objdump -d` showed GCC 16 `-O3` lifts a loop-carried overflow flag `%r8` (`test %r8, %r8; jne`) out of the peeled `__builtin_add_overflow` path. Clang 23.1.5 compiles the exact same checked C loop to a single `jo` (`171.6 ms`). No unsound optimization was applied.

---

## 3. Changes Committed

| Commit | Area | Description |
| --- | --- | --- |
| `1a6557b` | P0 (`parser.rs`, `main.rs`, stress scripts) | Refactored expression parsing to Pratt/precedence climbing (`parse_expr_bp`) with `MAX_NESTING_DEPTH = 512`, `E012` diagnostic + span, iterative chain-depth bounds, depth guards on `parse_unary`/`block`/`if_parts`/`ty`/`pat`, guaranteed `no_struct` cleanup |
| `1c815f6` | P1.1 (`main.rs`, `codegen/*`, `map_edge_test.quill`) | Compiled `quill_rt.c` with `-O3 -DNDEBUG -flto` in `--release`; generalized `try_fuse_has_get` & `index_cache` to pure compound keys with span-insensitive AST equality |
| `e02dd70` | P1.2 (`quill_rt.{h,c}`, `codegen/{expr,stmt}.rs`, `fuzz_runtime.c`) | SwissTable-style `QMap` (1-byte `ctrl`, SSE2 16B / portable 8B SWAR fallback, 16B sentinel mirror, `7/8` load, tombstone-only same-capacity rehash, `store_hash=false` for plain 8B keys) + `q_map_{set,get,has,del}_ii` fast path; added oracle-checked `fuzz_map_ii()` |
| `faf19f3` | P2 (`quill_rt.c`, `stdlib_test.quill`) | `memchr`-based `q_str_find`/`replace`/`split`, single-pass equal-length `replace`, exact single-alloc `q_str_join`, 32B initial cap floor in `q_str_append` |
| `a2587bd` | P3 (`quill_rt.h`, `codegen/mod.rs`) | Added `QUILL_COLD`/`QUILL_UNLIKELY` macros and annotated panic/bounds/overflow branches |
| `7b7b91e` | Tests (`parser.rs`, `main.rs`) | Extracted heavy `parse_primary` arms; ran full `MAX_NESTING_DEPTH` tests on 8 MiB thread so plain debug `cargo test` passes 6/6 (0 warnings) |
| `f8d9529` | P4 (`bench/suite/*`) | Added `str_ops.c`, `json_rt.{c,cpp,rs}`; upgraded `run.py` with `--output`, hardware metadata, compiler flags, extended stats, and `baseline_comparison`; saved `phase9.json` |
| `d8c03ec` | Review fixes | Fixed all independent review findings (see §4) |
| `619f306` | Meta-tests (`mutation_check.sh`) | Updated portable overflow mutation targets for `QUILL_UNLIKELY` wrappers (7/7 detected) |

---

## 4. Independent Review Findings & Resolutions

A fresh-context read-only independent review examined `git diff 82b9089..f8d9529` and caught 6 actionable code issues (all fixed in `d8c03ec`) plus benchmark fairness notes:

1. **HIGH — Fusion shadowing (`try_fuse_has_get`)**: `index_cache` matched raw AST idents without rejecting `let`/`for`/pattern shadowing inside the branch. **Fixed** via `block_shadows_any` + regression test.
2. **HIGH — Pratt cross-precedence comparison chaining**: `a && b == c == d` could bind `== d` to the outer `&&` expression. **Fixed** with `max_l_bp` monotonicity guard + unit tests.
3. **MEDIUM — `parse_if_expr` depth guard**: expression `else if` ladders bypassed `MAX_NESTING_DEPTH`. **Fixed** by wrapping `parse_if_expr` with `enter_depth()`/`depth -= 1` + unit test.
4. **LOW — `q_map_reserve` signed overflow**: tightened guard from `INT64_MAX / 8` to `INT64_MAX / 16`.
5. **LOW — `parse_postfix_suffix` `[` span**: captured `bsp` before consuming `Tok::LBracket`.
6. **LOW — `q_map_set_key_hooks` guard**: panics if called after allocation (`m->cap != 0`).
7. **MEDIUM — `json_rt.{c,cpp,rs}` fairness caveat**: documented explicitly in `QUILL_BENCHMARK_PLAN.md` (non-validating parsers; linear-scan object lookup in C; pre-allocated buffers in C++/Rust).

---

## 5. Final Benchmark Comparison (`bench/suite/results/phase9.json`)

2 warmups + 7 interleaved rounds, true child Peak RSS, 100% stdout parity across all 5 languages on all 6 workloads. `baseline.json` untouched.

| Workload | Quill Baseline | Quill Phase 9 | Delta | C | C++ | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `startup` | 0.294 ms | **0.288 ms** | −2.0% | 0.290 ms | 0.725 ms | 0.377 ms | 0.740 ms |
| `scalar` | 183.930 ms | **183.821 ms** | −0.1% | 168.621 ms | 168.950 ms | 173.020 ms | 161.407 ms |
| `mem_rc` | 2.455 ms | **2.441 ms** | −0.6% | 12.869 ms | 8.265 ms | 5.688 ms | 2.679 ms |
| `containers` | 49.201 ms | **21.806 ms** | **−55.7%** | 8.132 ms | 10.125 ms | 38.273 ms | 37.525 ms |
| `str_ops` | 5.281 ms | **1.976 ms** | **−62.6%** | 1.606 ms | 2.597 ms | 1.219 ms | 1.865 ms |
| `json_rt` | 14.458 ms | **13.122 ms** | **−9.2%** | 7.456 ms | 6.588 ms | 8.200 ms | 52.000 ms |

---

## 6. Final Dual-Toolchain Validation

| Check | GCC 16.2.1 | Clang 23.1.5 |
| --- | --- | --- |
| `cargo test` (debug) | 6/6 PASS (0 warnings) | — |
| `cargo test --release` | 6/6 PASS (0 warnings) | — |
| `quill test tests/` | 17/17 PASS | 17/17 PASS |
| `check_memory.sh` (ASan+UBSan+LSan) | 8/8 PASS | 8/8 PASS |
| `test_arith_panics.sh` (`-O0` & `-O3 -DNDEBUG`) | 54/54 PASS | 54/54 PASS |
| `test_overflow_fallback.sh` | 5,819/5,819 PASS | 5,819/5,819 PASS |
| `test_validation_scripts.sh` | 18/18 PASS | — |
| `fuzz.sh` (20k frontend + 100k runtime) | PASS | PASS |
| SWAR fallback fuzz (20k ASan+UBSan+LSan) | PASS | — |
| `mutation_check.sh` | 7/7 detected | — |
| `stress_test.sh` | `STRESS SUITE OK` | — |

---

## 7. Trade-offs & Remaining Work
- `MAX_NESTING_DEPTH = 512` safely covers real programs and prevents crashes across parser, AST JSON, and codegen; an iterative AST/codegen walker would allow arbitrary depth if ever needed.
- `QMap` SWAR fallback assumes little-endian byte order for `q_ctz64(...) >> 3`.
- Primary remaining compiler ceiling is single-pass codegen (no typed HIR yet), which blocks general `if`/`match`/block expressions, bidirectional inference, `Result`/`Option` + `?`, generics, traits, and closures.
