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

# 9. Strict quota after a cache miss: fill the cache to the entry cap and
#    leave it 1 byte below the byte cap, then force a fresh object miss.
quota_xdg="$work/quota-xdg"
quota_proj="$work/quota-proj"
mkdir -p "$quota_proj"
cat > "$quota_proj/main.quill" <<'QEOF'
fn main() { println(7); }
QEOF
( cd "$quota_proj" && XDG_CACHE_HOME="$quota_xdg" run_bounded "$Q" build main.quill ) >"$work/quota-seed.log" 2>&1 \
    || bad "quota seed build failed"
quota_cache="$quota_xdg/quill/cc-v1"
if [ -d "$quota_cache" ]; then
    cur_entries="$(find "$quota_cache" -maxdepth 1 -name '*.o' | wc -l)"
    cur_bytes=0
    for f in "$quota_cache"/*.o; do
        [ -f "$f" ] || continue
        cur_bytes=$((cur_bytes + $(stat -c '%s' "$f")))
    done
    fill=$((512 - cur_entries - 1))
    i=1
    while [ "$i" -le "$fill" ]; do
        f="$quota_cache/planted-$i.o"
        : > "$f"
        chmod 600 "$f"
        i=$((i + 1))
    done
    if [ "$fill" -gt 0 ]; then
        touch -t 202001010000 "$quota_cache"/planted-*.o 2>/dev/null || true
    fi
    sparse="$quota_cache/sparse.o"
    sparse_size=$((256 * 1024 * 1024 - cur_bytes - 1))
    if command -v truncate >/dev/null 2>&1; then
        truncate -s "$sparse_size" "$sparse"
    else
        dd if=/dev/zero of="$sparse" bs=1 count=0 seek="$sparse_size" 2>/dev/null
    fi
    chmod 600 "$sparse"
    touch -t 202001010000 "$sparse" 2>/dev/null || true
    pre_count="$(find "$quota_cache" -maxdepth 1 -name '*.o' | wc -l)"
    pre_bytes=0
    for f in "$quota_cache"/*.o; do
        [ -f "$f" ] || continue
        pre_bytes=$((pre_bytes + $(stat -c '%s' "$f")))
    done
    if [ "$pre_count" -eq 512 ] && [ "$pre_bytes" -lt $((256 * 1024 * 1024)) ]; then
        pass "quota fixture filled cache (512 entries, under byte cap)"
    else
        bad "quota fixture setup: entries=$pre_count bytes=$pre_bytes"
    fi
    sed -i 's/println(7)/println(8)/' "$quota_proj/main.quill"
    ( cd "$quota_proj" && XDG_CACHE_HOME="$quota_xdg" run_bounded "$Q" build main.quill ) >"$work/quota-miss.log" 2>&1 \
        || bad "quota miss build failed"
    out="$(run_bounded "$quota_proj/.quill/main" 2>&1)"
    [ "$out" = "8" ] && pass "quota miss build binary runs" || bad "quota miss binary output '$out'"
    post_count="$(find "$quota_cache" -maxdepth 1 -name '*.o' | wc -l)"
    post_bytes=0
    for f in "$quota_cache"/*.o; do
        [ -f "$f" ] || continue
        post_bytes=$((post_bytes + $(stat -c '%s' "$f")))
    done
    if [ "$post_count" -le 512 ] && [ "$post_bytes" -le $((256 * 1024 * 1024)) ]; then
        pass "quota enforced after miss (entries=$post_count, bytes=$post_bytes)"
    else
        bad "quota exceeded after miss: entries=$post_count bytes=$post_bytes"
    fi
    if [ ! -e "$quota_cache/sparse.o" ]; then
        pass "quota pruning evicted oldest large entry"
    else
        bad "quota pruning kept large entry while over cap"
    fi
    if find "$quota_cache" -name '.tmp.*' | grep -q .; then
        bad "quota test left temporary cache files"
    else
        pass "quota test left no temporary cache files"
    fi
else
    bad "quota cache directory was not created"
fi

# 10. Concurrent misses under a full cache keep the quota strict and all builds work.
conc_xdg="$work/conc-xdg"
conc_seed="$work/conc-seed"
mkdir -p "$conc_seed"
printf 'fn main() { println(0); }\n' > "$conc_seed/main.quill"
( cd "$conc_seed" && XDG_CACHE_HOME="$conc_xdg" run_bounded "$Q" build main.quill ) >"$work/conc-seed.log" 2>&1 \
    || bad "concurrency seed build failed"
conc_cache="$conc_xdg/quill/cc-v1"
if [ -d "$conc_cache" ]; then
    cur_entries="$(find "$conc_cache" -maxdepth 1 -name '*.o' | wc -l)"
    fill=$((512 - cur_entries))
    i=1
    while [ "$i" -le "$fill" ]; do
        f="$conc_cache/filler-$i.o"
        : > "$f"
        chmod 600 "$f"
        i=$((i + 1))
    done
    if [ "$fill" -gt 0 ]; then
        touch -t 202001010000 "$conc_cache"/filler-*.o 2>/dev/null || true
    fi
    pids=""
    i=1
    while [ "$i" -le 8 ]; do
        p="$work/conc-proj-$i"
        mkdir -p "$p"
        printf 'fn main() { println(%d); }\n' "$i" > "$p/main.quill"
        ( cd "$p" && XDG_CACHE_HOME="$conc_xdg" run_bounded "$Q" build main.quill >"$work/conc-$i.log" 2>&1; echo $? >"$work/conc-$i.rc" ) &
        pids="$pids $!"
        i=$((i + 1))
    done
    for pid in $pids; do wait "$pid"; done
    conc_ok=1
    i=1
    while [ "$i" -le 8 ]; do
        [ "$(cat "$work/conc-$i.rc" 2>/dev/null)" = "0" ] || { conc_ok=0; echo "---- $work/conc-$i.log"; tail -20 "$work/conc-$i.log"; }
        got="$(run_bounded "$work/conc-proj-$i/.quill/main" 2>&1 || true)"
        [ "$got" = "$i" ] || { conc_ok=0; echo "conc $i output '$got'"; }
        i=$((i + 1))
    done
    [ "$conc_ok" -eq 1 ] && pass "8 concurrent cache-miss builds succeed" || bad "concurrent cache-miss builds failed"
    post_count="$(find "$conc_cache" -maxdepth 1 -name '*.o' | wc -l)"
    post_bytes=0
    for f in "$conc_cache"/*.o; do
        [ -f "$f" ] || continue
        post_bytes=$((post_bytes + $(stat -c '%s' "$f")))
    done
    if [ "$post_count" -le 512 ] && [ "$post_bytes" -le $((256 * 1024 * 1024)) ]; then
        pass "concurrent cache writes keep strict quota (entries=$post_count)"
    else
        bad "concurrent cache writes exceeded quota: entries=$post_count bytes=$post_bytes"
    fi
    if find "$conc_cache" -name '.tmp.*' | grep -q .; then
        bad "concurrent cache writes left temporary files"
    else
        pass "concurrent cache writes leave no temporary files"
    fi
else
    bad "concurrency cache directory was not created"
fi

# 11. Truncated cache entries are rejected and transparently rebuilt.
corrupt_xdg="$work/corrupt-xdg"
corrupt_proj="$work/corrupt-proj"
mkdir -p "$corrupt_proj"
printf 'fn main() { println(9); }\n' > "$corrupt_proj/main.quill"
( cd "$corrupt_proj" && XDG_CACHE_HOME="$corrupt_xdg" run_bounded "$Q" build main.quill ) >"$work/corrupt-seed.log" 2>&1 \
    || bad "corruption seed build failed"
corrupt_cache="$corrupt_xdg/quill/cc-v1"
if [ -d "$corrupt_cache" ]; then
    truncated=0
    for f in "$corrupt_cache"/*.o; do
        [ -f "$f" ] || continue
        size="$(stat -c '%s' "$f")"
        if [ "$size" -gt 1 ]; then
            if command -v truncate >/dev/null 2>&1; then
                truncate -s $((size - 1)) "$f"
            else
                dd if="$f" of="$f.tmp" bs=1 count=$((size - 1)) 2>/dev/null && mv "$f.tmp" "$f"
            fi
            chmod 600 "$f"
            truncated=$((truncated + 1))
        fi
    done
    if [ "$truncated" -gt 0 ]; then
        pass "truncated $truncated non-empty cached objects by one byte"
    else
        bad "no non-empty cache entries to truncate"
    fi
    ( cd "$corrupt_proj" && XDG_CACHE_HOME="$corrupt_xdg" QUILL_TIME=1 run_bounded "$Q" build main.quill ) >"$work/corrupt-rebuild.log" 2>&1 \
        || bad "rebuild with truncated cache entries failed"
    out="$(run_bounded "$corrupt_proj/.quill/main" 2>&1)"
    [ "$out" = "9" ] && pass "truncated cache entries rebuilt correctly" || bad "corrupt rebuild output '$out'"
    got_hits="$(hits "$work/corrupt-rebuild.log")"
    if [ "${got_hits%% *}" = "0" ]; then
        pass "truncated entries count as cache misses (${got_hits})"
    else
        echo "---- $work/corrupt-rebuild.log"; tail -20 "$work/corrupt-rebuild.log"
        bad "truncated entries were treated as cache hits (${got_hits:-none})"
    fi
    nonempty=1
    for f in "$corrupt_cache"/*.o; do
        [ -f "$f" ] || continue
        [ -s "$f" ] || nonempty=0
    done
    [ "$nonempty" -eq 1 ] && pass "rebuilt cache entries are non-empty" || bad "rebuilt cache entry still empty"
else
    bad "corruption cache directory was not created"
fi

echo
if [ "$fail" -eq 0 ]; then
    echo "PASS build cache tests ($ok_count checks)"
    exit 0
fi
echo "FAIL build cache tests"
exit 1
