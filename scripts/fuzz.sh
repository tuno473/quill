#!/usr/bin/env bash
# Deterministic fuzzing: frontend (Rust property test) + runtime containers (C, ASan+UBSan).
# usage: scripts/fuzz.sh [iterations] [seed]
# Exit codes: 0 PASS, 1 FAIL, 77 SKIP, 124 TIMEOUT.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
ITERS="${1:-100000}"
SEED="${2:-12345}"
TIMEOUT="${TEST_TIMEOUT:-300}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP fuzzing: timeout(1) is required for bounded execution"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
timed_out=0
sanitizer_re='runtime error:|AddressSanitizer|LeakSanitizer|UndefinedBehaviorSanitizer'

echo "== frontend fuzz (cargo test)"
rc=0
run_bounded cargo test --release fuzz_tests::fuzz_frontend_never_panics -- --exact --nocapture \
    >"$work/frontend.log" 2>&1 || rc=$?
cat "$work/frontend.log"
if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
    echo "TIMEOUT frontend fuzz (cargo test, exit $rc)"
    timed_out=1
elif [ $rc -ne 0 ]; then
    echo "FAIL frontend fuzz (cargo test, exit $rc)"
    fail=1
elif ! grep -qE '^test fuzz_tests::fuzz_frontend_never_panics \.\.\. ok$' "$work/frontend.log"; then
    echo "FAIL frontend fuzz: intended test fuzz_tests::fuzz_frontend_never_panics did not run and pass"
    fail=1
elif ! grep -qE '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out' "$work/frontend.log"; then
    echo "FAIL frontend fuzz: missing passing test summary"
    fail=1
else
    echo "ok   frontend fuzz (fuzz_tests::fuzz_frontend_never_panics ran and passed)"
fi

echo "== runtime fuzz (${ITERS} iterations, seed ${SEED})"
CC="${CC:-cc}"
if ! command -v "$CC" >/dev/null 2>&1; then
    echo "SKIP runtime fuzz: C compiler not available ($CC)"
    if [ $fail -ne 0 ]; then exit 1; elif [ $timed_out -ne 0 ]; then exit 124; fi
    exit 77
fi
bin="$work/fuzz_runtime"
rc=0
run_bounded "$CC" -std=c11 -g -O1 -fsanitize=address,undefined \
   -fno-sanitize-recover=all -fno-omit-frame-pointer \
   -Iruntime tests/fuzz_runtime.c runtime/quill_rt.c -lm -o "$bin" \
   >"$work/cc.out" 2>"$work/cc.err" || rc=$?
if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
    echo "TIMEOUT runtime fuzz (C compile, exit $rc)"
    timed_out=1
elif [ $rc -ne 0 ]; then
    echo "FAIL runtime fuzz (C compile, exit $rc, CC=$CC)"
    head -30 "$work/cc.err" 2>/dev/null || true
    fail=1
else
    rc=0
    run_bounded env ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
       "$bin" "$ITERS" "$SEED" >"$work/run.out" 2>"$work/run.err" || rc=$?
    cat "$work/run.out"
    if [ -s "$work/run.err" ]; then
        cat "$work/run.err" >&2
    fi
    if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        echo "TIMEOUT runtime fuzz (exit $rc)"
        timed_out=1
    elif grep -Eq "$sanitizer_re" "$work/run.err"; then
        echo "FAIL runtime fuzz (sanitizer diagnostic, exit $rc)"
        fail=1
    elif [ $rc -ne 0 ]; then
        echo "FAIL runtime fuzz (exit $rc)"
        fail=1
    elif ! grep -qE "^fuzz ok: ${ITERS} iterations, seed end [0-9]+$" "$work/run.out"; then
        echo "FAIL runtime fuzz: requested ${ITERS} iterations were not reported as completed"
        fail=1
    else
        echo "ok   runtime fuzz (${ITERS} iterations completed)"
    fi
fi

if [ $fail -ne 0 ]; then
    exit 1
elif [ $timed_out -ne 0 ]; then
    exit 124
fi
exit 0
