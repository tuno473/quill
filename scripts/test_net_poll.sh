#!/usr/bin/env bash
# Tests for the additive nonblocking net primitives:
#   net.set_nonblocking, net.try_send, net.poll_read, net.poll_write
# Runs the Quill end-to-end test and the C runtime test with gcc and clang
# (including an ASan/UBSan build when the compiler supports it).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

Q="$ROOT/target/release/quill"
if [ ! -x "$Q" ] || [ -n "$(find src runtime Cargo.toml -newer "$Q" -print -quit 2>/dev/null)" ]; then
    echo "== building release compiler"
    cargo build --release
fi
if [ ! -x "$Q" ]; then
    echo "FAIL: release compiler missing at $Q" >&2
    exit 1
fi

TIMEOUT="${TEST_TIMEOUT:-60}"
run_bounded() {
    if command -v timeout >/dev/null 2>&1; then
        timeout -k 5 "$TIMEOUT" "$@"
    else
        "$@"
    fi
}

fail=0
san_re='runtime error:|AddressSanitizer|LeakSanitizer|UndefinedBehaviorSanitizer'
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

echo "== quill test tests/net_poll_test.quill"
if ! run_bounded "$Q" test tests/net_poll_test.quill; then
    echo "FAIL quill net_poll_test"
    fail=1
else
    echo "ok   quill net_poll_test"
fi

CCS=()
for cc in gcc clang; do
    if command -v "$cc" >/dev/null 2>&1; then CCS+=("$cc"); fi
done
if [ "${#CCS[@]}" -eq 0 ]; then
    echo "FAIL: no gcc or clang available for runtime test" >&2
    exit 1
fi

for cc in "${CCS[@]}"; do
    echo "== $cc -O2 runtime_net_poll"
    bin="$work/${cc}_net_poll"
    if ! "$cc" -std=c11 -O2 -Iruntime runtime/quill_rt.c \
        tests/security/runtime_net_poll.c -pthread -lm -o "$bin" \
        >"$work/cc.log" 2>&1; then
        echo "FAIL $cc compile"
        head -40 "$work/cc.log"
        fail=1
        continue
    fi
    out="$work/${cc}.out"
    rc=0
    run_bounded "$bin" >"$out" 2>&1 || rc=$?
    if [ $rc -ne 0 ] || grep -Eq "$san_re" "$out"; then
        echo "FAIL $cc runtime_net_poll (exit $rc)"
        head -40 "$out"
        fail=1
    else
        echo "ok   $cc runtime_net_poll"
    fi
done

san_done=0
printf 'int main(void){return 0;}\n' >"$work/san_probe.c"
for cc in "${CCS[@]}"; do
    if ! "$cc" -std=c11 -fsanitize=address,undefined \
        -fno-sanitize-recover=all -fno-omit-frame-pointer \
        "$work/san_probe.c" -o "$work/san_probe" >"$work/san_probe.log" 2>&1; then
        echo "skip $cc sanitizer build unsupported"
        continue
    fi
    echo "== $cc ASan+UBSan runtime_net_poll"
    bin="$work/${cc}_net_poll_san"
    if ! "$cc" -std=c11 -g -O1 -fsanitize=address,undefined \
        -fno-sanitize-recover=all -fno-omit-frame-pointer -Iruntime \
        runtime/quill_rt.c tests/security/runtime_net_poll.c \
        -pthread -lm -o "$bin" >"$work/san_cc.log" 2>&1; then
        echo "FAIL $cc sanitizer compile"
        head -40 "$work/san_cc.log"
        fail=1
        continue
    fi
    out="$work/${cc}_san.out"
    rc=0
    run_bounded "$bin" >"$out" 2>&1 || rc=$?
    if [ $rc -ne 0 ] || grep -Eq "$san_re" "$out"; then
        echo "FAIL $cc sanitizer runtime_net_poll (exit $rc)"
        head -60 "$out"
        fail=1
    else
        echo "ok   $cc sanitizer runtime_net_poll"
    fi
    san_done=1
    break
done
if [ "$san_done" -eq 0 ]; then
    echo "skip sanitizer runtime build (not supported by available compilers)"
fi

exit $((fail != 0))
