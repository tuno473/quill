#!/usr/bin/env bash
# Cross-compile the runtime + a pthread-free smoke test for Windows with zig cc
# and, when wine is available, run the x86_64 and x86 binaries under Wine.
# This is cross-validation under Wine, NOT a test on native Windows.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
if ! command -v zig >/dev/null 2>&1; then
    echo "SKIP windows cross check: zig not available"
    exit 77
fi
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
src="tests/concurrency/win_smoke.c"
cycle_src="tests/security/runtime_rt02_cycle_release.c"
rt="runtime/quill_rt.c"
fail=0
run_wine() {
    local exe="$1" label="$2"
    if command -v wine >/dev/null 2>&1; then
        local rc=0
        WINEDEBUG=-all timeout -k 5 120 wine "$exe" >"$work/$label.out" 2>"$work/$label.err" || rc=$?
        if [ $rc -ne 0 ] || ! grep -q 'win_smoke: failures=0' "$work/$label.out"; then
            echo "FAIL windows smoke under Wine ($label, exit $rc)"
            cat "$work/$label.out" "$work/$label.err" | tail -20
            fail=1
        else
            echo "ok   windows smoke under Wine ($label)"
        fi
    else
        echo "skip wine not available; compiled only ($label)"
    fi
}
for target in x86_64-windows-gnu x86-windows-gnu; do
    label="$target"
    if zig cc -target "$target" -std=c11 -O2 -Iruntime "$src" "$rt" -lws2_32         -o "$work/smoke.exe" >"$work/build.out" 2>"$work/build.err"; then
        echo "ok   windows cross-compile ($target)"
        run_wine "$work/smoke.exe" "$label"
    else
        echo "FAIL windows cross-compile ($target)"
        grep -E 'error:|undefined' "$work/build.err" | head -20
        fail=1
    fi
    if zig cc -target "$target" -std=c11 -O2 -Iruntime "$cycle_src" "$rt" -lws2_32 -o "$work/cycle.exe" >"$work/cycle-build.out" 2>"$work/cycle-build.err"; then
        echo "ok   windows cross-compile cycle rt02 ($target)"
        if command -v wine >/dev/null 2>&1; then
            rc=0
            WINEDEBUG=-all timeout -k 5 120 wine "$work/cycle.exe" >"$work/cycle.out" 2>"$work/cycle.err" || rc=$?
            if [ $rc -ne 0 ] || ! grep -q 'release cycle rejection ok' "$work/cycle.out"; then
                echo "FAIL windows cycle rt02 under Wine ($target, exit $rc)"
                cat "$work/cycle.out" "$work/cycle.err" | tail -20
                fail=1
            else
                echo "ok   windows cycle rt02 under Wine ($target)"
            fi
        else
            echo "skip wine not available; compiled only ($target cycle rt02)"
        fi
    else
        echo "FAIL windows cross-compile cycle rt02 ($target)"
        grep -E 'error:|undefined' "$work/cycle-build.err" | head -20
        fail=1
    fi
done
exit $((fail != 0))
