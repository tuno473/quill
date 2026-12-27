# Quill Architecture Audit (Mission 01)

**Baseline:** `6ae6de9` (`phase8-perf`)  
**Scope:** Compiler, language design, runtime, performance, and viable architectural alternatives.  
**Historical context:** [`AUDIT.md`](AUDIT.md), [`MEMORY_MODEL.md`](MEMORY_MODEL.md), [`COMPILER_ARCH.md`](COMPILER_ARCH.md), [`STDLIB.md`](STDLIB.md).

---

## 1. Compiler Architecture

### Strengths
- **Zero-dependency Rust compiler** (~7.3 kLOC): fast Cargo builds, small attack surface, easy to inspect.
- **Fast frontend**: ~15–90 ms for multi-thousand-line programs; C compilation (`cc`) accounts for ~97% of build time.
- **C11 backend with LTO**: scalar code matches C/Rust (`0.184 s` vs `0.170 s` vs `0.174 s` on `bench.quill`), and RC with LTO matches Rust `Rc` (`6 ms`).
- **Strong existing validation culture**: ASan/UBSan/LSan memory suite, portable overflow fallback harness, deterministic fuzzing, and mutation testing.

### Weaknesses & Root Causes
1. **No typed HIR / semantic pass (primary root cause):** Type checking, ownership tracking, escape analysis, and C emission are fused into a single pass (`src/codegen/`). As a result:
   - `infer_expr`, `method_ret`, `stdlib_ret`, and `builtin_ret_type` duplicate logic from `gen_expr`, `gen_method`, `gen_stdlib`, and `gen_builtin`. This directly caused BUG-06, BUG-08, BUG-09, BUG-13, and BUG-15.
   - `if`, `match`, and block expressions cannot be used in general expression positions (`E130`–`E132`).
   - Bidirectional type inference is missing (`Map.new()` only works in annotated `let`).
2. **Global temporary pool (`self.temps`):** `flush_temps()` releases *all* active temps rather than only temps created since a local mark. This directly caused **BUG-01** (ASan UAF & LSan leak on `&&`/`||`).
3. **No CFG / definite-return analysis:** Missing returns silently fall through to `return NULL` (**BUG-03**).
4. **No parser error recovery:** First syntax error aborts parsing, limiting IDE/AI tooling usefulness.
5. **Non-injective C mangling:** `qf_{mod}__{name}` collides across module boundaries (**BUG-14**).
6. **Single-file diagnostic attribution:** All diagnostics are formatted with the root filename, and `E020` hardcodes line 1 col 1.

### Alternatives Evaluated
| Alternative | Verdict | Rationale |
| --- | --- | --- |
| Keep single-pass codegen, patch bugs | Short-term only (P0/P1) | Fast to stabilize safety/correctness before Dec 24, does not scale to generics/closures |
| **Add lightweight typed HIR pass before C codegen** | **Recommended (P2)** | Eliminates duplicated inference, unlocks `if`/`match`/block expressions, closures, generics, traits, and clean CFG checks while keeping C11 backend |
| Replace C backend with LLVM directly | Defer | ~97% of build time is C backend, but LLVM brings huge maintenance/dep cost; only justified once global RC elimination/escape analysis requires custom SSA IR |
| Perceus-style IR | Research (P5) | Compelling for RC reuse, best explored after typed HIR exists |

> **Phase 10A update:** the typed HIR alternative is now fully designed (4 passes, arena IDs, `QUnit`, unified monomorphized ADTs). See [`QUILL_TYPED_HIR_DESIGN.md`](QUILL_TYPED_HIR_DESIGN.md). Not yet implemented.

---

## 2. Language Design

### Strengths
- Clean Rust-like surface syntax with explicit `let` vs `var` mutability.
- Defined checked `i64` arithmetic in both debug and release, with explicit `wrapping_*` and `saturating_*`.
- Built-in `requires`/`ensures` contracts give a clean foundation for safety-critical code.
- Deterministic RC without GC pauses.
- AI-first JSON outputs (`quill ast --full`, `quill symbols`, `--json` diagnostics).

