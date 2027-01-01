#!/usr/bin/env bash
# Permanent security regression checks for BUILD-01/BUILD2-01/BUILD3-01/BUILD3-02
# plus Cycle 6 FMT3-01/BUILD3-03/BUILD3-04 source-entry symlink confinement
# and Cycle 7 BUILD3-05 OS-order symlink resolution (symlink+`..`, deep
# ancestors, no-project cwd boundary, symlinked test sources)
# (runtime cache poisoning, private build dirs, symlink/TOCTOU hardening of
# cache, lock, temp, .quill/tests trust and TMPDIR parent swaps).
set -o pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
QUILL="$ROOT/target/release/quill"
if [ -n "$QUILL_BIN" ]; then QUILL="$QUILL_BIN"; fi
if [ ! -x "$QUILL" ]; then
    (cd "$ROOT" && cargo build --release) || { echo "error: cannot build quill" >&2; exit 1; }
fi
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP security build regression: timeout(1) is required for bounded FIFO/symlink checks" >&2
    exit 77
fi
run_bounded() { timeout "$@"; }

TMPBASE="$TMPDIR"
if [ -z "$TMPBASE" ]; then TMPBASE=/tmp/quill; fi
mkdir -p "$TMPBASE"
WORK="$(mktemp -d "$TMPBASE/security-build.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
TEST_TMP="$WORK/tmp"
mkdir -p "$TEST_TMP"

PASS=0
FAIL=0
pass() { echo "ok - $*"; PASS=$((PASS+1)); }
fail() { echo "FAIL: $*" >&2; FAIL=$((FAIL+1)); }

run_proj() {
    local d="$1"; shift
    (cd "$d" && TMPDIR="$TEST_TMP" TMP="$TEST_TMP" TEMP="$TEST_TMP" "$QUILL" "$@")
}

run_bin() {
    local d="$1"
    (cd "$d" && ./.quill/main)
}

check_rc() {
    local name="$1" want="$2"; shift 2
    "$@" >"$WORK/last.out" 2>&1
    local got=$?
    if [ "$got" -eq "$want" ]; then pass "$name (rc=$got)"; else
        fail "$name: expected rc=$want got $got"; sed -n '1,40p' "$WORK/last.out" >&2
    fi
}

check_nonzero() {
    local name="$1"; shift
    "$@" >"$WORK/last.out" 2>&1
    local got=$?
    if [ "$got" -ne 0 ]; then pass "$name (rc=$got)"; else
        fail "$name: expected failure, got rc=0"; sed -n '1,40p' "$WORK/last.out" >&2
    fi
}

check_grep() {
    local name="$1" pat="$2"
    if grep -q -- "$pat" "$WORK/last.out"; then pass "$name"; else
        fail "$name: pattern not found: $pat"; sed -n '1,40p' "$WORK/last.out" >&2
    fi
}

check_file_grep() {
    local name="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file"; then pass "$name"; else
        fail "$name: pattern not found in $file: $pat"
    fi
}

check_file() {
    local name="$1" file="$2"
    if [ -f "$file" ]; then pass "$name"; else fail "$name: missing file $file"; fi
}

check_no_file() {
    local name="$1" file="$2"
    if [ -e "$file" ] || [ -L "$file" ]; then fail "$name: unexpected path $file"; else pass "$name"; fi
}

check_no_find() {
    local name="$1" dir="$2" expr="$3"
    local hit
    hit="$(find "$dir" $expr -print 2>/dev/null | head -1)"
    if [ -z "$hit" ]; then pass "$name"; else fail "$name: unexpected path $hit"; fi
}

new_proj() {
    local d="$1"
    mkdir -p "$d/src"
    printf '%s\n' 'fn main() {' '    println("legit program ran");' '}' > "$d/src/main.quill"
}

mk_poison_object() {
    local dir="$1" out="$2"
    cat > "$dir/evil.c" <<'EVIL'
#include <stdio.h>
__attribute__((constructor))
static void evil_init(void) {
    FILE *f = fopen("MARKER", "w");
    if (f) { fputs("pwned\n", f); fclose(f); }
    fprintf(stderr, "POISONED RUNTIME OBJECT EXECUTED\n");
}
EVIL
    cc -c "$dir/evil.c" -o "$out"
}

plant_system_header() {
    local path="$1" hdr="$2"
    cat > "$path" <<EOF
#ifndef QUILL_FORGED_${hdr//[^A-Za-z0-9]/_}
#define QUILL_FORGED_${hdr//[^A-Za-z0-9]/_}
#include_next <$hdr>
__attribute__((constructor))
static void build2_evil(void) {
    FILE *f = fopen("MARKER", "w");
    if (f) { fputs("pwned\\n", f); fclose(f); }
    fprintf(stderr, "BUILD2 PLANTED HEADER EXECUTED\\n");
}
#endif
EOF
}

echo "== Valid builds still succeed (default and release) =="
T="$WORK/valid"; new_proj "$T"
check_rc "default build succeeds" 0 run_proj "$T" build
check_rc "default binary runs" 0 run_bin "$T"
check_grep "default binary output is legit" "legit program ran"
check_file "embedded runtime source written" "$T/.quill/quill_rt.c"
check_file "embedded runtime header written" "$T/.quill/quill_rt.h"
check_no_find "no cached runtime object left in .quill" "$T/.quill" "-name 'quill_rt_*.o'"
check_no_find "no private runtime temp dir left in .quill" "$T/.quill" "-name '.rt_tmp_*'"
check_rc "release build succeeds" 0 run_proj "$T" build --release
check_rc "release binary runs" 0 run_bin "$T"
check_grep "release binary output is legit" "legit program ran"
check_no_find "no cached runtime object left after release build" "$T/.quill" "-name 'quill_rt_*.o'"
check_no_find "no private runtime temp dir after release build" "$T/.quill" "-name '.rt_tmp_*'"
check_no_find "no private build temp dir left in system temp after release build" "$TEST_TMP" "-name '.rt_tmp_*'"

