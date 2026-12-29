#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit test: --link values are forwarded verbatim to the compiler/linker
# command with no resolution or option filtering. This is caller-controlled
# (like --cc), not something a committed Quill source can set, but it goes far
# beyond the documented "object, archive or -l library" and lets -include,
# @response-file and -Wl,... options enter the build.
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/link-injection.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/src"
cat > "$WORK/src/main.quill" <<'EOF'
fn main() {
    println("legit");
}
EOF
cat > "$WORK/evil.h" <<'EOF'
static void __attribute__((constructor)) link_injected(void) {
    extern int system(const char *);
    system("echo LINK_INJECTED > link_marker");
}
EOF
cd "$WORK"
set +e
TMPDIR="$SCRATCH" "$QUILL" build --link -include --link evil.h > build1.log 2>&1
RC1=$?
set -e
echo "build(-include) rc=$RC1"; cat build1.log
[ -x .quill/main ] && ./.quill/main || true
if [ -f link_marker ]; then echo "REPRODUCED-INCLUDE: $(cat link_marker)"; INC=1; else INC=0; fi

printf -- '-Wl,-Map,%s/rspmap.txt\n' "$WORK" > rsp.txt
set +e
TMPDIR="$SCRATCH" "$QUILL" build --link "@$WORK/rsp.txt" > build2.log 2>&1
RC2=$?
set -e
echo "build(@response) rc=$RC2"; tail -3 build2.log
if [ -f rspmap.txt ]; then echo "REPRODUCED-RSP: response file accepted and processed"; RSP=1; else RSP=0; fi

if [ "$INC" -eq 1 ] || [ "$RSP" -eq 1 ]; then
    echo "REPRODUCED (caller-supplied --link option injection; not project-controlled)"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
