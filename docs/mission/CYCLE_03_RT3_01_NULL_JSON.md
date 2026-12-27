# Cycle 3 — RT3-01 native JSON NULL container/key validation

**Base commit:** `953c945` (after Cycle 2). **Branch:** `exp/concurrency-runtime`.

## Finding (third audit, Low/Info native embedding gap)

`q_json_obj_set` and `q_json_arr_push` dereferenced the container (`j->kind`) before validating it, and `q_json_obj_set` forwarded a `NULL` `QStr` key into `q_map_set_raw`, which dereferenced it in `q_key_hash` (`runtime/quill_rt.c:2175`). A native C caller passing `NULL` container or key crashed with `SIGSEGV` instead of a controlled diagnostic. Not reachable from Quill source (generated code always passes non-NULL containers and valid strings).

**Note on the audit harness:** `redteam/third/systems/json_null_parent.c` declares `QStr bad = { NULL, 5 };`. Because `QStr` is a pointer typedef, this is a scalar initializer with excess elements (compiler warning) and evaluates to `bad = NULL`, so case 2 is a NULL key pointer, not a forged header. A forged `QStr` with `data == NULL` cannot be constructed through the public API because `data[]` is a flexible array member inside the same allocation.

## Fix (`runtime/quill_rt.c`)

- `q_json_obj_set`: reject `j == NULL` ("json object must not be NULL") and `key == NULL` ("json object key must not be NULL") with `q_panic_c` before any dereference; existing kind/NULL-child/cycle checks follow.
- `q_json_arr_push`: reject `j == NULL` ("json array must not be NULL") before `j->kind` dereference.
- Ownership/refcount semantics unchanged; typed Quill JSON null (`QJ_NULL` node) continues to work.

Native API misuse therefore aborts with a diagnostic panic (`SIGABRT`), matching the RT2-01 policy for NULL JSON children; it never crashes on a bad pointer dereference (`SIGSEGV`). The old harness still prints `clean_validations=1/4` because it counts only `WIFEXITED`; its three crash cases now show signal 6 with the new panic messages, not signal 11.

## Permanent regression

Added `tests/security/runtime_rt3_null_parent.c` (forked child, stderr capture; rejects SIGSEGV, requires non-zero exit and the specific diagnostic):
- `q_json_obj_set(NULL, valid key, valid value)` → diagnostic.
- `q_json_arr_push(NULL, valid value)` → diagnostic.
- `q_json_obj_set(valid object, NULL key, valid value)` → diagnostic.
- Valid typed-null object/array round-trip still stringifies correctly.

Wired into `scripts/test_security_runtime.sh` for gcc and clang in default, release (`-DNDEBUG`) and ASan+UBSan modes.

## Verification

- `cc -std=c11 -O2 [-DNDEBUG] -Iruntime redteam/third/systems/json_null_parent.c runtime/quill_rt.c -pthread -lm` → all three crash cases now panic with the new messages (`signal 6`, not `signal 11`).
- `ASAN_OPTIONS=detect_leaks=1` run of `tests/security/runtime_rt3_null_parent.c` (gcc, ASan+UBSan) — `null json parent/key rejection ok`, rc=0.
- `bash scripts/test_security_runtime.sh` — rc 0 (gcc+clang; deep release/default/ASan, cycle release ASan, NULL child, NULL parent/key, JSON unicode, TSan refcount/thread checks all ok).
- `cargo build --release` — rc 0 (runtime embedded via `include_str!`).

## Scope / skipped

- C API doc/Windows panic path: the test compiles the POSIX fork path; Windows uses the same `q_panic_c` abort path (not run natively).
- Double-pushing the same `QJson*` pointer (harness case 3, documented API misuse) was left unchanged.