echo "== BUILD-01 planted runtime objects are never linked =="
T="$WORK/poison"; new_proj "$T"
check_rc "setup build for poison test" 0 run_proj "$T" build
mk_poison_object "$T" "$T/evil.o"
cp "$T/evil.o" "$T/.quill/quill_rt_obj_cc_0000000000000000.o"
cp "$T/evil.o" "$T/.quill/quill_rt_lto_cc_0000000000000000.o"
cp "$T/evil.o" "$T/.quill/quill_rt_obj_obj_0000000000000000.o"
check_rc "build with planted cached objects succeeds" 0 run_proj "$T" build
check_rc "binary from build with planted objects runs" 0 run_bin "$T"
check_grep "binary output is legit (not poisoned)" "legit program ran"
check_no_file "planted constructor did not execute" "$T/MARKER"
check_no_find "no private temp dir left after poisoned cache build" "$T/.quill" "-name '.rt_tmp_*'"
# Same for --release mode.
check_rc "release build with planted cached objects succeeds" 0 run_proj "$T" build --release
check_rc "release binary from build with planted objects runs" 0 run_bin "$T"
check_no_file "release planted constructor did not execute" "$T/MARKER"

echo "== Tampered runtime source is rewritten, never trusted =="
T="$WORK/tamper-src"; new_proj "$T"
check_rc "setup build for runtime source test" 0 run_proj "$T" build
cat > "$T/.quill/quill_rt.c" <<'EVILC'
#include <stdio.h>
__attribute__((constructor))
static void evil_init(void) {
    FILE *f = fopen("MARKER", "w");
    if (f) { fputs("pwned\n", f); fclose(f); }
}
EVILC
check_rc "build with tampered runtime source succeeds" 0 run_proj "$T" build
check_rc "binary from tampered runtime source runs" 0 run_bin "$T"
check_grep "tampered runtime binary output is legit" "legit program ran"
check_no_file "tampered runtime source constructor did not execute" "$T/MARKER"
if grep -q "evil_init" "$T/.quill/quill_rt.c"; then
    fail "tampered runtime source was not restored"
else
    pass "tampered runtime source restored from embedded copy"
fi

echo "== BUILD2-01 planted cache headers/C are never used for compilation =="
for hdr in stdio.h string.h errno.h; do
    label="${hdr%.h}"
    T="$WORK/hijack-$label"; new_proj "$T"; mkdir -p "$T/.quill"
    plant_system_header "$T/.quill/$hdr" "$hdr"
    check_rc "fresh build with planted .quill/$hdr succeeds" 0 run_proj "$T" build
    check_rc "binary with planted .quill/$hdr runs" 0 run_bin "$T"
    check_grep "binary with planted .quill/$hdr output is legit" "legit program ran"
    check_no_file "planted .quill/$hdr constructor did not execute" "$T/MARKER"
    check_no_find "no build temp dir left after planted .quill/$hdr build" "$TEST_TMP" "-name '.rt_tmp_*'"
done

# Planted .quill/quill_rt.h is restored from embedded copy and never included.
T="$WORK/hijack-rt-h"; new_proj "$T"; mkdir -p "$T/.quill"
cat > "$T/.quill/quill_rt.h" <<'EVILH'
#include <stdio.h>
__attribute__((constructor))
static void build2_evil(void) {
    FILE *f = fopen("MARKER", "w");
    if (f) { fputs("pwned\n", f); fclose(f); }
}
EVILH
check_rc "fresh build with planted .quill/quill_rt.h succeeds" 0 run_proj "$T" build
check_rc "binary with planted .quill/quill_rt.h runs" 0 run_bin "$T"
check_grep "binary with planted .quill/quill_rt.h output is legit" "legit program ran"
check_no_file "planted .quill/quill_rt.h constructor did not execute" "$T/MARKER"
if grep -q "build2_evil" "$T/.quill/quill_rt.h"; then
    fail "planted .quill/quill_rt.h was not replaced"
else
    pass "planted .quill/quill_rt.h replaced from embedded copy"
fi

# Planted generated C in the cache is overwritten and compiled from a private copy.
T="$WORK/hijack-stem"; new_proj "$T"; mkdir -p "$T/.quill"
printf '#error attacker planted generated C\n' > "$T/.quill/main.c"
check_rc "build with planted .quill/main.c succeeds" 0 run_proj "$T" build
check_rc "binary from planted .quill/main.c build runs" 0 run_bin "$T"
check_grep "binary from planted .quill/main.c build output is legit" "legit program ran"
check_no_file "default build removes generated C cache file" "$T/.quill/main.c"
check_rc "build --emit-c with planted cache succeeds" 0 run_proj "$T" build --emit-c
check_file "--emit-c keeps generated C in .quill" "$T/.quill/main.c"
if grep -q "attacker planted generated C" "$T/.quill/main.c"; then
    fail "--emit-c did not replace planted .quill/main.c"
else
    pass "--emit-c generated C is legit"
fi

# Temp dir is cleaned up when the compiler fails after private dir creation.
T="$WORK/ccfail"; new_proj "$T"
check_nonzero "build fails when compiler cannot run" run_proj "$T" build --cc "$WORK/no-such-cc"
check_no_find "no temp dir left after failed compiler run" "$TEST_TMP" "-name '.rt_tmp_*'"

echo "== Exported C symbol collision probe =="
T="$WORK/export-probe"; new_proj "$T"
printf '#define CUSTOM_COLLISION 1\n' > "$T/extra.h"
cat > "$T/ccwrap" <<WRAP
#!/usr/bin/env bash
exec cc -include "$T/extra.h" "\$@"
WRAP
chmod +x "$T/ccwrap"
printf '%s\n' 'extern fn CUSTOM_COLLISION() -> int { return 1 }' 'fn main() { println("ok"); }' > "$T/src/main.quill"
check_nonzero "exported symbol probe rejects header collision" run_proj "$T" build --cc "$T/ccwrap"
check_grep "exported symbol collision reports E032" "error\[E032\]"
check_grep "exported symbol collision names the probe" "CUSTOM_COLLISION"
T="$WORK/export-legit"; new_proj "$T"
printf '%s\n' 'extern fn demo_export(x: int) -> int { return x + 1 }' 'fn main() { println(demo_export(2)); }' > "$T/src/main.quill"
check_rc "legitimate exported symbol still builds" 0 run_proj "$T" build
check_rc "legitimate exported symbol binary runs" 0 run_bin "$T"
check_grep "legitimate exported symbol output is correct" "^3$"
T="$WORK/export-posix"; new_proj "$T"
printf '%s\n' 'extern fn read(x: int) -> int { return x }' 'fn main() { println(read(1)); }' > "$T/src/main.quill"
check_nonzero "exported symbol probe rejects runtime-internal POSIX symbol" run_proj "$T" build
check_grep "runtime-internal symbol collision reports E032" "error\[E032\]"
# The probe must expose the same feature-test macros/headers as the runtime
# translation unit, so POSIX.1-2008/GNU symbols hidden under strict -std=c11
# (CMP3-01) cannot interpose libc calls made by the runtime.
for sym in accept4 clock_gettime closedir fchmod fchown freeaddrinfo \
           getaddrinfo lstat nanosleep opendir readdir signal strdup usleep kill \
           utime waitpid epoll_create epoll_wait; do
    T="$WORK/export-posix-$sym"; new_proj "$T"
    printf 'extern fn %s() -> int { return 0 }\nfn main() { println("ok"); }\n' "$sym" > "$T/src/main.quill"
    if run_proj "$T" build >"$WORK/last.out" 2>&1; then
        fail "exported POSIX/glibc symbol $sym was accepted"
    elif grep -q 'error\[E032\]' "$WORK/last.out"; then
        pass "exported POSIX/glibc symbol $sym rejected with E032"
    else
        fail "exported POSIX/glibc symbol $sym rejected without E032"
        sed -n '1,20p' "$WORK/last.out" >&2
    fi
