# Quill — Post-M6 P0–P2 Remediation Report

**Date:** 2026-12-23
**Branch:** `mission01-maturation`
**Base commit:** `1eb050381df0ce4cc46c1d82f3d89e9096577f96`
**Scope:** P0–P2 remediation mission — fix the four High findings H-1..H-4 from [`QUILL_POST_M6_ARCHITECTURE_AUDIT.md`](QUILL_POST_M6_ARCHITECTURE_AUDIT.md), plus H-1/H-2/H-3/H-4/M-2 regressions, verification matrix, independent review, and documentation.
**Predecessor:** [`QUILL_POST_M6_ARCHITECTURE_AUDIT.md`](QUILL_POST_M6_ARCHITECTURE_AUDIT.md) (audit at `1eb0503`, verdict NOT READY). Historical M5/M5.1/M6 reports are preserved unchanged.

---

## 1. Executive summary

The four High-severity defects confirmed by the post-M6 architecture audit are fixed in the default Typed-HIR code generator (`src/codegen/hir_gen.rs`) and the independent verifier (`src/hir/verify.rs`), under one coherent semantic model:

| Finding | Defect | Status |
| --- | --- | --- |
| **H-1** | Use-after-free writing to an array/map index when the RHS reassigns the base container | **Fixed** — assignment places snapshot base/key into owned retained temps before the RHS |
| **H-2** | Use-after-free of an owned map key when the RHS releases/reassigns the key | **Fixed** — owned keys retained into place snapshots before the RHS |
| **H-3** | Early-exit `ensures` dereferences NULL from zero-initialized hoisted locals | **Fixed** — hoisted contract-visible root locals initialized to canonical valid zeros; verifier rule added |
| **H-4** | Unsequenced C evaluation of non-owned subexpressions; skipped side effects on `?` failure | **Fixed** — strict left-to-right materialization across all multi-subexpression constructs; `?` failure after earlier effects, temps released |
| M-2 | `[value; count]` re-evaluated `value` once per iteration | **Fixed in-scope** by value materialization |

Independent adversarial review (Agent F) found **no remaining memory-safety, ownership, verifier, or evaluation-order defect** in the four classes, verified with its own GCC/Clang sanitizer probes at `-O0`/`-O2`, and approved the remediation (only Low/Info observations, §13). The full verification matrix was executed by the lead and independently by Agent E; all mandatory stages pass (exact counts in §12). One descriptive commit records the change on `mission01-maturation`; legacy backend `src/codegen/{mod,expr,stmt}.rs` is untouched.

**Scope notes:** M-1, M-3..M-9 and L-1..L-10 are deferred (§15). No M7/P3/P4 work was performed. The `s +=` in-place append fast path is now always a copy (performance only, Low, §14).

---

## 2. Verified starting state

- Branch `mission01-maturation`, `HEAD = 1eb050381df0ce4cc46c1d82f3d89e9096577f96`, clean working tree (the audit commit).
- Toolchain: `rustc`/`cargo` 1.99.1, GCC 16.2.1, Clang 23.1.5, Linux (this workstation).
- Audit verdict at base: **NOT READY**. H-1..H-4 confirmed High; M-3 initially High, reclassified High→Medium by audit reviewer; M-4 kept Medium.
- Baseline matrix reproduced at base before any edit (Agent E, worktree at `1eb0503`): `cargo test` debug and release 119/119; Typed-HIR `quill test tests/` 22/22 (22 files); legacy 18 passed/0 failed/4 skipped; GCC and Clang `check_memory.sh` 11/11; `test_arith_panics.sh` 54/54; `test_overflow_fallback.sh` 5,819/5,819 (621 expected panics); `test_validation_scripts.sh` 18/18; `fuzz.sh` PASS; `mutation_check.sh` 12/12; `stress_test.sh` OK; `m5_main_result_probe.sh` PASS.

---

## 3. Original reproductions H-1–H-4

Reproductions from the audit (source preserved at `/tmp/quill/remed/h*.quill`):

**H-1 — array assignment base UAF**
```quill
fn main() {
    var a: [str] = ["a".repeat(2)];
    a[0] = { a = ["new".repeat(2)]; "rhs".repeat(2) };
    println(a[0]);
}
```
At base: ASan `heap-use-after-free` in `q_arr_at_raw` (rc=141). The generated C captured the old `a` pointer before the RHS, the RHS reassigned `a` (releasing the old array), then wrote through the freed pointer.

**H-2 — map key UAF**
```quill
fn main() {
    var k = "key".repeat(3);
    var m: Map[str, str] = Map.new();
    m[k] = { k = "other".repeat(3); "x".repeat(2) };
    println(m.len());
}
```
At base: ASan `heap-use-after-free` in `q_key_hash` via `q_map_set_raw` (rc=141). The key was copied as a raw `QStr` without retaining; the RHS released it.

**H-3 — early-exit `ensures` NULL dereference**
```quill
struct Person { name: str, tags: [str] }

fn early(x: int) -> Option[int]
    ensures { p.name.len() > 0 || x < 0 }
{
    let v = None?;
    let p = Person { name: "bob", tags: ["a"] };
    return Some(v);
}

fn main() { let r = early(1); println(r.is_none()); }
```
At base: generated C read `((_t_3)->len)` where `_t_3` was the NULL `f_name` of a zero-initialized hoisted struct. UBSan: `member access within null pointer of type 'struct QStrHdr'` (rc=1); plain binary SIGSEGV (exit 139). The array `contains` shape (`q_arr_retain` returning NULL then `(_t_3)->len`) produced the same UBSan failure. A map `get_or` contract did not crash (runtime NULL guards; normal postcondition panic).

