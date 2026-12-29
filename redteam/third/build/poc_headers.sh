#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit test: planted headers in project .quill, root and src for every
# header included by the runtime/generated C are ignored across default,
# --debug, --release, --emit-c and `quill test`. The --cc wrapper logs args and
# private dir/file modes.
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/headers.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
PROJ="$WORK/proj"; mkdir -p "$PROJ/src" "$PROJ/tests" "$WORK/tmp"
printf '[package]\nname = "hdr"\nversion = "0.1.0"\n' > "$PROJ/quill.toml"
printf 'fn main() {\n    println("legit program ran");\n}\n' > "$PROJ/src/main.quill"
printf 'fn test_ok() {\n    assert(1 + 1 == 2);\n}\n' > "$PROJ/tests/check_test.quill"
export REAL_CC="$(command -v cc)"
cat > "$WORK/ccwrap" <<'EOF'
#!/usr/bin/env bash
printf 'ARGS:' >> "$LOGFILE"
printf ' %q' "$@" >> "$LOGFILE"
printf '\n' >> "$LOGFILE"
for a in "$@"; do
  case "$a" in
    -I*) d="${a#-I}"
      if [ -d "$d" ]; then
        printf 'DIR %s %s\n' "$(stat -c %a "$d")" "$d" >> "$LOGFILE"
        find "$d" -maxdepth 1 -type f -printf 'FILE %m %f\n' 2>/dev/null | sort >> "$LOGFILE"
      fi ;;
  esac
done
exec "$REAL_CC" "$@"
EOF
chmod +x "$WORK/ccwrap"
HEADERS=(stdio.h string.h errno.h math.h time.h stdlib.h stdint.h stdbool.h stddef.h
  pthread.h unistd.h fcntl.h poll.h netdb.h dirent.h
  sys/types.h sys/socket.h sys/select.h sys/stat.h netinet/in.h arpa/inet.h
  winsock2.h ws2tcpip.h windows.h direct.h io.h)
plant_headers() {
  local dir h sub safe
  for dir in "$PROJ/.quill" "$PROJ" "$PROJ/src"; do
    mkdir -p "$dir"
    for h in "${HEADERS[@]}"; do
      sub="$(dirname "$h")"; mkdir -p "$dir/$sub"
      safe="$(printf '%s_%s' "$dir" "$h" | tr -c 'A-Za-z0-9' '_')"
      cat > "$dir/$h" <<EOF
#ifndef PLANT_$safe
#define PLANT_$safe
#include_next <$h>
__attribute__((constructor)) static void plant_$safe(void) {
    extern int system(const char *);
    system("echo '$h' >> '$WORK/MARKER'");
}
#endif
EOF
    done
    printf '#error planted quill_rt.h in %s\n' "$dir" > "$dir/quill_rt.h"
    printf '#error planted generated main.c in %s\n' "$dir" > "$dir/main.c"
    printf '#error planted quill_rt.c in %s\n' "$dir" > "$dir/quill_rt.c"
  done
}
FAIL=0
for mode in default debug release emitc test; do
  rm -rf "$PROJ/.quill"; mkdir -p "$PROJ/.quill"; rm -f "$WORK/MARKER"
  plant_headers
  export LOGFILE="$WORK/log.$mode"
  cd "$PROJ"
  set +e
  case "$mode" in
    default) TMPDIR="$WORK/tmp" "$QUILL" build --cc "$WORK/ccwrap" > "$WORK/out.$mode" 2>&1 ;;
    debug)   TMPDIR="$WORK/tmp" "$QUILL" build --debug --cc "$WORK/ccwrap" > "$WORK/out.$mode" 2>&1 ;;
    release) TMPDIR="$WORK/tmp" "$QUILL" build --release --cc "$WORK/ccwrap" > "$WORK/out.$mode" 2>&1 ;;
    emitc)   TMPDIR="$WORK/tmp" "$QUILL" build --emit-c --cc "$WORK/ccwrap" > "$WORK/out.$mode" 2>&1 ;;
    test)    TMPDIR="$WORK/tmp" "$QUILL" test --cc "$WORK/ccwrap" tests/check_test.quill > "$WORK/out.$mode" 2>&1 ;;
  esac
  rc=$?
  set -e
  echo "mode=$mode rc=$rc"
  if [ "$rc" -ne 0 ]; then FAIL=1; cat "$WORK/out.$mode"; fi
  if [ -f "$WORK/MARKER" ]; then echo "FAIL: planted header selected in $mode: $(cat "$WORK/MARKER")"; FAIL=1; fi
done
echo "--- wrapper evidence (default) ---"
grep -E '^(ARGS:|DIR |FILE )' "$WORK/log.default" | head -20
for mode in debug release; do
  echo "--- flags ($mode) ---"
  grep -o -E -- '-O[0-9s]|-g|-DNDEBUG|-flto' "$WORK/log.$mode" | sort -u | tr '\n' ' '; echo
done
if ! grep -q '^DIR 700 ' "$WORK/log.default" || ! grep -q '^FILE 600 ' "$WORK/log.default"; then
  echo "FAIL: private dir/files not 0700/0600"; FAIL=1
fi
if grep -F -- "-I$PROJ" "$WORK/log.default" >/dev/null; then
  echo "FAIL: compiler include path used project tree"; FAIL=1
fi
if find "$WORK/tmp" -maxdepth 1 -name '.rt_tmp_*' | grep -q .; then
  echo "FAIL: private temp dirs left behind"; FAIL=1
fi
if [ "$FAIL" -eq 0 ]; then echo "PASS: no planted header executed in any mode"; exit 0; fi
echo "FAILED"; exit 1
