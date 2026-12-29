#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 6 PoC (BUILD3-04): no-arg `quill build` discovers src/main.quill via
# exists(), which follows a project symlink, then reads the external file as
# source and echoes its tokens in diagnostics (or compiles valid external code).
set -u
QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
mkdir -p /tmp/quill
WORK="$(mktemp -d /tmp/quill/qsrc6.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/proj" "$WORK/outside"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$WORK/proj/quill.toml"
printf 'HOST_SECRET_TOKEN_ABC123 fn main( {\n' > "$WORK/outside/main.quill"
ln -s "$WORK/outside" "$WORK/proj/src"

cd "$WORK/proj" || exit 2
OUT="$("$QUILL_BIN" build 2>&1)"
RC=$?
echo "build rc=$RC"
printf '%s\n' "$OUT"
if printf '%s\n' "$OUT" | grep -q 'HOST_SECRET_TOKEN_ABC123'; then
    echo "VULNERABLE: compiler read external source through src symlink and echoed its content"
    exit 0
fi
if [ "$RC" -eq 0 ]; then
    echo "VULNERABLE: compiler read and built external source through src symlink"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
