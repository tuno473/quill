#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit finding: check_exported_symbols' probe omits headers/symbols the
# runtime actually calls (here <dirent.h>: opendir/readdir/closedir). An
# exported `readdir` therefore passes E032 validation and interposes the
# runtime's own readdir call at link time.
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/probe-gap.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/src"
cat > "$WORK/src/main.quill" <<'EOF'
import fs;

extern fn readdir(d: int) -> int { return 0 }

fn main() {
    let xs = fs.list_dir(".");
    println(xs.len());
    if (xs.len() == 0) { println("READDIR INTERPOSED"); }
}
EOF
: > "$WORK/sentinel.txt"
cd "$WORK"
set +e
TMPDIR="$SCRATCH" "$QUILL" build >build.log 2>&1
BRC=$?
set -e
echo "build rc=$BRC"; cat build.log
if [ "$BRC" -ne 0 ]; then echo "NOT REPRODUCED (build rejected export)"; exit 1; fi
nm -g .quill/main | grep -E ' (T|W) readdir$' || true
OUT="$(./.quill/main)"
echo "$OUT"
if printf '%s\n' "$OUT" | grep -q 'READDIR INTERPOSED'; then
    echo "REPRODUCED: exported readdir passed probe and interposed runtime list_dir"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
