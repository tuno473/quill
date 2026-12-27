#!/usr/bin/env bash
# Failure-injection tests for the validation scripts themselves: a script that
# cannot fail (or that counts timeouts/skips as PASS) is not evidence.
# Exit codes: 0 PASS, 1 FAIL, 77 SKIP.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
TIMEOUT="${TEST_TIMEOUT:-300}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP validation meta-tests: timeout(1) is required"
    exit 77
fi
REAL_CC="$(command -v "${CC:-cc}" || true)"
REAL_CARGO="$(command -v cargo || true)"
if [ -z "$REAL_CC" ]; then
    echo "SKIP validation meta-tests: C compiler not available"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
skipped=0
ok_count=0

pass() { echo "ok   $1"; ok_count=$((ok_count + 1)); }
bad()  { echo "FAIL $1"; fail=1; }

# expect_rc NAME WANT_RC LOG -- cmd...
expect_rc() {
    local name="$1" want="$2" log="$3"; shift 4
    local rc=0
    run_bounded "$@" >"$log" 2>&1 || rc=$?
    if [ "$rc" -eq "$want" ]; then
        pass "$name (exit $rc)"
    else
        echo "---- $log"; tail -15 "$log"
        bad "$name (expected exit $want, got $rc)"
    fi
}

# 1. Broken C compiler must fail (never pass) and missing CC must SKIP.
expect_rc "memory rejects failing CC" 1 "$work/mem-cc.log" -- env CC=/bin/false ./scripts/check_memory.sh
expect_rc "arith panics rejects failing CC" 1 "$work/arith-cc.log" -- env CC=/bin/false ./scripts/test_arith_panics.sh
expect_rc "fallback rejects failing CC" 1 "$work/fallback-cc.log" -- env CC=/bin/false ./scripts/test_overflow_fallback.sh
expect_rc "memory SKIPs missing CC" 77 "$work/mem-skip.log" -- env CC=definitely_missing_cc ./scripts/check_memory.sh
expect_rc "arith panics SKIPs missing CC" 77 "$work/arith-skip.log" -- env CC=definitely_missing_cc ./scripts/test_arith_panics.sh

# 2. Timeouts must be reported and must never count as PASS or as a detected mutation.
expect_rc "arith panics reports timeout" 124 "$work/arith-timeout.log" -- env TEST_TIMEOUT=0.001 ./scripts/test_arith_panics.sh
if grep -q "^TIMEOUT " "$work/arith-timeout.log"; then pass "arith panics labels timeout"; else bad "arith panics missing TIMEOUT label"; fi
expect_rc "memory reports timeout" 124 "$work/mem-timeout.log" -- env TEST_TIMEOUT=0.001 ./scripts/check_memory.sh
expect_rc "mutation check rejects timeout as detection" 1 "$work/mut-timeout.log" -- env TEST_TIMEOUT=0.001 ./scripts/mutation_check.sh
if grep -q "^TIMEOUT " "$work/mut-timeout.log" && ! grep -q "^ok " "$work/mut-timeout.log"; then
    pass "mutation timeout not counted as detected"
else
    bad "mutation timeout classification"
fi

# 3. UBSan diagnostics that exit 0 must still be caught by check_memory.sh.
mkdir -p "$work/stubcc"
cat > "$work/stubcc/ubsan-cc" <<EOF
#!/usr/bin/env bash
out=""
prev=""
for a in "\$@"; do
    if [ "\$prev" = "-o" ]; then out="\$a"; fi
    prev="\$a"
done
cat > "$work/stub-ubsan.c" <<'CEOF'
#include <stdio.h>
int main(void) { fprintf(stderr, "runtime error: injected UBSan report\n"); return 0; }
CEOF
exec "$REAL_CC" -std=c11 "$work/stub-ubsan.c" -o "\$out"
EOF
chmod +x "$work/stubcc/ubsan-cc"
expect_rc "memory detects UBSan diagnostic with exit 0" 1 "$work/mem-ubsan.log" -- env CC="$work/stubcc/ubsan-cc" ./scripts/check_memory.sh
if grep -q "sanitizer diagnostic" "$work/mem-ubsan.log"; then
    pass "memory labels sanitizer diagnostic"
else
    bad "memory missing sanitizer diagnostic label"
fi

# 4. fuzz.sh must require the frontend test to actually run (not 0 tests).
mkdir -p "$work/fakebin"
cat > "$work/fakebin/cargo" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "test" ]; then
    echo "running 0 tests"
    echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s"
    exit 0
fi
exec "$REAL_CARGO" "$@"
EOF
chmod +x "$work/fakebin/cargo"
expect_rc "fuzz rejects unexecuted frontend test" 1 "$work/fuzz-zero.log" -- env PATH="$work/fakebin:$PATH" ./scripts/fuzz.sh 100 1
if grep -q "did not run and pass" "$work/fuzz-zero.log"; then
    pass "fuzz labels unexecuted frontend test"
else
    bad "fuzz missing unexecuted frontend label"
fi

# 5. fuzz.sh must require the requested runtime iteration count to be reported.
cat > "$work/stubcc/fuzz-cc" <<EOF
#!/usr/bin/env bash
out=""
prev=""
for a in "\$@"; do
    if [ "\$prev" = "-o" ]; then out="\$a"; fi
    prev="\$a"
done
cat > "$work/stub-fuzz.c" <<'CEOF'
#include <stdio.h>
int main(void) { printf("fuzz ok: 5 iterations, seed end 1\n"); return 0; }
CEOF
exec "$REAL_CC" -std=c11 "$work/stub-fuzz.c" -o "\$out"
EOF
chmod +x "$work/stubcc/fuzz-cc"
expect_rc "fuzz rejects incomplete runtime run" 1 "$work/fuzz-short.log" -- env CC="$work/stubcc/fuzz-cc" ./scripts/fuzz.sh 1000 1
if grep -q "requested 1000 iterations were not reported" "$work/fuzz-short.log"; then
    pass "fuzz labels incomplete runtime run"
else
    bad "fuzz missing incomplete runtime label"
fi

# 6. Compile-error cases must require exit code 1, not just matching text.
mkdir -p "$work/sandbox/scripts" "$work/sandbox/target/release"
cp scripts/test_arith_panics.sh "$work/sandbox/scripts/"
cat > "$work/sandbox/target/release/quill" <<'EOF'
#!/usr/bin/env bash
echo "error[E999]: integer overflow in constant expression"
exit 2
EOF
chmod +x "$work/sandbox/target/release/quill"
expect_rc "arith panics requires compile-error exit 1" 1 "$work/arith-exit.log" -- "$work/sandbox/scripts/test_arith_panics.sh"
if grep -q "expected compile error exit 1, got exit 2" "$work/arith-exit.log"; then
    pass "arith panics rejects wrong compile-error exit code"
else
    bad "arith panics missing compile-error exit-code diagnostic"
fi

if [ $fail -ne 0 ]; then
    exit 1
elif [ $skipped -ne 0 ]; then
    exit 77
fi
echo "PASS validation script meta-tests ($ok_count checks)"
exit 0
