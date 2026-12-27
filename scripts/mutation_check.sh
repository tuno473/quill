#!/usr/bin/env bash
# Meta-testing: inject known defects into a throwaway copy and require the
# normal suite or the sanitizer suite to fail. A green suite that cannot fail
# is not evidence.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TIMEOUT="${TEST_TIMEOUT:-300}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP mutation testing: timeout(1) is required for bounded execution"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
skipped=0

prepare() {
    rm -rf "$work/repo"
    mkdir -p "$work/repo"
    (cd "$ROOT" && tar -c --exclude=./target --exclude='*/.quill' .) | (cd "$work/repo" && tar -x)
}

run_mutation() {
    local name="$1" file="$2" from="$3" to="$4" check="$5" expect="$6"
    prepare
    if ! python3 - "$work/repo/$file" "$from" "$to" <<'PY'
import sys
p, old, new = sys.argv[1], sys.argv[2], sys.argv[3]
s = open(p).read()
assert old in s, "mutation target not found"
open(p, "w").write(s.replace(old, new, 1))
PY
    then
        echo "BAD  $name: mutation target not found"
        return 1
    fi
    local brc=0
    (cd "$work/repo" && run_bounded cargo build --release >/dev/null 2>&1) || brc=$?
    if [ $brc -eq 124 ] || [ $brc -eq 137 ]; then
        echo "TIMEOUT $name: mutated compiler build timed out (exit $brc, not counted as detected)"
        return 1
    elif [ $brc -ne 0 ]; then
        echo "FAIL $name: mutated compiler did not build (exit $brc)"
        return 1
    fi
    local log="$work/check.log"
    local rc=0
    (cd "$work/repo" && run_bounded bash -c "$check" >"$log" 2>&1) || rc=$?
    if [ $rc -eq 77 ]; then
        echo "SKIP $name: check prerequisite unavailable (not detected)"
        skipped=$((skipped + 1))
        return 0
    elif [ $rc -eq 124 ] || [ $rc -eq 137 ]; then
        # A timeout is not evidence that the suite detected the mutation.
        echo "TIMEOUT $name: check timed out or was killed (exit $rc, not counted as detected)"
        return 1
    elif [ $rc -eq 0 ]; then
        echo "BAD  $name: the suite did not detect the injected defect"
        return 1
    elif ! grep -Eq "$expect" "$log"; then
        # Non-zero exit alone is not detection: require the expected failure
        # signature (assertion/panic, sanitizer report, or probe mismatch).
        echo "BAD  $name: check failed (exit $rc) without expected failure signature /$expect/"
        head -20 "$log" | sed 's/^/     /'
        return 1
    else
        echo "ok   $name: detected (exit $rc; signature /$expect/)"
        return 0
    fi
}

fail=0
run_mutation "dropped str release (must trip LSan)" \
    src/codegen/hir_gen.rs \
    'TyKind::Str => Some(format!("q_str_release({});", code)),' \
    'TyKind::Str => None,' \
    'env CC=gcc ./scripts/check_memory.sh; env CC=clang ./scripts/check_memory.sh' 'LeakSanitizer|detected memory leaks' || fail=1

run_mutation "broken string equality (must fail asserts)" \
    runtime/quill_rt.c \
    'return a == b || (a->len == b->len && memcmp(a->data, b->data, (size_t)a->len) == 0);' \
    'return true;' \
    './target/release/quill test tests/regression_test.quill' 'quill panic' || fail=1

run_mutation "broken string concat (must fail asserts)" \
    runtime/quill_rt.c \
    '    if (a->len == 0) return q_str_retain(b);
    if (b->len == 0) return q_str_retain(a);
    return q_str_concat_n(a, b);' \
    '    (void)b; return q_str_retain(a);' \
    './target/release/quill test tests/regression_test.quill' 'quill panic' || fail=1

