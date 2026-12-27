#!/usr/bin/env bash
# Compile and run tests/memory/*.quill with AddressSanitizer + UBSan + LeakSanitizer.
# Fails on any sanitizer report, even if the process exits 0. Requires cc and a
# built quill compiler. Exit codes: 0 PASS, 1 FAIL, 77 SKIP, 124 TIMEOUT.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || Q="$ROOT/target/debug/quill"
[ -x "$Q" ] || { echo "error: build the compiler first (cargo build --release)"; exit 2; }
CC="${CC:-cc}"
if ! command -v "$CC" >/dev/null 2>&1; then
    echo "SKIP memory suite: C compiler not available ($CC)"
    exit 77
fi
TIMEOUT="${TEST_TIMEOUT:-60}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP memory suite: timeout(1) is required for bounded execution"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
timed_out=0
count=0
sanitizer_re='runtime error:|AddressSanitizer|LeakSanitizer|UndefinedBehaviorSanitizer'

for f in tests/memory/*.quill; do
    [ -f "$f" ] || continue
    count=$((count + 1))
    name="$(basename "$f" .quill)"
    d="$work/$name"
    mkdir -p "$d"
    cp "$f" "$d/main.quill"

    rc=0
    (cd "$d" && run_bounded "$Q" build main.quill --emit-c >/dev/null 2>"$d/build.err") || rc=$?
    if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        echo "TIMEOUT $f (build, exit $rc)"
        timed_out=1
        continue
    fi
    if [ $rc -ne 0 ]; then
        echo "FAIL $f (build, exit $rc)"
        head -20 "$d/build.err" 2>/dev/null || true
        fail=1
        continue
    fi

    rc=0
    run_bounded "$CC" -std=c11 -g -O1 -fsanitize=address,undefined \
       -fno-sanitize-recover=all -fno-omit-frame-pointer \
       -I"$d/.quill" "$d/.quill/main.c" "$d/.quill/quill_rt.c" -lm -o "$d/prog" \
       >"$d/cc.out" 2>"$d/cc.err" || rc=$?
    if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        echo "TIMEOUT $f (C compile, exit $rc)"
        timed_out=1
        continue
    fi
    if [ $rc -ne 0 ]; then
        echo "FAIL $f (C compile, exit $rc, CC=$CC)"
        head -20 "$d/cc.err" 2>/dev/null || true
        fail=1
        continue
    fi

    rc=0
    run_bounded env ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 \
       "$d/prog" >/dev/null 2>"$d/err" || rc=$?
    if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        echo "TIMEOUT $f (run, exit $rc)"
        timed_out=1
        continue
    fi
    if grep -Eq "$sanitizer_re" "$d/err"; then
        echo "FAIL $f (sanitizer diagnostic, exit $rc)"
        head -30 "$d/err"
        fail=1
        continue
    fi
    if [ $rc -ne 0 ]; then
        echo "FAIL $f (exit $rc)"
        head -30 "$d/err"
        fail=1
        continue
    fi
    echo "ok   $f"
done

if [ "$count" -eq 0 ]; then
    echo "FAIL memory suite: no test files found under tests/memory"
    fail=1
fi
if [ $fail -ne 0 ]; then
    exit 1
elif [ $timed_out -ne 0 ]; then
    exit 124
fi
exit 0
