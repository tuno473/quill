#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit finding: cmd_test treats .quill/tests as trusted.
# 1) It unconditionally unlinks .quill/tests/<stem>.quill even when the file was
#    never created by the test harness. If .quill/tests is a symlink (for
#    example shipped in an untrusted repository), the unlink deletes a file in
#    the symlink target outside the project.
# 2) When the source tree is read-only, the fallback writes the transformed
#    test and a build cache through the symlink into the target directory.
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/test-symlink.XXXXXX")"
trap 'chmod -R u+rwX "$WORK" 2>/dev/null || true; rm -rf "$WORK"' EXIT

# --- Case 1: arbitrary same-stem file deletion outside the project ---
mkdir -p "$WORK/p1/.quill" "$WORK/outside1"
printf 'VICTIM FILE OUTSIDE PROJECT\n' > "$WORK/outside1/check_test.quill"
ln -s "$WORK/outside1" "$WORK/p1/.quill/tests"
cat > "$WORK/p1/check_test.quill" <<'EOF'
fn test_ok() {
    assert(1 + 1 == 2);
}
EOF
cd "$WORK/p1"
set +e
TMPDIR="$SCRATCH" "$QUILL" test check_test.quill > "$WORK/case1.log" 2>&1
RC1=$?
set -e
cat "$WORK/case1.log"
echo "case1 rc=$RC1"
if [ ! -e "$WORK/outside1/check_test.quill" ] && [ -L "$WORK/p1/.quill/tests" ]; then
    echo "REPRODUCED-DELETE: outside1/check_test.quill was deleted through .quill/tests symlink"
    DELETED=1
else
    echo "NOT REPRODUCED-DELETE"
    DELETED=0
fi

# --- Case 2: read-only source fallback writes through the same symlink ---
mkdir -p "$WORK/p2/.quill" "$WORK/outside2" "$WORK/p2/tests"
printf 'PREEXISTING\n' > "$WORK/outside2/.marker-token"
ln -s "$WORK/outside2" "$WORK/p2/.quill/tests"
cat > "$WORK/p2/tests/check_test.quill" <<'EOF'
fn test_ok() {
    assert(1 + 1 == 2);
}
EOF
chmod 555 "$WORK/p2/tests"
cd "$WORK/p2"
set +e
TMPDIR="$SCRATCH" "$QUILL" test tests/check_test.quill > "$WORK/case2.log" 2>&1
RC2=$?
set -e
cat "$WORK/case2.log"
echo "case2 rc=$RC2"
if find "$WORK/outside2" -mindepth 1 -maxdepth 3 -name '.quill*' -o -name 'quill_rt.*' | grep -q .; then
    echo "REPRODUCED-WRITE: fallback wrote build artifacts through .quill/tests symlink:"
    find "$WORK/outside2" -maxdepth 4 -printf '%M %P\n' | sort
    WROTE=1
else
    echo "NOT REPRODUCED-WRITE"
    WROTE=0
fi

if [ "$DELETED" -eq 1 ] || [ "$WROTE" -eq 1 ]; then
    echo "REPRODUCED"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
