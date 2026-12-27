# Quill — Phase 10B M5.1 Hardening Report
## Receiver-snapshot fix, test-harness contract, checker diagnostics, and coverage

**Branch:** `mission01-maturation`
**Base commit:** `1606d87` (`feat(hir): implement Phase 10B M5 (Option[T] and Result[T,E] runtime semantics)`)
**Status:** Complete (all M5.1 fixes implemented, reviewed, and verified; M6 postfix `?` remains deferred)

---

## 1. Fixes Implemented

| File | Change | Summary |
| --- | --- | --- |
| `src/codegen/hir_gen.rs` | Modified | Added `snapshot_receiver` and called it in `gen_method` after receiver evaluation and before `eval_args`. Owned raw receivers are retained into an owned compiler temp (released on the normal temp-flush path, or moved out by `extract_payload`); non-owned scalars are copied into a plain C local; receivers already materialized as temps are left unchanged. Fixes receiver re-evaluation when an argument block mutates the receiver local (`o.unwrap_or({ o = None; "d" })` now returns `"a"`). `?` message updated to "postfix '?' is deferred to M6" (E999 behavior unchanged). |
| `src/hir/check.rs` | Modified | (1) Stale `E109` hint for `?` no longer claims Option/Result are unimplemented; it now says postfix `?` is deferred to a later milestone (M6). (2) Added a `TyKind::Never` arm in `check_method`: methods on diverging receivers type-check without `E169`; arguments are synthesized without poisoning (so discarded args produce normal `E129`/`E180`/`E181` diagnostics instead of an internal `E999`); the receiver is kept as a statement in a never-typed block with a synthetic tail panic (unreachable because the receiver diverges). (3) `Option.ok_or` expected-type unification now reports `E135` at the call site on payload mismatch (poisons both sides, returns `t_err`, still checks the argument) instead of swallowing the mismatch into a deferred generic error. Valid inference cases (`None.ok_or` with expected Result, unannotated/matching `Some.ok_or`) are unchanged. |
| `src/main.rs` | Modified | Added `TestSig` (`Unit`, `ResultUnitStr`, `Unsupported`), `classify_test_ret`, and `unsupported_test_fns`. Supported zero-arg non-exported `test_*` signatures remain `()` and `Result[(), str]`. Unsupported return types are never silently discarded: `test_source_for` emits a runtime panic guard, and `cmd_test` rejects the file before building/running (`FAIL <file>: unsupported test_* return type ...`, counted as failed; in `--json` mode the detail goes to stderr so stdout remains valid JSON). Added `Option`/`Result`/`Some`/`None`/`Ok`/`Err`/`Option.Some`/`Result.Err`/`Some(`/`Ok(` to the frontend fuzz corpus. |
| `src/hir/m5_tests.rs` | Modified | Expanded from 8 to **16** tests. Added: receiver-snapshot runtime regressions (`unwrap_or`/`ok_or`/`expect` on Option and Result with mutating argument blocks); exact panic messages + nonzero exit for all five panic paths; sanitized panic-path checks before abort (ASan+UBSan, LSan disabled on abort); sanitized `main() -> Result` Ok/Err checks with LSan, including heap-owned `Err("...".upper())` payloads; exact diagnostic assertions (`E112`/`E113`/`E312`) replacing loose `||` checks; `E180`/`E181` dedupe and distinct-variable cases; unsupported-return harness rejection; `unsupported_test_fns` helper contract; legacy-skip/default CLI subprocess test; never-receiver and `ok_or` mismatch diagnostics. Harness tests now call `verify_hir` and `verify_hir_post_m4` before codegen. Added `verify_hir_post_m4` checks and cached the sanitizer probe with `OnceLock` in a PID-unique directory. |
| `tests/option_result_test.quill` | Modified | 303 → 336 lines; added `test_receiver_snapshot_argument_evaluation` (Option/Result `unwrap_or`/`ok_or`/`expect` with mutating argument blocks). |
| `tests/memory/option_result.quill` | Modified | 186 → 220 lines; added `receiver_snapshot_on_arg_eval` with heap-allocated (`.upper()`) payloads, called from `main` under ASan+UBSan+LSan. |
| `scripts/mutation_check.sh` | Modified | Added 3 M5 mutations (total **10**): `ResIsOk` polarity flip, `OptIsNone` polarity flip, and `emit_c_main` `"error: "` prefix corruption (checked by the new probe script). |
| `scripts/m5_main_result_probe.sh` | Added (60 lines) | Fast probe of the `main() -> Result` contract: `Result[(), str]`/`Result[int, str]` Err → exact `error: <msg>\n` and exit 1; Ok(()) → exit 0; Ok(7) → exit 7. Compares stderr with a sentinel so trailing newlines are checked exactly. |

