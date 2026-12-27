# Cycle 9 — Runtime float syntax and POSIX socket fd range

**Base commit:** `da7eb1c` (docs after Cycle 8). **Fix commit:** `11d40be`. **Branch:** `exp/concurrency-runtime`.
**Protected original `<baseline-repo>`:** unchanged (HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, aggregate hash `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`).

Both findings came from the independent runtime/JSON/net re-attack
(`<session>`) of `46626f8` (runtime identical to
`182c480`), which otherwise found all prior RT PoCs blocked and the runtime
suites/fuzzers green. Both are Low-severity correctness/API bugs, not memory
safety.

## Finding 1 — RT9-01: `q_str_to_float` accepted embedded NUL and non-decimal syntax (Low)

`q_str_to_float` trimmed the `QStr`, copied it to a NUL-terminated buffer and
accepted any `strtod` result with `*end == 0 && isfinite(v)`. Inputs such as
`"1.5\0junk"` (length 8) parsed as `1.5`, `"\0garbage"` as `0.0`, and
`"0x10"` / `"0x1p2"` as `16.0` / `4.0`. `str.to_float()`, `json.as_float()`
on string values and the HIR/legacy backends all route through this function,
so a string that fails JSON number grammar could still be converted as a
float (an input-validation inconsistency, not memory corruption).

**Root cause:** `strtod` stops at the first NUL and implements hex-float
syntax; the result was not pre-validated as a decimal float.

**Fix (`runtime/quill_rt.c`, `11d40be`):** new static `q_float_syntax_ok`
validates the whole trimmed string before `strtod`: optional sign, decimal
mantissa with at least one digit, optional fraction, optional exponent with at
least one digit, no remaining characters. Leading `+`, leading/trailing `.`
(`".5"`, `"1."`) remain accepted decimal forms; `inf`/`nan`/hex and overflow
are still rejected. `q_json_as_float` on a string rolls back to its existing
panic via `ok=false`.

## Finding 2 — RT9-02: POSIX socket APIs truncated `int64_t` fds to `int` (Low)

Socket APIs take `int64_t` descriptors and cast to `q_sock_t` (`int` on
POSIX) without range validation. A value `(1LL << 32) | real_fd` truncated to
`real_fd`, so `net.send`, `net.shutdown` and `net.close` from Quill could
write to, shut down or close an unrelated descriptor. The Quill-level probe
closed listener fd 3 through alias `(1<<32)|3` and re-bound the port to fd 3.
Requires a non-canonical descriptor value; not remotely reachable by itself.

**Root cause:** missing upper-range check before narrowing casts.

**Fix (`runtime/quill_rt.c`, `11d40be`):** new static `q_net_fd_valid`
rejects negative fds and, on POSIX, values above `INT_MAX` before any cast.
Applied to `q_net_accept`, `q_net_send`, `q_net_try_recv_impl` (covers
`q_net_recv`), `q_net_set_timeout`, `q_net_shutdown`, `q_net_close`.
Header comment added to `runtime/quill_rt.h`.

## Permanent regression coverage

New C tests compiled in default, release and ASan/UBSan/LSan modes for both
gcc and clang by `scripts/test_security_runtime.sh`:

- `tests/security/runtime_float_syntax.c` — valid decimals (signs, spaces,
  exponents, `.5`, `1.`, subnormal `1e-320`, underflow `1e-400`), rejected
  embedded/leading NUL, hex, hex-float, `inf`/`nan`, trailing junk, overflow,
  empty/sign/dot/bare-exponent/double-dot, plus JSON `as_float` valid and
  escaped-NUL panic.
- `tests/security/runtime_net_fd_range.c` — alias `real + (1<<32)` rejected by
  send/try_recv/accept/set_timeout/shutdown/close, no bytes reach the peer, the
  real descriptor survives `q_net_close(alias)`, real fd send/recv still work.

`bash scripts/test_security_runtime.sh` — **40 ok, 0 failed** (was 28; +12 new
compiler/mode runs).

PoCs: `redteam/mission/cycle9/runtime/float_nul.sh` and
`net_fd_alias.sh` — both report `NOT REPRODUCED`, rc=1, on `11d40be`.

## Validation on `11d40be`

- Standalone ASan+UBSan+LSan builds of the two new tests: pass.
- `bash scripts/test_security_runtime.sh` — 40/40 ok (gcc+clang, default /
  release / ASan, TSan concurrency tests).
- `cargo build --release` — rc 0.
- `./target/release/quill run tests/{basics,stdlib,regression}_test.quill` —
  all pass.
- `bash scripts/security_build_regression.sh` — 219 passed, 0 failed.
- Full `scripts/validate.sh` gate rerun on this tree; see the final mission
  report for the recorded outcome and any skips.

## Limitations

- POSIX/Linux-tested; Windows build/smoke only (cross-compile/Wine). On
  Windows `q_net_fd_valid` rejects negative fds only (`SOCKET` is unsigned on
  64-bit; no truncation). 32-bit Windows was not tested.
- Decimal spellings `+1.5`, `.5`, `1.` are deliberately still accepted, as
  before and like `strtod`; they are documented in the test.
- The `q_arr_push_raw` indirect C-API array cycle leak hypothesis and
  `q_json_release` OOM `realloc` worklist path from the runtime re-attack were
  not reproduced and remain unverified (not reachable from typed Quill code).
- Full `validate.sh` includes mutation testing and benchmarks; runtime-only
  changes did not alter the compiler or build confinement paths.
