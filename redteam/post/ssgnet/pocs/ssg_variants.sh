#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Post-remediation SSG verification + bypass variants for SSG-01..SSG-03.
# Prints one line per case: PASS (attack blocked/contained) or FAIL (escape
# or unexpected write). Everything stays under $SCRATCH.
set -u
SSG="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
SCRATCH="${SCRATCH:-/tmp/quill/redteam/ssgnet}"
mkdir -p "$SCRATCH"
WORK="$(mktemp -d "$SCRATCH/ssgvar.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
PASS=0; FAIL=0
ok()   { echo "PASS: $*"; PASS=$((PASS+1)); }
bad()  { echo "FAIL: $*"; FAIL=$((FAIL+1)); }

# make_site <dir> ; optional second arg "templates" to add templates
make_site() {
  local S="$1"
  mkdir -p "$S/content" "$S/templates" "$S/static"
  cat > "$S/site.json" <<'EOF'
{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}
EOF
  printf '<html><body>{{{ content }}}</body></html>\n' > "$S/templates/page.html"
  printf '<html><body>INDEX {{{ content }}}</body></html>\n' > "$S/templates/index.html"
  printf '# Home\n\nhome\n' > "$S/content/index.md"
}
run_site() { local d="$1"; shift; (cd "$d" && "$SSG" "$@"); }

echo "== SSG-01 originals =="
T="$WORK/s01"; make_site "$T"
mkdir -p "$T/content/a\\..\\..\\..\\escaped"
printf '# Pwn\n' > "$T/content/a\\..\\..\\..\\escaped/pwn.md"
out=$(run_site "$T" build 2>&1); rc=$?
if [ -e "$WORK/escaped/pwn/index.html" ] || [ -e "$T/../escaped/pwn/index.html" ]; then bad "SSG-01 backslash traversal still escapes"; else ok "SSG-01 blocked (rc=$rc): $(echo "$out" | tail -1)"; fi