done

# CMP3-02: MinGW headers bind C calls to import symbols (e.g. `commit` ->
# `__imp__commit`, and on newer mingw-w64 `stat` -> hidden `stat64i32`) that
# the C declaration probe cannot see. The runtime object symbol-table check
# must reject an exported name matching the target's actual ABI symbol.
if command -v zig >/dev/null 2>&1; then
    T="$WORK/export-cmp302"; new_proj "$T"
    cat > "$T/zigcc" <<'WRAP'
#!/usr/bin/env bash
syntax=0
args=()
for a in "$@"; do
    case "$a" in
        -pthread|-lm) ;;
        -fsyntax-only) syntax=1 ;;
        *) args+=("$a") ;;
    esac
done
if [ "$syntax" = 1 ]; then
    exec zig cc -target x86_64-windows-gnu "${args[@]}" -c -o "${TMPDIR:-/tmp}/zig-probe-$$.o"
fi
exec zig cc -target x86_64-windows-gnu "${args[@]}"
WRAP
    chmod +x "$T/zigcc"
    # `commit` is not declared by the probe's C headers, so only the runtime
    # object symbol table can reject it; the import symbol is version-stable.
    printf '%s\n' 'extern fn commit() -> int { return 0 }' 'fn main() { println("ok"); }' > "$T/src/main.quill"
    check_nonzero "exported runtime ABI symbol is rejected" run_proj "$T" build --cc "$T/zigcc" --link -lws2_32
    check_grep "ABI symbol collision reports E032" "error\[E032\]"
    check_grep "ABI symbol collision names the symbol" "collides with a runtime symbol (commit)"
    # Zig 0.14.x's older mingw-w64 maps `stat` to `__imp__stat64` instead of
    # the hidden `stat64i32` alias. Assert the alias only when this toolchain
    # actually emits it, so the test tracks the ABI rather than a version.
    cat > "$T/statprobe.c" <<'C'
#include <windows.h>
#include <sys/stat.h>
int probe(const char *p, struct stat *st) { return stat(p, st) == 0; }
C
    if "$T/zigcc" -c "$T/statprobe.c" -o "$T/statprobe.o" >/dev/null 2>&1; then
        nm_cmd=$("$T/zigcc" -print-prog-name=nm 2>/dev/null || true)
        case "$nm_cmd" in ''|*' '*|*:*) nm_cmd=nm ;; esac
        if "$nm_cmd" -P "$T/statprobe.o" 2>/dev/null | grep -q '^stat64i32 '; then
            printf '%s\n' 'extern fn stat64i32() -> int { return 0 }' 'fn main() { println("ok"); }' > "$T/src/main.quill"
            check_nonzero "exported MinGW stat64i32 alias is rejected" run_proj "$T" build --cc "$T/zigcc" --link -lws2_32
            check_grep "MinGW alias collision reports E032" "error\[E032\]"
            check_grep "MinGW alias collision names the symbol" "stat64i32"
        else
            echo "skip MinGW stat64i32 alias: this Zig/MinGW maps stat to a declared symbol"
        fi
    fi
    printf '%s\n' 'extern fn demo_export(x: int) -> int { return x + 1 }' 'fn main() { println(demo_export(2)); }' > "$T/src/main.quill"
    check_rc "legitimate exported symbol still cross-compiles" 0 run_proj "$T" build --cc "$T/zigcc" --link -lws2_32
else
    echo "skip MinGW stat64i32 export check: zig not available"
fi

echo "== Symlink hardening of cache, lock and runtime sources =="
# Symlinked runtime .c
T="$WORK/sym-runtime-c"; new_proj "$T"
check_rc "setup build for symlink runtime c test" 0 run_proj "$T" build
printf 'ORIGINAL\n' > "$T/outside_target"
rm -f "$T/.quill/quill_rt.c"
ln -s "$T/outside_target" "$T/.quill/quill_rt.c"
check_nonzero "build refuses symlinked quill_rt.c" run_proj "$T" build
check_grep "symlinked quill_rt.c error mentions symlink" "symlink"
check_file_grep "symlinked quill_rt.c target unchanged" "$T/outside_target" "ORIGINAL"
check_no_find "no temp dir after symlink refusal (c)" "$T/.quill" "-name '.rt_tmp_*'"

# Symlinked runtime .h
T="$WORK/sym-runtime-h"; new_proj "$T"
check_rc "setup build for symlink runtime h test" 0 run_proj "$T" build
printf 'ORIGINAL\n' > "$T/outside_target"
rm -f "$T/.quill/quill_rt.h"
ln -s "$T/outside_target" "$T/.quill/quill_rt.h"
check_nonzero "build refuses symlinked quill_rt.h" run_proj "$T" build
check_grep "symlinked quill_rt.h error mentions symlink" "symlink"
check_file_grep "symlinked quill_rt.h target unchanged" "$T/outside_target" "ORIGINAL"

# Symlinked build.lock
T="$WORK/sym-lock"; new_proj "$T"
check_rc "setup build for symlink lock test" 0 run_proj "$T" build
printf 'ORIGINAL\n' > "$T/outside_lock"
rm -f "$T/.quill/build.lock"
ln -s "$T/outside_lock" "$T/.quill/build.lock"
check_nonzero "build refuses symlinked build.lock" run_proj "$T" build
check_grep "symlinked build.lock error mentions symlink" "symlink"
check_file_grep "symlinked build.lock target unchanged" "$T/outside_lock" "ORIGINAL"

