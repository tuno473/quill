#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit test: output/cache symlink handling.
set -euo pipefail
QUILL="${QUILL:-$ROOT/target/release/quill}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/third/build}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/out-symlink.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
FAIL=0
mkdir -p "$WORK/outside"
printf 'VICTIM\n' > "$WORK/outside/victim"
printf 'HARDLINK VICTIM\n' > "$WORK/outside/hvictim"
printf 'EMITC VICTIM\n' > "$WORK/outside/cvictim"
mkdir -p "$WORK/proj/src"
printf 'fn main() {\n    println("ok");\n}\n' > "$WORK/proj/src/main.quill"
cd "$WORK/proj"

mkdir -p .quill; ln -s "$WORK/outside/victim" .quill/main
set +e; TMPDIR="$SCRATCH" "$QUILL" build >/dev/null 2>&1; set -e
if [ "$(cat "$WORK/outside/victim")" = VICTIM ] && file .quill/main | grep -q ELF; then echo "ok - symlinked final binary replaced, victim untouched"; else echo "FAIL - final symlink"; FAIL=1; fi

rm -rf .quill; mkdir -p .quill; ln -s "$WORK/outside/nonexistent" .quill/main
set +e; TMPDIR="$SCRATCH" "$QUILL" build >/dev/null 2>&1; set -e
if [ ! -e "$WORK/outside/nonexistent" ] && file .quill/main | grep -q ELF; then echo "ok - dangling symlink replaced without creating target"; else echo "FAIL - dangling symlink"; FAIL=1; fi

rm -rf .quill; mkdir -p .quill; ln "$WORK/outside/hvictim" .quill/main
set +e; TMPDIR="$SCRATCH" "$QUILL" build >/dev/null 2>&1; set -e
if [ "$(cat "$WORK/outside/hvictim")" = "HARDLINK VICTIM" ] && file .quill/main | grep -q ELF; then echo "ok - hardlink final binary replaced, victim untouched"; else echo "FAIL - hardlink"; FAIL=1; fi

rm -rf .quill; mkdir -p .quill; ln -s "$WORK/outside/cvictim" .quill/main.c
set +e; TMPDIR="$SCRATCH" "$QUILL" build --emit-c > "$WORK/emit.log" 2>&1; rc=$?; set -e
if [ "$rc" -ne 0 ] && [ "$(cat "$WORK/outside/cvictim")" = "EMITC VICTIM" ]; then echo "ok - --emit-c refused symlinked .quill/main.c ($(head -1 "$WORK/emit.log"))"; else echo "FAIL - --emit-c symlink"; FAIL=1; fi

# quill clean with symlinked .quill must not follow the link.
mkdir -p "$WORK/clean" "$WORK/cleanout"; printf 'KEEP\n' > "$WORK/cleanout/keep.txt"
ln -s "$WORK/cleanout" "$WORK/clean/.quill"
(cd "$WORK/clean" && "$QUILL" clean >/dev/null 2>&1) || true
if [ -f "$WORK/cleanout/keep.txt" ]; then echo "ok - quill clean did not follow symlinked .quill"; else echo "FAIL - clean followed symlink"; FAIL=1; fi

# Deterministic link -o symlink: a --cc wrapper plants it just before exec.
export REAL_CC="$(command -v cc)"
export SYMLINK_TARGET="$WORK/outside/linkvictim"
printf 'LINK VICTIM\n' > "$SYMLINK_TARGET"
export PLANT_LOG="$WORK/plant.log"
cat > "$WORK/plantwrap" <<'EOF'
#!/usr/bin/env bash
out=""; prev=""
for a in "$@"; do
  if [ "$prev" = "-o" ]; then out="$a"; fi
  prev="$a"
done
case "$out" in
  */.quill/.*.tmp.*)
    ln -sfn "$SYMLINK_TARGET" "$out"
    printf 'planted %s\n' "$out" >> "$PLANT_LOG" ;;
esac
exec "$REAL_CC" "$@"
EOF
chmod +x "$WORK/plantwrap"
rm -rf .quill; mkdir -p .quill
set +e; TMPDIR="$SCRATCH" "$QUILL" build --cc "$WORK/plantwrap" > "$WORK/plantbuild.log" 2>&1; rc=$?; set -e
if [ "$rc" -eq 0 ] && [ -s "$PLANT_LOG" ] && [ "$(cat "$SYMLINK_TARGET")" = "LINK VICTIM" ] && file .quill/main | grep -q ELF; then
  echo "ok - pre-existing -o temp symlink is unlinked by gcc/clang; victim untouched ($(cat "$PLANT_LOG"))"
else
  echo "FAIL - link -o symlink handling rc=$rc"; cat "$WORK/plantbuild.log" "$PLANT_LOG" 2>/dev/null; FAIL=1
fi

if [ "$FAIL" -eq 0 ]; then echo "PASS: output symlink tests"; exit 0; fi
echo "FAILED"; exit 1
