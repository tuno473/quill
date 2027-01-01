#!/usr/bin/env bash
# Standard validation procedure for the Quill toolchain.
# usage: scripts/validate.sh [--fast]   (--fast skips fuzzing, mutation testing and benchmarks)
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
FAST=0
[ "${1:-}" = "--fast" ] && FAST=1
TIMEOUT="${TEST_TIMEOUT:-600}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "VALIDATION FAILED: timeout(1) is required for bounded execution"
    exit 2
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
# Mutation testing rebuilds the compiler once per injected defect, so it gets
# its own (larger) budget instead of the per-command timeout.
MUTATION_TIMEOUT="${MUTATION_TIMEOUT:-1200}"
run_bounded_mut() { timeout -k 5 "$MUTATION_TIMEOUT" "$@"; }
fail=0
skipped=0
step_with() {
    local runner="$1" name="$2"
    shift 2
    echo "== $name"
    local rc=0
    "$runner" "$@" || rc=$?
    case $rc in
        0) echo "PASS $name" ;;
        77) echo "SKIP $name (prerequisite not available; not counted as PASS)"; skipped=$((skipped + 1)) ;;
        124|137) echo "TIMEOUT $name (exit $rc)"; fail=1 ;;
        *) echo "FAIL $name (exit $rc)"; fail=1 ;;
    esac
}
step() { step_with run_bounded "$@"; }
# Build the release binary first: some Rust tests and every later step invoke
# ./target/release/quill, so a fresh checkout without target/ would fail.
step "build compiler (cargo build --release)" cargo build --release
step "cargo tests" env QUILL_REQUIRE_SANITIZERS=1 cargo test --release
step "quill tests" ./target/release/quill test tests/
step "memory suite (GCC, ASan+UBSan+LSan)" env CC=gcc ./scripts/check_memory.sh
step "memory suite (Clang, ASan+UBSan+LSan)" env CC=clang ./scripts/check_memory.sh
step "concurrency harness (pools, cross-thread transfer, TLS cleanup, TSan)" ./scripts/check_concurrency.sh
step "arith panics (-O0 and -O3 -DNDEBUG)" ./scripts/test_arith_panics.sh
step "security runtime (RT-01..RT-03)" ./scripts/test_security_runtime.sh
step "nonblocking net primitives (poll/try_send, sanitizers)" ./scripts/test_net_poll.sh
step "security SSG (SSG-01..SSG-03)" ./scripts/security_ssg_regression.sh
step "security build cache (BUILD-01/BUILD2-01)" ./scripts/security_build_regression.sh
step "incremental build cache (hits, invalidation, cleanup)" ./scripts/test_build_cache.sh
step "security import confinement (CMP2-03)" ./scripts/security_import_regression.sh
step "apps functional + security (Quill)" ./scripts/test_apps.sh
step "SSG functional + fuzzer" bash ssg/scripts/test.sh
step "portable overflow fallbacks" ./scripts/test_overflow_fallback.sh
step "Windows cross-compile (zig cc, Wine when available)" ./scripts/check_windows_cross.sh
step "M5 main Result contract probe" ./scripts/m5_main_result_probe.sh
step "benchmark harness self-check (stats, order, gate)" python3 scripts/test_bench_harness.py
step "agent evaluation harness self-check" env PYTHONDONTWRITEBYTECODE=1 python3 bench/agent/selftest.py
step "real-model evaluation harness self-check (offline)" env PYTHONDONTWRITEBYTECODE=1 python3 bench/llm/selftest.py
step "tooling tests (verify, lsp, dwarf, ffi)" ./scripts/test_tooling.sh
step "phase-2 feature tests (macros, generics, traits, closures, threads, net)" ./scripts/test_features.sh
step "phase-18 LSP completion and workspace symbols" ./scripts/test_lsp_phase18.sh
step "validation script meta-tests" ./scripts/test_validation_scripts.sh
if [ $FAST -eq 0 ]; then
    step "fuzzing" ./scripts/fuzz.sh
    step_with run_bounded_mut "mutation testing" ./scripts/mutation_check.sh
    step "benchmarks" bash bench/run.sh
else
    echo "== fuzzing (SKIP: --fast does not run this step)"
    echo "== mutation testing (SKIP: --fast does not run this step)"
    echo "== benchmarks (SKIP: --fast does not run this step)"
    skipped=$((skipped + 3))
fi
echo
if [ $fail -ne 0 ]; then
    echo "VALIDATION FAILED"
    exit 1
elif [ $skipped -ne 0 ]; then
    echo "VALIDATION INCOMPLETE: $skipped step(s) SKIPPED (not PASS)"
    exit 77
else
    echo "VALIDATION OK"
    exit 0
fi