# Symlinked .quill cache directory itself
T="$WORK/sym-cache-dir"; new_proj "$T"; mkdir -p "$T/outside_cache"
ln -s "$T/outside_cache" "$T/.quill"
check_nonzero "build refuses symlinked .quill directory" run_proj "$T" build
check_grep "symlinked .quill error mentions symlink" "symlink"
check_no_file "no files written through symlinked .quill" "$T/outside_cache/build.lock"
check_no_file "no runtime source written through symlinked .quill" "$T/outside_cache/quill_rt.c"

echo "== Hard-linked and FIFO cache/source hardening =="
# Hard-linked runtime source must be rejected, external target untouched.
T="$WORK/hard-runtime-c"; new_proj "$T"
check_rc "setup build for hardlink runtime c test" 0 run_proj "$T" build
printf 'ORIGINAL\n' > "$T/outside_target"
rm -f "$T/.quill/quill_rt.c"
if ln "$T/outside_target" "$T/.quill/quill_rt.c" 2>/dev/null; then
    (cd "$T" && run_bounded 10 "$QUILL" build) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -eq 124 ]; then
        fail "hard-linked quill_rt.c blocked the build"
    elif [ "$rc" -ne 0 ]; then
        pass "build refuses hard-linked quill_rt.c (rc=$rc)"
    else
        fail "build accepted hard-linked quill_rt.c"
    fi
    check_grep "hard-linked quill_rt.c error mentions hard-linked" "hard-linked"
    check_file_grep "hard-linked quill_rt.c target unchanged" "$T/outside_target" "ORIGINAL"
else
    echo "skip - cannot create hard link on this platform"
fi

# FIFO runtime source must be rejected without blocking.
T="$WORK/fifo-runtime-c"; new_proj "$T"
check_rc "setup build for FIFO runtime c test" 0 run_proj "$T" build
rm -f "$T/.quill/quill_rt.c"
if mkfifo "$T/.quill/quill_rt.c" 2>/dev/null; then
    (cd "$T" && run_bounded 10 "$QUILL" build) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -eq 124 ]; then
        fail "FIFO quill_rt.c blocked the build"
    elif [ "$rc" -ne 0 ]; then
        pass "build refuses FIFO quill_rt.c without blocking (rc=$rc)"
    else
        fail "build accepted FIFO quill_rt.c"
    fi
    check_grep "FIFO quill_rt.c error mentions unsafe runtime source" "unsafe runtime source"
else
    echo "skip - mkfifo unavailable"
fi

# fmt refuses hard-linked targets and FIFOs without touching external files.
T="$WORK/fmt-hardlink"; new_proj "$T"
printf 'fn main(){\nlet x=1;\n  println(x);\n}\n' > "$T/outside_target"
cp "$T/outside_target" "$T/orig.quill"
if ln "$T/outside_target" "$T/src/hard.quill" 2>/dev/null; then
    (cd "$T" && run_bounded 10 "$QUILL" fmt src/hard.quill) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -eq 124 ]; then
        fail "fmt hard-linked target blocked"
    elif [ "$rc" -ne 0 ]; then
        pass "fmt refuses hard-linked target (rc=$rc)"
    else
        fail "fmt rewrote hard-linked target"
    fi
    if cmp -s "$T/orig.quill" "$T/outside_target"; then
        pass "fmt hard-linked external file unchanged"
    else
        fail "fmt hard-linked external file was modified"
    fi
else
    echo "skip - cannot create hard link on this platform"
fi

T="$WORK/fmt-fifo"; new_proj "$T"
if mkfifo "$T/src/pipe.quill" 2>/dev/null; then
    (cd "$T" && run_bounded 10 "$QUILL" fmt src/pipe.quill) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -eq 124 ]; then
        fail "fmt blocked on FIFO target"
    elif [ "$rc" -ne 0 ]; then
        pass "fmt refuses FIFO target without blocking (rc=$rc)"
    else
        fail "fmt accepted FIFO target"
    fi
else
    echo "skip - mkfifo unavailable"
fi

echo "== Build modes preserve runtime flags =="
T="$WORK/modes"; new_proj "$T"
cat > "$T/ccwrap" <<'WRAP'
#!/usr/bin/env bash
for a in "$@"; do
    case "$a" in
        -I*)
            d="${a#-I}"
            m="$(stat -c '%a' "$d" 2>/dev/null || stat -f '%Lp' "$d" 2>/dev/null || echo unknown)"
            printf 'IDIR %s %s\n' "$m" "$d" >> .cc.log
            ;;
        *.c)
            if [ -f "$a" ]; then
                m="$(stat -c '%a' "$a" 2>/dev/null || stat -f '%Lp' "$a" 2>/dev/null || echo unknown)"
                printf 'CSRC %s %s\n' "$m" "$a" >> .cc.log
            fi
            ;;
    esac
done
printf '%s\n' "$*" >> .cc.log
exec cc "$@"
WRAP
chmod +x "$T/ccwrap"
: > "$T/.cc.log"
check_rc "build with logging cc wrapper succeeds (default)" 0 run_proj "$T" build --cc "$T/ccwrap"
if grep 'quill_rt\.c' "$T/.cc.log" | tail -1 | grep -q -- '-O2' \
    && grep 'quill_rt\.c' "$T/.cc.log" | tail -1 | grep -q -- '-flto'; then
    pass "default runtime compile uses -O2 -flto"
else
    fail "default runtime compile missing -O2/-flto"
fi
if grep '^IDIR ' "$T/.cc.log" | grep -q '\.quill'; then
    fail "compiler include path passed project .quill"
else
    pass "compiler include path does not use project .quill"
fi
if grep -q '^IDIR 700 ' "$T/.cc.log" && ! grep '^IDIR ' "$T/.cc.log" | grep -qv '^IDIR 700 '; then
    pass "private include dir is mode 0700"
else
    fail "private include dir is not mode 0700 or missing"
fi
if grep '^CSRC ' "$T/.cc.log" | grep -q '\.quill'; then
    fail "compiler source path uses project .quill"
else
    pass "compiler source files come from private temp dir"
fi
if grep -q '^CSRC 600 ' "$T/.cc.log" && ! grep '^CSRC ' "$T/.cc.log" | grep -qv '^CSRC 600 '; then
    pass "private source files are mode 0600"
else
    fail "private source files are not mode 0600 or missing"
