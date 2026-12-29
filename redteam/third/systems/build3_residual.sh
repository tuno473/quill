#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Mission finding BUILD3 residual bypasses (found by independent build re-attack):
# 1. `quill test` followed a symlinked tests/ dir outside the project and wrote
#    the build cache (.quill/quill_rt.c etc.) into the symlink target.
# 2. TMPDIR validation only checked the leaf directory, so a sticky leaf under
#    a world-writable non-sticky parent could be renamed/swapped mid-build
#    (code injection via the generated constructor).
#
# Exit 0 = reproduced (bypass still works), exit 1 = NOT REPRODUCED (blocked).
set -u
Q="${QUILL:-$ROOT/target/release/quill}"
WORK="$(mktemp -d /tmp/quill-build3_residual.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
BAD=0

# 1. Symlinked tests/ dir must not receive a cache outside the project.
T="$WORK/sym"; mkdir -p "$T/proj" "$T/outside/tests"
printf '%s\n' 'fn test_ok() { assert(1 + 1 == 2); }' > "$T/outside/tests/check_test.quill"
ln -s "$T/outside/tests" "$T/proj/tests"
(cd "$T/proj" && "$Q" test) > "$WORK/t1.log" 2>&1
if find "$T/outside" -name '.quill*' | grep -q .; then
    echo "VULNERABLE: quill test wrote build cache through symlinked tests/"
    find "$T/outside" -path '*/.quill*'
    BAD=1
else
    echo "ok: symlinked tests/ receives no cache"
fi

# 2. Sticky TMPDIR under a world-writable non-sticky parent must be refused.
T="$WORK/anc"; mkdir -p "$T/proj/src" "$T/shared/tmp"
printf '%s\n' 'fn main() { println("ok"); }' > "$T/proj/src/main.quill"
chmod 0777 "$T/shared"; chmod 1777 "$T/shared/tmp"
(cd "$T/proj" && TMPDIR="$T/shared/tmp" "$Q" build) > "$WORK/t2.log" 2>&1
RC=$?
if [ "$RC" -eq 0 ]; then
    echo "VULNERABLE: build accepted TMPDIR under non-sticky writable ancestor"
    BAD=1
else
    echo "ok: unsafe TMPDIR ancestor refused (rc=$RC)"
fi

if [ "$BAD" -ne 0 ]; then exit 0; fi
echo "NOT REPRODUCED: both BUILD3 residual bypasses are blocked"
exit 1
