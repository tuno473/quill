#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 6 PoC (BUILD3-03): explicit `quill build src/main.quill` derives its
# build root from the source path. With `src` a project symlink to an outside
# directory, `.quill` (runtime, lock, binary) is written into the outside link
# target. `quill run` follows the same path.
set -u
QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
mkdir -p /tmp/quill
WORK="$(mktemp -d /tmp/quill/qbuild3.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/proj" "$WORK/outside"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$WORK/proj/quill.toml"
printf 'fn main() { println("outside"); }\n' > "$WORK/outside/main.quill"
ln -s "$WORK/outside" "$WORK/proj/src"

cd "$WORK/proj" || exit 2
"$QUILL_BIN" build src/main.quill
RC=$?
echo "build rc=$RC"
if [ -e "$WORK/outside/.quill/main" ]; then
    echo "VULNERABLE: explicit build wrote .quill into outside symlink target:"
    find "$WORK/outside/.quill" -maxdepth 1 -type f -printf '%f\n' | sort
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