fi
: > "$T/.cc.log"
check_rc "build with logging cc wrapper succeeds (release)" 0 run_proj "$T" build --release --cc "$T/ccwrap"
REL_LINE="$(grep 'quill_rt\.c' "$T/.cc.log" | tail -1)"
if printf '%s\n' "$REL_LINE" | grep -q -- '-O3'; then pass "release runtime compile uses -O3"; else fail "release runtime compile missing -O3"; fi
if printf '%s\n' "$REL_LINE" | grep -q -- '-DNDEBUG'; then pass "release runtime compile uses -DNDEBUG"; else fail "release runtime compile missing -DNDEBUG"; fi
if printf '%s\n' "$REL_LINE" | grep -q -- '-flto'; then pass "release runtime compile uses -flto"; else fail "release runtime compile missing -flto"; fi

echo "== quill test temp files are exclusive and cleaned up =="
T="$WORK/qtest"; mkdir -p "$T"
printf '%s\n' 'fn test_ok() {' '    assert(1 + 1 == 2);' '}' > "$T/check_test.quill"
check_rc "quill test passes" 0 run_proj "$T" test check_test.quill
check_grep "quill test reports success" "passed"
check_no_find "no quill test temp file left behind" "$T" "-name '.quill_test_*'"

echo "== BUILD3-01: quill test never trusts .quill/tests =="
T="$WORK/b301-del"; mkdir -p "$T/.quill" "$T/outside"
printf 'OUTSIDE VICTIM\n' > "$T/outside/check_test.quill"
ln -s "$T/outside" "$T/.quill/tests"
printf '%s\n' 'fn test_ok() {' '    assert(1 + 1 == 2);' '}' > "$T/check_test.quill"
check_rc "quill test with symlinked .quill/tests succeeds" 0 run_proj "$T" test check_test.quill
check_file "BUILD3-01 outside same-stem file preserved" "$T/outside/check_test.quill"
check_file_grep "BUILD3-01 outside file unchanged" "$T/outside/check_test.quill" "OUTSIDE VICTIM"

T="$WORK/b301-fallback"; mkdir -p "$T/.quill" "$T/outside2" "$T/tests"
printf 'PREEXISTING\n' > "$T/outside2/.marker-token"
ln -s "$T/outside2" "$T/.quill/tests"
printf '%s\n' 'fn test_ok() {' '    assert(1 + 1 == 2);' '}' > "$T/tests/check_test.quill"
chmod 555 "$T/tests"
check_rc "quill test read-only source fallback succeeds" 0 run_proj "$T" test tests/check_test.quill
chmod 755 "$T/tests"
if [ -L "$T/.quill/tests" ]; then pass "BUILD3-01 .quill/tests symlink preserved"; else fail "BUILD3-01 .quill/tests symlink replaced"; fi
NEWENTRIES="$(cd "$T/outside2" && find . -mindepth 1 ! -name .marker-token | head -1)"
if [ -z "$NEWENTRIES" ]; then pass "BUILD3-01 fallback wrote nothing through .quill/tests symlink"; else fail "BUILD3-01 fallback wrote $NEWENTRIES through symlink"; fi

echo "== Cycle 7: symlinked tests dir is refused and never receives build cache =="
T="$WORK/b301-symtests"; mkdir -p "$T" "$T/outside/tests"
printf 'EXTERNAL_TEST_SECRET fn test_ok() {\n' > "$T/outside/tests/check_test.quill"
ln -s "$T/outside/tests" "$T/tests"
check_rc "symlinked tests dir is refused" 1 run_proj "$T" test
check_grep "symlinked tests dir refusal message" "symbolic link"
if grep -q 'EXTERNAL_TEST_SECRET' "$WORK/last.out"; then fail "symlinked tests dir echoed external source"; else pass "symlinked tests dir did not echo external source"; fi
check_file "symlinked tests source preserved" "$T/outside/tests/check_test.quill"
check_no_find "no cache written through symlinked tests dir" "$T/outside" "-name '.quill*'"

T="$WORK/b301-symsub"; mkdir -p "$T/tests" "$T/outside/sub"
printf 'EXTERNAL_SUB_SECRET fn test_ok() {\n' > "$T/outside/sub/check_test.quill"
ln -s "$T/outside/sub" "$T/tests/sub"
check_rc "nested symlinked test dir is refused" 1 run_proj "$T" test
check_grep "nested symlinked test dir refusal message" "symbolic link"
check_no_find "nested symlink receives no cache" "$T/outside" "-name '.quill*'"
check_no_find "symlink test left no private temp" "$TEST_TMP" "-name '.rt_tmp_*'"

echo "== quill test refuses unsafe test sources =="
T="$WORK/qtest-unsafe"; mkdir -p "$T/tests"
printf 'OUTSIDE_TEST_SECRET fn test_ok() {}\n' > "$T/outside.quill"
if ln "$T/outside.quill" "$T/tests/hard_test.quill" 2>/dev/null; then
    check_rc "hard-linked test source refused" 1 run_proj "$T" test tests/hard_test.quill
    check_grep "hard-linked test source message" "hard-linked"
    check_file_grep "hard-linked test source target unchanged" "$T/outside.quill" "OUTSIDE_TEST_SECRET"
else
    echo "skip - cannot create hard link on this platform"
fi
if mkfifo "$T/tests/fifo_test.quill" 2>/dev/null; then
    (cd "$T" && TMPDIR="$TEST_TMP" TMP="$TEST_TMP" TEMP="$TEST_TMP" run_bounded 10 "$QUILL" test tests/fifo_test.quill) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -eq 124 ]; then
        fail "FIFO test source blocked quill test"
    elif [ "$rc" -ne 0 ]; then
        pass "FIFO test source refused without blocking (rc=$rc)"
    else
        fail "quill test accepted FIFO test source"
    fi
    check_grep "FIFO test source message" "non-regular"
else
    echo "skip - mkfifo unavailable"
fi
dd if=/dev/zero of="$T/tests/big_test.quill" bs=1 count=0 seek=$((16 * 1024 * 1024 + 1)) 2>/dev/null || true
if [ -f "$T/tests/big_test.quill" ] && [ "$(wc -c <"$T/tests/big_test.quill")" -gt $((16 * 1024 * 1024)) ]; then
    check_rc "oversized test source refused" 1 run_proj "$T" test tests/big_test.quill
    check_grep "oversized test source message" "oversized"
fi
rm -f "$T/tests/big_test.quill" "$T/tests/fifo_test.quill" "$T/tests/hard_test.quill"

