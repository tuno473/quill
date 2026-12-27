#!/usr/bin/env bash
# Progressive stress-test suite for Quill (Mission 01, Phase 5).
# Generates workloads in a temporary directory and measures timing, C size, and sanitizer status.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || { echo "error: build quill first (cargo build --release)"; exit 2; }
WORK="$(mktemp -d /tmp/quill_stress_XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

python3 "$ROOT/scripts/gen_stress.py" "$WORK"

time_ms() {
    python3 - "$@" <<'PY'
import subprocess, sys, time
t0 = time.perf_counter()
p = subprocess.run(sys.argv[1:], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
dt = (time.perf_counter() - t0) * 1000.0
print(f"{p.returncode} {dt:.1f}")
PY
}

fail=0

echo "=== 1. Large source files ==="
for name in large_5k large_15k large_30k; do
    f="$WORK/${name}.quill"
    loc=$(wc -l < "$f")
    read -r crc cms <<< "$(time_ms timeout 120 "$Q" check "$f")"
    echo "  $name (${loc} LOC): check rc=$crc time=${cms}ms"
    [ "$crc" -eq 0 ] || fail=1
done
read -r brc bms <<< "$(time_ms timeout 180 "$Q" build "$WORK/large_5k.quill" --release)"
echo "  large_5k release build: rc=$brc time=${bms}ms"
[ "$brc" -eq 0 ] || fail=1

echo "=== 2. Deep nesting ==="
for name in deep_types_20 deep_expr_50 deep_expr_150; do
    f="$WORK/${name}.quill"
    read -r rc ms <<< "$(time_ms timeout 60 "$Q" run "$f")"
    echo "  $name: rc=$rc time=${ms}ms"
    [ "$rc" -eq 0 ] || fail=1
done
for d in 500 1000 1500 2000 4000 8000; do
    f="$WORK/deep_expr_${d}.quill"
    out_json="$WORK/deep_${d}.json"
    t0=$(python3 -c 'import time; print(time.perf_counter())')
    "$Q" check "$f" --json > "$out_json" 2>&1
    rc=$?
    dt=$(python3 -c "import time; print(f'{(time.perf_counter()-${t0})*1000:.1f}')")
    if [ "$d" -le 500 ]; then
        echo "  deep_expr_${d}: check rc=$rc time=${dt}ms"
        [ "$rc" -eq 0 ] || fail=1
    else
        # Above MAX_NESTING_DEPTH: must exit 1 with valid JSON E012 diagnostic, never SIGABRT (134)
        ok_diag=$(python3 - "$out_json" <<'PY'
import json, sys
lines = [l.strip() for l in open(sys.argv[1]) if l.strip()]
if not lines:
    print("0")
    sys.exit(0)
d = json.loads(lines[0])
print("1" if d.get("code") == "E012" and d.get("line", 0) > 0 else "0")
PY
)
        echo "  deep_expr_${d}: check rc=$rc time=${dt}ms valid_E012=$ok_diag"
        [ "$rc" -eq 1 ] && [ "$ok_diag" -eq 1 ] || fail=1
    fi
done

echo "=== 3. Large module graph (30 chained modules) ==="
read -r rc ms <<< "$(time_ms timeout 120 "$Q" run "$WORK/mod_graph_30/main.quill")"
echo "  mod_graph_30: rc=$rc time=${ms}ms"
[ "$rc" -eq 0 ] || fail=1

echo "=== 4. Error-heavy file (500 type errors, --json) ==="
err_out="$WORK/errs.json"
t0=$(python3 -c 'import time; print(time.perf_counter())')
"$Q" check "$WORK/errors_500.quill" --json > "$err_out" 2>&1
rc=$?
dt=$(python3 -c "import time; print(f'{(time.perf_counter()-${t0})*1000:.1f}')")
nlines=$(wc -l < "$err_out")
valid_json=$(python3 - "$err_out" <<'PY'
import json, sys
n = 0
for line in open(sys.argv[1]):
    line = line.strip()
    if not line: continue
    json.loads(line)
    n += 1
print(n)
PY
)
echo "  errors_500: rc=$rc time=${dt}ms lines=$nlines valid_json=$valid_json"
[ "$rc" -ne 0 ] && [ "$valid_json" -ge 500 ] || fail=1

echo "=== 5. Recursive tree (ASan+UBSan+LSan) ==="
mkdir -p "$WORK/rt"
cp "$WORK/rec_tree.quill" "$WORK/rt/main.quill"
(cd "$WORK/rt" && "$Q" build main.quill --emit-c >/dev/null 2>&1)
if [ -f "$WORK/rt/.quill/main.c" ]; then
    cc -std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer \
        -I"$WORK/rt/.quill" "$WORK/rt/.quill/main.c" "$WORK/rt/.quill/quill_rt.c" -lm -o "$WORK/rt/prog"
    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 "$WORK/rt/prog"
    rc=$?
    echo "  rec_tree (ASan+UBSan+LSan): rc=$rc"
    [ "$rc" -eq 0 ] || fail=1
else
    echo "  rec_tree: build failed"
    fail=1
fi

echo "=== 6. Memory-intensive workload (50k struct Map keys, ASan+UBSan+LSan) ==="
mkdir -p "$WORK/mh"
cp "$WORK/mem_heavy.quill" "$WORK/mh/main.quill"
(cd "$WORK/mh" && "$Q" build main.quill --emit-c >/dev/null 2>&1)
if [ -f "$WORK/mh/.quill/main.c" ]; then
    cc -std=c11 -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer \
        -I"$WORK/mh/.quill" "$WORK/mh/.quill/main.c" "$WORK/mh/.quill/quill_rt.c" -lm -o "$WORK/mh/prog"
    ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=halt_on_error=1 "$WORK/mh/prog"
    rc=$?
    echo "  mem_heavy (ASan+UBSan+LSan): rc=$rc"
    [ "$rc" -eq 0 ] || fail=1
else
    echo "  mem_heavy: build failed"
    fail=1
fi

if [ $fail -ne 0 ]; then
    echo "STRESS SUITE FAILED"
    exit 1
fi
echo "STRESS SUITE OK"
exit 0
