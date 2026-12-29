#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 7 PoC (BUILD3-05): with no quill.toml, confinement only checked the
# immediate parent, so `alias/sub/main.quill` (alias -> real) wrote outside cwd.
set -u
QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
WORK="$(mktemp -d /tmp/quill-qnoanchor7.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/real/sub" "$WORK/cwd"
printf 'fn main(){\nlet q=1;\n  println(q);\n}\n' > "$WORK/real/sub/main.quill"
cp "$WORK/real/sub/main.quill" "$WORK/orig.quill"
ln -s "$WORK/real" "$WORK/cwd/alias"

cd "$WORK/cwd" || exit 2
"$QUILL_BIN" fmt alias/sub/main.quill >/dev/null 2>&1
if ! cmp -s "$WORK/orig.quill" "$WORK/real/sub/main.quill"; then
    echo "VULNERABLE: no-project symlinked ancestor rewrote outside cwd"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
