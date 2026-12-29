#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 7 PoC (BUILD3-05): project-root discovery was capped at 64 ancestors,
# so a symlinked ancestor far above a deep file escaped confinement.
set -u
QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
WORK="$(mktemp -d /tmp/quill-qdeep7.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/proj" "$WORK/out"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$WORK/proj/quill.toml"
D="$WORK/out"; for i in $(seq 1 70); do D="$D/d$i"; done; mkdir -p "$D"
printf 'fn main(){\nlet z=3;\n  println(z);\n}\n' > "$D/main.quill"
cp "$D/main.quill" "$WORK/orig.quill"
ln -s "$WORK/out" "$WORK/proj/link"
R="link"; for i in $(seq 1 70); do R="$R/d$i"; done

cd "$WORK/proj" || exit 2
"$QUILL_BIN" fmt "$R/main.quill" >/dev/null 2>&1
if ! cmp -s "$WORK/orig.quill" "$D/main.quill"; then
    echo "VULNERABLE: deep symlinked ancestor escaped confinement and rewrote outside file"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