# U1 prologue portable fallback mutations. The harness compiles the real
# generated prologue twice (builtins and -DQ_OVERFLOW_BUILTINS=0), so it must
# catch a broken portable branch in each family.
run_mutation "portable mul negative branch (a<0, b<0) misses overflow" \
    src/codegen/mod.rs \
    '                             : (b > 0 ? a < INT64_MIN / b : a != 0 && b < INT64_MAX / a)))
        q_panic_arith("integer overflow", line);' \
    '                             : (b > 0 ? a < INT64_MIN / b : false)))
        q_panic_arith("integer overflow", line);' \
    './scripts/test_overflow_fallback.sh' 'FAIL fallback:' || fail=1

run_mutation "portable mul positive branch (a>0, b>0) misses overflow" \
    src/codegen/mod.rs \
    'if (QUILL_UNLIKELY(a > 0 ? (b > 0 ? a > INT64_MAX / b : b < INT64_MIN / a)' \
    'if (QUILL_UNLIKELY(a > 0 ? (b > 0 ? false : b < INT64_MIN / a)' \
    './scripts/test_overflow_fallback.sh' 'FAIL fallback:' || fail=1

run_mutation "portable add upper-bound comparison is off by one" \
    src/codegen/mod.rs \
    'if (QUILL_UNLIKELY((b > 0 && a > INT64_MAX - b) || (b < 0 && a < INT64_MIN - b))) q_panic_arith("integer overflow", line);' \
    'if (QUILL_UNLIKELY((b > 0 && a >= INT64_MAX - b) || (b < 0 && a < INT64_MIN - b))) q_panic_arith("integer overflow", line);' \
    './scripts/test_overflow_fallback.sh' 'FAIL fallback:' || fail=1

run_mutation "portable sub lower-bound comparison is off by one" \
    src/codegen/mod.rs \
    'if (QUILL_UNLIKELY((b < 0 && a > INT64_MAX + b) || (b > 0 && a < INT64_MIN + b))) q_panic_arith("integer overflow", line);' \
    'if (QUILL_UNLIKELY((b < 0 && a > INT64_MAX + b) || (b > 0 && a <= INT64_MIN + b))) q_panic_arith("integer overflow", line);' \
    './scripts/test_overflow_fallback.sh' 'FAIL fallback:' || fail=1

# M5 Option/Result mutations. These target stable source strings in the typed
# HIR -> C backend; each check is fast (no sanitizer rebuild needed for the
# first two, and the third only builds tiny Result-main programs).
run_mutation "M5 Result.is_ok polarity flipped (must fail asserts)" \
    src/codegen/hir_gen.rs \
    'MethodOp::ResIsOk => ExprVal { code: format!("(({}).tag == 0LL)", rc), ty, temp: None, is_local: None },' \
    'MethodOp::ResIsOk => ExprVal { code: format!("(({}).tag == 1LL)", rc), ty, temp: None, is_local: None },' \
    './target/release/quill test tests/option_result_test.quill' 'quill panic' || fail=1

run_mutation "M5 Option.is_none polarity flipped (must fail asserts)" \
    src/codegen/hir_gen.rs \
    'MethodOp::OptIsNone => ExprVal { code: format!("(({}).tag == 0LL)", rc), ty, temp: None, is_local: None },' \
    'MethodOp::OptIsNone => ExprVal { code: format!("(({}).tag == 1LL)", rc), ty, temp: None, is_local: None },' \
    './target/release/quill test tests/option_result_test.quill' 'quill panic' || fail=1

run_mutation "M5 Result-returning main error prefix corrupted" \
    src/codegen/hir_gen.rs \
    'self.line("fputs(\"error: \", stderr);");' \
    'self.line("fputs(\"err: \", stderr);");' \
    './scripts/m5_main_result_probe.sh' 'FAIL err_' || fail=1

# M6 `?` propagation mutations.
run_mutation "M6 Option success tag flipped (must fail asserts)" \
    src/codegen/hir_gen.rs \
    'TryKind::Option => 1i64,' \
    'TryKind::Option => 0i64,' \
    './target/release/quill test tests/try_test.quill' 'quill panic' || fail=1

