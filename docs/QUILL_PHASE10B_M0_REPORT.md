# Quill — Phase 10B M0 Report: Temporary Lifetimes & Runtime Correctness Foundations

**Status: M0 COMPLETE** (see "Deviations" and "Remaining risks").
**Base:** `901c6ce` (Phase 10A docs commit, created this session on top of `e1515c8`).

## 1. Findings (verified against source)

The Phase 10A hazards are **real in the code but latent**: the current parser/codegen rejects `if`/`block`/`match` outside `let/var/return` initialisers (E130–E132), `return`/assignment as expressions (E133/E134), so no source program can today reach a `return`/`break` while an *outer expression* temporary is pending. I reproduced this: all four candidate repros (`foo(mk(), if c { return 1 } else { 2 })`, `continue` inside an argument, block-assign aliasing, var-root borrow) are rejected with E130/E131. Consequently **no old-binary miscompile could be demonstrated end-to-end**; this is why the defect-reproducing tests are unit tests on the analyses/temp API (two fail on the old logic, verified by temporarily reverting the fixes) plus an end-to-end guard suite. This is a fact, not an assumption.

| # | Hazard (10A) | Root cause | Fix |
|---|---|---|---|
| 1 | `expr_mentions_ident` on `If` called `block_may_mutate_var` | wrong predicate (mutates ≠ mentions) | new `block_mentions_ident`/`stmt_mentions_ident` |
| 2 | `stmt_may_mutate(Assign)` = `may_mutate(value)` | assignment itself is a mutation | `Stmt::Assign => true` |
| 3 | `emit_return_value` used destructive `flush_temps()` (`drain`) | single global `self.temps` list; an early-exit path mutated compile-time state shared with the fall-through path, so outer temps would be released only on the exit path | `emit_temp_releases_since(0)` (non-destructive) + `discard_temps_since` after the terminator |
| 4 | `break`/`continue` ignored temps | no temp mark per loop | `loop_temp_mark` parallel to `loop_mark` |
| 5 | `borrow_root_is_local` trusted every local, incl. `var` | a `var` can be reassigned by a later sibling expression | allowed for immutable `let`; for `var` only if no later sibling reassigns the root (`expr_reassigns_var`) |
| 6 | `collect_refs` `_ => {}` | silent drop on new variants | exhaustive match |
| 7 | `flush_temps()` (mark 0) inside nested constructs | would release outer expression temps | every function in `stmt.rs` that flushes takes `tmark = temps.len()` at entry and uses `flush_temps_since(tmark)` |

## 2. Architectural decision
The existing mark/release design (`temps` stack + marks, `flush_temps_since`, `emit_return_releases`) is **sufficient**; no new memory subsystem. Rule: *a construct only ever flushes temps it created (≥ its entry mark); a path that leaves the construct early releases ALL live temps non-destructively; the terminator then discards them from bookkeeping because control never reaches the fall-through releases.*

Deviation from plan item "immutable-only `borrow_root_is_local`": restricting to immutable `let` would add a retain/release to every `var` receiver/argument (hot `push`/`append` loops). The reassignment-aware rule is equally safe (no expression form can reassign today; the check is exact for future ones) and keeps emitted C unchanged.

## 3. Modified files
`runtime/quill_rt.h` (QUnit/Q_UNIT, per plan; unused yet), `src/codegen/mod.rs`, `src/codegen/expr.rs`, `src/codegen/stmt.rs`, `src/main.rs` (`collect_refs`), tests: `tests/memory/lifetime_m0.quill`, 7 unit tests in `codegen::lifetime_tests`.

## 4. Invariants and how each is enforced / verified
1. No release while still needed — non-owned return values are materialised (`retv`) before releases; ensures temps flushed only after check bools materialised. *Verified:* lifetime_m0 (ens*, early*), ASan.
2. Each owned temp has one owner — `Temp{moved,released}`; `take()` marks moved. *Unit:* `emit_temp_releases_respects_mark_and_moved`.
3. Nested expressions don't release outer temps — `tmark` per construct. *Unit:* `flush_since_leaves_outer_temps_untouched`.
4. Branch cleanup doesn't affect other branch — early-exit release is non-destructive. *Unit:* `emit_temp_releases_is_non_destructive_and_newest_first`.
5. Early returns release exactly what's live — `emit_temp_releases_since(0)` + `emit_return_releases(0)`. *ASan/LSan:* lifetime_m0 `early`, `nested`, `sc`.
6. Retained/transferred refs — `take()`/moved flags unchanged. *Existing:* move_opt, ownership.
7. No double cleanup — `discard_temps_since` after terminator; unit `discard_since_emits_nothing`; final `temps.clear()` (replaces `flush_temps()` that could emit code outside the function).
8. Normal vs early return same guarantees — both go through `emit_return_value`.
9. `ensures` on every return path — `ens_mark` scoping. *Test:* `ens`, `ens_int` on 3 paths. Emitted-C change: return-expression temps are now released *after* the ensures check instead of before (only observable on an ensures panic, where the process aborts).
10. Failed compilation leaves no stale state — per-function `temps.clear()`, `loop_mark.clear()`, `loop_temp_mark.clear()` at fn entry; final clear at fn exit. *Not independently tested* (see risks).

## 5. Results (all actually executed)
- `cargo test` debug and `--release`: 13/13 (6 pre-existing + 7 new), 0 warnings (`cargo build` + release).
- Fixes reverted temporarily → 2 new unit tests FAIL; restored → pass.
- `scripts/check_memory.sh` (ASan+UBSan+LSan, `-O1`) with **gcc 16.2.1** and **clang 23.1.5**: all 9 programs incl. new `lifetime_m0` clean.
- `quill test tests/`: 18/18. `mutation_check.sh`: 7/7 detected. `test_arith_panics`, `test_overflow_fallback`, `test_validation_scripts`: pass. `fuzz.sh` (100000 iterations): ok. `stress_test.sh` (incl. mem_heavy ASan+UBSan+LSan): OK.
- Release-build ASan matrix for compiled `.quill` programs is whatever those scripts use; I did not add a separate GCC/Clang × debug/release × (ASan|UBSan|LSan separately) matrix. Sanitizers ran combined (ASan+UBSan, LSan via ASan) via check_memory.sh only.
- Performance: emitted C was diffed old-binary vs new-binary over 22 .quill files in tests/, tests/memory, bench/suite, examples. 21 byte-identical; only `lifetime_m0` differs (ensures ordering above). Identical C ⇒ no runtime regression for those; no new benchmark JSON written, `baseline.json`/`phase9.json` untouched.
- Independent review: a read-only subagent audited the diff statically: no confirmed defects (it did not run code; the runs above are mine). Sonnet 5.5 / Helium / Carbon were not separately available; not claimed.

## 6. Remaining risks
- Hazards 3, 4, 5, 7 cannot be triggered from source today; their correctness for future expression-level `return`/`?` rests on unit tests and review, not an end-to-end repro. M6 must add real ones.
- Expression-form `ExprKind::Return` is rejected (E134); if M1+ allows it, it must go through `Stmt::Return`-style `discard_temps_since` handling (else only harmless dead releases).
- Failed-compilation consistency (invariant 10) relies on per-function resets; no dedicated test.
- `QUnit` is unused dead surface until M2+.
- Minor: loop mark push/pop lines in `For` arms have off indentation.
