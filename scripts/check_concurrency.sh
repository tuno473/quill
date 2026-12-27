#!/usr/bin/env bash
# Concurrency harness for runtime pools, cross-thread ownership transfer and
# thread-exit TLS cleanup. Runs under ASan+UBSan+LSan and, when available,
# ThreadSanitizer. TSan is skipped (not failed) if the sanitizer runtime cannot
# start in this environment; an actual race report always fails.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
CC="${CC:-cc}"
if ! command -v "$CC" >/dev/null 2>&1; then
    echo "SKIP concurrency harness: C compiler not available ($CC)"
    exit 77
fi
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP concurrency harness: timeout(1) is required"
    exit 77
fi
TIMEOUT="${TEST_TIMEOUT:-120}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
src="tests/concurrency/thread_pools.c"
rt="runtime/quill_rt.c"
fail=0
tsan_skipped=0

echo "== concurrency harness (ASan+UBSan+LSan)"
if "$CC" -std=c11 -g -O1 -fsanitize=address,undefined \
    -fno-sanitize-recover=all -fno-omit-frame-pointer \
    -Iruntime "$src" "$rt" -lm -lpthread -o "$work/pools_san" \
    >"$work/asan_build.out" 2>"$work/asan_build.err"; then
    rc=0
    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
        timeout -k 5 "$TIMEOUT" "$work/pools_san" >"$work/asan.out" 2>"$work/asan.err" || rc=$?
    if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        echo "FAIL concurrency harness (ASan run timeout, exit $rc)"
        fail=1
    elif grep -Eq 'runtime error:|AddressSanitizer|LeakSanitizer|UndefinedBehaviorSanitizer' "$work/asan.err"; then
        echo "FAIL concurrency harness (ASan/UBSan/LSan diagnostic)"
        head -60 "$work/asan.err"
        fail=1
    elif [ $rc -ne 0 ]; then
        echo "FAIL concurrency harness (exit $rc)"
        cat "$work/asan.out" "$work/asan.err"
        fail=1
    else
        sed 's/^/     /' "$work/asan.out"
        echo "ok   concurrency harness (ASan+UBSan+LSan)"
    fi
else
    echo "FAIL concurrency harness (ASan build)"
    head -40 "$work/asan_build.err"
    fail=1
fi

echo "== concurrency harness (ThreadSanitizer)"
if "$CC" -std=c11 -g -O1 -fsanitize=thread -fno-omit-frame-pointer \
    -Iruntime "$src" "$rt" -lm -lpthread -o "$work/pools_tsan" \
    >"$work/tsan_build.out" 2>"$work/tsan_build.err"; then
    rc=0
    # Detached threads are intentionally never joined, so TSan's thread-leak
    # check would flag them; real memory leaks are covered by LSan above.
    TSAN_OPTIONS="halt_on_error=1 report_thread_leaks=0" timeout -k 5 "$TIMEOUT" "$work/pools_tsan" \
        >"$work/tsan.out" 2>"$work/tsan.err" || rc=$?
    if grep -Eq 'WARNING: ThreadSanitizer: data race|ThreadSanitizer: heap-use-after-free|ThreadSanitizer: double-free' "$work/tsan.err"; then
        echo "FAIL concurrency harness (ThreadSanitizer report)"
        head -80 "$work/tsan.err"
        fail=1
    elif [ $rc -ne 0 ] && grep -Eq 'FATAL: ThreadSanitizer|unexpected memory mapping|ASLR' "$work/tsan.err"; then
        echo "skip TSan runtime unavailable in this environment:"
        head -2 "$work/tsan.err" | sed 's/^/     /'
        tsan_skipped=1
    elif [ $rc -ne 0 ]; then
        echo "FAIL concurrency harness (TSan run exit $rc)"
        cat "$work/tsan.out" "$work/tsan.err"
        fail=1
    else
        sed 's/^/     /' "$work/tsan.out"
        echo "ok   concurrency harness (ThreadSanitizer, no races)"
    fi
else
    echo "skip TSan build unavailable with $CC:"
    head -2 "$work/tsan_build.err" | sed 's/^/     /'
    tsan_skipped=1
fi

if [ "$fail" -ne 0 ]; then
    exit 1
fi
if [ "$tsan_skipped" -ne 0 ]; then
    echo "INCOMPLETE: ThreadSanitizer did not run; race-freedom was not verified"
    exit 77
fi
exit 0
