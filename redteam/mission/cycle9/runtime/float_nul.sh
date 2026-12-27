#!/usr/bin/env bash
# Cycle 9 PoC (RT9-01): str.to_float / json.as_float used raw strtod on a
# NUL-terminated copy without validating the whole string, so embedded NULs
# and non-decimal forms (hex, hex floats) were accepted.
set -u
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
CC="${CC:-cc}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/quill-float9.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
cat > "$WORK/probe.c" <<'EOF'
#include "quill_rt.h"
#include <stdio.h>
#include <string.h>
int main(void) {
    int vulnerable = 0;
    const char *bad[] = { "1.5\0junk", "\0garbage", "0x10", "0x1p2" };
    int lens[] = { 8, 8, 4, 5 };
    for (int i = 0; i < 4; i++) {
        QStr s = q_str_new(bad[i], lens[i]);
        bool ok = false;
        double v = q_str_to_float(s, &ok);
        if (ok) { printf("accepted %d -> %.17g\n", i, v); vulnerable = 1; }
        q_str_release(s);
    }
    return vulnerable ? 0 : 1;
}
EOF
"$CC" -std=c11 -O1 -I "$ROOT/runtime" "$ROOT/runtime/quill_rt.c" "$WORK/probe.c" \
    -pthread -lm -o "$WORK/probe" || exit 2
if "$WORK/probe"; then
    echo "VULNERABLE: str.to_float accepted embedded NUL or non-decimal syntax"
    exit 0
fi
echo "NOT REPRODUCED: embedded NUL and non-decimal float strings rejected"
exit 1