**H-4a — unsequenced argument evaluation**
```quill
fn mark(xs: [int], v: int) -> int { xs.push(v); return v; }
fn add(a: int, b: int) -> int { return a * 10 + b; }
fn main() {
    var xs: [int] = [];
    let r = add(mark(xs, 1), mark(xs, 2));
    assert(r == 12);
    assert(xs[0] == 1);
    assert(xs[1] == 2);
}
```
At base: generated C `qf_0_add(qf_0_mark(q_arr_retain(v_xs_0), 1LL), qf_0_mark(q_arr_retain(v_xs_0), 2LL))`. GCC 16.2.1 `-O2` evaluated the second argument first and panicked on `xs[0] == 1` (rc=134); Clang 23.1.5 `-O0` passed (rc=0); logs `2,1` vs `1,2`.

**H-4b — skipped earlier side effect on `?` failure**
```quill
fn note(xs: [int], v: int) -> int { xs.push(v); return v; }
fn get(ok: bool) -> Option[int] { if ok { return Some(1); } return None; }
fn combine(a: int, b: int) -> int { return a * 10 + b; }
fn run(xs: [int], ok: bool) -> Option[int] {
    let x = combine(note(xs, 7), get(ok)?);
    return Some(x);
}
fn main() {
    var xs: [int] = [];
    let r = run(xs, false);
    assert(r.is_none());
    assert(xs.len() == 1);
}
```
At base: `get(ok)?` emitted its failure branch before the call statement, so `note(xs, 7)` never ran on the failure path; `xs.len() == 1` failed (panic at the assertion).

**Post-fix lead re-run of the five original repros** (built with `quill build --emit-c`, compiled with GCC and Clang `-std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer`, run with `ASAN_OPTIONS=detect_leaks=1`):

| Repro | GCC | Clang | Output / diagnostics |
| --- | --- | --- | --- |
| h1 | rc=0, no sanitizer | rc=0, no sanitizer | `newnew` |
| h2 | rc=0, no sanitizer | rc=0, no sanitizer | `1` |
| h3 | rc=134, no sanitizer | rc=134, no sanitizer | `quill panic (line 4): postcondition failed` (defined panic) |
| h4a | rc=0, no sanitizer | rc=0, no sanitizer | (no output; asserts pass) |
| h4b | rc=0, no sanitizer | rc=0, no sanitizer | (no output; asserts pass) |

---

## 4. Root causes

- **H-1** — In `gen_assign`, the `HirExprKind::Index` destination captured `base_c`/`idx_c` as raw C code (pointer) before generating the RHS. The RHS could reassign the base local, releasing the old container; the subsequent `q_arr_at_raw(base_c, idx_c)` / `q_map_set_raw(base_c, ...)` used freed storage. Same defect class M5.1 fixed for method receivers (`snapshot_receiver`), but assignment places were uncovered. Applies to simple and compound assignment.
- **H-2** — The map key was captured as a raw C copy (`QStr idx_c = iv.code;`, no retain) before the RHS. The RHS could reassign/release the key; `q_key_hash` in `q_map_set_raw` then hashed freed storage.
- **H-3** — `zero_expr` returned `q_empty_str` for a bare `Str` but `(CType){0}` for structs/enums/`Option`/`Result`/arrays/maps/JSON, leaving nested `QStr` fields NULL and containers NULL pointers. Root-scope `let` locals referenced by `ensures` are hoisted at function entry and zero-initialized; an early `?`/`return` evaluates the contract on those zeros. M6 only made `ArrLen`/`ArrIsEmpty` NULL-safe (plus runtime map guards); string-field length and `arr.contains` dereferenced NULL. `verify_hir_post_m4` had no rule requiring `ensures` locals to be initializable across exits.
- **H-4** — For non-owned types (`int`, `bool`, `float`, `()`), `gen_expr` left the value as a C expression string, so several side-effecting subexpressions were emitted inside one C expression whose evaluation order is unspecified (`FnCall` args, `eval_args`, `Binary` operands, `ArrayRepeat` count/value, `ForRange` bounds, `Index` read). Additionally `gen_try` emitted the failure branch before the enclosing call statement, so earlier argument expressions were never evaluated when a later argument propagated `?`; owned materialized temps were also not released on that failure path (M6 partial fix existed for `?` temp release inside statements).
- **M-2** — `ArrayRepeat` emitted the `value` expression inside the generated loop for non-owned element types, so `[tick(log); 3]` called `tick` three times.

---

## 5. Semantic decisions

