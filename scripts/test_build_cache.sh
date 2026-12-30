#!/usr/bin/env bash
# Incremental build cache: cold/warm hits, per-module invalidation,
# compiler/flag invalidation, --emit-c cleanup and private cache permissions.
# Exit codes: 0 PASS, 1 FAIL, 77 SKIP.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || { echo "error: build the compiler first (cargo build --release)"; exit 2; }
CC="${CC:-cc}"
TIMEOUT="${TEST_TIMEOUT:-120}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP build cache tests: timeout(1) is required"
    exit 77
fi
REAL_CC="$(command -v "$CC" || true)"
if [ -z "$REAL_CC" ]; then
    echo "SKIP build cache tests: C compiler not available"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME="$work/xdg"
export TMPDIR="$work/tmp"
mkdir -m 700 "$TMPDIR"
export HOME="$work/home"
mkdir -p "$HOME"
fail=0
ok_count=0
pass() { echo "ok   $1"; ok_count=$((ok_count + 1)); }
bad()  { echo "FAIL $1"; fail=1; }

proj="$work/proj"
mkdir -p "$proj"
cat > "$proj/helper.quill" <<'QEOF'
fn answer() -> int { return 1; }
QEOF
cat > "$proj/main.quill" <<'QEOF'
import helper;
fn main() { println(helper.answer()); }
QEOF

# build LOG [flags...] -> runs `quill build main.quill` with timing enabled.
build() {
    local log="$1"; shift
    ( cd "$proj" && QUILL_TIME=1 run_bounded "$Q" build main.quill "$@" ) >"$log" 2>&1
}
# hits LOG -> "hit total" from the cache_hits line, or "none".
hits() {
    sed -n 's/.*cache_hits[[:space:]]*\([0-9][0-9]*\) *\/ *\([0-9][0-9]*\) hit.*/\1 \2/p' "$1" | tail -1
}
expect_hits() {
    local name="$1" log="$2" want="$3"
    local got
    got="$(hits "$log")"
    [ -z "$got" ] && got="none"
    if [ "$got" = "$want" ]; then
        pass "$name ($got)"
    else
        echo "---- $log"; tail -20 "$log"
        bad "$name (want '$want', got '$got')"
    fi
}
expect_out() {
    local name="$1" want="$2" got
    got="$(run_bounded "$proj/.quill/main" 2>&1)"
    if [ "$got" = "$want" ]; then
        pass "$name (output $got)"
    else
        bad "$name (want output '$want', got '$got')"
    fi
}
expect_rc() {
    local name="$1" want="$2" log="$3"; shift 3
    local rc=0
    run_bounded "$@" >"$log" 2>&1 || rc=$?
    if [ "$rc" -eq "$want" ]; then
        pass "$name (exit $rc)"
    else
        echo "---- $log"; tail -20 "$log"
        bad "$name (expected exit $want, got $rc)"
    fi
}

# 1. Cold build compiles runtime + 2 modules + entry; warm rebuild reuses all 4.
expect_rc "cold build succeeds" 0 "$work/cold.log" env QUILL_TIME=1 bash -c "cd '$proj' && '$Q' build main.quill"
expect_hits "cold build has no cache hits" "$work/cold.log" "0 4"
expect_out "cold binary" "1"

expect_rc "warm build succeeds" 0 "$work/warm.log" env QUILL_TIME=1 bash -c "cd '$proj' && '$Q' build main.quill"
expect_hits "warm build reuses every object" "$work/warm.log" "4 4"
expect_out "warm binary" "1"

# 2. Editing one module body only recompiles that module.
sed -i 's/return 1/return 2/' "$proj/helper.quill"
expect_rc "helper edit build succeeds" 0 "$work/edit-helper.log" env QUILL_TIME=1 bash -c "cd '$proj' && '$Q' build main.quill"
expect_hits "editing helper recompiles only helper" "$work/edit-helper.log" "3 4"
expect_out "helper edit binary" "2"

sed -i 's/helper.answer()/helper.answer() + 10/' "$proj/main.quill"
expect_rc "root edit build succeeds" 0 "$work/edit-main.log" env QUILL_TIME=1 bash -c "cd '$proj' && '$Q' build main.quill"
expect_hits "editing root recompiles only root" "$work/edit-main.log" "3 4"
expect_out "root edit binary" "12"

