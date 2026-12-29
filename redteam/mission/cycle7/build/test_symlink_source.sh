#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 7 PoC (BUILD3-05): `quill test` followed symlinked test sources,
# echoing external content on parse errors and compiling/running external code.
set -u
QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
WORK="$(mktemp -d /tmp/quill-qtestlink7.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/proj/tests" "$WORK/out"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$WORK/proj/quill.toml"
printf 'HOST_SECRET_999 fn test_x() {\n' > "$WORK/out/e.quill"
printf 'fn test_ok() { assert(1 + 1 == 2); }\n' > "$WORK/out/code.quill"
ln -s "$WORK/out/e.quill" "$WORK/proj/tests/e_test.quill"
ln -s "$WORK/out/code.quill" "$WORK/proj/tests/c_test.quill"

cd "$WORK/proj" || exit 2
OUT="$("$QUILL_BIN" test 2>&1)"
if printf '%s\n' "$OUT" | grep -q 'HOST_SECRET_999'; then
    echo "VULNERABLE: test echoed external source content"
    exit 0
fi
OUT2="$("$QUILL_BIN" test tests/c_test.quill 2>&1)"
if printf '%s\n' "$OUT2" | grep -q '1 passed'; then
    echo "VULNERABLE: test compiled and ran an external symlinked test"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