### Weaknesses
- **Unimplemented surface types silently accepted:** `i32`, `u64`, `u32`, `u8`, `f32`, `[T; N]` silently erase to `int`/`float`/`[T]` (**BUG-12**). Rejecting them explicitly until truly implemented prevents silent data-model bugs.
- **Missing structural equality:** `q_eq_elem_*` is already generated for structs/enums, yet `==` and `!=` reject them (`E138`).
- **Missing core abstractions:** no `Result[T, E]`/`Option[T]` + `?`, no generics, no traits, no closures, no bitwise operators.
- **Mutable shared containers + value-like structs:** easy to use, but aliasing means COW cannot be enabled locally without changing semantics (verified and rejected in Phase 8).
- **Ownership & borrowing model:** current single-pass RC + conservative escape analysis avoids mandatory lifetime annotations (friendly for users and AI agents), unlike Rust's full borrow checker. Its main risks are:
  1. Uncollected reference cycles (needs `Weak[T]` or cycle collector).
  2. Non-atomic RC (single-threaded only; future concurrency needs thread-local RC + move-only transfer + explicit `Shared[T]`).
  3. Subtle temporary/borrow lifetime bugs in codegen unless scoped carefully (BUG-01).

---

## 3. Runtime & Performance

### Strengths
- `QStr` has amortized capacity and safe in-place append when `rc == 1`.
- `QMap` has interleaved slot layout `[hash][key][value]` and 8-byte scalar fast path; single-pass `keys()`/`values()`; `has`+`[k]` fusion beats Rust on `hit has+get` (106 ms vs 223 ms).
- `QArr` supports `reserve`, element hooks, and O(1) amortized push.

### Bottlenecks & Defects
1. **Heap-allocated string literals:** ~~`q_str_lit` calls `malloc` at startup via `q_init_literals()`.~~ **Resolved (`390bc29`)**: static `.rodata` structs with `rc = Q_RC_IMMORTAL`.
2. **`QMap` insert & `keys()`:** ~~3M unreserved inserts take ~290 ms (Rust ~108 ms); `keys()` takes ~35 ms (Rust ~6 ms).~~ **Resolved in Phase 9 (`e02dd70`)**: SwissTable-style 1-byte `ctrl` array (SSE2 16-byte / portable SWAR 8-byte), 16-byte sentinel mirror, `7/8` load factor, `store_hash=false` for plain 8-byte keys (16B slots for `Map[int, int]`), and specialized `q_map_*_ii` API. 3M inserts dropped **290 ms → 79 ms** (beats Rust 105 ms), reserved **172 ms → 47 ms**, `keys()` **35 ms → 9 ms** (vs Rust 6 ms).
3. **Parser uncontrolled recursion:** ~~Deeply nested expressions (`deep_expr_2000`) overflowed the stack (`SIGABRT`).~~ **Resolved in Phase 9 (`1a6557b`, `d8c03ec`)**: Pratt expression parser (`parse_expr_bp`) with explicit `MAX_NESTING_DEPTH = 512`, `E012`, and iterative chain-depth bounds.
4. **Build time:** `cc` dominates (~97%); an incremental content-hash cache (prototyped in Phase 8: 579 ms → 23.5 ms) is the highest-ROI build-time win once module/flag invalidation is hardened.
5. **Scalar overflow codegen (GCC vs Clang):** Under GCC 16 `-O3`, `__builtin_add_overflow` inside the 200M `s += i % 7` loop emits a loop-carried overflow flag (`test %r8, %r8; jne`), accounting for the ~9% gap vs unchecked C (`183.8 ms` vs `168.6 ms`). Clang 23.1.5 compiles the same checked loop to a single `jo` (no flag register). `QUILL_COLD`/`QUILL_UNLIKELY` annotations keep panic paths out of the hot path (`a2587bd`).

---

## 4. Critical Risks

| Risk | Severity | Mitigation |
| --- | --- | --- |
| Silent memory unsafety from global temp flushing (BUG-01) | Critical | Scoped `flush_temps_since(mark)` + ASan tests (Stage 2.1) |
| Out-of-bounds `memmove` on negative `arr.remove` (BUG-02) | Critical | Normalize index in `q_arr_remove_raw` + ASan test (Stage 2.2) |
| Missing return -> NULL deref (BUG-03) | Critical | Definite-return analysis + NORETURN panic fallback (Stage 2.3) |
| Silent numeric truncation/saturation in M1 (BUG-05) | High | `errno == ERANGE`, `isfinite`, RFC 8259 JSON parser (Stage 3.1) |
| Single-pass codegen ceiling blocking generics/closures | High | Plan typed HIR pass (P2) without breaking C11 backend |
| Non-atomic RC + uncollected cycles | Medium | Document clearly; design `Weak[T]` and `Shared[T]` before threads |
| Codegen invariants that break when `if`/`match`/block become general expressions or `?` is added (destructive `flush_temps`, `break`/`continue` not releasing temps, `borrow_root_is_local` vs `var` reassignment) | High | Catalogued in [`QUILL_PHASE10A_REPORT.md`](QUILL_PHASE10A_REPORT.md) §5; fixed in Phase 10B M0 before HIR work |