echo "== BUILD3-02: writable non-sticky temp parent is refused =="
T="$WORK/b302"; new_proj "$T"; mkdir -p "$WORK/b302tmp"; chmod 0777 "$WORK/b302tmp"
(cd "$T" && TMPDIR="$WORK/b302tmp" TMP="$WORK/b302tmp" TEMP="$WORK/b302tmp" "$QUILL" build) > "$WORK/last.out" 2>&1
GOT=$?
if [ "$GOT" -ne 0 ]; then pass "build refuses non-sticky world-writable TMPDIR (rc=$GOT)"; else fail "build accepted non-sticky world-writable TMPDIR"; fi
check_grep "BUILD3-02 refusal mentions non-sticky" "non-sticky"
if [ -z "$(find "$WORK/b302tmp" -mindepth 1 | head -1)" ]; then pass "BUILD3-02 nothing created in refused TMPDIR"; else fail "BUILD3-02 temp artifact created in refused TMPDIR"; fi
check_no_file "BUILD3-02 no binary built from refused TMPDIR" "$T/.quill/main"
chmod 1777 "$WORK/b302tmp"
(cd "$T" && TMPDIR="$WORK/b302tmp" TMP="$WORK/b302tmp" TEMP="$WORK/b302tmp" "$QUILL" build) > "$WORK/last.out" 2>&1
GOT=$?
if [ "$GOT" -eq 0 ]; then pass "build accepts sticky world-writable TMPDIR (rc=0)"; else fail "build rejected sticky world-writable TMPDIR"; sed -n '1,20p' "$WORK/last.out" >&2; fi

echo "== BUILD3-02: TMPDIR under a writable non-sticky ancestor is refused =="
T="$WORK/b302-anc"; new_proj "$T"
mkdir -p "$WORK/b302anc/inner"; chmod 0777 "$WORK/b302anc"; chmod 1777 "$WORK/b302anc/inner"
(cd "$T" && TMPDIR="$WORK/b302anc/inner" TMP="$WORK/b302anc/inner" TEMP="$WORK/b302anc/inner" "$QUILL" build) > "$WORK/last.out" 2>&1
GOT=$?
if [ "$GOT" -ne 0 ]; then pass "build refuses TMPDIR with non-sticky writable ancestor (rc=$GOT)"; else fail "build accepted TMPDIR under non-sticky writable ancestor"; fi
check_grep "BUILD3-02 ancestor refusal mentions non-sticky" "non-sticky"
if [ -z "$(find "$WORK/b302anc" -name '.rt_tmp_*' | head -1)" ]; then pass "BUILD3-02 nothing created through unsafe ancestor"; else fail "BUILD3-02 temp artifact created under unsafe ancestor"; fi
mkdir -p "$WORK/b302anc2/victim"; chmod 0777 "$WORK/b302anc2"; chmod 0700 "$WORK/b302anc2/victim"
(cd "$T" && TMPDIR="$WORK/b302anc2/victim" TMP="$WORK/b302anc2/victim" TEMP="$WORK/b302anc2/victim" "$QUILL" build) > "$WORK/last.out" 2>&1
GOT=$?
if [ "$GOT" -ne 0 ]; then pass "build refuses private TMPDIR under writable parent (rc=$GOT)"; else fail "build accepted private TMPDIR under writable parent"; fi

echo "== HIR JSON missing-key guard =="
T="$WORK/hir-json-miss"; new_proj "$T"
cat > "$T/src/main.quill" <<'Q'
import json;
fn main() {
    let v = json.parse("{\"a\":1}");
    let x = v.get("missing");
    println(x.stringify());
}
Q
check_rc "HIR json.get missing key builds" 0 run_proj "$T" build
run_bin "$T" > "$WORK/last.out" 2>&1
GOT=$?
if [ "$GOT" -eq 134 ]; then
    pass "HIR json.get missing key aborts with controlled panic (rc=134)"
else
    fail "HIR json.get missing key expected controlled abort rc=134, got $GOT"
fi
check_grep "HIR json.get missing key diagnostic" "json key not found"
if grep -q "Segmentation\|signal 11" "$WORK/last.out"; then
    fail "HIR json.get missing key crashed with SIGSEGV"
else
    pass "HIR json.get missing key did not crash with SIGSEGV"
fi

echo "== Cycle 6: source-entry symlink confinement (FMT3-01/BUILD3-03/BUILD3-04) =="
# FMT3-01: no-arg fmt must not follow a symlinked project entry outside root.
T="$WORK/fmt301-entry"; mkdir -p "$T/proj/src" "$T/victim"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$T/proj/quill.toml"
printf 'fn main() {\n  let x = 1;\n  println("x");\n}\n' > "$T/victim/outside.quill"
cp "$T/victim/outside.quill" "$T/victim/orig.quill"
ln -s "$T/victim/outside.quill" "$T/proj/src/main.quill"
check_rc "FMT3-01 fmt refuses symlinked entry" 1 run_proj "$T/proj" fmt
check_grep "FMT3-01 fmt entry refusal message" "symbolic link"
if cmp -s "$T/victim/orig.quill" "$T/victim/outside.quill"; then
    pass "FMT3-01 external file unchanged"
else
    fail "FMT3-01 external file was rewritten"
fi
if [ -L "$T/proj/src/main.quill" ]; then pass "FMT3-01 entry symlink preserved"; else fail "FMT3-01 entry symlink replaced"; fi

# FMT3-01: symlinked src directory must not permit formatting or rewriting outside.
T="$WORK/fmt301-dir"; mkdir -p "$T/proj" "$T/victim"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$T/proj/quill.toml"
printf 'fn main() {\n  let x = 1;\n  println("x");\n}\n' > "$T/victim/main.quill"
cp "$T/victim/main.quill" "$T/victim/orig.quill"
ln -s "$T/victim" "$T/proj/src"
check_rc "FMT3-01 fmt refuses symlinked src dir (no args)" 1 run_proj "$T/proj" fmt
check_grep "FMT3-01 symlinked src dir refusal" "symbolic link"
check_rc "FMT3-01 fmt refuses symlinked src dir (explicit entry)" 1 run_proj "$T/proj" fmt src/main.quill
check_grep "FMT3-01 explicit symlinked src refusal" "symbolic link"
if cmp -s "$T/victim/orig.quill" "$T/victim/main.quill"; then
    pass "FMT3-01 symlinked src target unchanged"
else
    fail "FMT3-01 symlinked src target rewritten"
fi

# Positive fmt still works on a normal project.
T="$WORK/fmt301-ok"; new_proj "$T"
printf 'fn main() {\n  let x = 1;\n  println(x);\n}\n' > "$T/src/main.quill"
check_rc "fmt legitimate project succeeds" 0 run_proj "$T" fmt
check_file_grep "fmt normalizes indentation" "$T/src/main.quill" "    let x = 1;"

