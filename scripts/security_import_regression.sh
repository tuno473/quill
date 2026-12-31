#!/usr/bin/env bash
# Permanent security regression checks for CMP2-03: imports must stay within
# the canonical project root (no absolute, traversal, or escaping symlink).
set -o pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
QUILL="$ROOT/target/release/quill"
if [ -n "$QUILL_BIN" ]; then QUILL="$QUILL_BIN"; fi
if [ ! -x "$QUILL" ]; then
    (cd "$ROOT" && cargo build --release) || { echo "error: cannot build quill" >&2; exit 1; }
fi

TMPBASE="$TMPDIR"
if [ -z "$TMPBASE" ]; then TMPBASE=/tmp/quill; fi
mkdir -p "$TMPBASE"
WORK="$(mktemp -d "$TMPBASE/security-import.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
PASS=0; FAIL=0
pass() { echo "ok - $*"; PASS=$((PASS+1)); }
fail() { echo "FAIL: $*" >&2; FAIL=$((FAIL+1)); }

run_proj() {
    local d="$1"; shift
    (cd "$d" && "$QUILL" "$@")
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
check_no_grep() {
    local name="$1" pat="$2"
    if grep -q -- "$pat" "$WORK/last.out"; then
        fail "$name: unexpected pattern: $pat"; sed -n '1,40p' "$WORK/last.out" >&2
    else
        pass "$name"
    fi
}
new_project() {
    local d="$1"
    mkdir -p "$d/src"
    printf '[package]\nname = "proj"\nversion = "0.1.0"\n' > "$d/quill.toml"
}

OUTSIDE="$WORK/outside.quill"
printf '%s\n' 'fn secret() -> int { return 123; }' > "$OUTSIDE"
OUT_BASE="$WORK/outside"

echo "== Absolute imports are refused =="
T="$WORK/abs"; new_project "$T"
printf 'import "%s" as o;\nfn main() { println("out=", o.secret()); }\n' "$OUT_BASE" > "$T/src/main.quill"
check_nonzero "absolute import build is refused" run_proj "$T" build
check_grep "absolute import diagnostic mentions project root" "project root"
check_no_grep "absolute import is not a panic" "panicked"
check_nonzero "quill run with absolute import is refused" run_proj "$T" run
check_no_grep "quill run absolute import is not a panic" "panicked"

echo "== Traversal imports escaping the root are refused =="
T="$WORK/trav"; new_project "$T"
printf '%s\n' 'import "../../outside" as o;' 'fn main() { println("out=", o.secret()); }' > "$T/src/main.quill"
check_nonzero "parent traversal import build is refused" run_proj "$T" build
check_grep "parent traversal diagnostic mentions project root" "project root"
check_no_grep "parent traversal is not a panic" "panicked"
check_nonzero "quill run with traversal import is refused" run_proj "$T" run

echo "== Symlink import escaping the root is refused =="
T="$WORK/symlink"; new_project "$T"
if ln -s "$OUTSIDE" "$T/src/escape.quill" 2>/dev/null; then
    printf '%s\n' 'import "escape" as o;' 'fn main() { println("out=", o.secret()); }' > "$T/src/main.quill"
    check_nonzero "escaping symlink import build is refused" run_proj "$T" build
    check_grep "escaping symlink diagnostic mentions project root" "project root"
    check_no_grep "escaping symlink is not a panic" "panicked"
else
    echo "skip - cannot create symlink on this platform"
fi

echo "== Windows-style absolute import syntax is refused =="
T="$WORK/winpath"; new_project "$T"
printf '%s\n' 'import "C:\\outside" as o;' 'fn main() { println("out=", o.secret()); }' > "$T/src/main.quill"
check_nonzero "Windows drive-path import build is refused" run_proj "$T" build
check_no_grep "Windows drive-path import is not a panic" "panicked"

echo "== Legitimate relative imports still work =="
T="$WORK/legit"; new_project "$T"; mkdir -p "$T/src/lib"
cat > "$T/src/main.quill" <<'EOF'
import "lib/util";
import "lib/up";
import "pkg";
fn main() { println("legit=", util.val() + up.up() + pkg.pkgval()); }
EOF
printf '%s\n' 'fn val() -> int { return 5; }' > "$T/src/lib/util.quill"
printf '%s\n' 'fn d() -> int { return 1; }' > "$T/src/lib/deep.quill"
printf '%s\n' 'fn h() -> int { return 4; }' > "$T/src/helper.quill"
printf '%s\n' 'fn r() -> int { return 6; }' > "$T/src/rootmod.quill"
cat > "$T/src/lib/up.quill" <<'EOF'
import "deep";
import "../helper";
import "rootmod";
fn up() -> int { return deep.d() + helper.h() + rootmod.r(); }
EOF
mkdir -p "$T/src/pkg"
printf '%s\n' 'fn pkgval() -> int { return 2; }' > "$T/src/pkg/mod.quill"
check_rc "legitimate imports build succeeds" 0 run_proj "$T" build
check_rc "legitimate imports binary runs" 0 run_proj "$T" run
check_grep "legitimate imports output is correct" "legit=18"
check_no_grep "legitimate imports are not a panic" "panicked"

echo "== Hard-linked and FIFO imports are refused without blocking =="
T="$WORK/hardlink"; new_project "$T"
if ln "$OUTSIDE" "$T/src/hard.quill" 2>/dev/null; then
    printf '%s\n' 'import "hard" as o;' 'fn main() { println("out=", o.secret()); }' > "$T/src/main.quill"
    check_nonzero "hard-linked import build is refused" run_proj "$T" build
    check_grep "hard-linked import diagnostic mentions project root" "project root"
    check_grep "hard-linked import diagnostic names the import" "import 'hard'"
    check_no_grep "hard-linked import is not a panic" "panicked"
    check_nonzero "hard-linked import run is refused" run_proj "$T" run
    check_no_grep "hard-linked import does not leak external source" "out="
    check_no_grep "hard-linked import run is not a panic" "panicked"
else
    echo "skip - cannot create hard link on this platform"
fi

T="$WORK/hardlink-entry"; new_project "$T"
if ln "$OUTSIDE" "$T/src/main.quill" 2>/dev/null; then
    printf 'fn main() {}\n' > "$T/src/unused.quill"
    check_nonzero "hard-linked source entry build is refused" run_proj "$T" build src/main.quill
    check_grep "hard-linked source entry diagnostic mentions hard-linked" "refusing hard-linked file"
    check_no_grep "hard-linked source entry is not a panic" "panicked"
else
    echo "skip - cannot create hard link on this platform"
fi

T="$WORK/fifo-import"; new_project "$T"
if mkfifo "$T/src/pipe.quill" 2>/dev/null; then
    printf '%s\n' 'import "pipe" as o;' 'fn main() { println("out=", o.secret()); }' > "$T/src/main.quill"
    (cd "$T" && timeout 10 "$QUILL" build) >"$WORK/last.out" 2>&1
    rc=$?
    if [ "$rc" -eq 124 ]; then
        fail "FIFO import blocked the build"
    elif [ "$rc" -ne 0 ]; then
        pass "FIFO import is refused without blocking (rc=$rc)"
    else
        fail "FIFO import was accepted"
    fi
    check_grep "FIFO import diagnostic rejects the import" "project root"
    check_no_grep "FIFO import is not a panic" "panicked"
    (cd "$T" && timeout 10 "$QUILL" run) >"$WORK/last.out" 2>&1
    rrc=$?
    if [ "$rrc" -eq 124 ]; then
        fail "FIFO import run blocked"
    elif [ "$rrc" -ne 0 ]; then
        pass "FIFO import run is refused without blocking (rc=$rrc)"
    else
        fail "FIFO import run was accepted"
    fi
    check_no_grep "FIFO import does not leak external source" "out="
    check_no_grep "FIFO import run is not a panic" "panicked"
else
    echo "skip - mkfifo unavailable"
fi

echo "== CMP2-03 PoC is blocked =="
POC="$ROOT/redteam/post/compiler/pocs/cmp2-03-import-path-traversal/repro.py"
if [ -f "$POC" ]; then
    python3 "$POC" "$QUILL" > "$WORK/poc.out" 2>&1
    POCRC=$?
    if [ "$POCRC" -ne 0 ]; then
        pass "CMP2-03 PoC not reproduced (rc=$POCRC)"
    else
        fail "CMP2-03 PoC reproduced (rc=0)"
        sed -n '1,40p' "$WORK/poc.out" >&2
    fi
else
    echo "skip - CMP2-03 PoC not present"
fi

echo
echo "RESULTS: $PASS passed, $FAIL failed"
if [ "$FAIL" -ne 0 ]; then exit 1; fi
echo "SECURITY IMPORT REGRESSION OK"