run_mutation "M6 ? failure branch drops temp release (must trip LSan)" \
    src/codegen/hir_gen.rs \
    'self.emit_temp_releases_since(0); // @m6-try-temp-release' \
    'let _ = 0; // @m6-try-temp-release' \
    'env CC=gcc ./scripts/check_memory.sh; env CC=clang ./scripts/check_memory.sh' 'LeakSanitizer|detected memory leaks' || fail=1

# Post-M6 remediation mutations (H-1..H-4, M-2). Each anchors on a stable
# comment or source line in the final production code.
run_mutation "H-4 array-repeat value not materialized (must fail asserts)" \
    src/codegen/hir_gen.rs \
    '                // @h4-array-repeat
                let vv = self.materialize_value(vv);' \
    '                // @h4-array-repeat
                let vv = vv;' \
    './target/release/quill test tests/remediation_eval_order_test.quill' 'quill panic' || fail=1

run_mutation "H-4 eval_args drops argument materialization (must fail asserts)" \
    src/codegen/hir_gen.rs \
    '                    // @h4-eval-materialize: skip the snapshot for a local
                    // that no later argument can mention or change.
                    let av = match av.is_local {
                        Some(lid) if !self.args_mention_local_after(args, i + 1, lid) => av,
                        _ => self.materialize_value(av),
                    };' \
    '                    // @h4-eval-materialize: skip the snapshot for a local
                    // that no later argument can mention or change.
                    let av = av;' \
    './target/release/quill test tests/remediation_eval_order_test.quill' 'quill panic' || fail=1

run_mutation "H-2 index read drops base snapshot (must fail asserts)" \
    src/codegen/hir_gen.rs \
    '                // A local base not mentioned by the index cannot change meanwhile.
                let base_is_stable = match bv.is_local {
                    Some(lid) => !self.expr_mentions_local(*index, lid),
                    None => false,
                };
                let bv = if base_is_stable { bv } else { self.materialize_value(bv) };' \
    '                // A local base not mentioned by the index cannot change meanwhile.
                let base_is_stable = match bv.is_local {
                    Some(lid) => !self.expr_mentions_local(*index, lid),
                    None => false,
                };
                let bv = bv;' \
    './target/release/quill test tests/remediation_eval_order_test.quill' 'quill panic' || fail=1

run_mutation "H-3 ensures hoist downgraded to inert zero (must fail asserts/crash)" \
    src/codegen/hir_gen.rs \
    '                let z = self.valid_zero_expr(lty);
                self.line(&format!("{} {} = {};", self.ctype(lty), cname, z));' \
    '                let z = self.zero_expr(lty);
                self.line(&format!("{} {} = {};", self.ctype(lty), cname, z));' \
    './target/release/quill test tests/memory/remediation_h3_contract_zero.quill' 'FAIL tests/memory/remediation_h3_contract_zero\.quill$|quill panic|runtime error|AddressSanitizer|Segmentation' || fail=1

run_mutation "H-3 valid-zero Str becomes NULL (must fail/UB)" \
    src/codegen/hir_gen.rs \
    '            TyKind::Str => "q_empty_str".to_string(),
            TyKind::Array(elem) => {' \
    '            TyKind::Str => "NULL".to_string(),
            TyKind::Array(elem) => {' \
    './target/release/quill test tests/memory/remediation_h3_contract_zero.quill' 'FAIL tests/memory/remediation_h3_contract_zero\.quill$|quill panic|runtime error|AddressSanitizer|Segmentation' || fail=1

if [ $fail -ne 0 ]; then
    exit 1
elif [ $skipped -ne 0 ]; then
    echo "MUTATION TESTING INCOMPLETE: $skipped check(s) SKIPPED (not detected)"
    exit 77
fi
exit 0
