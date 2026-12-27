# Quill — Post-M6 Architecture Audit

**Date:** 2026-12-23  
**Baseline:** branch `mission01-maturation`, HEAD `15c9aef3fc4055eea59694a6cc205f67038ac1df` (`feat(hir): implement Phase 10B M6 postfix ? propagation for Option and Result`)  
**Mode:** read-only on production source, runtime, tests, and scripts. Only documentation was changed by this audit.  
**Deliverable commit:** the single docs commit at the tip of `mission01-maturation` created from this audit (see `git log -1`); its full hash is recorded in the session handoff and final audit message.

**Evidence tags used throughout:**

- **[IR]** — independently reproduced by the parent auditor on HEAD (probe, sanitizer run, or command output observed directly).
- **[AR]** — reproduced by one or more audit subagents, with command/output evidence in their reports (not re-run by the parent unless also tagged [IR]).
- **[SI]** — verified by direct source inspection; no runtime repro claimed.
- **[UR]** — agent-reported or inferred without a concrete reproduction or source proof; treated as an uncertainty.

**Audit team and concurrency.** Six native subagent sessions ran in two waves: Agents A (compiler architecture), B (ownership/memory), C (type system/HIR), D (code generation/control flow), E (testing/validation), and F (independent skeptical reviewer). Maximum real concurrency was **4**: Agents B, C, D, and E ran concurrently. Agent A's first launch was rejected because all four run slots were busy; A was relaunched after B and C completed, and Agent F ran concurrently with A. The parent independently ran the full verification matrix and wrote targeted probes under `<tmp>/`. No repository file was modified by any subagent.

---

## 1. Executive Summary

Quill's Typed-HIR compiler is a genuinely sound foundation: arena-backed HIR with dense IDs, iterative passes, a transactional unifier, deterministic monomorphization, a separate exhaustiveness pass, an independent verifier (`verify_hir` + `verify_hir_post_m4`), and a substantial runtime/test scaffold. Every documented M6 count reproduced on HEAD (119/119 Rust tests debug and release, 22/22 Typed-HIR test files, 11/11 memory tests under GCC and Clang sanitizers, 54/54 arithmetic checks, 5,819/5,819 overflow cases, 18/18 validation meta-tests, 12/12 mutations, stress and fuzz passing).

However, this audit found **four confirmed High-severity defects in the current Typed-HIR code generator and contract path**, all reachable from well-typed Quill source:

1. **H-1/H-2 — Safe-source use-after-free in assignment destinations.** Assigning to `a[i]` or `m[k]` captures the base container (and owned map key) as a raw C pointer/string, evaluates the right-hand side, and then uses the captured value. If the RHS reassigns the base variable (or releases the key), the destination is freed before use. Reproduced with ASan (`heap-use-after-free` in `q_arr_at_raw` and `q_key_hash`).
2. **H-3 — Null-pointer undefined behavior in early-exit `ensures`.** Root locals are hoisted and zero-initialized; aggregate zero-values contain NULL `QStr`/`QArr`/`QMap` fields, but only array length/empty and map length/has are NULL-safe. A contract that reads a `str` field or calls `xs.contains(...)` before the declaring `let` executes crashes (UBSan null-member access; plain build SIGSEGV, exit 139).
3. **H-4 — Unsequenced C evaluation and lost side effects.** Non-owned subexpressions are embedded in combined C expressions, so argument/operand order is C-unspecified: GCC 16.2.1 evaluates right-to-left where Clang 23.1.5 evaluates left-to-right, producing different observable results from the same Quill program. If a later argument uses `?` and fails, earlier side-effecting arguments are never executed at all, contradicting the documented left-to-right/two-phase model.

These sit on top of Medium defects (an LSan leak in SingleEpilogue early `?` exits, `[value; count]` re-evaluation, a mutability specification contradiction, a false `E145` on exhaustive statement-position `match`, test-evidence gaps, legacy-backend duplication, and duplicated method/stdlib metadata tables) and stale/contradictory living documentation.

Because confirmed High findings affect the exact files M7 must touch (`src/hir/check.rs`, `src/codegen/hir_gen.rs`) and the runtime paths natural M7 code (`s.try_to_int()?`) will exercise, the readiness classification is **NOT READY**. The defects are documented here and intentionally **not fixed**, per the audit mandate.

---

## 2. Verified Starting State

### 2.1 Repository state

| Item | Observed |
| --- | --- |
| Branch | `mission01-maturation` |
| HEAD | `15c9aef3fc4055eea59694a6cc205f67038ac1df` |
| HEAD subject | `feat(hir): implement Phase 10B M6 postfix ? propagation for Option and Result` |
| Working tree | Clean before and after all audit work (`git status --short` empty) |
| Tracked `.quill` files | 33 (8 top-level `tests/*.quill`, 11 `tests/memory/*.quill`, 3 `tests/modules/*.quill`, 4 `examples/*.quill`, 7 `bench/**/*.quill`) |
| Rust source | 31,618 lines (`src/**` tracked) |
| Runtime | 2,290 lines (`runtime/quill_rt.{h,c}`) |
| Tracked test sources | 3,420 lines |
| Tracked scripts | 1,299 lines |
| Toolchain observed | rustc/cargo 1.99.1, GCC 16.2.1, Clang 23.1.5 |

### 2.2 Fresh verification matrix (parent-run and Agent E)

The parent ran the full matrix in one background job (`/tmp/quill_audit_matrix.log`), and Agent E independently re-ran the same commands plus Clang variants. Results agree.

| Check | Result on HEAD | Documented | Status |
| --- | --- | --- | --- |
| `cargo test` (debug) | 119 passed, 0 failed | 119/119 | Matches |
| `cargo test --release` | 119 passed, 0 failed | 119/119 | Matches |
| `quill test tests/` (Typed-HIR) | 22 passed, 0 failed (22 files) | 22/22 | Number matches; **file-level count** (see M-5b) |
| `quill test tests/ --cc clang` | 22 passed, 0 failed | not previously documented | Verified clean |
| `QUILL_BACKEND=legacy quill test tests/` | 18 passed, 0 failed, 4 skipped | 18/0/4 | Matches |
| `check_memory.sh` (GCC, ASan+UBSan+LSan) | 11/11 ok, exit 0 | 11/11 | Matches |
| `CC=clang check_memory.sh` | 11/11 ok, exit 0 | 11/11 | Matches |
| `test_arith_panics.sh` (GCC / Clang) | 54/54 ok both | 54/54 | Matches |
| `test_overflow_fallback.sh` (GCC / Clang) | 5,819 cases, 621 expected panics, both | 5,819/5,819 | Matches |
| `test_validation_scripts.sh` | 18/18, `PASS validation script meta-tests` | 18/18 | Matches |
| `m5_main_result_probe.sh` | PASS, exit 0 | PASS | Matches |
| `stress_test.sh` | `STRESS SUITE OK`, exit 0 | OK | Matches |
| `fuzz.sh` | frontend 1 passed (0.03 s); runtime 100,000 iterations, seed end `236426043618196090` | PASS | Matches |
| `mutation_check.sh` | 12/12 detected, exit 0 | 12/12 | Matches |
| `validate.sh` end-to-end | not run (bench step out of scope) | n/a | Unverified |

**Rust test distribution (`cargo test -- --list`, 119 total):** `ast_generalization_tests` 10, `fuzz_tests` 6 (both in `src/main.rs`), `codegen::lifetime_tests` 7, `hir::tests` 18, `hir::check_tests` 31, `hir::m4_tests` 21, `hir::m5_tests` 16, `hir::m6_tests` 10.

### 2.3 Documented-vs-actual discrepancies found during verification

