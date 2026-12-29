#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit test: private temp dir hardening edge cases (umask, TMPDIR
# symlink/missing/relative, concurrent builds, SIGKILL cleanup).
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/tmp-edges.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
export REAL_CC="$(command -v cc)"
cat > "$WORK/ccwrap" <<'EOF'
#!/usr/bin/env bash
for a in "$@"; do
  case "$a" in -I*) d="${a#-I}"
    if [ -d "$d" ]; then
      printf 'DIR %s\n' "$(stat -c %a "$d")" >> "$LOGFILE"
      find "$d" -maxdepth 1 -type f -printf 'FILE %m %f\n' 2>/dev/null | sort >> "$LOGFILE"
    fi ;;
  esac
done
exec "$REAL_CC" "$@"
EOF
chmod +x "$WORK/ccwrap"
mkdir -p "$WORK/p/src" "$WORK/tmp"
printf 'fn main() {\n    println("ok");\n}\n' > "$WORK/p/src/main.quill"
for um in 0000 0777; do
  export LOGFILE="$WORK/log.$um"; rm -f "$LOGFILE"; : > "$LOGFILE"; chmod 666 "$LOGFILE"
  BLOG="$WORK/build.$um.log"; : > "$BLOG"; chmod 666 "$BLOG"
  set +e
  (cd "$WORK/p" && umask "$um" && TMPDIR="$WORK/tmp" "$QUILL" build --cc "$WORK/ccwrap" > "$BLOG" 2>&1)
  rc=$?
  set -e
  echo "umask=$um rc=$rc modes: $(grep -E '^(DIR|FILE)' "$LOGFILE" | sort -u | tr '\n' ';')"
  if [ "$rc" -ne 0 ]; then echo "  build error: $(head -3 "$BLOG" | tr '\n' ' ')"; fi
done

mkdir -p "$WORK/realtmp"
ln -s "$WORK/realtmp" "$WORK/linktmp"
(cd "$WORK/p" && TMPDIR="$WORK/linktmp" "$QUILL" build >/dev/null)
echo "TMPDIR-symlink build ok; leftovers=$(find "$WORK/realtmp" -maxdepth 1 -name '.rt_tmp_*' | wc -l)"

set +e
(cd "$WORK/p" && TMPDIR="$WORK/missing" "$QUILL" build > "$WORK/missing.log" 2>&1); rc=$?
set -e
echo "TMPDIR-missing rc=$rc: $(head -1 "$WORK/missing.log")"

mkdir -p "$WORK/rel/src" "$WORK/rel/-evil"
printf 'fn main() {\n    println("ok");\n}\n' > "$WORK/rel/src/main.quill"
set +e
(cd "$WORK/rel" && TMPDIR=-evil "$QUILL" build > "$WORK/rel.log" 2>&1); rc=$?
set -e
echo "TMPDIR=-evil rc=$rc: $(tr '\n' ' ' < "$WORK/rel.log" | cut -c1-140)"
echo "relative TMPDIR leftovers=$(find "$WORK/rel/-evil" -maxdepth 1 -name '.rt_tmp_*' | wc -l)"

mkdir -p "$WORK/shared"
for i in 1 2 3 4; do
  mkdir -p "$WORK/c$i/src"
  printf 'fn main() {\n    println("ok");\n}\n' > "$WORK/c$i/src/main.quill"
  (cd "$WORK/c$i" && TMPDIR="$WORK/shared" "$QUILL" build > "$WORK/c$i.log" 2>&1; echo $? > "$WORK/c$i.rc") &
done
wait
echo "concurrent rcs=$(cat "$WORK"/c?.rc | tr '\n' ' ') shared-leftovers=$(find "$WORK/shared" -maxdepth 1 -name '.rt_tmp_*' | wc -l)"

mkdir -p "$WORK/kill/src" "$WORK/killtmp"
printf 'fn main() {\n    println("ok");\n}\n' > "$WORK/kill/src/main.quill"
export SLEEP_PID="$WORK/slow.pid"
cat > "$WORK/slowcc" <<'EOF'
#!/usr/bin/env bash
if [ ! -e "$SLEEP_PID" ]; then
  printf '%s\n' "$$" > "$SLEEP_PID"
  exec sleep 30
fi
exec "$REAL_CC" "$@"
EOF
chmod +x "$WORK/slowcc"
(cd "$WORK/kill" && exec env TMPDIR="$WORK/killtmp" "$QUILL" build --cc "$WORK/slowcc" > "$WORK/kill.log" 2>&1) &
QPID=$!
for _ in $(seq 1 100); do [ -s "$SLEEP_PID" ] && break; sleep 0.05; done
if [ -s "$SLEEP_PID" ]; then
  kill -9 "$QPID" 2>/dev/null || true
  kill -9 "$(cat "$SLEEP_PID")" 2>/dev/null || true
  wait "$QPID" 2>/dev/null || true
  LEFT="$(find "$WORK/killtmp" -maxdepth 1 -name '.rt_tmp_*' | head -1)"
  echo "SIGKILL leftover=${LEFT:-none}"
  if [ -n "$LEFT" ]; then
    echo "SIGKILL leftover mode=$(stat -c %a "$LEFT") files=$(find "$LEFT" -maxdepth 1 -type f -printf '%m:%f ' | sort)"
  fi
else
  kill "$QPID" 2>/dev/null || true; wait "$QPID" 2>/dev/null || true
  echo "SIGKILL test did not reach slow wrapper"
fi
echo "DONE"