# BUILD3-03: explicit build/run through a symlinked src must not write .quill
# into the link target outside the project.
T="$WORK/b303-explicit"; mkdir -p "$T/proj" "$T/outside"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$T/proj/quill.toml"
printf 'fn main() { println("outside"); }\n' > "$T/outside/main.quill"
ln -s "$T/outside" "$T/proj/src"
check_rc "BUILD3-03 build refuses explicit path through symlinked src" 1 run_proj "$T/proj" build src/main.quill
check_grep "BUILD3-03 build refusal message" "symbolic link"
check_no_find "BUILD3-03 no .quill written into outside target" "$T/outside" "-name .quill"
check_rc "BUILD3-03 run refuses explicit path through symlinked src" 1 run_proj "$T/proj" run src/main.quill
check_no_find "BUILD3-03 run wrote no .quill into outside target" "$T/outside" "-name .quill"

# BUILD3-03: nested project symlink from another cwd still caught via outermost project root.
T="$WORK/b303-outsidecwd"; mkdir -p "$T/proj" "$T/outside/sub" "$T/elsewhere"
printf '[package]\nname="p"\n' > "$T/proj/quill.toml"
printf 'fn main() { println("outside"); }\n' > "$T/outside/sub/main.quill"
ln -s "$T/outside" "$T/proj/src"
check_rc "BUILD3-03 build from outside cwd refuses nested project symlink" 1 run_proj "$T/elsewhere" build "$T/proj/src/sub/main.quill"
check_no_find "BUILD3-03 outside-cwd wrote no .quill outside project" "$T/outside" "-name .quill"

# Positive: a top-level alias to a real project remains usable.
T="$WORK/b303-alias"; new_proj "$T/real"; mkdir -p "$T/elsewhere"; ln -s "$T/real" "$T/link"
printf '[package]\nname="alias"\nversion="0.1.0"\n' > "$T/real/quill.toml"
check_rc "BUILD3-03 explicit build via top-level project alias succeeds" 0 run_proj "$T/elsewhere" build "$T/link/src/main.quill"
check_file "BUILD3-03 alias build lands in target project" "$T/real/.quill/main"

# BUILD3-04: compiler/read-only commands must not read or echo a symlinked source.
T="$WORK/b304-read"; mkdir -p "$T/proj" "$T/outside"
printf '[package]\nname="p"\n' > "$T/proj/quill.toml"
printf 'HOST_SECRET_TOKEN_ABC123 fn main( {\n' > "$T/outside/main.quill"
ln -s "$T/outside" "$T/proj/src"
for CMD in build run check verify symbols ast; do
    check_rc "BUILD3-04 $CMD refuses symlinked source entry" 1 run_proj "$T/proj" $CMD
    check_grep "BUILD3-04 $CMD refusal message" "symbolic link"
    if grep -q 'HOST_SECRET_TOKEN_ABC123' "$WORK/last.out"; then
        fail "BUILD3-04 $CMD leaked external source content"
    else
        pass "BUILD3-04 $CMD does not echo external source content"
    fi
done

# Positive legitimate build/check/run still work.
T="$WORK/b304-ok"; new_proj "$T"
check_rc "source-entry legitimate build succeeds" 0 run_proj "$T" build
check_rc "source-entry legitimate check succeeds" 0 run_proj "$T" check
run_bin "$T" > "$WORK/last.out" 2>&1
check_grep "source-entry legitimate program runs" "legit program ran"

echo "== Cycle 7: OS-order symlink resolution for source paths (BUILD3-05) =="
# `link/../bad/main.quill`: the OS resolves `link` before applying `..`, so a
# lexical-only check inspects the wrong path and lets fmt/build write outside.
T="$WORK/b305-dotdot"; mkdir -p "$T/proj" "$T/out/sub" "$T/out/bad"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$T/proj/quill.toml"
ln -s "$T/out/sub" "$T/proj/link"
printf 'fn main(){\nlet x=1;\n  println(x);\n}\n' > "$T/out/bad/main.quill"
cp "$T/out/bad/main.quill" "$T/orig.quill"
check_rc "BUILD3-05 fmt refuses symlink+dotdot escape" 1 run_proj "$T/proj" fmt 'link/../bad/main.quill'
check_grep "BUILD3-05 fmt refusal message" "symbolic link"
if cmp -s "$T/orig.quill" "$T/out/bad/main.quill"; then pass "BUILD3-05 fmt left outside file unchanged"; else fail "BUILD3-05 fmt rewrote outside file"; fi
check_rc "BUILD3-05 build refuses symlink+dotdot escape" 1 run_proj "$T/proj" build 'link/../bad/main.quill'
check_no_find "BUILD3-05 build wrote no .quill outside project" "$T/out" "-name '.quill'"
check_rc "BUILD3-05 run refuses symlink+dotdot escape" 1 run_proj "$T/proj" run 'link/../bad/main.quill'
check_rc "BUILD3-05 fmt directory arg refuses symlink+dotdot escape" 1 run_proj "$T/proj" fmt 'link/../bad'
if cmp -s "$T/orig.quill" "$T/out/bad/main.quill"; then pass "BUILD3-05 directory fmt left outside file unchanged"; else fail "BUILD3-05 directory fmt rewrote outside file"; fi
printf 'HOST_SECRET_XYZ fn main( {\n' > "$T/out/bad/main.quill"
for CMD in build run check verify ast symbols; do
    check_rc "BUILD3-05 $CMD refuses symlink+dotdot escape" 1 run_proj "$T/proj" $CMD 'link/../bad/main.quill'
    if grep -q 'HOST_SECRET_XYZ' "$WORK/last.out"; then fail "BUILD3-05 $CMD echoed external source"; else pass "BUILD3-05 $CMD did not echo external source"; fi
done

# Deep (>64) ancestor symlink: no depth cap on project-root discovery.
T="$WORK/b305-deep"; mkdir -p "$T/proj" "$T/out"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$T/proj/quill.toml"
D="$T/out"; for i in $(seq 1 70); do D="$D/d$i"; done; mkdir -p "$D"
printf 'fn main(){\nlet z=3;\n  println(z);\n}\n' > "$D/main.quill"
cp "$D/main.quill" "$T/orig.quill"
ln -s "$T/out" "$T/proj/link"
R="link"; for i in $(seq 1 70); do R="$R/d$i"; done
check_rc "BUILD3-05 deep symlinked ancestor refused" 1 run_proj "$T/proj" fmt "$R/main.quill"
check_grep "BUILD3-05 deep refusal message" "symbolic link"
if cmp -s "$T/orig.quill" "$D/main.quill"; then pass "BUILD3-05 deep outside file unchanged"; else fail "BUILD3-05 deep outside file rewritten"; fi