| Claim | Actual | Assessment |
| --- | --- | --- |
| `QUILL_PROJECT_STATE.md:81` says `?` is "Planned but not implemented (M6)" | `?` is implemented and tested at HEAD | Contradictory stale row (corrected in this audit's docs commit) |
| `QUILL_PROJECT_STATE.md:89-104` lists BUG-01..BUG-15 as "Broken or architecturally incomplete" | §4 of same file says all were fixed and committed | Contradictory stale matrix (corrected in this audit's docs commit) |
| `QUILL_PROJECT_STATE.md:28` line counts "as of M5.1": Rust 30,337; runtime ~1,637; tests ~2,300; scripts 1,280 | 31,618; 2,290; 3,420; 1,299 | Stale (corrected) |
| `QUILL_PROJECT_STATE.md` pipeline/§2 describes only legacy `codegen/{mod,expr,stmt}.rs` | Default since M4 is `hir/*` + `codegen/hir_gen.rs`; legacy behind `QUILL_BACKEND=legacy` | Stale (corrected) |
| `QUILL_TEST_MATRIX.md`: M3 `check_tests` "17" + 13 = 30 | Actual `hir::check_tests` = 31 | Minor stale count (corrected) |
| `QUILL_TEST_MATRIX.md`: "all 24 repo `.quill` files" pass the hardcoded integration list | Repo has 33 tracked `.quill` files; list at `src/hir/check_tests.rs:1339-1365` still has 24 | Stale claim (clarified) |
| M6 report / matrix: deterministic matrix "5 × 16 × 10 templates + contract `?` forms … keep … C emission clean" | Agent E's proxy: 239/800 combos accepted and reach codegen; contract loop discards diagnostics (6/32 emit E185) | Overstated evidence (M-5a) |
| `QUILL_PHASE10B_IMPLEMENTATION_PLAN.md` M7 files list `src/codegen/expr.rs` | Legacy backend; default HIR codegen is `src/codegen/hir_gen.rs` | Wrong target (M-7; plan left unchanged, flagged) |
| `QUILL_PHASE10B_IMPLEMENTATION_PLAN.md` M8 says mutation "now 8/8" | Actual 12 mutations | Stale (plan left unchanged, flagged) |

All other documented counts reproduced exactly.

---

## 3. Current Compilation Pipeline

### 3.1 Default (Typed-HIR) path

```
.quill source files
  -> main.rs: lex_and_parse / load_programs         (module graph, spans)
  -> lexer.rs + parser.rs                           (recursive descent, MAX_NESTING_DEPTH=512, single-error fail-fast)
  -> hir::lower_and_check_and_analyze
       Pass 1  hir/collect.rs    collect_items         (items into arenas; E020-E024, E028, E029)
       Pass 2  hir/resolve.rs    resolve_headers       (signatures/imports; E025-E027, E029-E031, E101/E104/E106/E107, E102 cycles, E103 map-key hashability)
       Pass 3  hir/check.rs      check_bodies          (bidirectional checking + Unifier; E145, E150, E171/E172, E180-E188, E300+ ...)
       Pass 4a hir/mono.rs       monomorphize          (Option/Result + user enums -> MonoAdt, C names, topological emit order; E999 on cap/non-concrete)
       Pass 4b hir/exhaust.rs    check_exhaustiveness  (E187 + unreachable-arm info)
       Pass 4c hir/analysis.rs   analyze_program       (EnsuresStrategy, param borrows, move/tail-move/fusion plans)
  -> hir/verify.rs: verify_hir_post_m4             (independent structural/typing/plan verification -> E999 ICE diagnostics)
  -> codegen/hir_gen.rs: generate_c                (single C11 translation unit)
  -> cc -std=c11 + cached runtime object           (quill_rt.c)
  -> native binary
```

`lower_check_and_analyze` (`src/hir/mod.rs:1016-1033`) gates Pass 4 on zero diagnostics after Passes 1–3 and gates each sub-pass of Pass 4 on zero diagnostics so far. Both `build` (`src/main.rs:372-387`) and check-only (`src/main.rs:494-520`) run `verify_hir_post_m4` before success. `quill check` never emits C.

### 3.2 Legacy path (parallel, opt-in)

`QUILL_BACKEND=legacy` routes `build`/`run`/`test` through `codegen::Gen` (`src/main.rs:343-368`), which has its own type model, inference, method/stdlib tables, ownership handling, and C emission (`src/codegen/mod.rs` 2,370 lines, `expr.rs` 1,975, `stmt.rs` 985 = 5,330 lines). It lacks `Option`/`Result`/`?` (`E109` at `src/codegen/expr.rs:519`), so the four HIR-only tests are skipped. Check-only mode **always** uses the Typed-HIR path regardless of `QUILL_BACKEND` (`src/main.rs:494-515`), so `check` and `build` can disagree under the legacy variable (A-2).

### 3.3 Stage invariants and ownership of contracts

| Stage | Primary invariant it establishes | What it assumes / does not check |
| --- | --- | --- |
| collect | One arena entry per item, module ownership tables | Input AST already parsed; no type resolution |
| resolve | Header signatures, imports, by-value cycles, header map-key hashability | Bodies unchecked; generic params reserved and rejected |
| check | Bidirectional typing, unification, `?` rules, `Never`, E145 definite return, `Map` hashability post-zonk | No definite-initialization / must-init analysis for locals read by `ensures`; no C evaluation-order check |
| mono | Concrete `Option`/`Result` ADTs, deterministic C names, emit order | Bounded by `MAX_MONO_ADTS = 16_384`; failures are `E999` |
| exhaust | `match` coverage, witnesses | `unreachable_arms` computed but not surfaced to users (L-5) |
| analysis | Ensures strategy, borrow flags, straight-line move/fusion plans | Plans are syntactic and limited to root straight-line `Let`/`Return`/tail; codegen maintains mutable `moved_locals`/`temps`/`scopes` across the function |
| verify_hir_post_m4 | Re-derives headers, typing, loop control, assign targets, method/stdlib signatures, monomorphization bijection, plan consistency | Duplicates checker's signature tables; has no rule that `ensures` locals are definitely initialized or that zero values are safe to read |
| hir_gen | C11 emission with manual temp/scope/RC discipline | Relies on C evaluation order for non-owned expressions; hoisted zero-values are only partially NULL-safe |

### 3.4 Diagnostic ownership

Diagnostic code string inventories by file (source inspection): `hir/collect.rs` 7 codes, `hir/resolve.rs` 13, `hir/check.rs` 73, `hir/exhaust.rs` 1 (`E187`), `hir/verify.rs` 1 (`E999`), `hir/hir_gen.rs` 1 (`E999`), legacy `codegen/mod.rs` 15, `parser.rs` 12. HIR `Diagnostic.file` attribution is per-file (`[SI]`); legacy remains root-attributed. There is no central `DiagCode` registry (L-9).

---

## 4. Architecture Maps

### 4.1 Repository map (measured at HEAD)

| Area | Files | Lines | Responsibility |
| --- | --- | ---: | --- |
| CLI/driver | `src/main.rs` | 1,704 | Commands, module loading, pipeline orchestration, test harness, frontend fuzz test |
| Lexer/parser/AST | `src/lexer.rs`, `parser.rs`, `ast.rs` | 391 / 854 / 238 | Tokenization, recursive-descent parse, AST |
| Formatter | `src/fmt.rs` | 170 | Brace-based formatter |
| HIR front end | `src/hir/{mod,collect,resolve,check,mono,exhaust,analysis,verify,ty}.rs` | 14,118 | Arenas/types, passes 1–4, verifier |
| HIR tests | `src/hir/{tests,check_tests,m4_tests,m5_tests,m6_tests}.rs` | 5,122 | 96 HIR Rust tests |
| HIR C11 backend | `src/codegen/hir_gen.rs` | 3,691 | Default backend |
| Legacy backend | `src/codegen/{mod,expr,stmt}.rs` | 5,330 | `QUILL_BACKEND=legacy` only |
| Runtime | `runtime/quill_rt.{c,h}` | 2,038 / 252 | RC containers, JSON, IO, stdlib helpers |
| Tests | `tests/**` (33 `.quill` files + C harnesses) | 3,420 | 8 top-level, 11 memory, 3 module files + support |
| Scripts | `scripts/*.sh`, `gen_stress.py` | 1,299 | 10 validation scripts |
| Docs | `docs/*.md` | 4,916 (25 files) | Living state/handoff/matrix/design + historical reports |

### 4.2 Typed-HIR data model and flow

- **Arenas:** `Arena<Id, T>` with dense `u32` IDs for modules, structs, enums, functions, types, expressions, statements, locals, patterns, plus `MonoAdt`. `HirProgram` (`src/hir/mod.rs:790+`) owns them.
- **Types:** `TyInterner` (`src/hir/ty.rs`) canonicalizes types with transitive `flags`; `TyKind` includes `Option`/`Result`, `Never`, `Unit`, nominal `Adt`, arrays, maps, `Param` (reserved), `Infer`/`Error` (forbidden post-check).
- **Bodies:** `HirBody` per function with expression/statement/local arenas; `HirExprKind::Try` is fieldless (kind determined by operand type).
- **Plans:** `src/hir/analysis.rs` writes per-function analysis (`ensures_strategy`, `ensures_result`, `param_borrows`, `move_plan`, `tail_move_plan`, `fusion_plan`) consumed by codegen and checked by the verifier.
- **Verifier independence:** `verify.rs` does not import `check.rs`; it re-implements expression typing, method/stdlib signature checks, loop-control checks, assign-target validity, cycle/hashability checks, mono bijection, and plan consistency (`[SI]`; Agent C/D inspection).

### 4.3 End-to-end dataflow with trust boundaries

```
AST ──(collect/resolve)──> headers ──(check)──> typed bodies ──(mono)──> MonoAdt + rewritten variants
                                                               │
                                                        (exhaust)──> E187/witnesses
                                                               │
                                                        (analysis)──> plans (ensures/move/fusion/borrows)
                                                               │
                                                        (verify_hir_post_m4)──> E999 on invariant break
                                                               │
                                                        (hir_gen)──> C11 + runtime calls
```

Trust gaps: (a) checker inputs to codegen that codegen assumes safe (zero values, place snapshots, evaluation order) are not reasoned about by verifier; (b) codegen's mutable global-style state (`moved_locals`, temps, scopes) is path-insensitive by construction, which is safe only while move plans stay straight-line (M-1 shows one place it does not).

---

## 5. Ownership and Memory-Management Assessment

### 5.1 Model as implemented

- **Runtime reference counting:** `QStr`, `QArr`, `QMap`, `QJson`, and nominal structs/enums use retain/release; string literals and `q_empty_str` are immortal (`runtime/quill_rt.c:35-95`). Releases are NULL-safe (`q_str_retain/release`, `q_arr_retain/release`, `q_map_retain/release`). Container element hooks (`q_elem_release/retain`) drop/retain elements.
- **Codegen tracking:** owned temporaries live in `temps` with a `moved` flag; locals are tracked in `scopes` and `moved_locals`. `take_owned` moves a temp or retains a local/raw code; `take_owned_or_move` moves locals only when listed in `move_plan` and not borrowed and not used by `ensures` (`analysis.rs:551-606`). `release_scope_vars` skips moved locals and borrowed params (`hir_gen.rs:399-412`).
- **Receiver snapshot:** method receivers of owned type are retained into a temp before argument evaluation (`snapshot_receiver`, `hir_gen.rs:3093-3111`), fixing the M5.1 class of receiver-UAF on method calls.
- **Container contracts:** `q_arr_push_raw`/`insert_raw` do not retain (codegen transfers ownership); `q_map_set_raw` retains key and value and releases the old value; `JsonSet`/`JsonPush` transfer appropriately; `ArrPop`/`ArrRemove` transfer ownership to the result; read access to owned elements retains into a temp. `[SI]/[AR]`.
- **Move plan scope:** straight-line root `Let`/`Return` and direct tail local only; branches, loops, and `Try` are excluded (`analysis.rs:551-596`). This keeps the function-wide `moved_locals` set sound for straight-line moves, but the SingleEpilogue cleanup (below) consults it after later moves have been recorded.

### 5.2 Confirmed strengths

- All 11 memory suite files pass ASan+UBSan+LSan under GCC and Clang; the parent re-ran both.
- `tests/memory/borrowing.quill` covers method-receiver snapshot, self-assignment, `for` binding surviving `clear`, `pop`/`remove` owned elements, `get_or` hit/miss, compound operands with `evict`.
- Parent/agents confirmed clean behavior for `?` failure cleanup ordering in straight-line inspected paths, `for` iterator array release on `break`/`return`/`?`, and `json` ownership (Agent B probe P15 clean).

### 5.3 Confirmed memory-safety defects

- **H-1/H-2 (High, [IR] for array-simple and map-key; [AR] for compound and map-base variants):** assignment destination evaluation captures `base_c`/`idx_c` as raw C values without retaining them or re-evaluating the place after the RHS. Details and reproductions in §11. This is the same class M5.1 fixed for method receivers, but place targets were not covered.
- **H-3 (High, [IR]):** early-exit contract evaluation reads hoisted locals whose aggregate zero-values contain NULL `QStr`/`QArr` fields; string-field access and array `contains` dereference NULL. Details in §11.
- **M-1 (Medium, [IR]):** SingleEpilogue cleanup can skip releasing a root owned local that is moved only on a later normal path, leaking on the early `?` failure path (LSan-confirmed 45 bytes).
- **Observation (no memory corruption demonstrated, [AR]):** field assignment `p.name = { p = P{...}; ... }` re-evaluates the C place after the RHS, so it writes the new struct's field, while method receiver snapshot semantics use the old receiver. Compound-assignment RHS and function arguments also evaluate RHS/args before reading the target local, making effect order observable. These are symptoms of the same place/evaluation-order model gap as H-1/H-4.

### 5.4 Memory-safety verdict

The RC runtime and existing tests are solid, but codegen currently has **safe-source memory corruption** (H-1/H-2, H-3) that the sanitizer suite does not detect because the triggering patterns (RHS mutating the place base/key; contract reads of struct `str` fields/array methods before declaration) are absent from the suite.

---

## 6. Type System and HIR Assessment

### 6.1 Verified design and behavior

- **Inference/unification:** bidirectional checking with expected-type propagation, transactional `Unifier` with path compression/rollback and `poison_infers`, occurs check, two-pass LUB that skips `Never`, `IntToFloat` promotion, order-independent LUB (`[AR]/[SI]`; Agent C and earlier M3 work).
- **`?` semantics (M6):** Option→Option, Result→Result, exact error-type equality (`E184`), cross-kind (`E183`), enclosing non-Option/Result (`E182`), non-container operand (`E186`), contract use (`E185` at the `?` token), discarded statement default to `()`, chained `??` inference from return shape. Agent C probed and confirmed each; parent inspected `check.rs` and `try_test.quill`.
- **`Never` propagation:** propagates through unary/binary (short-circuit-aware), field, index, cast, calls, literals, blocks, `if` (both branches), loops with correct nested-break handling, method receivers; agent probes clean (`[AR]`).
- **Exhaustiveness:** guarded vs unguarded arms, `Option`/`Result`/user enums, nested patterns, witnesses, budget exhaustion (`E187`); `unreachable_arms` computed (`[AR]/[SI]`).
- **Map-key hashability:** recursive equatable/hashable checks through `Option`/`Result`/arrays/structs/enums; `Float` rejected; header check `E103` plus post-zonk body checks (`[SI]/[AR]`).
- **Monomorphization:** deterministic Polish mangling with >120-char fallback, injectivity tests, iterative 3-color DFS emit order, `MAX_MONO_ADTS` cap (`[SI]/[AR]`).
- **Verifier independence:** `verify.rs` never imports `check.rs`; no `E999` observed across all probes; negative fixtures exist for malformed HIR (`[AR]/[SI]`).

### 6.2 Type-system / HIR findings

- **M-3 (Medium design/spec contradiction, [IR]/[SI]):** mutability enforcement is intentionally specified by the P2 tests to allow indexed writes through non-identifier expressions (`let s = S { arr: [1,2] }; s.arr[0] = 9;` and `get_arr()[0] = 8;` are accepted and mutate at runtime), while `docs/MEMORY_MODEL.md:166-168` states "Los campos e índices requieren base `var` para asignarse". `var arr: [S]; arr[0].x = 5` is rejected `E307`. Agent C initially rated this High (soundness): the code accepts mutation through `let` containers nested in structs/arrays while rejecting legal-looking `var` element field writes. Agent F reclassified it to Medium after confirming the P2 behavior is intentional and regression-tested (`src/hir/check_tests.rs:1085-1112`) and the actionable defect is the contradictory specification plus the asymmetric implementation. The audit accepts Medium for design/spec inconsistency, noting the root-leaf traversal should be fixed in one shared helper if the language rule is to be enforced consistently.
- **M-4 (Medium, [IR]):** an exhaustive `match` in statement position whose arms all return/panic triggers a false `E145`. Both divergence analyses (`src/hir/check.rs:5433-5445`, `src/hir/verify.rs:1249-1263`) only accept an unguarded irrefutable arm; the comment still says "Conservative until M4 exhaustiveness". Agent F graded this Low; the parent reproduced a minimal valid program rejected with `E145`, so it is retained as Medium (valid program rejected; adding `_` makes it compile).
- **L-1 (Low, [AR]):** unannotated `let x = panic("p");` binds `x` as `()`, while annotated `let x: int = panic("p")` keeps `int`; later uses report misleading `E121`/`E150` instead of treating the code as unreachable (`check.rs:904-909`, `verify.rs:2410-2416`).
- **L-2 (Low, [AR]):** chained unresolved `?` diagnostics are inconsistent: `let x = None??;` → `E300`, `let x: Option[int] = None??;` → accepted, `None??;` → accepted, `None?;` → `E180`; `Ok(panic("x"))` cascades `E181` + `E300`. Rejected programs are rejected, but diagnostic ownership is unclear.
- **L-3 (Low, [AR]):** a diverging `?` operand (`panic("boom")?`) emits `E186`, then the error-path dummy expr loses divergence and produces a cascading `E145`.
- **L-4 (Low, [AR]):** `[panic("x")]` is reported as `E129` "empty array literal" with the empty-array hint although the literal is non-empty.
- **L-5 (Low, [SI]):** `unreachable_arms` is computed by exhaustiveness but never surfaced by CLI or codegen; dead match arms warn nothing.
- **Verifier gap (folded into H-3):** `verify_hir_post_m4` has no rule tying `ensures` free locals to definite initialization or requiring safe zero-value representations. Thus a program that crashes at runtime passes verification.

### 6.3 Type-system / HIR verdict

The core type system is disciplined and well tested for accepted/rejected programs. The gaps are specification consistency (M-3), exhaustiveness-aware divergence (M-4), diagnostic quality on diverging/unresolved edge cases (L-1..L-4), and the missing initialization/zero-value invariant (H-3) that lets semantically unsafe code pass both checker and verifier. **[UR]:** whether contract reads of locals not yet initialized should be legal with defined zero values or rejected is a language-design decision not stated unambiguously in the docs; the bounded behavior is documented in the M6 report, but the NULL crash is not.

---

## 7. Control-Flow and Cleanup Assessment

### 7.1 Cleanup architecture

- **Return paths:** `gen_stmt` for `Return` emits value temp ownership handling, releases temporaries/scopes as appropriate, then inline/epilogue `ensures`. Explicit `return;` runs inline `ensures` before `emit_temp_releases_since(0)`, whereas value-return releases temps first (`hir_gen.rs:1343-1365`, L-7; no behavioral defect observed, contracts cannot read temps).
- **`ensures` strategy (`analysis.rs:190-205`):** `None` if no ensures; `Inline` if the body contains any `return` statement (anywhere in statement or nested block/if expression trees) or if the body has `Try` **and** the `ensures` reads a body local; otherwise `SingleEpilogue` (one label at function end).
- **`?` failure path (`emit_try_failure_exit`, `hir_gen.rs:1166-1190`):** releases temps, runs inline `ensures` for the Inline strategy, releases active `for` iterator arrays, releases scopes from depth 1 (root left for epilogue in SingleEpilogue), then returns or `goto`s the epilogue. Parent inspection and Agent B/D probes found the ordering sound for straight-line temp/scope cleanup, including `?` inside `for` and match guards (`[IR]/[AR]`).
- **`for` cleanup:** iterable array ownership in `arr_c`, binding retains per element; `break`/`continue`/`return`/`?` release active iterator arrays (`emit_for_iter_releases`, `[SI]/[AR]`).
- **Hoisted root locals (`hir_gen.rs:995-1015`):** all root `Let` locals are declared and zero-initialized at function entry so early exits never release uninitialized locals and `ensures` can name declared variables. Only `ArrLen`/`ArrIsEmpty` are NULL-safe at emission (`:3193-3199`); map length/has happen to be NULL-safe in the runtime; everything else dereferences the zero value (H-3).
- **Match lowering (`gen_match`, `hir_gen.rs:2616-2628`):** unconditionally pops scope/emits cleanup and `goto` after an arm body that already diverged with `return`/`break`/`continue`, producing unreachable duplicate releases and dead `goto`s (L-6, [AR]); currently unreachable so ASan clean, but a latent double-release hazard if cleanup is ever made reachable. `gen_if_expr` already guards cleanup by divergence (`:2515-2519`). Guard `Never` handling pops scope without releases, harmless while `Never` is noreturn (`panic`/`exit`).
- **Short-circuit `&&`/`||`:** left operand emitted as separate statement, right operand inside guarded `if`, preserving source order (`[SI]/[AR]`).

### 7.2 Control-flow findings

- **H-3/H-4 and M-1** are detailed in §5/§8/§11; they are cleanup and sequencing failures in the control-flow model.
- **M-1 (Medium, [IR]):** in SingleEpilogue, the epilogue cleanup is emitted at the end of the function, after all root straight-line moves have populated `moved_locals`. An early `?` failure jumps to the epilogue and skips releasing a root owned local that is only moved later on the normal path. Repro: `let a = "leak".repeat(5); let x = fallible(ok)?; let b = a; b.len(); Some(x)` with no explicit `return` (SingleEpilogue) leaks 45 bytes under LSan for `ok=false`. A function with an explicit `return` selects Inline and did not leak in the parent probe.
- **L-6 (Low, [AR]):** unreachable duplicate cleanup in diverging match arms; latent double-release.
- **L-7 (Low, [SI]):** `return;` ensures/temp ordering asymmetry; harmless today.

### 7.3 Verdict

The M6 early-exit cleanup machinery has a sound structure and passes existing sanitized tests, but its two central assumptions—root-local hoisting zero-values are safely readable in contracts, and global `moved_locals` reflects the state at every exit—are both false in reachable cases (H-3, M-1). Control-flow lowering also depends on C expression evaluation order (H-4) and leaves dead duplicate cleanup (L-6).

---

## 8. Backend Assessment

### 8.1 C11 lowering model

- **Single translation unit:** `generate_c` (`hir_gen.rs:32`) emits prologue/overflow helpers, typedefs (topologically ordered mono ADTs), prototypes, functions, and `main`. C type/name mangling is deterministic (`Q_G...`, `Q_0__Struct`).
- **Expression model:** `gen_expr` returns `ExprVal { code: String, ty, temp, is_local }`. Owned values are materialized into named C temps; non-owned values (int/bool/float/unit) remain C expression strings. `take_owned`/`retain`/`release_call` encode ownership decisions from the analysis plans plus local declarations/borrow info.
- **String/array/map methods:** `gen_method` is a large exhaustive match over `MethodOp`; string length/char ops are emitted inline, arrays/maps use runtime helpers (some NULL-safe, some not). Array length/empty are explicitly NULL-guarded for hoisted locals; `StrLen`/`StrIsEmpty` are emitted as `(rc)->len` with no guard (`hir_gen.rs:3126-3127`).
- **Compound assignment and index:** captures `base_c`/`idx_c` raw before generating RHS, and generates RHS before some reads of the target local (`hir_gen.rs:1770-1960`). Array element pointer is computed after RHS via `q_arr_at_raw(base_c, idx_c)` but from the stale `base_c`.
- **Field lvalue:** `gen_field_lvalue` re-emits a C lvalue expression evaluated after the RHS (`:1967-2007`), producing the semantic asymmetry noted in §5.3.
- **`FnCall`/builtin/method args:** `eval_args` (`:2801-2811`) and call sites build argument code strings; owned args get temps, non-owned args stay inline in the call expression. `?` inside an argument emits its failure branch before the call statement, so earlier non-owned args are dropped on the failure path. `Binary` (`:2105-2152`) similarly embeds operands in `q_add_i(...)` etc.
- **`ArrayRepeat` (`:2287-2315`):** for non-owned element types, `vv.code` is re-emitted inside the generated loop, re-evaluating the value each iteration.
- **Builtins/methods verification coupling:** `MethodOp`/`StdlibOp`/`BuiltinOp` are matched independently in checker, verifier, analysis (`method_is_read_only`), and codegen. A new op requires synchronized edits in 4+ sites; missing rows surface as compiler compile errors or `E999`/unreachable code depending on the site.

### 8.2 Backend findings

- **H-1/H-2** (place capture before RHS) — §5/§11.
- **H-4 (High, [IR]):** unsequenced C evaluation and skipped side effects. Details in §11. This directly contradicts `docs/QUILL_TYPED_HIR_DESIGN.md:385-388` (left-to-right two-phase evaluation) and the M6 report's "two-phase `FnCall` args" claim, which only materialize owned arguments.
- **M-2 (Medium, [IR]):** `[value; count]` evaluates non-owned `value` once per iteration. Repro `[tick(log); 3]` calls `tick` 3 times (panic at line 9).
- **M-6 (Medium, [SI]/[AR]):** legacy backend remains live (~5.3k LOC) with a separate type checker and semantics; `QUILL_BACKEND=legacy` is undocumented in CLI help; `quill check` ignores it; `QUILL_BACKEND=legacy quill build tests/try_test.quill` yields 293 errors starting `E109`/`E166` (Agent A probe). Four tests are skipped in legacy.
- **M-7 (Medium, [SI]):** the planning document's M7 file list names `src/codegen/expr.rs` (legacy) and omits `src/codegen/hir_gen.rs`, `src/hir/mod.rs` op enums, `check.rs` and `verify.rs` branches. Implementing M7 literally from the plan would target the wrong backend. Also M8 says mutation 8/8 vs actual 12.
- **L-6** (match duplicate cleanup) and **L-7** (return temp/ensures ordering) — §7.
- **L-9 (Low, [SI]):** mutation anchor is a comment string `// @m6-try-temp-release`; string-keyed diagnostic codes and `E999` used for multiple ICE classes.
- **A-6 (Low, [SI]):** blanket `#![allow(dead_code)]` at the top of `src/hir/mod.rs`; dead AST/type variants (`Derive`/`Item`, several `Ty` variants).

### 8.3 Backend verdict

The backend is well organized for a single-translation-unit C compiler and already implements M6 semantics, but its central abstraction—composing expression strings and keeping path-insensitive mutable state—is the root cause of H-1/H-2/H-4/M-1/M-2/L-6. The metadata duplication (M-7) makes additive M7 methods error-prone. The legacy backend is architectural drag and an M7 misdirection risk.

---

## 9. Diagnostics Assessment

### 9.1 Inventory and strengths

- HIR diagnostics are per-file attributed (`Diagnostic.file` carried from HIR module/span data — `[SI]`); errors include spans/line/col and hints. Legacy diagnostics remain root-attributed and are outside the Typed-HIR path.
- `?` diagnostics `E182`–`E186` are implemented with precedence rules (contract ban first), strict error-type equality (`E184`), and no spurious `E300`/`E129`/`E109` cascades for the tested M6 cases; `E185` points at the `?` token (`[AR]` Agent C probe).
- `E145` defers to `Never`/divergence analysis; `E187` witnesses are informative (e.g., `Option[E]: missing pattern None`); `E300` inference-origin diagnostics (`E180`/`E181` for constructor payloads) exist.
- `quill check` validates with the independent verifier and returns structured JSON diagnostics (`stress_test` checks 500-error JSON output).

### 9.2 Diagnostic findings

| ID | Severity | Summary | Evidence |
| --- | --- | --- | --- |
| M-4 | Medium | Exhaustive statement-position `match` falsely rejected `E145`; comment stale ("Conservative until M4 exhaustiveness") | [IR] |
| L-1 | Low | Unannotated diverging `let` typed `()` → misleading `E121`/`E150` | [AR] |
| L-2 | Low | Chained/annotated unresolved `?` diagnostics inconsistent (`E300` vs accepted vs `E180`/`E181`); `Ok(panic)` cascades `E181`+`E300` | [AR] |
| L-3 | Low | Diverging `?` operand emits `E186` plus dummy-expr cascade `E145` | [AR] |
| L-4 | Low | `[panic("x")]` reported as "empty array literal" `E129` with wrong hint | [AR] |
| L-5 | Low | Unreachable match arms computed but never surfaced (no warning channel), despite exhaustiveness docs implying warning potential | [SI] |
| L-8/L-9 | Low | Blanket `allow(dead_code)` in HIR; no central diagnostic code registry; `E999` conflates ICE classes; mutation anchor string coupling | [SI] |
| M-5c | Medium(Low-Med) | Diagnostics test assertions weak in M6 matrix (contract diagnostics discarded) — see §10 | [SI]/[AR] |

### 9.3 Verdict

Diagnostics are usable and improved substantially through M6, and the HIR path has real per-file attribution. The remaining issues are error-recovery cascades and type-edge cases (Low), the false `E145` (Medium), and the fact that a whole class of unsafe contract reads (H-3) produces **no diagnostic at all** (the verifier passes it), which is a coverage gap as much as a diagnostic one.

---

## 10. Testing and Verification Assessment

### 10.1 What the suite genuinely validates

- **Rust unit/integration tests (119):** parser/AST/`?` precedence/spans/depth boundary, legacy lifetime tests, HIR anchors/passes/verifier negative fixtures, M4 mono/exhaustiveness/plans/parity, M5 `Option`/`Result` diagnostics/runtime/panic/main contract, M6 `?` diagnostics/analysis/runtime/sanitized cleanup/deterministic matrix.
- **Language suite (22 files):** 8 top-level, 11 memory, 3 module files. Top-level files exercise `fn main`/`test_*`; memory files run end-to-end assertions under plain builds; sanitizer runs compile and execute under ASan+UBSan+LSan with exit-code and sanitizer-report checks (`check_memory.sh` catches UBSan-exit-0 via report grep).
- **Scripts:** `check_memory.sh` (GCC+Clang), `test_arith_panics.sh` (54 cases at `-O0` and `-O3 -DNDEBUG` in GCC/Clang), `test_overflow_fallback.sh` (5,819 differential cases, 621 panics), `test_validation_scripts.sh` (18 failure-injection meta-tests), `mutation_check.sh` (12 mutations), `fuzz.sh` (frontend + 100k runtime), `stress_test.sh`, `m5_main_result_probe.sh`. All reproduce green.
- **Real semantic coverage:** `tests/try_test.quill`, `tests/memory/try_propagation.quill`, and M6 Rust runtime tests compile real programs and check values/leaks/exit codes. The memory suite includes early-exit hoisted array/map reads, owned args, compound assignment with `?`, and ensures success/panic paths.

### 10.2 Testing findings (M-5 bundle)

- **M-5a (Medium, [AR]/[SI]):** `m6_fuzz_try_matrix_never_panics` (`src/hir/m6_tests.rs:745-815`) generates 800 combos, but `lex_and_parse` errors are silently `continue`d, and `verify_hir`/emission run only inside `if diags.is_empty()`. Agent E's proxy (reproducing the generated sources via `quill check --json`) found **239 accepted / 561 rejected**, i.e., 70% never reach C emission, and the contract loop discards diagnostics (`let (_, _diags) = ...`), with only 6/32 forms actually emitting `E185`. The test passes regardless of regression in accepted count or contract diagnostics. The documented claim that the matrix keeps C emission clean is overstated.
- **M-5b (Medium, [IR]):** `quill test` counts files, not test functions (`main.rs:565-605,657-700`); a file with no `main`/`test_*` gets an empty main appended and passes. Parent confirmed `quill test tests/modules/a.quill` prints `ok ... 1 passed, 0 failed` although `a.quill` (and `b.quill`) contain only helper types/functions with zero assertions. Thus 22/22 = 22 files including 2 vacuous modules (20 meaningful test files). A real test file losing its test functions would still pass.
- **M-5c (Medium-Low, [SI]):** `m6_sanitized_cleanup_paths` (`m6_tests.rs:820-827`) and two M5 tests (`m5_tests.rs:602-605,708-714`) print "skip" and `return` when sanitizers are unsupported, so the suite still reports 119/119 without running those checks. The probe only checks compilation, not execution/LSan. On this machine they ran.
- **M-5d (Low-Medium, [SI]):** `run_mutation` in `scripts/mutation_check.sh:47-63` treats any non-zero exit as "detected" (compile failure, unrelated failure, timeout handled separately excluded, but no expected-failure signature). All 12 target strings are unique and the run genuinely detected 12/12, but the evidence is weaker than asserted. Mutation was not run under Clang.
- **M-5e (Medium for strategy, [SI]/[AR]):** `fuzz_frontend_never_panics` (`src/main.rs:969-1144`) only calls legacy `codegen::Gen::generate` after parsing; it never runs `lower_check_and_analyze`, `verify_hir*`, or `hir_gen::generate_c`. 20,000 iterations complete in 0.03 s (mostly parse failures), and `assert!(i < 20000)` is tautological. The default HIR backend has no randomized frontend fuzz coverage; `scripts/fuzz.sh` runs only this test plus runtime fuzz.
- **M-5f (Low-Medium, [AR]):** missing `?` interaction coverage (inside `main() -> Result`, `test_*() -> Result`, across modules, `for` range bounds, index, match scrutinee, postfix chains, binary operands, `Ok(f()?)`); Agent E probed all and they pass today, but they are not in the repo. Several test assertions check only lengths/`is_ok()` rather than exact payload/order (`m6_tests.rs:525-558`, `tests/try_test.quill:219-262`, `tests/memory/try_propagation.quill`).
- **L-10 (Low, [AR]/[SI]):** `stress_test.sh` weak assertions (`rec_tree` only `s > 0`; large files only exit code), hardcoded `cc` and no timeout in sanitizer sections 5/6; `validate.sh` omits `stress_test.sh` and `m5_main_result_probe.sh`, and `--fast` always exits 77 whenever steps are skipped; meta-tests do not cover `stress_test.sh`, `m5_main_result_probe.sh`, `validate.sh`, or mutation false-positive classification.
- **M-9 (Medium, [SI]):** `cmd_test` classifies `test_*` return shapes from raw AST text (`classify_test_ret`, `main.rs:620-641`) rather than resolved HIR types, duplicating the HIR-side `unsupported_test_fns` policy; it writes temp source files into the test's source directory (falling back to `.quill/tests`), and gitignored `.quill` build dirs already exist under `tests/`, `tests/memory/`, `tests/modules/`, `examples/`, `bench/`. **Uncertainty:** no positive aliased/qualified `Result[(), str]` counterexample was constructed; the classification risk is source-inferred.
- **Missing tests for confirmed defects:** no test covers RHS side effects on assignment base/key (H-1/H-2), contract reads of hoisted struct `str` fields or array `contains` on early exit (H-3), non-owned argument evaluation order or side-effect skipping on `?` failure (H-4), `[value; count]` with impure value (M-2), SingleEpilogue early-exit with a later root move (M-1), or GCC-vs-Clang emission parity for argument order.

### 10.3 Testing verdict

The verification scaffold is unusually strong for a project this size and **all documented M6 counts reproduce**, but the suite's green result did not catch four High defects. The M6 "deterministic matrix" and "frontend fuzz" claims are materially weaker than their documentation; `quill test` counts are file-level and include two vacuous modules; mutation detection lacks failure signatures; sanitizer tests can silently skip. These are evidence-quality risks (M-5) that must be fixed before the matrix can serve as M7's safety case.

---

## 11. Findings

### 11.1 Summary table

| ID | Severity | Finding | Key locations | Evidence | Blocks M7? |
| --- | --- | --- | --- | --- | --- |
| H-1 | High | Use-after-free assigning to array/map index when RHS reassigns the base container | `src/codegen/hir_gen.rs:1818-1960` (`base_c` captured before RHS; `q_arr_at_raw` at `:1884/:1899`; `q_map_set_raw` at `:1937/:1956`) | [IR] array; [AR] compound/map-base variants | Yes |
| H-2 | High | Use-after-free of owned map key when RHS releases/reassigns the key | `src/codegen/hir_gen.rs:1832-1833`, `:1937`, `:1956`; `runtime/quill_rt.c:704` (`q_key_hash`) | [IR] | Yes |
| H-3 | High | Early-exit `ensures` dereferences NULL from zero-initialized hoisted locals (`str` fields, array `contains`, most aggregate reads) | `src/codegen/hir_gen.rs:995-1014` (hoisting), `:1118-1152` (inline ensures), `:1166-1190` (try failure exit), `:3126-3127` (StrLen/StrIsEmpty), `:3193-3199` (only Arr guards); `src/hir/verify.rs` lacks must-init/zero-safety rule | [IR] (UBSan null member access; SIGSEGV exit 139; struct-field and array `contains` shapes) | Yes |
| H-4 | High | Unsequenced C evaluation of non-owned subexpressions: GCC/Clang divergence and skipped side effects when a later argument `?`-fails | `src/codegen/hir_gen.rs:2105-2152` (Binary), `:2178-2210` (FnCall), `:2801-2811` (`eval_args`), builtin/method call sites (e.g. `:2921-2938`, `:3261-3263`) | [IR] (GCC `-O2` panic vs Clang 0; `combine(note(...), get(false)?)` skipped `note`) | Yes |
| M-1 | Medium | LSan leak in `SingleEpilogue` early `?` exit when a root owned local is moved only later on the normal path | `src/hir/analysis.rs:190-205`, `:551-596`; `src/codegen/hir_gen.rs:399-412`, `:1095-1116`, `:1166-1185` | [IR] (45-byte direct leak in `q_str_repeat`) | Prerequisite-quality |
| M-2 | Medium | `[value; count]` re-evaluates non-owned `value` once per iteration | `src/codegen/hir_gen.rs:2287-2315` | [IR] (`[tick(log); 3]` calls `tick` 3×) | Prerequisite-quality |
| M-3 | Medium | Mutability rules contradict `MEMORY_MODEL.md`: indexed writes through `let` struct/array paths accepted; `var arr: [S]; arr[0].x = 5` rejected | `src/hir/check.rs:1118-1137`, `:1175-1197`; `src/hir/verify.rs:2355-2384`; `docs/MEMORY_MODEL.md:166-168`; intentional P2 tests at `src/hir/check_tests.rs:1085-1112` | [IR] behavior; [SI] intent; reviewer F reclassified High→Medium | Spec decision |
| M-4 | Medium | Exhaustive statement-position `match` with all arms returning/panicking falsely rejected with `E145` | `src/hir/check.rs:5433-5445`, `:590`; `src/hir/verify.rs:1249-1263` | [IR]; reviewer F graded Low | No (affects valid programs) |
| M-5 | Medium | Test-evidence weaknesses: (a) M6 matrix skips 561/800 combos & discards contract diagnostics; (b) `quill test` counts files incl. 2 assertion-free modules; (c) sanitizer tests silently pass/skip when ASan unavailable; (d) mutation counts any non-zero as detected; (e) frontend fuzz only exercises legacy `Gen`; (f) missing `?` interaction tests & weak value assertions | `src/hir/m6_tests.rs:745-827`; `src/main.rs:565-700`, `:969-1144`; `src/hir/m5_tests.rs:602-605`, `:708-714`; `scripts/mutation_check.sh:47-63`; `tests/try_test.quill`, `tests/memory/try_propagation.quill` | [SI]/[AR]; M-5b [IR] | Process prerequisite |
| M-6 | Medium | Two live backends with divergent semantics; `check` always HIR while `build` honors `QUILL_BACKEND=legacy`; undocumented env var | `src/main.rs:343-380` vs `:494-515`; legacy `src/codegen/{mod,expr,stmt}.rs` (5,330 lines); `src/codegen/expr.rs:519` | [SI]/[AR] (Agent A: legacy build of `try_test` → 293 errors) | Cost/misdirection |
| M-7 | Medium | Method/stdlib/builtin metadata duplicated across checker, verifier, analysis, codegen; M7 plan targets legacy `expr.rs` and omits `hir_gen.rs`/`hir/mod.rs`/`verify.rs` | `check.rs:2851,3109`; `verify.rs:1898,2013`; `analysis.rs:17+`; `hir_gen.rs:2813,2962,3113`; `docs/QUILL_PHASE10B_IMPLEMENTATION_PLAN.md:141-146,153` | [SI]/[AR] | Yes (M7 design) |
| M-8 | Medium | Living docs stale/contradictory (`?` marked unimplemented, BUG-01..15 marked broken, stale counts/pipeline, M7/M8 plan errors, overstated M6 matrix claims) | `docs/QUILL_PROJECT_STATE.md:25-40,81,89-104,226`; `docs/QUILL_TEST_MATRIX.md:112,140`; `docs/QUILL_PHASE10B_IMPLEMENTATION_PLAN.md:141-153` | [SI]/[IR]; living state/matrix corrected in this audit, historical reports preserved | No (corrected/flagged) |
| M-9 | Medium | `quill test` classifies `test_*` return shapes from raw AST and writes temp sources into the source tree | `src/main.rs:620-641`, `:776-790` | [SI]; no positive alias counterexample constructed [UR] | No |
| L-1 | Low | Unannotated `let x = panic(...)` typed `()` → misleading `E121`/`E150` on dead uses | `check.rs:904-909`; `verify.rs:2410-2416` | [AR] | No |
| L-2 | Low | Chained/annotated unresolved `?` diagnostics inconsistent (`E300` vs accepted vs `E180`/`E181`); `Ok(panic)` cascade | `check.rs:1540-1685`, `:5130-5155` | [AR] | No |
| L-3 | Low | Diverging `?` operand emits `E186` plus dummy-expr `E145` cascade | `check.rs:1599-1614`, error-path dummies | [AR] | No |
| L-4 | Low | `[panic("x")]` reported as "empty array literal" `E129` with empty-array hint | `check.rs:4235-4245` | [AR] | No |
| L-5 | Low | `unreachable_arms` computed by exhaustiveness but never surfaced by CLI/codegen | `exhaust.rs:70-87`; `hir/mod.rs:1026-1032` | [SI] | No |
| L-6 | Low | Diverging `match` arm emits unreachable duplicate scope cleanup (latent double-release hazard) | `hir_gen.rs:2616-2628`; compare `:2515-2519` | [AR] (Clang warns unreachable code; ASan clean) | No |
| L-7 | Low | Explicit `return;` runs inline `ensures` before temp releases; value-return releases temps first | `hir_gen.rs:1343-1365` | [SI]; no observed impact | No |
| L-8 | Low | Blanket `#![allow(dead_code)]` in HIR and dead AST/type variants | `src/hir/mod.rs` top; `src/ast.rs` | [SI] | No |
| L-9 | Low | Comment-string mutation anchor; string-keyed diagnostic codes; `E999` conflates ICE classes | `hir_gen.rs:1167`; `scripts/mutation_check.sh`; `verify.rs:56`, `mono.rs:130` | [SI] | No |
| L-10 | Low | Stress script weak assertions, hardcoded `cc`, no timeouts in sanitizer sections; `validate.sh` omits stress/m5 probe; `--fast` always exits 77 | `scripts/stress_test.sh:25-36,97-127`; `scripts/validate.sh:30-44` | [AR]/[SI] | No |
| I-1 | Informational | Architecture strengths (arena HIR, iterative passes, independent verifier, deterministic mono, NULL-safe RC runtime, strong script scaffold, existing `bool *ok` runtime APIs for M7) | See §4, §5.2, §6.1, §8.3, §10.1 | [SI]/[IR] | — |

### 11.2 Detailed High findings

#### H-1 — Use-after-free assigning to an array/map index when the RHS reassigns the base

**Severity:** High (memory corruption; would be Critical under a conventional memory-safe-language rubric).  
**Evidence:** [IR] array simple; [AR] Agent B for compound and map-base variants.  
**Location:** `src/codegen/hir_gen.rs:1818-1960`. For `HirExprKind::Index` used as an assignment destination, `base_c` (and `idx_c`) are captured as raw C code/pointers before the RHS is generated; the RHS may reassign the local holding the container, releasing the old container; the subsequent `q_arr_at_raw(base_c, idx_c)` / `q_map_set_raw(base_c, ...)` uses freed storage. This is the same pattern M5.1 fixed for method receivers (`snapshot_receiver`) but place targets were never covered.

**Reproduction [IR]:**

```quill
fn main() {
    var a: [str] = ["a".repeat(2)];
    a[0] = { a = ["new".repeat(2)]; "rhs".repeat(2) };
    println(a[0]);
}
```

Generated C computes the RHS block (which reassigns `a` and releases the old array) and then calls `q_arr_at_raw` on the captured old pointer. ASan: `heap-use-after-free ... in q_arr_at_raw ... qf_0_main` (rc=141). Agent B additionally reproduced ASan UAF for `a[0] += { a = ... }`, `m["k"] = { m = Map.new(); ... }`, and `m["k"] += { m = Map.new(); ... }` (probes P5/P7/P8).

**Consequences:** Heap use-after-free / heap corruption from safe source; possible double release. The existing memory suite does not cover RHS base reassignment.  
**Recommended resolution:** Evaluate the place once with owned snapshots: retain the base container and owned key into temps before the RHS, evaluate the RHS, then write through the snapshot (or define/document an alternative order), releasing snapshots afterwards. For arrays, re-resolve the element pointer after the RHS to avoid `realloc` invalidation. Add sanitized tests for simple/compound array and map assignment with RHS reassigning base/clearing map.

#### H-2 — Use-after-free of an owned map key when the RHS releases/reassigns the key

**Severity:** High.  
**Evidence:** [IR].  
**Location:** `src/codegen/hir_gen.rs:1832-1833` (`QStr idx_c = iv.code;` / structural copy without retain), used at `q_map_set_raw` (`:1937`, `:1956`); hashing/comparison in `runtime/quill_rt.c:704` (`q_key_hash`).

**Reproduction [IR]:**

```quill
fn main() {
    var k = "key".repeat(3);
    var m: Map[str, str] = Map.new();
    m[k] = { k = "other".repeat(3); "x".repeat(2) };
    println(m.len());
}
```

ASan: `heap-use-after-free ... in q_key_hash ... q_map_set_raw ... qf_0_main` (rc=141). The stale C copy of `k` is freed when `k` is reassigned in the RHS. Agent B also reproduced the variant where the RHS calls `m.clear()` before reassigning `k` (P14c).

**Consequences:** Heap use-after-free during key hashing/comparison; corrupted map state.  
**Recommended resolution:** Include owned keys in the place snapshot (retain until the write completes, then release), and fix the RHS-before-key-read ordering as part of a single defined place-evaluation policy. Add sanitized tests.

#### H-3 — Early-exit `ensures` dereferences NULL from zero-initialized hoisted locals

**Severity:** High (reachable null-pointer UB / SIGSEGV from well-typed source).  
**Evidence:** [IR] parent probes; independently reproduced by Agent A (`field_late.quill`, exit 139) and Agent F (both shapes). Agent F noted one struct-field shape at `-O1` was optimized to a non-crashing result; the array `contains` shape crashes at `-O1`, and the struct-field shape triggers UBSan at `-O1`/crashes at `-O0`. This is optimizer-dependent UB in all cases.  
**Location:** `src/codegen/hir_gen.rs:375-385` (`zero_expr`), `:995-1014` (hoist root `Let` locals at entry with `zero_expr`), `:1118-1152` (`emit_inline_ensures`), `:1166-1190` (`emit_try_failure_exit`), `:3126-3127` (`StrLen`/`StrIsEmpty` unguarded), `:3193-3199` (only `ArrLen`/`ArrIsEmpty` guarded); map length/has are NULL-safe in the runtime. `verify.rs` has no must-init/zero-safety rule (probe passes `verify_hir_post_m4` and builds).

**Root cause:** `zero_expr` returns `q_empty_str` for a bare `Str`, but `(CType){0}` for structs/enums/`Option`/`Result`/arrays/maps/JSON, so nested `QStr` fields are NULL and containers are NULL pointers. Root locals are hoisted before their `let` executes, and inline `ensures` on an early `?` exit (or explicit early `return`) evaluates the contract expression with those zero values. Only array/map length-style reads were made NULL-safe in M6.

**Reproduction 1 [IR] (struct `str` field):**

```quill
struct Person { name: str, tags: [str] }

fn early(x: int) -> Option[int]
    ensures { p.name.len() > 0 || x < 0 }
{
    let v = None?;
    let p = Person { name: "bob", tags: ["a"] };
    return Some(v);
}
```

Generated C for the `?` failure path executes `QStr _t_3 = q_str_retain((v_p_2).f_name); bool _sc_4 = (((_t_3)->len) > (0LL));`. With `x=1` this reads NULL: UBSan `member access within null pointer of type 'struct QStrHdr'` (rc=1); plain `quill build` binary segfaults (exit 139). Agent A reproduced the same with an `if x == 0 { return None; }` early return instead of `?` (`field_late.quill`, exit 139).

**Reproduction 2 [IR] (array `contains`):**

```quill
fn early_contains(x: int) -> Option[int]
    ensures { xs.contains("a") || x < 0 }
{
    let v = None?;
    let xs: [str] = ["a"];
    return Some(v);
}
```

Generated C calls `q_arr_retain(v_xs_2)` (NULL-safe, returns NULL) then loops `_i_5 < (_t_3)->len`, dereferencing NULL: UBSan `member access within null pointer of type 'struct QArr'` at `main.c:202` (rc=1). A map `get_or` contract in the same pattern did not crash (returned a default and panicked as a normal postcondition failure), consistent with the runtime's NULL guards on map reads.

**Consequences:** Any contract that reads a hoisted struct/enum field, string field length, array method other than length/empty, or nested aggregate on a path before the `let` initialized it can trigger null-pointer UB. The M6 report and `QUILL_NEXT_SESSION.md` describe this as a bounded zero-value limitation ("empty array/map reads as empty; scalar zero"), which understates the crash. Well-typed source passes `verify_hir_post_m4`.  
**Recommended resolution:** Establish one zero-value invariant: either (a) make string/nested aggregate zero-reachable operations NULL-safe at emission/runtime (treat NULL `QStr` as `q_empty_str`; guard array/struct field reads), or (b) emit type-directed zero initializers that initialize nested `QStr` fields to `q_empty_str` and containers to safe empties, and guard all zero-reachable methods. In addition, add a checker/verifier rule (must-init for locals referenced by `ensures`, or an explicit safe-zero contract) and sanitized tests for contract reads of struct `str` fields, `arr.contains`, nested arrays/maps, and direct early `return` as well as `?`.

#### H-4 — Unsequenced C evaluation and skipped side effects for non-owned subexpressions

**Severity:** High (toolchain-dependent semantics; contradicts documented evaluation model; `?` drops side effects).  
**Evidence:** [IR] parent; Agent D and Agent F independently reproduced GCC/Clang divergence.  
**Location:** `src/codegen/hir_gen.rs:2105-2152` (`Binary`), `:2178-2210` (`FnCall`), `:2801-2811` (`eval_args`), and call sites such as `BuiltinOp::Min`/`Max`/`Pow` (`:2921-2938`) and `MethodOp::ArrSlice` (`:3261-3263`). For non-owned types (`int`, `bool`, `float`, `()`), `gen_expr` leaves the value as a C expression string, so multiple side-effecting subexpressions are placed in one C expression with unspecified evaluation order. If a later argument contains `?`, `gen_try` emits its failure branch before the call statement containing earlier argument strings, so those earlier side effects are never executed on the failure path.

**Reproduction 1 [IR] (argument order, GCC vs Clang):**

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

Generated C: `v_r_1 = qf_0_add(qf_0_mark(q_arr_retain(v_xs_0), 1LL), qf_0_mark(q_arr_retain(v_xs_0), 2LL));`. Parent observed GCC 16.2.1 `-O2` panics at the `xs[0] == 1` assert (rc=134) because it evaluated the second argument first, while Clang 23.1.5 `-O0` passed (rc=0). Agent F observed log order `2,1` (GCC) vs `1,2` (Clang). Agent D reproduced the same with binary operators and builtin `min`.

**Reproduction 2 [IR] (skipped side effect on `?` failure):**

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

Generated C emits the `get` failure `return` branch before the only occurrence of `qf_0_note`; `note(xs, 7)` never runs when `ok=false`. `quill run` panics at the `xs.len() == 1` assert (rc=1). This also affects `[value; count]` when `count` contains `?` and affects `Binary` operands where a later operand uses `?`.

**Consequences:** Same Quill program produces different observable results depending on C compiler/optimization (GCC vs Clang); violates the documented left-to-right/two-phase evaluation model (`docs/QUILL_TYPED_HIR_DESIGN.md:385-388`, M6 report §"two-phase `FnCall` args"); M6 `?` early exits lose earlier side effects. Not shown to corrupt memory, but semantically unsound for pure reasoning and testing.  
**Recommended resolution:** Materialize every maybe-side-effecting non-owned subexpression into an ordered C temporary during phase 1 before evaluating later arguments/operands, in `FnCall`, non-short-circuit `Binary`, and `eval_args` (shared helper), while preserving owned temp registration/cleanup so `?` failure still releases pending owned values. Add regression tests asserting exact side-effect order and a `?`-failure-with-earlier-side-effect test; run generated C under GCC and Clang in CI.

### 11.3 Detailed Medium findings

- **M-1 — SingleEpilogue early-exit leak [IR].** Rule: `compute_ensures_strategy` (`analysis.rs:190-205`) selects `SingleEpilogue` when the function has `ensures`, no explicit `return` anywhere, and not (`body_has_try` and `ensures` reads a body local). The epilogue cleanup (`hir_gen.rs:1095-1116`) is emitted at function end and reads `moved_locals`, which by then contains root moves that occur after the `?`. Repro [IR]: `fn leaky(ok: bool) -> Option[int] ensures { result.is_none() || result.unwrap() > 0 } { let a = "leak".repeat(5); let x = fallible(ok)?; let b = a; b.len(); Some(x) }` with `ok=false` → LSan direct leak of 45 bytes in `q_str_repeat` (rc=1). The same function with `return Some(x)` (Inline strategy) did not leak. **Resolution:** capture the release set at the point of each exit (or do not defer root-local releases to a shared epilogue when the function contains `Try` and root owned locals), or force Inline in that case; add LSan test.
- **M-2 — ArrayRepeat re-evaluation [IR].** `hir_gen.rs:2287-2315`: for non-owned element types, `vv.code` is emitted inside the generated loop; `[tick(log); 3]` calls `tick` 3 times. **Resolution:** materialize `value` once before the loop and before evaluating `count`; add test. (Agent D's probe panicked line 13; parent's probe panicked at its assertion line 9.)
- **M-3 — Mutability spec contradiction [IR]/[SI].** Parent confirmed `let s = S { a: [1, 2] }; s.a[0] = 9;` runs and mutates; `let a = [1,2]; a[0] = 9` is rejected `E307`; `var arr: [S]; arr[0].x = 5` is rejected `E307`. `check_tests.rs:1085-1112` (`p2_indexed_assignment_mutability_rules`) intentionally accepts non-Identifier indexed writes (`s.arr[0]`, `get_arr()[0]`, block-index), so the implementation matches P2 tests but contradicts `docs/MEMORY_MODEL.md:166-168` ("Los campos e índices requieren base `var` para asignarse") and is asymmetric for `var` arrays of structs. **Resolution:** make an explicit specification decision; implement lvalue root-local traversal in one shared helper used by checker and verifier if base `var` is required, or update MEMORY_MODEL and tests to the shared-container semantics; add consistent tests for both directions.
- **M-4 — Exhaustive statement `match` false `E145` [IR].** `fn f(e: E) -> int { match e { E.A => { return 1; } E.B => { return 2; } }; }` is rejected with `E145`. Both `expr_diverges`/`eval_stmts_diverge` (`check.rs:5433-5445`, `verify.rs:1249-1263`) accept only an unguarded irrefutable arm, ignoring the already-shipped exhaustiveness analysis; comment at `check.rs:5436` says "Conservative until M4 exhaustiveness". **Resolution:** share coverage logic with exhaustiveness (all arms divergent and normalized matrix exhaustive) in both checker and verifier; add regression test. Reviewer F graded this Low; kept Medium because a simple valid program is rejected.
- **M-5 — Test-evidence weaknesses.** See §10.2 for M-5a..f details and locations. **Resolution:** assert expected outcomes in M6 matrix (and fail on parse errors / count accepted cases); make `quill test` refuse assertion-free files or explicitly mark them skipped and report test-function counts; make sanitizer skips visible (`#[ignore]` or fail in CI mode) and probe actual instrumented execution; give each mutation an expected failure signature and run narrow checks (GCC+Clang for sanitizer mutations); add HIR-pipeline fuzz with minimum accept counts; add the probed `?` interaction tests with exact value assertions.
- **M-6 — Legacy backend duplication/divergence [SI]/[AR].** Default build/run/test use HIR since M4; `QUILL_BACKEND=legacy` still routes to the 5,330-line legacy backend, which lacks Option/Result/`?`; `quill check` always uses HIR regardless of the variable (`main.rs:494-515`); the variable is absent from CLI help. **Resolution:** retire the legacy backend (preferred) or freeze it as a documented compatibility oracle; make `check` honor the same selection or reject the variable outside explicit oracle tests; stop duplicating language semantics.
- **M-7 — Duplicated metadata + wrong M7 plan target [SI].** `MethodOp`/`StdlibOp`/`BuiltinOp` are matched independently in `check_method`/`check_stdlib`, `verify_method_call`/`verify_stdlib_call`, `method_is_read_only`, and `gen_method`/`gen_stdlib`/`gen_builtin`. The implementation plan's M7 file list (`QUILL_PHASE10B_IMPLEMENTATION_PLAN.md:141`) says `src/codegen/expr.rs` (legacy) instead of `hir_gen.rs` and omits `hir/mod.rs`/`verify.rs`; M8 still says mutation 8/8. **Resolution:** introduce a single declarative method/stdlib table (name, op, arity, receiver kind, mutability, signature construction, fallibility) consumed by all four sites, with an exhaustive-coverage test; correct the plan.
- **M-8 — Stale/contradictory docs [SI]/[IR].** Living state doc contradictions and test-matrix count/claims listed in §2.3; audit report commit corrects `QUILL_PROJECT_STATE.md`, `QUILL_TEST_MATRIX.md`, and `QUILL_NEXT_SESSION.md` where necessary; historical M5/M5.1/M6 reports and the implementation plan are preserved unchanged and flagged for correction (plan M7/M8). **Resolution:** fix plan M7/M8 before M7; annotate historical reports as dated snapshots or supersede their claims in living docs.
- **M-9 — Harness AST classification and source-tree temp writes [SI].** `classify_test_ret` compares raw AST type names; `cmd_test` writes `.quill_test_<stem>_<pid>.quill` into the test's directory (fallback `.quill/tests`); the same policy is independently implemented in HIR `unsupported_test_fns`. **Resolution:** one HIR-level signature classification reused by check and test; write harness sources under a temp/build-cache directory; add tests for qualified/aliased `Result[(), str]` spellings.

### 11.4 Low findings

See summary table (L-1..L-10) and §6–§10 for evidence. None blocks M7 individually; they are candidate cleanups. L-6 (match duplicate cleanup) and L-7 (return temp/ensures ordering) are latent codegen fragile points; L-1..L-4 are diagnostic-quality issues; L-5 is dead infrastructure; L-8/L-9 are maintainability; L-10 is validation coverage.

### 11.5 Informational notes

- **I-1 — Strengths:** arena HIR with self-ID checks; iterative everything; unifier with rollback; independent verifier running on both build and check; deterministic mono with injectivity tests; exhaustive Option/Result method coverage in `method_is_read_only`; NULL-safe RC runtime retain/release; real sanitizer/arithmetic/overflow/fuzz/mutation scripts; strong M6 runtime tests for `?` propagation and ownership. The architecture is worth keeping and extending; the High findings are localized to codegen lowering and one verifier invariant gap, not a reason to abandon the design.
- **I-2 — M7 runtime readiness:** `runtime/quill_rt.{h,c}` already exposes `bool *ok` / NULL-returning APIs (`q_str_to_int`, `q_str_to_float`, `q_read_file`, `q_getenv`, `q_map_get_raw`, `q_arr_pop_raw`, `q_arr_get_raw`, per Agent A/F inspection), so M7 can be additive once the High findings and metadata duplication are addressed.
- **I-3 — Audit integrity:** no production source, runtime, tests, or scripts were modified. Scratch probes live under `<tmp>/` (and agents' `/tmp` dirs); the tracked tree only gains docs in a single commit.

---

## 12. M7 Readiness Classification

**Classification: NOT READY.**

The four defined verdicts were:

1. `ARCHITECTURE READY — No unresolved Critical or High findings block continued development. M7 can proceed under the documented constraints.`
2. `READY WITH PREREQUISITES — Quill is fundamentally sound, but specific Medium/High prerequisites must be resolved before affected M7 work.`
3. `NOT READY — One or more confirmed Critical or High findings make further feature development unsafe or architecturally unsound.`
4. `INCONCLUSIVE — Evidence is insufficient to make a reliable readiness determination.`

Verdict 1 is excluded by confirmed High findings H-1..H-4. Verdict 4 is excluded because the evidence (sanitizer reproductions, GCC/Clang comparison, source inspection) is sufficient. The choice is between Verdicts 2 and 3. This audit selects **Verdict 3** because:

- **H-1/H-2 are safe-source heap use-after-free defects in the default backend**, reproduced with ASan, in the same `hir_gen.rs` assignment-lowering code that M7's new methods and any future feature work will pass through.
- **H-3 is a reachable null-pointer crash in the contract path** triggered by ordinary early-exit code; it also reveals that `verify_hir_post_m4` has no initialization/zero-safety invariant, so the verifier currently green-lights unsafe programs. M7's motivating usage (`s.try_to_int()?` inside functions with `ensures`) directly exercises the `gen_try`/ensures/hoisting machinery where H-3 and M-1 live.
- **H-4 is an architectural mismatch between the language's documented left-to-right evaluation model and the expression-string lowering architecture**, producing compiler-dependent behavior and losing side effects on `?` failure. This is not merely a local bug: `FnCall`, `Binary`, `eval_args`, and targeted method/builtin call sites all rely on the same abstraction.
- Starting M7 (or any feature work) before repairing these would build new fallible APIs on a foundation with confirmed memory corruption and unspecified evaluation order, and would add regression risk to the exact code paths that need repair. Although M7's seven fallible producers are narrow and additive, "individually additive" does not meet the bar of "no unresolved Critical or High findings."
- M7 also requires an architecture prerequisite that is currently misdocumented: the plan targets `src/codegen/expr.rs` (legacy) instead of `src/codegen/hir_gen.rs`, and new `MethodOp`/`StdlibOp` variants require synchronized edits in checker, verifier, analysis, and codegen (M-7). Implementing M7 from the current plan would edit the wrong backend.

If the High findings are fixed and M-3/M-5/M-7 are resolved (or explicitly scoped), the architecture is a good fit for M7—the runtime APIs already exist and the HIR pipeline is sound—so a future re-audit could reasonably move to Verdict 2 or 1. Today it is Verdict 3.

---

## 13. Prioritized Preparation Roadmap

Ordered so each step removes a confirmed defect or a demonstrated M7 hazard. No step is implemented by this audit; this is the recommended sequence for the next authorized sessions.

### P0 — Contain and decide (before any M7 code)

1. **Freeze M7 start** until P1–P3 are complete; keep M6 commit `15c9aef` as the baseline and use this report as the defect register.
2. **Correct the implementation plan** (not edited in this audit): M7 files must be `src/hir/{mod,check,verify,analysis}.rs` + `src/codegen/hir_gen.rs` (never legacy `expr.rs`); M8 mutation count is 12, not 8. Update `QUILL_TEST_MATRIX.md` claims already corrected here; preserve historical reports.
3. **Decide M-3** (mutability rule): either require a `var` root for all lvalue paths (update tests, implement shared root-local traversal in checker and verifier) or document shared-container semantics and update `MEMORY_MODEL.md`; make `var arr: [S]; arr[0].x = 5` consistent with the decision.

### P1 — Fix memory-safety High findings (H-1, H-2, H-3)

4. **Assignment place snapshot (H-1/H-2):** evaluate the destination place once before the RHS: retain base container and owned map key into temps, evaluate RHS, write via snapshot, re-resolve array element pointer after RHS, release snapshots. Define ordering for field lvalues and compound assignment in the same helper. Acceptance: sanitized probes for simple/compound array and map assignment, map base reassignment, key reassignment, `m.clear()` + key reassignment, all clean under GCC+Clang ASan/UBSan/LSan; generated C reviewed; new tests added to `tests/memory/` and a mutation anchor for place snapshot if practical.
5. **Zero-value/contract safety (H-3):** make one invariant hold: emit type-directed zero initializers for aggregates (nested `QStr` -> `q_empty_str`, containers -> safe empty/NULL with guarded reads) and/or make all zero-reachable string/field/container operations NULL-safe (`StrLen`, `StrIsEmpty`, `contains`, field string access, nested fields, etc.). Add checker/verifier invariant for definite initialization of locals read by `ensures` (or an explicit documented safe-zero rule enforced by verifier). Acceptance: `ensures { p.name.len() > 0 || x < 0 }`, `ensures { xs.contains("a") || x < 0 }`, direct early `return`, early `?`, nested struct/enum/array/map fields all produce either a defined result or a single diagnostic; no UBSan/ASan/SIGSEGV under GCC and Clang at `-O0`/`-O1`/`-O2`; existing `try_propagation.quill` still clean.
6. **Rerun full matrix** (debug+release cargo, Typed-HIR/legacy/clang `quill test`, GCC+Clang memory, arith, overflow, meta-tests, fuzz, mutation, stress, m5 probe) after P1; record results.

### P2 — Fix correctness High/Medium findings (H-4, M-1, M-2, M-4)

7. **Ordered operand materialization (H-4):** materialize non-owned side-effecting subexpressions into ordered C temporaries in phase 1 for `FnCall`, non-short-circuit `Binary`, `eval_args` (and builtins/methods that embed multiple args), preserving short-circuit behavior and owned-temp cleanup. Acceptance: `add(mark(xs,1), mark(xs,2))` yields `[1,2]` and `r==12` under GCC (`-O0/-O2`) and Clang; `combine(note(xs,7), get(false)?)` executes `note` and `xs.len()==1` on failure; `min`/binary/`ArrSlice`/`StrReplace` variants; new tests and mutation coverage.
8. **SingleEpilogue leak (M-1):** make early-exit cleanup path-aware — either capture the set of locals to release at the exit site, avoid deferring root-local releases to the epilogue when `Try` is present with owned root locals, or force `Inline` in that case. Acceptance: LSan clean on the leak probe and variants (block nested, match guard, later move) under GCC+Clang; add memory test.
9. **ArrayRepeat (M-2):** materialize `value` once before the loop and before `count`; test `[tick(log); 3]` and `?` in count.
10. **E145 (M-4):** integrate exhaustiveness coverage into both divergence analyses (shared helper; verifier independent); test statement-position exhaustive match with returns and panics (with/without wildcard).

### P3 — Restore evidence credibility and clean architecture debt (M-5, M-6, M-7, M-9)

11. **Test-evidence fixes (M-5):** assert accept/reject counts and contract `E185` in the M6 matrix (fail on parse errors, assert accepted set); make `quill test` not pass assertion-free files (or count only discovered `test_*`/explicit main tests, exclude helper modules) and report per-function counts; make sanitizer skips visible and probe instrumented execution; add expected failure signatures to mutation checks and run narrow checks, GCC+Clang for sanitizer mutations; add a HIR-pipeline fuzz test with minimum parse/accept assertions; add the probed `?` interaction tests and exact value assertions (including `main`/`test_* -> Result` with `?`).
12. **Legacy backend decision (M-6):** retire it, or explicitly freeze it as a documented oracle and make `check` honor `QUILL_BACKEND` (or reject the variable outside oracle tests); remove misleading parity claims. This eliminates duplicate semantics before M7 expands the API.
13. **Metadata table (M-7):** centralize method/stdlib/builtin metadata (name, op, arity, receiver/args, mutability, return type/fallibility) used by checker, verifier, analysis, and codegen, with an exhaustive test that fails when an op lacks a row; then implement M7's seven producers additively.
14. **Harness classification/temp files (M-9):** classify `test_*` signatures from HIR types shared with `unsupported_test_fns`; write harness temp sources under the build cache.
15. **Low/cleanup pass:** L-1..L-10, remove blanket `allow(dead_code)`, centralize diagnostic codes (L-8/L-9), fix stress/validate meta-gaps (L-10), guard match divergence cleanup (L-6) and align return/ensures temp ordering (L-7).

### P4 — Closeout and re-audit

16. Rerun the complete matrix, including new regression/mutation/sanitizer tests and GCC/Clang parity, on a clean tree; update living docs and correct the M7/M8 plan; then request explicit user authorization before starting M7.

---

## 14. Known Uncertainties

- **H-3 optimizer sensitivity:** Agent F observed one struct-field shape at `-O1` optimized to a non-crashing result while `-O0`/UBSan and the array `contains` shape crash. The UB is confirmed; the exact crash manifestation varies with optimization and compiler. The full set of zero-reachable operations (all struct/enum field types, nested arrays/maps, Option/Result payload field reads, `StrIsEmpty`, JSON fields) was not exhaustively enumerated; the finding is broader than the two reproduced shapes.
- **H-4 compiler/optimization matrix:** repros used GCC 16.2.1 and Clang 23.1.5 at selected optimization levels; other compilers/levels may choose different orders. The unspecified-order defect and the `?`-failure skipped-side-effect defect are structural and confirmed; exact ordering per toolchain varies.
- **M-5a 239/800 figure:** Agent E produced this via a proxy reproducing the generated sources through `quill check --json` rather than instrumenting `m6_tests.rs`; a small discrepancy is possible if `quill check` applies any extra filtering. Source inspection independently confirms parse errors are `continue`d and contract diagnostics are discarded.
- **M-3 intent:** P2 tests and the M3 audit report lock in shared-container indexed mutation through non-identifier expressions; `MEMORY_MODEL.md` says otherwise. Whether the intended language rule is "root `var` required" or "shared containers may be mutated through `let`" is a design decision, not something this audit can settle from code alone.
- **M-4 severity:** Agent F graded the false `E145` Low (requires all-returning match not in tail position); the parent reproduced rejection of a minimal valid function with no trailing dead code and kept Medium. Severity taxonomy is not formally defined for this project.
- **M-9 alias counterexample:** the AST-only classification risk is source-inferred; no positive Quill program proving a checker-accepted aliased/qualified `Result[(), str]` is rejected by `cmd_test` was constructed (grammar/resolution may prevent such spellings in practice).
- **`validate.sh`:** not run end-to-end because its benchmark step was out of scope; every other component was run individually. Mutation was not run under Clang; cargo tests under Clang were not run.
- **Legacy parity:** Agent A built `tests/try_test.quill` with `QUILL_BACKEND=legacy` and saw 293 errors; no comprehensive head-to-head emitted-C diff or legacy test-suite parity audit was performed.
- **Verifier completeness:** `verify.rs` is 3,137 lines; it was inspected structurally and by targeted negative fixtures, not line-by-line. Subtle check/verify asymmetries beyond the duplicated signature tables may exist.
- **M7 runtime edge semantics:** although the runtime `bool *ok` APIs exist, their exact behavior at boundaries (`±2^63`, `"1e400"`, empty input, I/O errors) was not re-probed in this audit; M7 tests must cover them.
- **`Unreachable`/dead code surface:** `#![allow(dead_code)]` and unused AST/type variants were noted by inspection; the exact set of dead functions was not enumerated.
- **Prior reports:** M5, M5.1, and M6 reports were treated as dated snapshots; discrepancies between their claims and HEAD were recorded in this report and living docs rather than rewriting the historical reports.

---

## 15. Independent Reviewer Conclusions

### 15.1 Agent summaries

| Agent | Focus | Key conclusions | Stance on readiness |
| --- | --- | --- | --- |
| A (relaunched) | Compiler architecture, pipeline, docs | Confirmed H-3 (exit 139 with struct `str` field contracts); pipeline map; identified A-2 legacy/check divergence, A-3/M-7 metadata duplication and wrong M7 plan target, A-4/A-6/A-7; M7 fits design if metadata consolidated and zero-value invariant fixed | Blockers for contract correctness and M7 design |
| B | Ownership/memory | Confirmed H-1/H-2 ASan UAFs (P1/P5/P7/P8/P14b/P14c), M-1 LSan leak (P2/P10/P11/P12b); verified receiver snapshot, container contracts, for-loop cleanup, `json` ownership; noted semantic place-order observation | High memory defects require fixes |
| C | Type system / HIR | Confirmed M-3 mutability asymmetry (rated High), M-4 `E145`, L-1..L-5, L-7; verified `?` semantics, `Never`, exhaustiveness, verifier independence, no `E999` in probes | Defects in semantic integrity; M6 `?` itself complete |
| D | Codegen / control flow | Confirmed H-4 GCC/Clang divergence and `?` skipped side effects; M-2 ArrayRepeat; L-6 duplicate match cleanup; verified match-arm ensures, `?` cleanup ordering, short-circuit, hoisting; generated C compiles with warnings only | H-4 blocks deterministic semantics |
| E | Testing / validation | Independently re-ran full matrix (all documented counts reproduce); M-5a..f evidence weaknesses; M-9 harness policy; L-10 stress/meta gaps; verified Rust test distribution and Clang runs; `validate.sh` not run end-to-end | Evidence weaknesses must be fixed before M7 safety case |
| F | Independent skeptical reviewer | Independently reproduced H-1, H-2, H-3, H-4, M-1, M-2, L-1..L-7; reclassified M-3 High→Medium (intentional P2 spec contradiction) and M-4 Medium→Low; noted M-7 wrong plan targets and root causes; agreed architecture is orderly but codegen lowering is the weak layer | **Recommended Verdict 3 (NOT READY)** |

### 15.2 Agreement and disagreements

- **Unanimous:** the Typed-HIR pipeline architecture is sound and worth continuing; all documented M6 test counts reproduce; H-1/H-2/H-3/H-4 are real and High; M-1, M-2 are real Medium; M-5 evidence weaknesses are real.
- **Disagreement 1 — M-3 severity:** Agent C rated mutability High (unsound enforcement); Agent F reclassified to Medium after confirming `src/hir/check_tests.rs:1085-1112` intentionally encodes the P2 semantics and the actual conflict is with `docs/MEMORY_MODEL.md`. The parent accepted Medium but kept the behavior detail (including the asymmetric `var arr: [S]; arr[0].x` rejection) as a required spec decision.
- **Disagreement 2 — M-4 severity:** Agent C rated Medium; Agent F recommends Low. Parent independently reproduced a minimal valid function rejected with `E145` (no trailing dead code needed) and kept Medium, and records both views.
- **Agreement on verdict:** Agent F explicitly recommended Verdict 3; Agents A–E each identified confirmed High/Medium defects and prerequisites (A: H-3 + M-7; B: H-1/H-2/M-1; C: M-3/M-4 plus semantic issues; D: H-4/M-2; E: M-5 evidence risk). No agent recommended proceeding directly to M7. The parent's independent verification and verdict align: **NOT READY**.

### 15.3 Concurrency and process record

- Agents B, C, D, E: launched concurrently → **4 simultaneous running sessions (maximum real concurrency)**.
- Agent A: first launch rejected (`All runs are busy`); relaunched after B and C completed; completed successfully.
- Agent F: launched in the second wave while A was still running; completed successfully.
- Parent: ran the independent verification matrix in a background shell job, wrote targeted probes in `<tmp>/` (early-exit ensures, place UAF, map-key UAF, SingleEpilogue leak, eval-order GCC/Clang, `?`-arg skip, ArrayRepeat, mutability, statement match E145, test-harness file-count), inspected the cited source locations, and kept the repository clean throughout.

---

## 16. Final Verdict

NOT READY — One or more confirmed Critical or High findings make further feature development unsafe or architecturally unsound.

---

*Audit constraints honored: production source, runtime, tests, and scripts were not modified; no M7 work, fixes, refactors, or dependency changes were performed. This commit contains only this audit report and the necessary verified corrections to the living state, handoff, and test-matrix documents.*