1. **Evaluation order:** strictly left-to-right at source encounter for every construct: function, builtin, stdlib and method arguments (eager, including `get_or`/`unwrap_or`/`ok_or` defaults; `assert` currently accepts a single argument — `E113` — so there is no reachable two-arg message path to order); non-short-circuit binary operands (lhs before rhs, including string concatenation); `ArrayRepeat` value then count; `ForRange` from then to; index base then index; assignment place components (base, then index/key) then RHS. `&&` and `||` keep short-circuit evaluation byte-for-byte. On a `?` failure, the failure occurs **after** all earlier subexpressions have executed, and pending temporaries are released before the early exit (no leaks).
2. **Assignment places:** the place is captured left-to-right before the RHS: base snapshot immediately after base evaluation (owned container retained into a registered temp; non-owned non-atom copied into a `_mv_N` C local), then index/key snapshot (owned retained temp; scalar copy), then RHS, then write through the snapshot. A base reassigned in the RHS therefore receives no write; the write goes to the captured old container. Compound assignment reads the old value before the RHS for `Local`, `FieldAccess` and `Index`. Simple field assignment keeps re-resolving the root local at write time (stack address is stable): if the root is rebound in the RHS, the write targets the current struct's field — this asymmetry with index places is documented, not accidental. `str +=` reconciles aliasing: the old value is retained into the snapshot temp so `q_str_append` sees `rc >= 2` and copies, and the marked-moved old value is not double-released.
3. **Valid-zero policy (H-3):** every hoisted root `let` local referenced by `ensures` is initialized at entry to a canonical **valid zero** of its type:
   - scalars: `0` / `false` / `Q_UNIT`; `Str`: `q_empty_str`;
   - `Array`: fresh empty `QArr*` with element hooks set; `Map`: fresh empty `QMap*` with key/value hooks;
   - `Json`: `q_json_nullv()`;
   - `Struct`: `(T){0}` then each field recursively valid-zeroed;
   - `ADT`: tag 0 + variant-0 payload recursively valid-zeroed (`Option` tag 0 = `None`; `Result` tag 0 = `Ok(zero payload)`; user enum = first declared variant).
   `zero_expr` remains the inert storage zero for scratch/tag-disciplined slots (`rv` under SingleEpilogue, try slot `tf`, `OptOkOr`/`ResOk`/`ResErr` results) where tag checks precede reads. Three no-tail fallthrough returns use `valid_zero_expr`. Overwriting a hoisted local (`Let`) releases the old value first, so owned zero values never leak. Existing runtime NULL guards are kept as defense-in-depth. Contract-mutating `ensures` blocks remain allowed and safe.
4. **Verifier rule:** every local referenced by an `ensures` clause must be a function parameter, the `result` binding (`body.ensures_result`), a root-scope `let`/`var` local, or a binder introduced inside the clause itself (match pattern / nested `let` inside the clause). Anything else is rejected by `verify_hir_post_m4` with `ensures reads local ... that is not a parameter, result, or root \`let\` local` (surfaced as `E999` internal verification diagnostic by the CLI). Clause-internal binders are allowed because they are initialized within the clause expression itself and codegen can keep them valid.

---

## 6. Implementation details

All production changes are in the default backend and verifier; the legacy backend `src/codegen/{mod,expr,stmt}.rs` has **zero diff**.

### `src/codegen/hir_gen.rs` (+445/-~30 lines region)