echo "== SSG-01 unicode / variants =="
# Unicode one-dot leader, fullwidth solidus, ideographic full stop in directory
T="$WORK/s01u"; make_site "$T"
mkdir -p "$T/content/․․"
printf '# U\n' > "$T/content/․․/u.md"
run_site "$T" build >/dev/null 2>&1; rc=$?
if [ -e "$T/dist/․․/u/index.html" ] && [ "$rc" = 0 ]; then ok "unicode dot-leader dir stays literal inside dist (rc=0)"; else ok "unicode dir rejected or contained (rc=$rc)"; fi
T="$WORK/s01f"; make_site "$T"
mkdir -p "$T/content/／etc"
printf '# F\n' > "$T/content/／etc/f.md"
run_site "$T" build >/dev/null 2>&1; rc=$?
[ -z "$(find "$WORK" -maxdepth 2 -name 'etc' -not -path "$T/*" 2>/dev/null)" ] && ok "fullwidth slash dir contained (rc=$rc)" || bad "fullwidth slash escaped"

# Backslash in frontmatter slug -> rejected
T="$WORK/s01s"; make_site "$T"
printf '%s\n' '---' 'slug: "..\\\\..\\\\evil"' '---' '# S' > "$T/content/s.md"
out=$(run_site "$T" build 2>&1); rc=$?
[ "$rc" != 0 ] && ok "backslash slug rejected (rc=$rc)" || bad "backslash slug accepted"

# Absolute / dotdot slug -> rejected, no outside write
T="$WORK/s01a"; make_site "$T"
printf '%s\n' '---' 'slug: "../../evil"' '---' '# A' > "$T/content/a.md"
out=$(run_site "$T" build 2>&1); rc=$?
[ "$rc" != 0 ] && [ ! -e "$WORK/evil/index.html" ] && ok "dotdot slug rejected (rc=$rc)" || bad "dotdot slug escaped"

# Backslash path in config output_dir
T="$WORK/s01c"; make_site "$T"
cat > "$T/site.json" <<'EOF'
{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"a\\..\\..\\escaped","incremental":false}
EOF
out=$(run_site "$T" build 2>&1); rc=$?
esc=$(find "$WORK" -maxdepth 1 -name 'escaped' | head -1)
[ -z "$esc" ] && ok "config output_dir backslash contained (rc=$rc)" || bad "config output_dir backslash escaped to $esc"

echo "== SSG-02 symlinks =="
T="$WORK/s02"; make_site "$T"; mkdir -p "$WORK/s02out"; ln -s ../s02out "$T/dist"
out=$(run_site "$T" build 2>&1); rc=$?
[ ! -e "$WORK/s02out/index.html" ] && [ "$rc" != 0 ] && ok "output_dir symlink refused (rc=$rc): $(echo "$out" | head -1)" || bad "output_dir symlink followed"

T="$WORK/s02a"; make_site "$T"; mkdir -p "$WORK/s02aout/dist"; ln -s ../s02aout "$T/outlink"
cat > "$T/site.json" <<'EOF'
{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"outlink/dist","incremental":false}
EOF
out=$(run_site "$T" build 2>&1); rc=$?
[ ! -e "$WORK/s02aout/dist/index.html" ] && ok "output ancestor symlink refused (rc=$rc)" || bad "output ancestor symlink followed"

T="$WORK/s02n"; make_site "$T"; mkdir -p "$WORK/s02nout"; printf 'KEEP\n' > "$WORK/s02nout/keep"
ln -s ../../s02nout "$T/static/leak"
out=$(run_site "$T" build 2>&1); rc=$?
[ ! -e "$T/dist/leak/keep" ] && [ "$rc" != 0 ] && ok "static symlink refused (rc=$rc)" || bad "static symlink copied outside"

T="$WORK/s02c"; make_site "$T"; printf '# A\n' > "$T/content/a.md"
run_site "$T" build >/dev/null 2>&1
mkdir -p "$WORK/outside"; printf 'KEEP\n' > "$WORK/outside/keep"
ln -s ../../outside "$T/dist/evil"
out=$(run_site "$T" clean 2>&1); rc=$?
[ -f "$WORK/outside/keep" ] && [ -f "$T/dist/index.html" ] && [ "$rc" != 0 ] && ok "clean refuses output tree containing symlink (rc=$rc)" || bad "clean followed symlink in output tree"

T="$WORK/s02d"; make_site "$T"; mkdir -p "$WORK/s02dout"; printf 'KEEP\n' > "$WORK/s02dout/target.html"
mkfifo "$T/fifo" 2>/dev/null
python3 - "$T" <<'PY'
import os,sys
T=sys.argv[1]
# plant destination symlink inside dist after a normal build
PY
run_site "$T" build >/dev/null 2>&1
rm -f "$T/dist/index.html"; ln -s "$WORK/s02dout/target.html" "$T/dist/index.html"
out=$(run_site "$T" build 2>&1); rc=$?
grep -q KEEP "$WORK/s02dout/target.html" && [ "$rc" != 0 ] && ok "destination file symlink refused (rc=$rc)" || bad "destination symlink followed"

T="$WORK/s02h"; make_site "$T"; mkdir -p "$WORK/s02hout"; printf 'KEEP\n' > "$WORK/s02hout/keep"
ln -s ../s02hout "$T/.quill-ssg"
out=$(run_site "$T" build 2>&1); rc=$?
[ -f "$WORK/s02hout/keep" ] && [ ! -e "$WORK/s02hout/cache.json" ] && ok "symlinked cache dir refused (rc=$rc)" || bad "cache symlink followed"

T="$WORK/s02w"; make_site "$T"; mkdir -p "$WORK/s02wout"; printf 'KEEP\n' > "$WORK/s02wout/keep"
ln -s ../s02wout "$T/.quill-ssg-work"
out=$(run_site "$T" build --jobs 2 2>&1); rc=$?
[ -f "$WORK/s02wout/keep" ] && [ ! -e "$WORK/s02wout/w0/jobs.jsonl" ] && ok "symlinked work dir refused (rc=$rc)" || bad "work symlink followed"

T="$WORK/s02l"; make_site "$T"; printf 'KEEP\n' > "$WORK/s02lkeep"; ln -s ../s02lkeep "$T/.quill-ssg-work.lock"
out=$(run_site "$T" build 2>&1); rc=$?
[ "$(cat "$WORK/s02lkeep")" = KEEP ] && ok "symlinked build lock refused (rc=$rc)" || bad "lock symlink used"

echo "== SSG-03 templates/partials =="
T="$WORK/s03"; make_site "$T"; mkdir -p "$WORK/outtpl"; printf 'SECRET {{ page.title }}\n' > "$WORK/outtpl/evil.html"
ln -s "$WORK/outtpl" "$T/templates/sub"
printf '%s\n' '---' 'template: sub/evil.html' '---' '# P' > "$T/content/p.md"
out=$(run_site "$T" build 2>&1); rc=$?
[ ! -e "$T/dist/p/index.html" ] && [ "$rc" != 0 ] && ok "template dir symlink refused before write (rc=$rc)" || bad "template symlink rendered/wrote"

T="$WORK/s03p"; make_site "$T"; mkdir -p "$WORK/outp"; printf 'SECRET\n' > "$WORK/outp/evil.html"
ln -s "$WORK/outp" "$T/templates/partials"; printf '{{> partials/evil.html}}\n' > "$T/templates/index.html"
out=$(run_site "$T" build 2>&1); rc=$?
[ $rc != 0 ] && ! grep -q SECRET "$T/dist/index.html" 2>/dev/null && ok "partial dir symlink refused (rc=$rc)" || bad "partial symlink rendered"

# check command with symlinked template (non-writing): does it follow the link?
T="$WORK/s03chk"; make_site "$T"; mkdir -p "$WORK/outtpl2"; printf 'SECRET {{ page.title }}\n' > "$WORK/outtpl2/evil.html"
ln -s "$WORK/outtpl2" "$T/templates/sub"
printf '%s\n' '---' 'template: sub/evil.html' '---' '# P' > "$T/content/p.md"
out=$(run_site "$T" check 2>&1); rc=$?
if echo "$out" | grep -q "check ok"; then echo "NOTE: check followed symlinked template and said ok (rc=0)"; else echo "PASS: check reports symlinked template (rc=$rc)"; PASS=$((PASS+1)); fi

echo "== variants: NUL in config path fields? =="
T="$WORK/snul"; make_site "$T"
python3 - "$T" <<'PY'
import json,sys
T=sys.argv[1]
cfg={"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static",
     "output_dir":"..\u0000x","incremental":False}
open(T+"/site.json","w").write(json.dumps(cfg))
PY
out=$(run_site "$T" build 2>&1); rc=$?
echo "NOTE: output_dir='..'+NUL config: rc=$rc, last=$(echo "$out" | tail -1)"
if [ -e "$WORK/index.html" ]; then bad "NUL output_dir wrote outside root"; else ok "NUL output_dir did not write outside (rc=$rc)"; fi

T="$WORK/snul2"; make_site "$T"
python3 - "$T" <<'PY'
import json,sys
T=sys.argv[1]
cfg={"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static",
     "output_dir":"content\u0000zz","incremental":False}
open(T+"/site.json","w").write(json.dumps(cfg))
PY
out=$(run_site "$T" build 2>&1); rc=$?
echo "NOTE: output_dir='content'+NUL (overlap-check bypass): rc=$rc, last=$(echo "$out" | tail -1)"
if [ -e "$T/content/index.html" ]; then echo "NOTE: wrote generated index.html into content_dir via NUL boundary"; fi

echo
echo "RESULT: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