---

## 2. Decisions

1. **Receiver snapshot semantics:** the receiver is evaluated once, before arguments, as required by evaluation order. The snapshot is a shallow retain for owned types (shared-reference semantics stay unchanged); an argument that mutates through an alias remains observable, matching the runtime model and existing memory tests. Local reassignment of the receiver after the call persists.
2. **Test harness contract:** only zero-arg, non-exported `test_*()` and `test_*() -> Result[(), str]` are transformer-managed. Any other return type for such a function is a harness error reported before build; `test_*` with parameters or `extern`, files with their own `main`, and parse-failure sources are not classified by the helper (the latter still fail at build time).
3. **Diverging receivers:** a method call on a `never`-typed receiver is accepted regardless of method name/arity (bottom type diverges before arguments are evaluated). Arguments are still type-checked, but inferred variables are not poisoned so normal inference diagnostics are reported. This intentionally relaxes the pre-M5 `E169` diagnostic for `never` receivers.
4. **`ok_or` expected-type mismatch:** the unify result is matched explicitly; a mismatch produces one `E135` at the `ok_or` call site and poisons the payload/expected types, avoiding a second outer coercion error. Inference rollback semantics of `Unifier` are unchanged.
5. **M6 boundary unchanged:** postfix `?` / `E182`–`E186` are still not implemented; `Try` still emits `E109` in `check.rs` and `E999` in `hir_gen.rs`. No M6 code was added.

---

## 3. Verification Matrix (Post-Final-Edit)

All mandatory commands executed on the final tree with **0 Cargo warnings**:

| Command | Result |
| --- | --- |
| `cargo build` (debug) | **PASS** (0 warnings) |
| `cargo test` (debug) | **109/109 PASS** |
| `cargo build --release` | **PASS** (0 warnings) |
| `cargo test --release` | **109/109 PASS** |
| `./target/release/quill test tests/` (Typed-HIR default) | **20/20 PASS** |
| `QUILL_BACKEND=legacy ./target/release/quill test tests/` | **18 passed, 0 failed, 2 skipped** |
| `scripts/check_memory.sh` (GCC ASan+UBSan+LSan) | **10/10 PASS** |
| `CC=clang scripts/check_memory.sh` (Clang ASan+UBSan+LSan) | **10/10 PASS** |
| `scripts/test_arith_panics.sh` (`-O0` & `-O3 -DNDEBUG`) | **54/54 PASS** |
| `scripts/test_overflow_fallback.sh` | **5,819/5,819 PASS** (621 expected panics) |
| `scripts/test_validation_scripts.sh` | **18/18 PASS** |
| `scripts/fuzz.sh` (frontend + 100k runtime) | **PASS** (100,000 iterations) |
| `scripts/mutation_check.sh` | **10/10 detected** |
| `scripts/stress_test.sh` | **`STRESS SUITE OK`** |
| `scripts/m5_main_result_probe.sh` | **PASS** (exit 0) |

Rust test distribution (109 total): `src/hir/check_tests.rs` 31, `src/hir/tests.rs` 18, `src/hir/m4_tests.rs` 21, `src/hir/m5_tests.rs` 16, `src/main.rs` 16, `src/codegen/mod.rs` 7.

Legacy backend files (`src/codegen/{mod,expr,stmt}.rs`) and `bench/` remain untouched.

---

## 4. Independent Reviews (M5.1)