- **Helpers (L52–80):** `looks_like_int_literal`, `looks_like_float_literal` — shape checks for C literals used to classify materialization atoms.
- **Valid zero (L407–566):** `zero_expr` (unchanged doc'd inert zero), `valid_zero_expr` (L424) and `emit_valid_zero_into` (L518) — type-directed canonical valid zero construction for scalars, `Str`, `Array` (with hooks), `Map` (with hooks), `Json`, structs and ADTs (recursively, tag 0 + variant-0 payload).
- **Function entry hoisting (L1184–1208):** computes `ensures_locals = hir::analysis::collect_expr_locals(body, &hf.ensures)`; hoisted root locals referenced by `ensures` are initialized with `valid_zero_expr`; others keep the inert `zero_expr`.
- **No-tail fallthrough (L1264–1290):** three return paths that fall off the function end use `valid_zero_expr` for the `ensures`-visible value.
- **Hoisted `Let` overwrite (L1516–1528):** when a `Let` writes to a hoisted local, `release_call(lty, cname)` runs **before** the store so the entry zero (inert or valid) is released.
- **Materialization (L3206–3477):** `is_material_atom` (L3408), `materialize_value` (L3438) — returns temps as-is; for owned values skips `q_empty_str`/`_qs_*` (immortal) else retains and registers a new temp (`new_temp`, `moved=false`); for non-owned atoms (literals, `_`-prefixed compiler copies that are unchanged) passes through; otherwise emits a fresh `_mv_N` C local copy (untracked, no RC). `is_addressable_code` (L3465) supports place capture. `snapshot_receiver` (L3482) unchanged.
- **Assignment (`gen_assign`, L1964):**
  - `Local` compound (L1978–2010): captures old value before the RHS into a temp; `str +=` retains the old value into the snapshot temp and marks ownership so `q_str_append` copies; reconcile avoids double release.
  - `Index` (L2053–2295): base evaluated, then `materialize_value` snapshots the owned base before index; index evaluated then materialized (owned key retained temp; non-owned copied or scalar); key type from `TyKind::Map(kty,_)`, otherwise the index type; compound reads the old element before the RHS; write through the snapshot; all snapshots are flushed at statement end.
  - `FieldAccess` (L2210–2332): simple assignment retains the current behavior (`gen_field_lvalue` re-resolves root local at write time, stack address stable) with `_mv_` materialization of the RHS where needed; compound captures the old field value before the RHS; `str +=` reconciles with the lvalue.
- **Index read (L2688–2700, `@h2-index-materialize`):** after the fusion early return, `gen_expr(base)` is materialized **before** evaluating the index, and the index materialized after — base evaluated then index, each once.
- **Left-to-right materialization anchors:**
  - `FnCall` arguments: L2436 (`@h4-eval-materialize`) and `eval_args` L2498;
  - non-short-circuit `Binary` lhs L2442 and rhs L2498-class site (lhs materialized before rhs); `And`/`Or` untouched;
  - `Builtin` call site L1762 (`@h4-eval-materialize`);
  - `ArrayRepeat` value then count L2603, L2609 (`@h4-array-repeat`), also fixing M-2 single evaluation;
  - `ForRange` `from` materialized before `to` L3130 (`@h4-eval-materialize`);
  - `StrLen`/`StrIsEmpty` etc. read valid zeros now, NULL runtime guards retained as defense-in-depth.
- `emit_try_failure_exit` (L1365) keeps `emit_temp_releases_since(0)` (`@m6-try-temp-release`) so `?` failure releases materialized temps.

### `src/hir/analysis.rs`

- L390: `pub(crate) fn collect_expr_locals(body, roots) -> HashSet<LocalId>` made `pub(crate)` so codegen hoisting and the verifier share one traversal.

### `src/hir/verify.rs`

- L415–478: new safe-zero rule for `ensures` locals (params, result binding, root `let`/`var`, or clause-internal binder); error message `ensures reads local {:?} that is not a parameter, result, or root \`let\` local`.
- L981–1069: `collect_contract_bound_locals(body, roots)` — collects match-pattern binders and nested-`let` binders introduced inside clause expressions (not body-scope locals), so valid contracts with match binders are accepted while body nested-scope locals are rejected.

### `src/hir/mod.rs`, `src/hir/check_tests.rs`

- `mod regression_tests;` wired; integration list extended with the 8 new `.quill` files (7 memory + 1 eval-order suite).

### Tests and scripts

- New `src/hir/regression_tests.rs` (652 lines, 10 tests, §10).
- 7 new `tests/memory/remediation_*.quill` + `tests/remediation_eval_order_test.quill`.
- `scripts/validate.sh`: separate `CC=gcc` and `CC=clang` memory-suite steps.
- `scripts/mutation_check.sh`: 5 new anchors (array-repeat materialization, `eval_args` materialization, index-read base snapshot, ensures hoist valid zero, valid-zero struct/array shape) — 17 anchors total.

---

## 7. Ownership and initialization invariants

1. **Place snapshots own what they capture.** Any owned base/key captured for an assignment place is retained into a registered `Temp` (`moved=false`) before the RHS runs. Because it is registered, normal statement flush (and `?` failure release) releases it exactly once; because it is retained, the container/key stays alive regardless of what the RHS does to the original local. A non-owned place component is copied into a fresh `_mv_N` local so later C-level mutation of the source local cannot change the captured value. Scalar keys are copied by value.
2. **Materialized evaluation temps are registered.** `materialize_value` on an owned expression produces a retained, registered temp; it is never marked moved until consumed (`take_owned`) and is released by the enclosing statement mark or by `emit_try_failure_exit` on `?` failure. Non-owned non-atoms become untracked `_mv_N` copies with no RC. Atoms (literals, unchanged compiler temporaries) are skipped. No path both moves and flushes a temp: `take_owned` sets `moved=true`, which `emit_temp_releases_since` skips.
3. **Valid zero is a total, well-formed value.** Every hoisted local read by `ensures` is initialized at entry with a valid zero of its exact monomorphized type: owned fields are either immortal (`q_empty_str`) or freshly allocated with proper element hooks; every tagged union has tag 0 with the variant-0 payload valid-zerod. Reads of those values in contracts are memory-safe (empty containers have length 0; `.first()`/`.last()` would panic cleanly as a defined postcondition panic, never UB).
4. **Overwrite releases the previous zero.** A hoisted `Let` releases the current slot value before storing the real value, so the valid zero's allocation (array/map/string retains) never leaks; nested fields are freed by the type's `release_call`.
5. **Contract locals must be hoistable.** The verifier rejects any `ensures` reference to a local that is not a parameter, result binding, root `let`/`var`, or clause-internal binder; those are exactly the locals codegen keeps valid across every exit.
6. **Inert zero stays inert.** Scratch/tag-disciplined slots (`rv` initialized under SingleEpilogue, try slot `tf`, `OptOkOr`/`ResOk`/`ResErr` result slots) that are read only after a tag/discriminant check keep `zero_expr`; no valid zero is required there because no untagged read occurs before initialization.
7. **`s +=` aliasing:** compound string append retains the old value into the snapshot temp, guaranteeing `q_str_append` observes `rc >= 2` and allocates a copy rather than mutating shared storage in place; the moved flags ensure the old value is released exactly once (by the snapshot temp or the local assignment path, not both).

---

## 8. Evaluation-order rules (by construct kind)

| Construct | Order | Mechanism |
| --- | --- | --- |
| Function call args | left → right, each exactly once | each arg materialized before the next (`@h4-eval-materialize`) |
| Builtin / stdlib call args | left → right | `eval_args` / builtin site materialization |
| Method call receiver + args | receiver first (snapshot), then args left → right, eager defaults (`get_or`, `unwrap_or`, `ok_or`) | `snapshot_receiver` + `eval_args` materialization |
| Binary non-short-circuit (`+ - * / % == != < <= > >=`, string `+`) | lhs before rhs | lhs and rhs materialized (`@h4-eval-materialize`) |
| `&&`, `||` | lhs; rhs only if needed (short-circuit preserved) | untouched byte-for-byte |
| Unary/cast/field access | operand evaluated once | single subexpression |
| Index expression read | base before index | base + index materialized (`@h2-index-materialize`) |
| Assignment place `base[idx]` | base, then index/key, then RHS, then write through snapshots | place snapshot |
| Compound assignment (`local op= rhs`, `p.f op= rhs`, `a[i] op= rhs`) | old value captured (after place capture) before RHS; RHS; combine; write | old-value capture temp |
| Struct field simple assignment | RHS (root local re-resolved at write time) | `gen_field_lvalue` |
| `ArrayRepeat` | value once, then count | value then count materialized (`@h4-array-repeat`) |
| `ArrayLit`, `StructConstruct`, `EnumConstruct` | each element/field in source order; each is lowered to its own C statement | C statement sequencing |
| `ForRange` | `from` before `to` | `from` materialized before `to` |
| `ForIter` | iterable evaluated once before loop | existing lowering |
| `if` / `match` / `while` condition, scrutinee, guards | evaluated once in order | single-expression lowering |
| `?` | operand first; on failure, after all earlier subexpressions have executed, pending temps released, then early exit (`ensures` → scope cleanup) | `gen_try` + `emit_try_failure_exit` |
| Assignment RHS failure via `?` | place snapshots and earlier effects have run; snapshots are released on exit; no write occurs | registered temps released by `?` path |

---

## 9. Generated C analysis (representative)

Built from `/tmp/quill/remed/lead_c/rep.quill` with `quill build rep.quill --emit-c` after the fix.

**H-1 place snapshot (array):**
```c
QArr* _t_36 = q_arr_retain(v_a_0);
/* ... RHS executes: v_a_0 reassigned, old array's refcount still held by _t_36 ... */
QStr *_ep_46 = (QStr *)q_arr_at_raw(_t_36, 0LL);
/* write through _ep_46; element assigned */
q_arr_release(_t_36);
```
The RHS rebinding `v_a_0` releases only the local's reference; `_t_36` keeps the old array alive and the write goes to the **old** container. ASan+LSan clean, GCC and Clang.

**H-2 key snapshot (map):**
```c
QMap* _t_50 = q_map_retain(v_m_2);
QStr _t_51 = q_str_retain(v_k_1);
/* RHS: v_k_1 = "other".repeat(3) */
QStr _vp_58 = _blk_57;
q_map_set_raw(_t_50, &_t_51, &_vp_58);
q_str_release(_blk_57);
q_str_release(_t_51);
q_map_release(_t_50);
```
Both container and owned key are retained before the RHS; the key hash/compare runs on the retained snapshot.

**H-3 valid-zero hoisting and contract read:**
```c
static Q_GOi qf_0_early(int64_t v_x_0) {
    int64_t v_v_1 = 0;
    Q_0__Person _z_14 = (Q_0__Person){0};
    _z_14.f_name = q_empty_str;
    QArr *_z_15 = q_arr_new(sizeof(QStr), 1);
    _z_14.f_tags = _z_15;
    Q_0__Person v_p_2 = _z_14;
    ...
    /* on ? failure: */
    QStr _t_18 = q_str_retain((v_p_2).f_name);   /* q_empty_str, immortal */
    int64_t _mv_19 = (_t_18)->len;                /* 0, never NULL */
    ...
    q_str_release(_t_18);
    q_drop_Q_0__Person(&(v_p_2));
    return _tryret_17;
}
```
The contract reads a fully-formed `Person` whose `name` is `q_empty_str` and `tags` is an empty hooked `QArr`; nested struct/enum/array/map/Json zeros are built recursively in the same way.

**H-4 left-to-right argument materialization:**
```c
QArr* _t_60 = q_arr_retain(v_xs_3);
int64_t _mv_61 = qf_0_mark(_t_60, 1LL);
QArr* _t_62 = q_arr_retain(v_xs_3);
int64_t _mv_63 = qf_0_mark(_t_62, 2LL);
v_r_4 = qf_0_add(_mv_61, _mv_63);
```
The calls are now separate C statements in source order; the compiler may no longer interleave them.

**Compound local assignment with RHS side effect:**
```c
int64_t _oldv_64 = v_b_5;
int64_t _nv_65 = 10LL;
v_b_5 = _nv_65;
int64_t _blk_66 = 2LL;
v_b_5 = q_add_i(_oldv_64, _blk_66, 24);
```
The old value is read before the RHS block runs; the RHS's reassignment of `b` is visible afterwards.

The generated program ran clean under GCC ASan/UBSan/LSan (`ok`, rc=0).

---

## 10. Regression tests

### New `.quill` suites (all start with `// quill-test: hir-only`)

| File | Lines | Covers |
| --- | ---: | --- |
| `tests/memory/remediation_h1_place_lifetime.quill` | 101 | array/map place snapshots, simple + compound, RHS rebinding base/index/key, nested bases, self-assignment |
| `tests/memory/remediation_h2_key_lifetime.quill` | 130 | owned map keys: rebind/clear/remove in RHS, struct keys, `Map.set/get_or/has/remove` argument order |
| `tests/memory/remediation_h3_contract_zero.quill` | 191 | valid zeros for `str`, `[str]`, `Map`, `Json`, structs, enums, nested `Option`/`Result`; early `?`/return, overwrite, loops, no-tail |
| `tests/memory/remediation_h4_eval_order.quill` | 230 | argument/operand/builtin/stdlib/method order, eager defaults, index base-before-index, struct literals, arrays, ranges |
| `tests/memory/remediation_h4_try_effects.quill` | 132 | `?` failure after earlier side effects; owned temp release on `?` |
| `tests/memory/remediation_m2_array_repeat.quill` | 71 | `[tick(log); 3]` evaluates value once; value before count |
| `tests/memory/remediation_combined.quill` | 86 | cross-finding combinations (place + contract + `?` + order) |
| `tests/remediation_eval_order_test.quill` | 361 | exact-order assertions across all constructs with side-effecting probes |

### `src/hir/regression_tests.rs` (652 lines, 10 `#[test]` functions)

1. `remediation_h1_h2_sanitized_gcc_clang` — H-1/H-2 programs under GCC and Clang ASan/UBSan/LSan.
2. `remediation_h3_safe_zero_paths_gcc_clang` — valid-zero contract paths, no sanitizer reports.
3. `remediation_h3_contract_failure_panics_cleanly_gcc_clang` — failed `ensures` panics with "postcondition failed", no UB.
4. `remediation_h4_eval_order_gcc_clang_parity` — GCC/Clang `-O0`/`-O2` identical output for order probes.
5. `remediation_h4_try_effects_and_owned_cleanup_gcc_clang` — `?` failure effects and owned temp cleanup.
6. `remediation_m2_array_repeat_single_evaluation_gcc_clang` — M-2 single evaluation.
7. `remediation_clean_panics_defined_behaviour_gcc_clang` — defined panics under sanitizers.
8. `remediation_verifier_rejects_ensures_reading_nested_let` — mutates HIR to move root `let` into a nested block; `verify_hir_post_m4` must error with `ensures reads local`.
9. `remediation_verifier_accepts_match_binder_in_ensures` — match-pattern/nested-`let` binders inside `ensures` are accepted by verifier and compile.
10. `remediation_h4_try_failure_releases_owned_temps_gcc_clang` — LSan checks owned temps released on `?` failure.

### `src/hir/check_tests.rs`
Integration list extended with the 8 new `.quill` files (they must lower, check, verify, and emit C cleanly in the Rust test suite).

### Pre-fix failure evidence (base worktree `1eb0503`, Agent E)
All 8 new `.quill` files failed at base (rc=1): `remediation_combined` (ASan UAF `q_arr_at_raw`), `remediation_h1_place_lifetime` (ASan UAF `q_arr_at_raw`), `remediation_h2_key_lifetime` (ASan UAF `q_key_hash`), `remediation_h3_contract_zero` (UBSan NULL member access), `remediation_h4_eval_order` (assertion panic, exit 134), `remediation_h4_try_effects` (assertion panic, exit 134), `remediation_m2_array_repeat` (assertion panic, exit 134), `remediation_eval_order_test` (assertion panic line 112). Base `check_memory.sh` (GCC): 11 existing files pass; all 7 new memory files fail (4 sanitizer diagnostics, 3 exit 134). Post-fix: all 8 pass (see §12).

### Mutation anchors
`scripts/mutation_check.sh` now has **17** anchors (5 new: array-repeat materialization, `eval_args` materialization, index-read base snapshot, ensures hoist valid zero, valid-zero struct/array shape). Lead run: **17/17 detected** (exit 0).

---

## 11. GCC/Clang sanitizer results

**`tests/memory/` (18 files — 11 existing + 7 new), `check_memory.sh` with ASan+UBSan+LSan:**
- `CC=gcc`: **18/18 ok**, rc=0.
- `CC=clang`: **18/18 ok**, rc=0.

**Probe evidence beyond the repository suite:**
- Phase A (H-1/H-2 places) probes p01–p33, GCC+Clang sanitizers clean; memory 11/11 both; 22/22 HIR tests.
- Phase D (H-4) probes p1–p5, p7–p22: GCC+Clang `-O0`/`-O2` identical stdout; sanitizers clean; eager defaults probe outputs `5 / 1 / 1 / 1`.
- Phase C (H-3) matrix: 81 builds × GCC+Clang ASan/UBSan/LSan — 0 sanitizer/leak/timeout failures; 52 ok, 19 clean `postcondition failed` panics, 10 clean defined panics (the `scope_nested` probe is rejected at checking with `E100` before codegen).
- Phase B (H-2) probes: 33 probes × GCC/Clang × `-O0`/`-O2` clean, plus two index-read probes.
- Agent F's independent probes (all clean, identical GCC/Clang `-O0`/`-O2` outputs, zero sanitizer output): H-1/H-2 place/key variants, `str +=` rebind, H-3 recursive struct/enum/named-field/notail, `Inline`/`SingleEpilogue` strategies, H-4 order/cleanup/receiver-snapshot probes.
- Lead's original repro re-run under sanitizers: §3 table.

---

## 12. Complete verification matrix

All rows were run freshly by the lead on the working tree after the final edits (unless noted), 2026-12-23; logs under `/tmp/quill/remed/lead_*.log` and `/tmp/quill/remed/E/`.

| Stage | Command | Result | rc |
| --- | --- | --- | ---: |
| Build (debug) | `cargo build` | success (0 warnings reported) | 0 |
| Tests (debug) | `cargo test` | **129 passed, 0 failed** | 0 |
| Build (release) | `cargo build --release` | success | 0 |
| Tests (release) | `cargo test --release` | **129 passed, 0 failed** | 0 |
| Typed-HIR suite | `./target/release/quill test tests/` | **30 passed, 0 failed** (30 files; includes 2 assertion-free helper modules per audit M-5b) | 0 |
| Legacy suite | `QUILL_BACKEND=legacy ./target/release/quill test tests/` | **18 passed, 0 failed, 12 skipped** (all HIR-only files skipped) | 0 |
| Memory GCC | `CC=gcc bash scripts/check_memory.sh` | **18/18 ok** | 0 |
| Memory Clang | `CC=clang bash scripts/check_memory.sh` | **18/18 ok** | 0 |
| Checked arith | `bash scripts/test_arith_panics.sh` | **54/54 ok** | 0 |
| Overflow fallback | `bash scripts/test_overflow_fallback.sh` | **5,819 cases, 621 expected panics — PASS** | 0 |
| Validation meta-tests | `bash scripts/test_validation_scripts.sh` | **18 checks — PASS** | 0 |
| Fuzz | `bash scripts/fuzz.sh` | frontend 1 test PASS + runtime **100,000 iterations** ok | 0 |
| Mutation | `bash scripts/mutation_check.sh` | **17/17 detected** | 0 |
| Stress | `bash scripts/stress_test.sh` | `STRESS SUITE OK` (includes ASan+UBSan+LSan mem_heavy rc=0) | 0 |
| M5.1 probe | `bash scripts/m5_main_result_probe.sh` | PASS | 0 |
| Original repros | h1, h2, h3, h4a, h4b × GCC/Clang sanitized | §3 table; all fixed | 0 / 134 (defined panic h3) |
| `validate.sh` (full) | `bash scripts/validate.sh` | all 10 stages PASS (`VALIDATION OK`), including benchmarks | 0 |

**`validate.sh` full (unmodified script, all stages, log `/tmp/quill/remed/lead_validate_full.log`):** `PASS cargo tests`; `PASS quill tests`; `PASS memory suite (GCC, ASan+UBSan+LSan)`; `PASS memory suite (Clang, ASan+UBSan+LSan)`; `PASS arith panics (-O0 and -O3 -DNDEBUG)`; `PASS portable overflow fallbacks`; `PASS validation script meta-tests`; `PASS fuzzing`; `PASS mutation testing`; `PASS benchmarks`; **`VALIDATION OK`, rc=0**. No stages skipped, no exclusions needed.

**Unavailable configurations:** none of the required configs were unavailable on this machine (GCC 16.2.1, Clang 23.1.5 both present; ASan/UBSan/LSan supported).

---

## 13. Independent review findings

An independent adversarial reviewer (read-only on the repository; did not participate in implementation) reviewed the complete uncommitted diff plus all untracked test files, then built and ran its own counterexample probes against GCC and Clang (`-O0`/`-O2`, ASan+UBSan+LSan, LSan detect_leaks) under `/tmp/quill/remed/F/`.

**Verdict: all four High findings are genuinely resolved.** No memory-safety, ownership, verifier, or evaluation-order regression found in any attack surface constructed (assignment places/keys/compound ops/self-assignment/RHS removal/failed `?` in place components; recursive structs/enums/named-field variants/contract helper functions; eager defaults and receiver snapshots; `?` failure at every expression position; `Inline` and `SingleEpilogue`). Repository checks re-run read-only: `quill test tests/` 30 passed/0 failed; `check_memory.sh` 18/18 GCC and 18/18 Clang; `cargo test --release hir::regression_tests` 10 passed.

**Low/Informational observations (none blocking):**
1. **Low (performance):** retaining the old value into a snapshot temp for `s +=` defeats `q_str_append`'s in-place fast path (runtime rc is always ≥ 2, so it always allocates/copies; the `nr == old` success branch is practically dead). Correctness and leak-freedom unaffected. Deferred.
2. **Info:** `remediation_h4_eval_order_gcc_clang_parity` outer stdout check looks for `"ok"` (printed unconditionally on success); actual protection is in-program asserts (non-vacuous). `remediation_h4_try_failure_releases_owned_temps_gcc_clang`'s `while` exits on first `?` propagation, so its trailing `assert(a == 0)` is unreachable; LSan still catches the leak in the first iteration.
3. **Info:** `gen_field_lvalue` non-local-base branch is unreachable via the typechecker (`E307`); defensive only.
4. **Info:** `.first()`/`.last()` on an empty valid-zero array in `ensures` panics cleanly (memory-safe, defined postcondition panic); contracts wanting totality should use `is_empty()`/`len()`.
5. **Info:** the language accepts only one argument to `assert` (`E113`), so the documented "eager assert message" case has no reachable two-arg path.

Agent E independently validated the final suite on the fixed tree (counts match §12) and confirmed the pre-fix baseline evidence from a clean worktree at `1eb0503` (then removed). Earlier agents A–D verified each phase's probes under both compilers and sanitizers.

---

## 14. Known limitations

- **`s +=` fast path:** always copies (perf regression only) due to the retained snapshot; could be recovered by special-casing the non-aliased RHS path in a future performance pass.
- **Valid-zero semantics are a language design choice:** an `ensures` clause evaluated on an early exit observes a canonical valid zero (empty string/array/map, `Json` null, `false`/`0`, `Option` `None`, `Result` `Ok(zero)`, first enum variant) for root locals declared later. Contracts that index into empty containers (e.g. `xs.first()`) can panic as a defined postcondition failure; this is memory-safe and intentional.
- **Verifier accepts clause-internal binders** (match patterns and nested `let` inside `ensures`) as valid contract locals; they are initialized by the clause itself.
- **`assert` has a single argument** in this language version; the planned eager-message rule currently has no reachable case.
- **Legacy backend excluded:** `src/codegen/{mod,expr,stmt}.rs` unchanged; `QUILL_BACKEND=legacy` does not implement H-1..H-4 fixes or Option/Result/`?`.
- **`field assignment` asymmetry:** simple `p.f = rhs` re-resolves the root local at write time (writes the current struct's field if the RHS rebinds `p`), while index/compound places write through captured snapshots. Documented in §5.2 and `MEMORY_MODEL.md`.
- **SingleEpilogue early-exit leak (M-1)** remains; not in scope of H-1..H-4.
- **Performance probing:** `q_empty_str`/`_qs_*` atoms skip retain; materialization of non-owned subexpressions adds `_mv_N` locals (optimized away by C compilers).

---

## 15. Deferred Medium/Low findings

Deferred per mission scope (not required for H-1..H-4 correctness); all remain documented in the audit:

- **M-1** Medium — SingleEpilogue early-exit leak when a root owned local is moved only later on the normal path (45-byte LSan leak repro). Not addressed: H-3 ensures locals now valid-zero, but epilogue release set is unchanged.
- **M-3** Medium (design/spec) — mutability rules contradict `MEMORY_MODEL.md`: indexed writes through `let` struct/array paths accepted; `var arr: [S]; arr[0].x = 5` rejected `E307`. `MEMORY_MODEL.md` updated with a clarification note (see §16 docs); behavior unchanged.
- **M-4** Medium — exhaustive statement-position `match` with all arms returning/panicking falsely rejected `E145`.
- **M-5** Medium — test-evidence weaknesses (a M6 matrix skips 561/800 combos; b `quill test` counts files including 2 assertion-free helper modules; c sanitizer tests silently pass/skip when ASan unavailable; d mutation counts any non-zero as detected; e frontend fuzz only legacy `Gen`; f missing `?` interaction tests/weak assertions). This remediation adds stronger tests for H-1..H-4/M-2 but leaves the harness-level issues (b–e) intact.
- **M-6** Medium — legacy backend duplication/divergence; `QUILL_BACKEND` undocumented; `check` always HIR.
- **M-7** Medium — duplicated method/stdlib/builtin metadata; M7 plan names wrong target (`src/codegen/expr.rs`, legacy) and omits `hir_gen.rs`/`hir/mod.rs`/`verify.rs`.
- **M-8** Medium — stale/contradictory docs; living docs touched here (`QUILL_PROJECT_STATE.md`, `QUILL_NEXT_SESSION.md`, `QUILL_TEST_MATRIX.md`, `MEMORY_MODEL.md`, `QUILL_TYPED_HIR_DESIGN.md`), historical reports preserved, plan M7/M8 flagged.
- **M-9** Medium — `quill test` AST-based return-shape classification and temp sources in source tree.
- **L-1..L-10** Low — diagnostic categories (L-1..L-5), match duplicate cleanup (L-6), `return;` ensures/temp ordering (L-7), dead code/allow(dead_code) (L8), comment-string mutation anchor / E999 conflation (L-9), stress/validate script coverage gaps (L-10).

**Fixed in-scope:** **M-2** (`ArrayRepeat` single evaluation) via value materialization.

---

## 16. Remaining risks

- The valid-zero contract is a policy, not full static initialization analysis: a contract can still observe "empty" values on early exits and panic if it assumes non-empty content. This is now defined and memory-safe, but users should use `is_empty()`/`len()` or conditional clauses.
- `materialize_value`'s atom heuristic (`is_material_atom`, `is_addressable_code`, literal shape checks) is conservative but syntactic; `looks_like_float_literal` rejects negative exponents conservatively (harmless extra copy). Future expression shapes added to `gen_expr` must be audited for materialization (comment anchors `@h4-eval-materialize`, `@h4-array-repeat`, `@h2-index-materialize` mark the sites).
- `M-1` (SingleEpilogue leak on later-moved root locals) and `M-3` (mutability spec/implementation asymmetry) remain; M-1 is a leak (not memory corruption), M-3 is a design contradiction.
- Legacy backend is unfixed and remains a separate semantic surface; `QUILL_BACKEND=legacy` is not recommended for new code.
- Test-harness weaknesses M-5 (file-level test counts, sanitizer skip behavior, mutation false-positive classification) mean the green counts should be read together with the caveats in the audit and §12.
- Mutation anchors rely on exact source strings; future refactors must update them (L-9).

---

## 17. Final verdict

FULL SUCCESS — All four findings are fixed, original reproductions are resolved, regression tests are effective, the required verification matrix passes, independent reviews approve, documentation is complete, and the final commit is clean.

Supporting evidence: all 8 new `.quill` suites fail at base and pass after the fix; cargo debug/release 129/129; Typed-HIR 30/30; legacy 18 pass/0 fail/12 skip; GCC & Clang sanitizer suites 18/18 each; arith 54/54; overflow 5,819/5,819; meta-tests 18/18; fuzz PASS; mutation 17/17; stress OK; M5.1 probe PASS; `validate.sh` full `VALIDATION OK`. Independent reviews: Agent F adversarial review found only Low/Info observations and approved; Agent E independently validated the final suite and pre-fix baselines.