build "$work/warm2.log"
expect_hits "rebuild after both edits is fully cached" "$work/warm2.log" "4 4"

# 3. Build mode flags are part of the key: --release misses once, then hits.
build "$work/rel1.log" --release
expect_hits "--release invalidates cached objects" "$work/rel1.log" "0 4"
expect_out "release binary" "12"
build "$work/rel2.log" --release
expect_hits "--release warm build hits" "$work/rel2.log" "4 4"

# 4. Compiler path is part of the key, so a distinct wrapper misses even with
#    identical --version output; reusing the same wrapper hits.
mkdir -p "$work/cc1" "$work/cc2"
for d in cc1 cc2; do
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$REAL_CC" > "$work/$d/cc"
    chmod +x "$work/$d/cc"
done
build "$work/cc-a1.log" --cc "$work/cc1/cc"
expect_hits "new --cc wrapper misses" "$work/cc-a1.log" "0 4"
build "$work/cc-a2.log" --cc "$work/cc1/cc"
expect_hits "same --cc wrapper hits" "$work/cc-a2.log" "4 4"
build "$work/cc-b.log" --cc "$work/cc2/cc"
expect_hits "different --cc wrapper misses" "$work/cc-b.log" "0 4"
expect_out "wrapper binary" "12"

# 5. --debug stays on the single-TU path (no cache_hits line) and still runs.
expect_rc "--debug build succeeds" 0 "$work/debug.log" env QUILL_TIME=1 bash -c "cd '$proj' && '$Q' build main.quill --debug"
if grep -q 'cache_hits' "$work/debug.log"; then
    bad "--debug must not use the incremental object cache"
else
    pass "--debug uses the single-unit path"
fi
expect_out "debug binary" "12"

# 6. --emit-c preserves .quill/main.c; a default build removes it again.
build "$work/emitc.log" --emit-c
if [ -f "$proj/.quill/main.c" ]; then
    pass "--emit-c leaves .quill/main.c"
else
    bad "--emit-c did not leave .quill/main.c"
fi
build "$work/emitc-off.log"
if [ ! -e "$proj/.quill/main.c" ]; then
    pass "default build removes .quill/main.c"
else
    bad "default build left .quill/main.c"
fi
expect_hits "default build after --emit-c" "$work/emitc-off.log" "4 4"

# 7. No object files or private temp dirs leak into the project or TMPDIR.
left="$(find "$proj/.quill" -name '*.o' -o -name '.rt_tmp_*' 2>/dev/null)"
[ -z "$left" ] && pass "no objects or temp dirs in .quill" || bad "objects left in .quill: $left"
left="$(find "$TMPDIR" -name '.rt_tmp_*' -o -name '*.o' 2>/dev/null)"
[ -z "$left" ] && pass "no temp build dirs left in TMPDIR" || bad "temp dirs left in TMPDIR: $left"

# 8. Cache directory is private (0700 dirs, 0600 entries, no temp files).
cache_dir="$XDG_CACHE_HOME/quill/cc-v1"
if [ -d "$cache_dir" ]; then
    mode="$(stat -c '%a' "$XDG_CACHE_HOME/quill")/$(stat -c '%a' "$cache_dir")"
    [ "$mode" = "700/700" ] && pass "cache directories are 0700" || bad "cache dir modes: $mode"
    bad_entries=0
    entries=0
    for f in "$cache_dir"/*.o; do
        [ -e "$f" ] || continue
        entries=$((entries + 1))
        [ "$(stat -c '%a' "$f")" = "600" ] || bad_entries=$((bad_entries + 1))
    done
    if [ "$entries" -gt 0 ] && [ "$bad_entries" -eq 0 ]; then
        pass "cache entries are 0600 ($entries objects)"
    else
        bad "cache entries: $entries total, $bad_entries with weak permissions"
    fi
    if find "$cache_dir" -name '.tmp.*' | grep -q .; then
        bad "cache left temporary files"
    else
        pass "no cache temporary files"
    fi
else
    bad "cache directory was not created"
fi

echo
if [ "$fail" -eq 0 ]; then
    echo "PASS build cache tests ($ok_count checks)"
    exit 0
fi
echo "FAIL build cache tests"
exit 1
