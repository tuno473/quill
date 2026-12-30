#!/usr/bin/env bash
# U1: verify checked-arithmetic panics at runtime (debug and release, under
# UBSan) and compile-time diagnostics for constant overflow/division.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || { echo "error: build the compiler first (cargo build --release)"; exit 2; }
CC="${CC:-cc}"
if ! command -v "$CC" >/dev/null 2>&1; then
    echo "SKIP arith panics: C compiler not available ($CC)"
    exit 77
fi
TIMEOUT="${TEST_TIMEOUT:-60}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP arith panics: timeout(1) is required for bounded execution"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
# Panics abort on purpose; avoid writing core files and shell job noise.
ulimit -c 0 2>/dev/null || true
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
timed_out=0

# Run a program that is expected to abort. Its stderr goes to the given file;
# only the shell's own "Abortado" job notification is suppressed, and the
# descriptor is always restored before returning the child's exit code.
run_program() {
    local out="$1" err="$2"; shift 2
    local rc=0
    exec 3>&2
    exec 2>/dev/null
    run_bounded "$@" >"$out" 2>"$err" || rc=$?
    exec 2>&3 3>&-
    return $rc
}

run_panic_case() {
    local name="$1" src="$2" want="$3" want_line="${4:-}"
    local d="$work/$name"
    local case_fail=0
    mkdir -p "$d"
    printf '%s\n' "$src" > "$d/main.quill"
    local brc=0
    (cd "$d" && run_bounded "$Q" build main.quill --emit-c >/dev/null 2>&1) || brc=$?
    if [ $brc -eq 124 ] || [ $brc -eq 137 ]; then
        echo "TIMEOUT $name: compiler timed out or was killed (exit $brc)"
        timed_out=1
        return
    elif [ $brc -ne 0 ]; then
        echo "FAIL $name: build failed (exit $brc)"
        fail=1
        return
    fi
    for flags in "-O0" "-O3 -DNDEBUG"; do
        # shellcheck disable=SC2086
        local crc=0
        run_bounded "$CC" -std=c11 -g $flags -fsanitize=undefined -fno-sanitize-recover=all \
           -fno-omit-frame-pointer -I"$d/.quill" "$d/.quill/main.c" "$d/.quill/quill_rt.c" \
           -lm -o "$d/prog" || crc=$?
        if [ $crc -eq 124 ] || [ $crc -eq 137 ]; then
            echo "TIMEOUT $name [$flags]: C compilation timed out (exit $crc, CC=$CC)"
            timed_out=1
            case_fail=1
            continue
        elif [ $crc -ne 0 ]; then
            echo "FAIL $name [$flags]: C compilation failed (exit $crc, CC=$CC)"
            fail=1
            case_fail=1
            continue
        fi
        set +e
        run_program "$d/out" "$d/err" "$d/prog"
        rc=$?
        set -e
        if [ $rc -eq 0 ]; then
            echo "FAIL $name [$flags]: exited 0, expected panic"
            fail=1
            case_fail=1
        elif [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
            echo "TIMEOUT $name [$flags]: program timed out or was killed (exit $rc)"
            timed_out=1
            case_fail=1
        elif grep -q "runtime error" "$d/err"; then
            echo "FAIL $name [$flags]: UBSan report"
            head -5 "$d/err"
            fail=1
            case_fail=1
        elif [ $rc -ne 134 ]; then
            echo "FAIL $name [$flags]: expected abort (exit 134), got exit $rc"
            head -5 "$d/err"
            fail=1
            case_fail=1
        elif ! grep -q "$want" "$d/err"; then
            echo "FAIL $name [$flags]: expected '$want'"
            head -5 "$d/err"
            fail=1
            case_fail=1
        elif [ -n "$want_line" ] && ! grep -q "line $want_line)" "$d/err"; then
            echo "FAIL $name [$flags]: expected the panic to report line $want_line"
            head -3 "$d/err"
            fail=1
            case_fail=1
        fi
    done
    if [ $case_fail -eq 0 ]; then
        echo "ok   $name"
    fi
}

run_pass_case() {
    local name="$1" src="$2"
    local d="$work/$name"
    local case_fail=0
    mkdir -p "$d"
    printf '%s\n' "$src" > "$d/main.quill"
    local brc=0
    (cd "$d" && run_bounded "$Q" build main.quill --emit-c >/dev/null 2>&1) || brc=$?
    if [ $brc -eq 124 ] || [ $brc -eq 137 ]; then
        echo "TIMEOUT $name: compiler timed out or was killed (exit $brc)"
        timed_out=1
        return
    elif [ $brc -ne 0 ]; then
        echo "FAIL $name: build failed (exit $brc)"
        fail=1
        return
    fi
    for flags in "-O0" "-O3 -DNDEBUG"; do
        # shellcheck disable=SC2086
        local crc=0
        run_bounded "$CC" -std=c11 -g $flags -fsanitize=undefined -fno-sanitize-recover=all \
           -fno-omit-frame-pointer -I"$d/.quill" "$d/.quill/main.c" "$d/.quill/quill_rt.c" \
           -lm -o "$d/prog" || crc=$?
        if [ $crc -eq 124 ] || [ $crc -eq 137 ]; then
            echo "TIMEOUT $name [$flags]: C compilation timed out (exit $crc, CC=$CC)"
            timed_out=1
            case_fail=1
            continue
        elif [ $crc -ne 0 ]; then
            echo "FAIL $name [$flags]: C compilation failed (exit $crc, CC=$CC)"
            fail=1
            case_fail=1
            continue
        fi
        set +e
        run_program "$d/out" "$d/err" "$d/prog"
        local rc=$?
        set -e
        if [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
            echo "TIMEOUT $name [$flags]: program timed out or was killed (exit $rc)"
            timed_out=1
            case_fail=1
        elif [ $rc -ne 0 ]; then
            echo "FAIL $name [$flags]: expected exit 0, got $rc"
            head -5 "$d/err"
            fail=1
            case_fail=1
        elif grep -q "runtime error" "$d/err"; then
            echo "FAIL $name [$flags]: UBSan report"
            head -5 "$d/err"
            fail=1
            case_fail=1
        fi
    done
    if [ $case_fail -eq 0 ]; then
        echo "ok   $name"
    fi
}

run_compile_error_case() {
    local name="$1" src="$2" want="$3" want_line="${4:-}"
    local d="$work/$name"
    mkdir -p "$d"
    printf '%s\n' "$src" > "$d/main.quill"
    set +e
    out=$(cd "$d" && run_bounded "$Q" build main.quill 2>&1)
    rc=$?
    set -e
    if [ $rc -eq 0 ]; then
        echo "FAIL $name: expected compile error (exit 0)"
        fail=1
    elif [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        echo "TIMEOUT $name: compiler timed out or was killed (exit $rc)"
        timed_out=1
    elif [ $rc -ne 1 ]; then
        echo "FAIL $name: expected compile error exit 1, got exit $rc"
        printf '%s\n' "$out" | head -5
        fail=1
    elif ! printf '%s' "$out" | grep -q "$want"; then
        echo "FAIL $name: expected '$want'"
        printf '%s\n' "$out" | head -5
        fail=1
    elif [ -n "$want_line" ] && ! printf '%s' "$out" | grep -q "main.quill:$want_line:"; then
        echo "FAIL $name: expected diagnostic on line $want_line"
        printf '%s\n' "$out" | head -5
        fail=1
    else
        echo "ok   $name"
    fi
}

# Runtime panics (operands are variables, so these are not constant-folded).
run_panic_case add_overflow 'fn main() { var a = 9223372036854775807; var b = 1; println(a + b); }' 'integer overflow' 1
run_panic_case sub_overflow 'fn main() { var a = -9223372036854775808; var b = 1; println(a - b); }' 'integer overflow' 1
run_panic_case mul_overflow 'fn main() { var a = 4611686018427387904; var b = 4; println(a * b); }' 'integer overflow' 1
run_panic_case neg_overflow 'fn main() { var a = -9223372036854775808; println(-a); }' 'integer overflow' 1
run_panic_case abs_overflow 'fn main() { var a = -9223372036854775808; println(abs(a)); }' 'integer overflow' 1
run_panic_case method_abs_overflow 'fn main() { var a = -9223372036854775808; println(a.abs()); }' 'integer overflow' 1
run_panic_case div_zero 'fn main() { var a = 1; var b = 0; println(a / b); }' 'division by zero' 1
run_panic_case rem_zero 'fn main() { var a = 1; var b = 0; println(a % b); }' 'division by zero' 1
run_panic_case div_min_neg1 'fn main() { var a = -9223372036854775808; var b = -1; println(a / b); }' 'integer overflow' 1
run_panic_case rem_min_neg1 'fn main() { var a = -9223372036854775808; var b = -1; println(a % b); }' 'integer overflow' 1
run_panic_case compound_add 'fn main() { var a = 9223372036854775807; a += 1; println(a); }' 'integer overflow' 1
run_panic_case compound_sub 'fn main() { var a = -9223372036854775808; a -= 1; println(a); }' 'integer overflow' 1
run_panic_case compound_mul 'fn main() { var a = 4611686018427387904; a *= 4; println(a); }' 'integer overflow' 1
run_panic_case compound_div 'fn main() { var a = 1; a /= 0; println(a); }' 'division by zero' 1
run_panic_case nested_overflow 'fn main() { var a = 9223372036854775807; var b = 1; println((a + b) - 1); }' 'integer overflow' 1
run_panic_case recursion_overflow 'fn inc(x: int) -> int { return x + 1; } fn main() { var a = 9223372036854775807; println(inc(a)); }' 'integer overflow' 1
run_panic_case float_nan 'fn main() { let n = sqrt(-1.0); println(n as int); }' 'float-to-int' 1
run_panic_case float_inf_pos 'fn main() { let x = 1e308; let y = x * 10.0; println(y as int); }' 'float-to-int' 1
run_panic_case float_inf_neg 'fn main() { let x = 1e308; let y = x * 10.0; println((-y) as int); }' 'float-to-int' 1
run_panic_case float_too_large 'fn main() { let f = 1e300; println(f as int); }' 'float-to-int' 1
run_panic_case float_too_small 'fn main() { let f = -1e300; println(f as int); }' 'float-to-int' 1
run_panic_case float_edge_high 'fn main() { let f = 9223372036854775808.0; println(f as int); }' 'float-to-int' 1
run_panic_case float_edge_low 'fn main() { let f = -9223372036854777856.0; println(f as int); }' 'float-to-int' 1
run_panic_case builtin_int_float 'fn main() { let f = 1e300; println(int(f)); }' 'float-to-int' 1
run_panic_case method_to_int 'fn main() { let f = 1e300; println(f.to_int()); }' 'float-to-int' 1
run_panic_case pow_to_int 'fn main() { let p = pow(10.0, 400.0) as int; println(p); }' 'float-to-int' 1
run_panic_case float_loop 'fn main() { var x = 9223372036854775807; var i = 0; while i < 3 { x += 1; i += 1; } println(x); }' 'integer overflow' 1
run_panic_case reduction_overflow_guard_fails 'fn main() { var x = 9223372036854775807; for i in 0..3 { x += i % 7; } println(x); }' 'integer overflow' 1
run_panic_case reduction_overflow_multiline $'fn main() {\n    var x = 9223372036854775807;\n    for i in 0..3 {\n        x += i % 7;\n    }\n    println(x);\n}' 'integer overflow' 4
run_panic_case reduction_overflow_negative $'fn main() {\n    var x = -9223372036854775808;\n    for i in 0..3 {\n        x += -1;\n    }\n    println(x);\n}' 'integer overflow' 4

# Counted-reduction RHS expressions that are rejected by the proof must still
# panic through the checked generic loop at the operator line.
run_panic_case reduction_rhs_mul_overflow 'fn main() { var s = 0; for i in 0..3 { s += i * 4611686018427387904; } println(s); }' 'integer overflow' 1
run_panic_case reduction_rhs_div_zero 'fn main() { var s = 0; for i in 0..3 { s += 10 / i; } println(s); }' 'division by zero' 1
run_panic_case reduction_rhs_rem_zero 'fn main() { var s = 0; for i in 0..3 { s += 10 % i; } println(s); }' 'division by zero' 1
run_panic_case reduction_rhs_min_div_neg1 'fn main() { var s = 0; for i in -1..0 { s += (-9223372036854775808) / i; } println(s); }' 'integer overflow' 1
run_panic_case reduction_rhs_min_rem_neg1 'fn main() { var s = 0; for i in -1..0 { s += (-9223372036854775808) % i; } println(s); }' 'integer overflow' 1
run_panic_case reduction_rhs_neg_min 'fn main() { var s = 0; for i in -9223372036854775808..-9223372036854775807 { s += -i; } println(s); }' 'integer overflow' 1

# Multiline operator spans: panics must point at the operator line, not the left operand.
run_panic_case div_zero_multiline $'fn main() {\n    var a = 1;\n    var b = 0;\n    println(a\n        / b);\n}' 'division by zero' 5
run_panic_case rem_zero_multiline $'fn main() {\n    var a = 1;\n    var b = 0;\n    println(a\n        % b);\n}' 'division by zero' 5
run_panic_case add_overflow_multiline $'fn main() {\n    var a = 9223372036854775807;\n    var b = 1;\n    println(a\n        + b);\n}' 'integer overflow' 5
run_panic_case sub_overflow_multiline $'fn main() {\n    var a = -9223372036854775808;\n    var b = 1;\n    println(a\n        - b);\n}' 'integer overflow' 5
run_panic_case mul_overflow_multiline $'fn main() {\n    var a = 4611686018427387904;\n    var b = 4;\n    println(a\n        * b);\n}' 'integer overflow' 5
run_panic_case nested_outer_overflow_multiline $'fn main() {\n    var a = 9223372036854775807;\n    var b = 1;\n    println((a\n        - b)\n        + 2);\n}' 'integer overflow' 6
run_panic_case nested_div_zero_multiline $'fn main() {\n    var a = 1;\n    var b = 0;\n    println((a\n        + 0)\n        / b);\n}' 'division by zero' 6
run_panic_case compound_add_multiline $'fn main() {\n    var a = 9223372036854775807;\n    a\n        += 1;\n    println(a);\n}' 'integer overflow' 4
run_panic_case compound_div_multiline $'fn main() {\n    var a = 1;\n    a\n        /= 0;\n    println(a);\n}' 'division by zero' 4
run_panic_case cast_multiline $'fn main() {\n    let f = 1e300;\n    println(f\n        as int);\n}' 'float-to-int' 4
run_panic_case method_abs_multiline $'fn main() {\n    var x = -9223372036854775808;\n    println(x\n        .abs());\n}' 'integer overflow' 4
run_panic_case nested_cast_method_multiline $'fn main() {\n    let f = 1e300;\n    let g = (f\n        + 0.0)\n        as int;\n    println(g);\n}' 'float-to-int' 5

# Floating-point remainder must follow IEEE semantics and be UB-free.
run_pass_case float_remainder $'fn main() {\n    let a = 5.5;\n    let b = 2.0;\n    let z = 0.0;\n    let one = 1.0;\n    assert(a % b == 1.5);\n    assert(5.5 % 2 == 1.5);\n    assert((-5.5) % 2.0 == -1.5);\n    assert(5.5 % (-2.0) == 1.5);\n    let r = one % z;\n    assert(r != r);\n    let inf = one / z;\n    assert(a % inf == 5.5);\n    let q = inf % b;\n    assert(q != q);\n    let negz = (-0.0) % b;\n    assert(negz == 0.0);\n    assert(one / negz < 0.0);\n    let big = 1e300;\n    assert(big % b == 0.0);\n    assert(big % 3.0 == 0.0);\n}'
run_pass_case reduction_negative_safe $'fn main() {\n    var x = -9223372036854775805;\n    for i in 0..3 {\n        x += -1;\n    }\n    assert(x == -9223372036854775808);\n}'

# Compile-time constant diagnostics (no accidental reliance on the C compiler).
run_compile_error_case const_add 'fn main() { println(9223372036854775807 + 1); }' 'integer overflow in constant expression' 1
run_compile_error_case const_sub 'fn main() { println(-9223372036854775808 - 1); }' 'integer overflow in constant expression' 1
run_compile_error_case const_mul 'fn main() { println(4611686018427387904 * 4); }' 'integer overflow in constant expression' 1
run_compile_error_case const_neg 'fn main() { println(-(-9223372036854775808)); }' 'integer overflow in constant expression' 1
run_compile_error_case const_div_zero 'fn main() { println(1 / 0); }' 'division by zero in constant expression' 1
run_compile_error_case const_rem_zero 'fn main() { println(1 % 0); }' 'division by zero in constant expression' 1
run_compile_error_case const_div_min 'fn main() { println(-9223372036854775808 / -1); }' 'integer overflow in constant expression' 1
run_compile_error_case const_rem_min 'fn main() { println(-9223372036854775808 % -1); }' 'integer overflow in constant expression' 1

run_compile_error_case const_add_multiline $'fn main() {\n    println(9223372036854775807\n        + 1);\n}' 'integer overflow in constant expression' 3
run_compile_error_case const_div_zero_multiline $'fn main() {\n    println(1\n        / 0);\n}' 'division by zero in constant expression' 3
run_compile_error_case type_error_add_multiline $'fn main() {\n    var a = 1;\n    var b = "x";\n    println(a\n        + b);\n}' 'cannot be applied' 5
run_compile_error_case type_error_cmp_multiline $'fn main() {\n    var a = 1;\n    var b = "x";\n    println(a\n        == b);\n}' 'cannot compare' 5
run_compile_error_case type_error_order_multiline $'fn main() {\n    var a = 1;\n    var b = "x";\n    println(a\n        < b);\n}' 'cannot order' 5
run_compile_error_case type_error_cast_multiline $'fn main() {\n    var s = "x";\n    println(s\n        as int);\n}' 'cannot cast' 4

if [ $fail -ne 0 ]; then
    if [ $timed_out -ne 0 ]; then
        echo "TIMEOUT arith panics: one or more cases timed out"
    fi
    exit 1
elif [ $timed_out -ne 0 ]; then
    echo "TIMEOUT arith panics: one or more cases timed out"
    exit 124
fi
exit 0