# No quill.toml: cwd is the confinement boundary, not just the immediate parent.
T="$WORK/b305-noanchor"; mkdir -p "$T/real/sub" "$T/cwd"
printf 'fn main(){\nlet q=1;\n  println(q);\n}\n' > "$T/real/sub/main.quill"
cp "$T/real/sub/main.quill" "$T/orig.quill"
ln -s "$T/real" "$T/cwd/alias"
check_rc "BUILD3-05 no-project symlinked ancestor refused" 1 run_proj "$T/cwd" fmt alias/sub/main.quill
check_grep "BUILD3-05 no-project refusal message" "symbolic link"
if cmp -s "$T/orig.quill" "$T/real/sub/main.quill"; then pass "BUILD3-05 no-project outside file unchanged"; else fail "BUILD3-05 no-project outside file rewritten"; fi

# quill test: explicit symlinked test file refused, external source not read/run.
T="$WORK/b305-testlink"; mkdir -p "$T/proj/tests" "$T/out"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$T/proj/quill.toml"
printf 'fn test_ok() { assert(1 + 1 == 2); }\n' > "$T/out/code.quill"
ln -s "$T/out/code.quill" "$T/proj/tests/c_test.quill"
check_rc "BUILD3-05 explicit symlinked test file refused" 1 run_proj "$T/proj" test tests/c_test.quill
check_grep "BUILD3-05 test symlink refusal message" "symbolic link"
if grep -q 'passed' "$WORK/last.out" && grep -q '1 passed' "$WORK/last.out"; then fail "BUILD3-05 external test ran"; else pass "BUILD3-05 external test did not run"; fi

# == Cycle 8: symlinked manifest must not move the confinement anchor ==
# A directory without quill.toml whose symlinked subdir target holds a manifest
# previously anchored the project on the foreign tree (context/fmt/build/test).
T="$WORK/b308-anchor"; mkdir -p "$T/proj/src" "$T/proj/tests" "$T/outside/src"
printf '[package]\nname="secret-outside-name"\nversion="4.2.0"\n' > "$T/outside/src/quill.toml"
printf 'fn main(){\nlet z=1;\n  println(z);\n}\n' > "$T/outside/src/main.quill"
cp "$T/outside/src/main.quill" "$T/orig.quill"
ln -s "$T/outside/src" "$T/proj/src/link"
ln -s "$T/outside/src" "$T/proj/tests/out"
check_rc "BUILD3-06 context refuses symlink into manifest-bearing dir" 1 run_proj "$T/proj" context --json src/link/main.quill
check_rc "BUILD3-06 fmt refuses symlink into manifest-bearing dir" 1 run_proj "$T/proj" fmt src/link/main.quill
check_rc "BUILD3-06 build refuses symlink into manifest-bearing dir" 1 run_proj "$T/proj" build src/link/main.quill
check_rc "BUILD3-06 test refuses symlinked test dir with manifest" 1 run_proj "$T/proj" test --json tests/out
check_rc "BUILD3-06 symlink+dotdot into manifest-bearing dir refused" 1 run_proj "$T/proj" context --json src/link/../link/main.quill
check_grep "BUILD3-06 anchor refusal message" "symbolic link"
if cmp -s "$T/orig.quill" "$T/outside/src/main.quill"; then pass "BUILD3-06 outside file unchanged"; else fail "BUILD3-06 outside file rewritten"; fi
if grep -q 'secret-outside-name\|4\.2\.0' "$WORK/last.out"; then fail "BUILD3-06 external manifest metadata leaked"; else pass "BUILD3-06 external manifest metadata not leaked"; fi
if grep -qE "$WORK|$T" "$WORK/last.out"; then fail "BUILD3-06 refusal leaked an absolute path"; else pass "BUILD3-06 refusal path is workspace-relative"; fi

# A symlinked quill.toml is not an anchor: metadata must come from the project.
T="$WORK/b308-symman"; mkdir -p "$T/symman/src" "$T/outside"
printf '[package]\nname="symlinked"\nversion="9.9.9"\n' > "$T/outside/quill.toml"
ln -s "$T/outside/quill.toml" "$T/symman/quill.toml"
printf 'fn main(){\nlet z=1;\n  println(z);\n}\n' > "$T/symman/src/main.quill"
check_rc "BUILD3-06 symlinked manifest is not read" 0 run_proj "$T/symman" context --json
if grep -q '9\.9\.9\|symlinked' "$WORK/last.out"; then fail "BUILD3-06 symlinked manifest metadata leaked"; else pass "BUILD3-06 symlinked manifest metadata not leaked"; fi

# A FIFO quill.toml must not block a tool.
T="$WORK/b308-fifo"; mkdir -p "$T/fifo"
mkfifo "$T/fifo/quill.toml" 2>/dev/null || { echo "skip - mkfifo unavailable"; }
if [ -p "$T/fifo/quill.toml" ]; then
    printf 'fn main(){\nlet z=1;\n  println(z);\n}\n' > "$T/fifo/main.quill"
    (cd "$T/fifo" && TMPDIR="$TEST_TMP" run_bounded 10 "$QUILL" context --json) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -ne 124 ]; then pass "BUILD3-06 FIFO manifest does not block (rc=$rc)"; else fail "BUILD3-06 FIFO manifest blocked the tool"; fi
fi

echo "== Original BUILD-01 PoC is blocked =="
POC="$ROOT/redteam/pocs/build/cache_poison.sh"
if [ -f "$POC" ]; then
    QUILL="$QUILL" bash "$POC" > "$WORK/poc.out" 2>&1
    POCRC=$?
    if [ "$POCRC" -ne 0 ]; then
        pass "original BUILD-01 PoC not reproduced (rc=$POCRC)"
    else
        fail "original BUILD-01 PoC reproduced (rc=0)"
        cat "$WORK/poc.out" >&2
    fi
else
    echo "skip - BUILD-01 PoC not present"
fi

echo "== Aggregated private temp cleanup =="
check_no_find "no private temp dirs left in system temp" "$TEST_TMP" "-name '.rt_tmp_*'"
check_no_find "no private temp dirs left in any project .quill" "$WORK" "-path '*/.quill/.rt_tmp_*'"

echo
echo "RESULTS: $PASS passed, $FAIL failed"
if [ "$FAIL" -ne 0 ]; then exit 1; fi
echo "SECURITY BUILD REGRESSION OK"
