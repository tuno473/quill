#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 7 PoC (BUILD3-05): lexical `..` normalization differs from the OS,
# which resolves a symlink component before applying a following `..`. With
# `link -> outside/sub`, `link/../bad/main.quill` resolves outside the project
# and used to rewrite/build/echo an external file.
set -u
QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
WORK="$(mktemp -d /tmp/quill-qdotdot7.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/proj" "$WORK/out/sub" "$WORK/out/bad"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$WORK/proj/quill.toml"
ln -s "$WORK/out/sub" "$WORK/proj/link"
printf 'fn main(){\nlet x=1;\n  println(x);\n}\n' > "$WORK/out/bad/main.quill"
cp "$WORK/out/bad/main.quill" "$WORK/orig.quill"

cd "$WORK/proj" || exit 2
"$QUILL_BIN" fmt 'link/../bad/main.quill' >/dev/null 2>&1
FMT_RC=$?
if ! cmp -s "$WORK/orig.quill" "$WORK/out/bad/main.quill"; then
    echo "VULNERABLE: fmt rewrote outside file via symlink+dotdot"
    exit 0
fi
"$QUILL_BIN" build 'link/../bad/main.quill' >/dev/null 2>&1
if [ -e "$WORK/out/bad/.quill/main" ]; then
    echo "VULNERABLE: build wrote .quill outside project via symlink+dotdot"
    exit 0
fi
printf 'HOST_SECRET_XYZ fn main( {\n' > "$WORK/out/bad/main.quill"
OUT="$("$QUILL_BIN" ast 'link/../bad/main.quill' 2>&1)"
if printf '%s\n' "$OUT" | grep -q 'HOST_SECRET_XYZ'; then
    echo "VULNERABLE: ast echoed external source via symlink+dotdot"
    exit 0
fi
echo "NOT REPRODUCED (fmt rc=$FMT_RC, no outside write or echo)"
exit 1