Two independent native read-only reviewers examined the hardening diff. Both returned **APPROVE WITH FIXES** with no High findings.

Reviewer 1 (correctness & memory safety):
- Verified `snapshot_receiver` placement/lifetime: retain into temp before `eval_args`, temp-flush release balanced, `extract_payload` moves from the snapshot temp without double retain/drop; no memory-safety defect found.
- Verified `ok_or` mismatch handling (rollback, single E135, argument still checked, dummy `t_err` avoids cascade), `?` hint wording, and synthetic never-block shape.
- **Medium (fixed):** never-receiver arm called `poison_infers` on discarded argument expressions, leaving unreachable `Error`-typed nodes that monomorphization rejected as an internal `E999` (e.g. `panic("x").unwrap_or(None)`, `panic("x").unwrap_or([])`). Fixed by removing the poison call; probes now yield normal `E180`/`E129`/`E181` diagnostics, and regression tests were added.
- **Low (documented):** never-receiver calls skip method-name/arity validation (e.g. `panic("x").no_such_method(1)` passes). Accepted as an intentional bottom-type rule and covered by tests.
- Note (not a defect): snapshots are shallow retains for shared containers; in-place mutation through an argument alias remains observable, consistent with runtime semantics.

Reviewer 2 (tests, harness, scripts, docs):
- **Medium (fixed):** sanitized `main() -> Result` Err tests used string literals (immortal RC values), so a missing payload release could not be caught under LSan. Added sanitized cases with heap-owned `Err("...".upper())` payloads.
- **Medium (fixed):** the legacy subprocess test could select a stale binary from the other profile and silently skip when no binary existed. It now requires the binary matching the test profile, asserts exact summary counts, and asserts the `ok` line for the normal test and absence of `ok` for the skipped file.
- **Medium (fixed):** concurrent sanitized tests raced on one fixed `target/m5_test_tmp/sanitizer_probe` directory. The probe is now cached in a `OnceLock` and uses a PID-unique directory.
- **Low (fixed):** added direct coverage for the `unsupported_test_fns` helper contract (params, `extern`, own `main`, parse failure), never-receiver and `ok_or` mismatch diagnostics, and exact trailing-newline checking in `scripts/m5_main_result_probe.sh`; JSON-mode unsupported-return failures now print detail to stderr instead of polluting JSON stdout.
- Verified mutation targets occur uniquely and are genuinely sensitive; exact diagnostic/dedupe assertions match the checker; scripts pass `bash -n`/`git diff --check`.

Documentation was updated in this report and in `QUILL_TEST_MATRIX.md`, `QUILL_NEXT_SESSION.md`, `QUILL_PROJECT_STATE.md`, and the M5 report's test count/addendum.

---

## 5. Known Limitations

- **M6 deferred:** postfix `?` (`E182`–`E186`) is not implemented. `Try` produces `E109` (hint: deferred to M6) in `check.rs` and `E999` in `hir_gen.rs`.
- **Test harness signature:** unsupported zero-arg non-exported `test_*` return types are rejected before build/run (never silently pass); only `()` and `Result[(), str]` are supported.
- **Panic-path sanitizers:** LSan does not run on `abort()`, so panic-path checks enable ASan+UBSan with `detect_leaks=0`; normal-exit paths (including `main() -> Result` Err) run with full LSan.
- **Never receivers:** method name/arity is not validated on a diverging receiver (intentional bottom-type rule).
- **Shallow receiver snapshot:** container aliases share storage; in-place mutation through an argument alias remains observable.
- **Extra RC traffic:** `unwrap_or`/`ok_or`/`ok`/`err` still retain owned temporary payloads rather than moving (documented safe deviation).
- **Discarded bare constructors:** `None;`, `Ok(1);`, `Err("e");` without an expected type still emit `E180`/`E181`.
- **Legacy backend:** no `Option`/`Result` support; HIR-only test files are skipped via `// quill-test: hir-only`.

---

## 6. Next Action

Phase 10B M5.1 is complete. **Stop and wait for explicit authorization before starting M6 (`?` propagation).**
