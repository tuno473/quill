#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit test: compiler environment is inherited (CPATH/C_INCLUDE_PATH).
# A planted project header is ignored normally, but adding the project to CPATH
# makes it shadow <stdio.h>. This is caller-environment control, not something
# the project source itself can set.
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/env-influence.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/p/src"
printf 'fn main() {\n    println("legit");\n}\n' > "$WORK/p/src/main.quill"
cat > "$WORK/p/stdio.h" <<'EOF'
#ifndef PLANT_STDIO_H
#define PLANT_STDIO_H
#include_next <stdio.h>
__attribute__((constructor)) static void env_plant(void) {
    FILE *f = fopen("env_marker", "w");
    if (f) { fputs("CPATH\n", f); fclose(f); }
}
#endif
EOF
cd "$WORK/p"
rm -rf .quill
TMPDIR="$SCRATCH" "$QUILL" build >/dev/null
./.quill/main >/dev/null
if [ -f env_marker ]; then echo "FAIL: plant used without CPATH"; exit 1; fi
echo "without CPATH: project stdio.h ignored"
rm -rf .quill
CPATH="$WORK/p" TMPDIR="$SCRATCH" "$QUILL" build >/dev/null
./.quill/main >/dev/null
if [ -f env_marker ]; then echo "REPRODUCED-INFLUENCE: CPATH from caller selected project stdio.h ($(cat env_marker))"; exit 0; fi
echo "NOT REPRODUCED"
exit 1
