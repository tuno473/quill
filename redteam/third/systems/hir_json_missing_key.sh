#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Mission finding HIR-JSON-GET (found by independent runtime re-attack):
# the default HIR backend emitted `q_json_get()` for `.get(key)` with no NULL
# guard. A missing key yields a NULL QJson* and any use of the value segfaults
# (SIGSEGV, rc=139), while the legacy backend panics cleanly with
# "json key not found". The fix adds the legacy NULL guard to the HIR path.
#
# Exit 0 = reproduced (crash without diagnostic), exit 1 = NOT REPRODUCED
# (controlled panic rc=134 with "json key not found").
set -u
Q="${QUILL:-$ROOT/target/release/quill}"
WORK="$(mktemp -d /tmp/quill-hir_json.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/src"
cat > "$WORK/src/main.quill" <<'EOF'
import json;
fn main() {
    let v = json.parse("{\"a\":1}");
    let x = v.get("missing");
    println(x.stringify());
}
EOF
(cd "$WORK" && "$Q" build src/main.quill) >"$WORK/build.log" 2>&1 || {
    echo "BUILD FAILED"
    cat "$WORK/build.log"
    exit 2
}
(cd "$WORK" && ./src/.quill/main) >"$WORK/run.log" 2>&1
RC=$?
echo "run rc=$RC"
if [ "$RC" -ne 134 ] || ! grep -q "json key not found" "$WORK/run.log"; then
    echo "VULNERABLE: missing json.get key did not produce a controlled panic"
    cat "$WORK/run.log"
    exit 0
fi
echo "NOT REPRODUCED: controlled diagnostic panic (rc=$RC)"
cat "$WORK/run.log"
exit 1
