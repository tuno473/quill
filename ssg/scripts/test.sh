#!/usr/bin/env bash
# Integration / regression / limits test suite for quill-ssg.
# Usage: ssg/scripts/test.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
QUILL="$ROOT/target/release/quill"
BIN="$ROOT/ssg/src/.quill/main"
TMPBASE="${TMPDIR:-/tmp/quill}"
mkdir -p "$TMPBASE"
WORK="$(mktemp -d "$TMPBASE/ssg-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
fail() { echo "FAIL: $*" >&2; FAIL=$((FAIL+1)); }
pass() { echo "ok - $*"; PASS=$((PASS+1)); }

check_rc() {
    # check_rc NAME EXPECTED_RC -- command...
    local name="$1" want="$2"; shift 2
    set +e
    "$@" >"$WORK/last.out" 2>&1
    local got=$?
    set -e
    if [ "$got" -eq "$want" ]; then pass "$name (rc=$got)"; else fail "$name: expected rc=$want, got $got"; sed -n '1,40p' "$WORK/last.out" >&2; fi
}

check_grep() {
    # check_grep NAME FILE PATTERN
    local name="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file"; then pass "$name"; else fail "$name: pattern not found: $pat"; fi
}

check_not_grep() {
    local name="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file"; then fail "$name: unexpected pattern: $pat"; else pass "$name"; fi
}

check_file() {
    local name="$1" file="$2"
    if [ -f "$file" ]; then pass "$name"; else fail "$name: missing file $file"; fi
}

check_no_file() {
    local name="$1" file="$2"
    if [ -e "$file" ]; then fail "$name: unexpected path $file"; else pass "$name"; fi
}

copy_fixture() {
    # copy_fixture SRC DST : copy without generated artifacts
    rm -rf "$2"
    cp -R "$1" "$2"
    rm -rf "$2/dist" "$2/dist-alt" "$2/.quill-ssg" "$2/.quill-ssg-work"
}

build_bin() {
    if [ ! -x "$QUILL" ]; then echo "quill binary not found at $QUILL" >&2; exit 1; fi
    (cd "$ROOT" && "$QUILL" build ssg/src/main.quill >/dev/null)
}

run_in() {
    # run_in DIR args... : run the ssg binary with cwd=DIR, output to $WORK/last.out
    local dir="$1"; shift
    (cd "$dir" && "$BIN" "$@") >"$WORK/last.out" 2>&1
}

echo "== build binary =="
build_bin
pass "compiled ssg/src/main.quill"

# ---------------------------------------------------------------------------
echo "== unit self-tests (Quill) =="
check_rc "selftest" 0 bash -c "cd '$ROOT' && '$QUILL' test ssg/src/selftest.quill"
check_grep "selftest reports 11 tests" "$WORK/last.out" "11 tests"

# ---------------------------------------------------------------------------
echo "== basic fixture =="
BASIC="$WORK/basic"
copy_fixture "$ROOT/ssg/examples/basic" "$BASIC"
check_rc "basic build" 0 bash -c "cd '$BASIC' && '$BIN' build --config site.json"
check_grep "basic summary" "$WORK/last.out" "build ok: 6 pages, 4 indexes, 0 unchanged, 2 assets, 0 removed, 1 drafts skipped (0 errors, 0 warnings"
for f in index.html about/index.html blog/index.html blog/first-post/index.html blog/second-post/index.html docs/index.html docs/guide/index.html notes/index.html notes/note-one/index.html notes/note-two/index.html robots.txt style.css; do
    check_file "basic output $f" "$BASIC/dist/$f"
done
check_no_file "draft not published" "$BASIC/dist/blog/draft-note/index.html"
check_grep "nav automatic" "$BASIC/dist/index.html" '<a href="/blog/">Blog</a>'
check_grep "section_titles override" "$BASIC/dist/index.html" '<a href="/docs/">Docs</a>'
check_grep "index lists child pages" "$BASIC/dist/index.html" '<a href="/about/">About</a>'
check_grep "markdown strong" "$BASIC/dist/about/index.html" '<strong>templates</strong>'
check_grep "markdown table" "$BASIC/dist/blog/first-post/index.html" '<table>'
check_grep "markdown fence language" "$BASIC/dist/blog/second-post/index.html" '<pre><code class="language-quill">'
check_grep "unicode preserved" "$BASIC/dist/blog/second-post/index.html" 'ñandú, café — 日本語'
check_grep "fenced code escaped" "$BASIC/dist/blog/second-post/index.html" 'return &quot;Hello, &quot; + name;'
check_grep "tags rendered" "$BASIC/dist/blog/second-post/index.html" '<li>markdown</li>'
check_grep "inline html escaped" "$BASIC/dist/docs/guide/index.html" '&lt;b&gt;raw HTML&lt;/b&gt;'
check_grep "raw html block passthrough" "$BASIC/dist/docs/guide/index.html" '<div class="raw-block">Raw HTML block passes through</div>'
check_grep "blockquote" "$BASIC/dist/docs/guide/index.html" '<blockquote>'
check_grep "link title attr" "$BASIC/dist/blog/second-post/index.html" 'href="https://example.com" title="Example title"'
check_grep "autolink" "$BASIC/dist/blog/second-post/index.html" '<a href="https://quill.example">https://quill.example</a>'
check_grep "ordered list" "$BASIC/dist/blog/second-post/index.html" '<ol>'

# check command does not write
rm -rf "$BASIC/dist"
check_rc "check on basic" 0 bash -c "cd '$BASIC' && '$BIN' check --config site.json"
check_no_file "check does not create dist" "$BASIC/dist"

# ---------------------------------------------------------------------------
echo "== determinism jobs=1 vs jobs=4 =="
J1="$WORK/j1"; J4="$WORK/j4"
copy_fixture "$ROOT/ssg/examples/basic" "$J1"
copy_fixture "$ROOT/ssg/examples/basic" "$J4"
check_rc "build jobs=1" 0 bash -c "cd '$J1' && '$BIN' build --config site.json --jobs 1 --no-incremental"
check_rc "build jobs=4" 0 bash -c "cd '$J4' && '$BIN' build --config site.json --jobs 4 --no-incremental"
if diff -r "$J1/dist" "$J4/dist" >"$WORK/diff.out" 2>&1; then pass "jobs=1 and jobs=4 outputs identical"; else fail "jobs=1 vs jobs=4 differ"; cat "$WORK/diff.out" >&2; fi
check_no_file "no-incremental does not write cache" "$J1/.quill-ssg/cache.json"
check_no_file "work dir cleaned up" "$J1/.quill-ssg-work"

# incremental result must equal a fresh full build
check_rc "incremental rebuild on fresh copy" 0 bash -c "cd '$J1' && '$BIN' build --config site.json"
check_rc "incremental rebuild again" 0 bash -c "cd '$J1' && '$BIN' build --config site.json"
check_grep "second rebuild has 0 pages and 6 unchanged" "$WORK/last.out" "0 pages, 4 indexes, 6 unchanged"
if diff -r "$J1/dist" "$J4/dist" >"$WORK/diff2.out" 2>&1; then pass "incremental output identical to full build"; else fail "incremental output differs from full build"; cat "$WORK/diff2.out" >&2; fi

# concurrent builds of the same project must serialize, not share work dirs
# Names must not collide with exported CI variables such as CC (C compiler).
CONC_DIR="$WORK/conc"; CONC_REF="$WORK/conc-ref"
copy_fixture "$ROOT/ssg/examples/basic" "$CONC_DIR"
copy_fixture "$ROOT/ssg/examples/basic" "$CONC_REF"
check_rc "concurrent reference build" 0 bash -c "cd '$CONC_REF' && '$BIN' build --config site.json --jobs 4 --no-incremental"
set +e
(cd "$CONC_DIR" && "$BIN" build --config site.json --jobs 4 --no-incremental >"$WORK/conc1.out" 2>&1) & CP1=$!
(cd "$CONC_DIR" && "$BIN" build --config site.json --jobs 4 --no-incremental >"$WORK/conc2.out" 2>&1) & CP2=$!
wait "$CP1"; CR1=$?
wait "$CP2"; CR2=$?
set -e
if [ "$CR1" -eq 0 ] && [ "$CR2" -eq 0 ]; then pass "concurrent builds both succeed (rc=0,0)"; else fail "concurrent builds: rcs=$CR1,$CR2"; cat "$WORK/conc1.out" "$WORK/conc2.out" >&2; fi
check_no_file "build lock cleaned up" "$CONC_DIR/.quill-ssg-work.lock"
check_no_file "concurrent build work dir cleaned up" "$CONC_DIR/.quill-ssg-work"
if diff -r "$CONC_REF/dist" "$CONC_DIR/dist" >"$WORK/concdiff.out" 2>&1; then pass "concurrent build output identical to single build"; else fail "concurrent build output differs"; cat "$WORK/concdiff.out" >&2; fi

# ---------------------------------------------------------------------------
echo "== incremental / drafts / templates / cache =="
B2="$WORK/inc"
copy_fixture "$ROOT/ssg/examples/basic" "$B2"
check_rc "initial build" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_rc "drafts build" 0 bash -c "cd '$B2' && '$BIN' build --config site.json --drafts"
check_grep "drafts summary" "$WORK/last.out" "7 pages, 4 indexes, 0 unchanged"
check_file "draft published with --drafts" "$B2/dist/blog/draft-note/index.html"
check_grep "draft listed in blog index" "$B2/dist/blog/index.html" 'href="/blog/draft-note/"'
check_rc "build without drafts removes draft" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "draft removal counted" "$WORK/last.out" "1 removed, 1 drafts skipped"
check_no_file "draft output removed" "$B2/dist/blog/draft-note/index.html"
check_no_file "empty draft dir pruned" "$B2/dist/blog/draft-note"
check_rc "unchanged rebuild" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "unchanged counts" "$WORK/last.out" "0 pages, 4 indexes, 6 unchanged"

printf '\nExtra line for incremental.\n' >> "$B2/content/about.md"
check_rc "edit one doc" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "only edited doc rebuilt" "$WORK/last.out" "1 pages, 4 indexes, 5 unchanged"
check_grep "edited content present" "$B2/dist/about/index.html" "Extra line for incremental"
check_rc "unchanged after edit" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "rebuild after edit unchanged" "$WORK/last.out" "0 pages, 4 indexes, 6 unchanged"

printf '\n<!-- template cache bust -->' >> "$B2/templates/partials/footer.html"
check_rc "template change invalidates all" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "all pages rebuilt on template change" "$WORK/last.out" "6 pages, 4 indexes, 0 unchanged"
check_grep "template output changed" "$B2/dist/index.html" "template cache bust"

# config change invalidates all (title)
sed -i 's/"Quill Notes"/"Quill Notes Renamed"/' "$B2/site.json"
check_rc "config change invalidates all" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "all pages rebuilt on config change" "$WORK/last.out" "6 pages, 4 indexes, 0 unchanged"
check_grep "new title in output" "$B2/dist/index.html" "Quill Notes Renamed"

# corrupt cache: warning, build still succeeds, strict fails
printf 'not json' > "$B2/.quill-ssg/cache.json"
check_rc "corrupt cache builds" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_grep "corrupt cache warning W202" "$WORK/last.out" "warning\[W202\]"
printf 'not json' > "$B2/.quill-ssg/cache.json"
check_rc "corrupt cache strict fails" 1 bash -c "cd '$B2' && '$BIN' build --config site.json --strict"
check_grep "strict fails on W202" "$WORK/last.out" "warning\[W202\]"
check_rc "rebuild repairs cache" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_rc "clean rebuild after repair" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"

# quiet mode: errors only, summary still printed
check_rc "quiet build" 0 bash -c "cd '$B2' && '$BIN' build --config site.json --quiet"
check_grep "quiet keeps summary" "$WORK/last.out" "build ok:"

# stray file removed only with --clean
mkdir -p "$B2/dist"
printf 'stray' > "$B2/dist/stray.txt"
check_rc "build keeps unknown stray file" 0 bash -c "cd '$B2' && '$BIN' build --config site.json"
check_file "stray kept without --clean" "$B2/dist/stray.txt"
check_rc "build --clean removes stray" 0 bash -c "cd '$B2' && '$BIN' build --config site.json --clean"
check_no_file "stray gone after --clean" "$B2/dist/stray.txt"

# ---------------------------------------------------------------------------
echo "== problem fixture diagnostics =="
PR="$WORK/problems"
copy_fixture "$ROOT/ssg/examples/problems" "$PR"
check_rc "problems check fails" 1 bash -c "cd '$PR' && '$BIN' check --config site.json"
for code in E201 E202 E204 E205 E206 E208 E209; do
    check_grep "check reports $code" "$WORK/last.out" "error\[$code\]"
done
check_grep "diagnostic file:line format" "$WORK/last.out" "content/unclosed.md:1:"
check_grep "check summary counts errors" "$WORK/last.out" "check failed:"
check_rc "problems build fails" 1 bash -c "cd '$PR' && '$BIN' build --config site.json"
for code in E201 E202 E204 E205 E206 E208 E209; do
    check_grep "build reports $code" "$WORK/last.out" "error\[$code\]"
done
check_grep "build summary counts errors" "$WORK/last.out" "build failed:"
# Any error diagnostic aborts the build before writing or copying outputs.
check_no_file "no output written when build has errors (good)" "$PR/dist/good/index.html"
check_no_file "no output written when build has errors (tagged)" "$PR/dist/tagged/index.html"
check_no_file "no output written when build has errors (same)" "$PR/dist/same/index.html"
check_no_file "no root index written when build has errors" "$PR/dist/index.html"
check_no_file "bad draft not generated" "$PR/dist/baddraft/index.html"
check_no_file "bad slug not generated" "$PR/dist/badslug/index.html"
check_no_file "unclosed frontmatter not generated" "$PR/dist/unclosed/index.html"
check_no_file "template error doc not generated" "$PR/dist/broken-tpl/index.html"
check_no_file "missing template doc not generated" "$PR/dist/missing-tpl/index.html"
check_no_file "unclosed fence doc not generated" "$PR/dist/unclosed-fence/index.html"
check_rc "cache not written when build fails" 1 bash -c "cd '$PR' && '$BIN' build --config site.json"
check_no_file "no cache after failed build" "$PR/.quill-ssg/cache.json"
check_rc "problems strict fails" 1 bash -c "cd '$PR' && '$BIN' check --config site.json --strict"

# ---------------------------------------------------------------------------
echo "== CLI / config safety =="
S="$WORK/safety"
copy_fixture "$ROOT/ssg/examples/basic" "$S"
check_rc "version" 0 bash -c "cd '$S' && '$BIN' version"
check_grep "version string" "$WORK/last.out" "quill-ssg"
check_rc "--version" 0 bash -c "cd '$S' && '$BIN' --version"
check_grep "--version string" "$WORK/last.out" "quill-ssg"
check_rc "help" 0 bash -c "cd '$S' && '$BIN' help"
check_grep "help usage" "$WORK/last.out" "USAGE:"
check_rc "no args shows help" 0 bash -c "cd '$S' && '$BIN'"
check_grep "no args usage" "$WORK/last.out" "USAGE:"
check_rc "unknown command" 2 bash -c "cd '$S' && '$BIN' frobnicate"
check_rc "unknown flag" 2 bash -c "cd '$S' && '$BIN' build --config site.json --bogus"
check_rc "jobs 0" 2 bash -c "cd '$S' && '$BIN' build --config site.json --jobs 0"
check_rc "jobs 9" 2 bash -c "cd '$S' && '$BIN' build --config site.json --jobs 9"
check_rc "jobs non numeric" 2 bash -c "cd '$S' && '$BIN' build --config site.json --jobs x"
check_rc "missing value --config" 2 bash -c "cd '$S' && '$BIN' build --config"
check_rc "missing config file" 2 bash -c "cd '$S' && '$BIN' build --config nope.json"
check_rc "out traversal" 2 bash -c "cd '$S' && '$BIN' build --config site.json --out ../evil"
check_rc "out overlaps content" 2 bash -c "cd '$S' && '$BIN' build --config site.json --out content"
check_rc "out overlaps templates" 2 bash -c "cd '$S' && '$BIN' build --config site.json --out templates"
check_rc "out overlaps static" 2 bash -c "cd '$S' && '$BIN' build --config site.json --out static"
check_rc "out dot" 2 bash -c "cd '$S' && '$BIN' build --config site.json --out ."
check_rc "out absolute" 2 bash -c "cd '$S' && '$BIN' build --config site.json --out /tmp/abs"
check_rc "clean refuses dot" 2 bash -c "cd '$S' && '$BIN' clean --config site.json --out ."
check_rc "clean refuses traversal" 2 bash -c "cd '$S' && '$BIN' clean --config site.json --out ../evil"
check_rc "clean refuses absolute" 2 bash -c "cd '$S' && '$BIN' clean --config site.json --out /tmp/abs"
check_file "content intact after refusals" "$S/content/about.md"
check_file "config intact after refusals" "$S/site.json"

printf '{ bad json' > "$S/bad.json"
check_rc "malformed config JSON" 2 bash -c "cd '$S' && '$BIN' build --config bad.json"
printf '{}' > "$S/minimal-bad.json"
check_rc "config missing title" 2 bash -c "cd '$S' && '$BIN' build --config minimal-bad.json"
printf '{"title":"X","jobs":99}' > "$S/bad-jobs.json"
check_rc "config jobs out of range" 2 bash -c "cd '$S' && '$BIN' build --config bad-jobs.json"
printf '{"title":"X","output_dir":"content"}' > "$S/bad-out.json"
check_rc "config output overlaps content" 2 bash -c "cd '$S' && '$BIN' build --config bad-out.json"
printf '%s' '{"title":"X","default_template":"../outside.html"}' > "$S/bad-tpl-default.json"
check_rc "config default_template traversal" 2 bash -c "cd '$S' && '$BIN' build --config bad-tpl-default.json"
check_grep "config default_template traversal message" "$WORK/last.out" "default_template"
printf '%s' '{"title":"X","index_template":"../outside.html"}' > "$S/bad-tpl-index.json"
check_rc "config index_template traversal" 2 bash -c "cd '$S' && '$BIN' build --config bad-tpl-index.json"
check_grep "config index_template traversal message" "$WORK/last.out" "index_template"
printf '%s' '{"title":"X","index_template":"/abs.html"}' > "$S/bad-tpl-abs.json"
check_rc "config index_template absolute" 2 bash -c "cd '$S' && '$BIN' build --config bad-tpl-abs.json"
printf '%s' '{"title":"X","default_template":"sub\\page.html"}' > "$S/bad-tpl-backslash.json"
check_rc "config default_template backslash" 2 bash -c "cd '$S' && '$BIN' build --config bad-tpl-backslash.json"
rm -f "$S/bad.json" "$S/minimal-bad.json" "$S/bad-jobs.json" "$S/bad-out.json" "$S/bad-tpl-default.json" "$S/bad-tpl-index.json" "$S/bad-tpl-abs.json" "$S/bad-tpl-backslash.json"

# default config path site.json when no --config
check_rc "default config path" 0 bash -c "cd '$S' && '$BIN' build"
check_file "default build output" "$S/dist/index.html"

# --out alternative dir; normal dist preserved
check_rc "build --out alt" 0 bash -c "cd '$S' && '$BIN' build --config site.json --out dist-alt"
check_file "alt output" "$S/dist-alt/index.html"
check_file "original dist still exists" "$S/dist/index.html"
check_rc "clean --out alt" 0 bash -c "cd '$S' && '$BIN' clean --config site.json --out dist-alt"
check_no_file "alt dir removed" "$S/dist-alt"
check_file "original dist untouched by clean --out" "$S/dist/index.html"
check_rc "clean default" 0 bash -c "cd '$S' && '$BIN' clean --config site.json"
check_no_file "dist removed by clean" "$S/dist"
check_rc "clean when already clean" 0 bash -c "cd '$S' && '$BIN' clean --config site.json"

# a symlinked output path must be refused before any deletion; target untouched
T="$WORK/symlink-target"
mkdir -p "$T"
printf 'keep me\n' > "$T/keep.txt"
ln -s "$T" "$S/dist"
check_rc "clean symlinked output refused" 2 bash -c "cd '$S' && '$BIN' clean --config site.json"
check_grep "clean symlinked output message" "$WORK/last.out" "symbolic link is not allowed"
check_file "symlink target preserved by clean" "$T/keep.txt"
if [ -L "$S/dist" ]; then pass "symlinked output link itself not deleted"; else fail "symlinked output link was deleted"; fi
rm -f "$S/dist"

# empty site: warning W201, strict fails
E="$WORK/empty"
mkdir -p "$E/content" "$E/templates"
cp "$ROOT/ssg/examples/basic/site.json" "$E/site.json"
cp "$ROOT/ssg/examples/basic/templates/page.html" "$E/templates/page.html"
cp "$ROOT/ssg/examples/basic/templates/index.html" "$E/templates/index.html"
mkdir -p "$E/templates/partials"
cp "$ROOT/ssg/examples/basic/templates/partials/"* "$E/templates/partials/"
mkdir -p "$E/static"
check_rc "empty site builds with warning" 0 bash -c "cd '$E' && '$BIN' build --config site.json"
check_grep "empty site W201" "$WORK/last.out" "warning\[W201\]"
check_rc "empty site strict fails" 1 bash -c "cd '$E' && '$BIN' build --config site.json --strict"
check_grep "empty site strict W201" "$WORK/last.out" "warning\[W201\]"

# ---------------------------------------------------------------------------
echo "== foreign cwd and work root =="
F="$WORK/foreign"
OTHER="$WORK/elsewhere"
copy_fixture "$ROOT/ssg/examples/basic" "$F"
mkdir -p "$OTHER"
check_rc "build from foreign cwd with absolute --config" 0 bash -c "cd '$OTHER' && '$BIN' build --config '$F/site.json'"
check_file "foreign cwd build output" "$F/dist/index.html"
check_file "foreign cwd build page" "$F/dist/about/index.html"
check_no_file "no output dir in foreign cwd" "$OTHER/dist"
check_no_file "no work dir in foreign cwd" "$OTHER/.quill-ssg-work"
check_no_file "no work lock in foreign cwd" "$OTHER/.quill-ssg-work.lock"
check_no_file "no work dir left in project" "$F/.quill-ssg-work"
check_no_file "no work lock left in project" "$F/.quill-ssg-work.lock"

# ---------------------------------------------------------------------------
echo "== symlink rejection =="
SECRET="$WORK/secret-target"
mkdir -p "$SECRET/dir"
printf -- '---\ntitle: Leak\n---\n# SECRET-LEAK-MARKER\n' > "$SECRET/leak.md"
printf -- '---\ntitle: Leak\n---\n# SECRET-LEAK-MARKER\n' > "$SECRET/dir/leak.md"
printf '<p>SECRET-LEAK-MARKER</p>\n' > "$SECRET/leak.html"
printf 'SECRET-LEAK-MARKER\n' > "$SECRET/leak.txt"

check_no_leak() {
    local name="$1" dir="$2"
    if [ -d "$dir" ] && grep -rq "SECRET-LEAK-MARKER" "$dir"; then fail "$name: target content leaked into output"; else pass "$name"; fi
}

SL="$WORK/symlink-content"
copy_fixture "$ROOT/ssg/examples/basic" "$SL"
ln -s "$SECRET/leak.md" "$SL/content/evil.md"
check_rc "symlink file in content rejected" 1 bash -c "cd '$SL' && '$BIN' build --config site.json"
check_grep "symlink file in content message" "$WORK/last.out" "symbolic link is not allowed: 'evil.md'"
check_no_file "symlink file in content not rendered" "$SL/dist/evil/index.html"
check_no_leak "symlink file in content target not read" "$SL/dist"

SL="$WORK/symlink-dir"
copy_fixture "$ROOT/ssg/examples/basic" "$SL"
ln -s "$SECRET/dir" "$SL/content/linkdir"
check_rc "symlink dir in content rejected" 1 bash -c "cd '$SL' && '$BIN' build --config site.json"
check_grep "symlink dir in content message" "$WORK/last.out" "symbolic link is not allowed: 'linkdir'"
check_no_file "symlink dir content not rendered" "$SL/dist/linkdir/leak/index.html"
check_no_leak "symlink dir in content target not read" "$SL/dist"

SL="$WORK/symlink-root"
copy_fixture "$ROOT/ssg/examples/basic" "$SL"
rm -rf "$SL/content"
ln -s "$SECRET/dir" "$SL/content"
check_rc "symlinked content root rejected" 2 bash -c "cd '$SL' && '$BIN' build --config site.json"
check_grep "symlinked content root message" "$WORK/last.out" "symbolic link is not allowed"
check_no_leak "symlinked content root target not read" "$SL/dist"

SL="$WORK/symlink-tpl"
copy_fixture "$ROOT/ssg/examples/basic" "$SL"
ln -s "$SECRET/leak.html" "$SL/templates/evil.html"
check_rc "symlink in templates rejected" 1 bash -c "cd '$SL' && '$BIN' build --config site.json"
check_grep "symlink in templates message" "$WORK/last.out" "templates: symbolic link is not allowed: 'evil.html'"
check_no_leak "symlink in templates target not read" "$SL/dist"

SL="$WORK/symlink-static"
copy_fixture "$ROOT/ssg/examples/basic" "$SL"
ln -s "$SECRET/leak.txt" "$SL/static/evil.txt"
check_rc "symlink in static rejected" 1 bash -c "cd '$SL' && '$BIN' build --config site.json"
check_grep "symlink in static message" "$WORK/last.out" "static: symbolic link is not allowed: 'evil.txt'"
check_no_file "symlink static not copied" "$SL/dist/evil.txt"
check_no_leak "symlink in static target not read" "$SL/dist"

# ---------------------------------------------------------------------------
echo "== limits =="
# deep nesting > 32 levels must be rejected, not crash or recurse forever
D="$WORK/deep"
mkdir -p "$D/content" "$D/templates"
cp "$ROOT/ssg/examples/basic/site.json" "$D/site.json"
cp "$ROOT/ssg/examples/basic/templates/page.html" "$D/templates/page.html"
cp "$ROOT/ssg/examples/basic/templates/index.html" "$D/templates/index.html"
mkdir -p "$D/templates/partials"
cp "$ROOT/ssg/examples/basic/templates/partials/"* "$D/templates/partials/"
mkdir -p "$D/static"
deep="$D/content"
for i in $(seq 1 34); do deep="$deep/d$i"; mkdir -p "$deep"; done
printf -- '---\ntitle: Deep\n---\n# Deep\n' > "$deep/deep.md"
check_rc "deep nesting rejected" 1 bash -c "cd '$D' && '$BIN' check --config site.json"
check_grep "deep nesting message" "$WORK/last.out" "nesting exceeds 32 levels"

# huge document: many paragraphs + one very long line + unicode
H="$WORK/huge"
copy_fixture "$ROOT/ssg/examples/basic" "$H"
{
    printf -- '---\ntitle: Huge\n---\n# Huge\n\n'
    i=0
    while [ "$i" -lt 500 ]; do
        printf 'Paragraph %s with **bold**, *em*, `code`, [link](https://example.com/%s) and café 日本語.\n\n' "$i" "$i"
        i=$((i + 1))
    done
    printf 'Long line: '
    printf 'x%.0s' $(seq 1 20000)
    printf '\n'
} > "$H/content/huge.md"
check_rc "huge document builds" 0 bash -c "cd '$H' && '$BIN' build --config site.json --jobs 2 --no-incremental"
check_file "huge output exists" "$H/dist/huge/index.html"
check_grep "huge content rendered" "$H/dist/huge/index.html" '<strong>bold</strong>'
check_grep "huge long line rendered" "$H/dist/huge/index.html" 'xxxxxxxxxx'

# many documents
M="$WORK/many"
mkdir -p "$M/content/posts" "$M/templates/partials" "$M/static"
cp "$ROOT/ssg/examples/basic/site.json" "$M/site.json"
cp "$ROOT/ssg/examples/basic/templates/page.html" "$M/templates/page.html"
cp "$ROOT/ssg/examples/basic/templates/index.html" "$M/templates/index.html"
cp "$ROOT/ssg/examples/basic/templates/partials/"* "$M/templates/partials/"
printf -- '---\ntitle: Home\n---\n# Home\n' > "$M/content/index.md"
printf -- '---\ntitle: Posts\n---\n# Posts\n' > "$M/content/posts/index.md"
i=0
while [ "$i" -lt 60 ]; do
    printf -- '---\ntitle: Post %s\ndate: 2026-01-%02d\norder: %s\ntags: [a, b]\n---\n# Post %s\n\nBody **%s**.\n' "$i" "$(( (i % 28) + 1 ))" "$i" "$i" "$i" > "$M/content/posts/post-$i.md"
    i=$((i + 1))
done
check_rc "many documents build" 0 bash -c "cd '$M' && '$BIN' build --config site.json --jobs 4 --no-incremental"
count=$(find "$M/dist/posts" -mindepth 1 -maxdepth 1 -type d | wc -l)
if [ "$count" -eq 60 ]; then pass "many documents: 60 outputs"; else fail "many documents: expected 60 outputs, got $count"; fi
check_grep "many documents index lists pages" "$M/dist/posts/index.html" 'href="/posts/post-59/"'
check_rc "many documents deterministic jobs=1" 0 bash -c "cd '$M' && '$BIN' build --config site.json --jobs 1 --no-incremental --out dist-j1"
if diff -r "$M/dist" "$M/dist-j1" >"$WORK/diff3.out" 2>&1; then pass "many documents jobs=4 vs jobs=1 identical"; else fail "many documents jobs differ"; cat "$WORK/diff3.out" >&2; fi

# ---------------------------------------------------------------------------
echo "== fuzzer =="
if [ -x "$ROOT/ssg/scripts/fuzz.sh" ]; then
    check_rc "deterministic fuzzer (500 iters, seed 12345)" 0 bash -c "cd '$ROOT' && ssg/scripts/fuzz.sh --iters 500 --seed 12345"
else
    echo "skip - ssg/scripts/fuzz.sh not present"
fi

# ---------------------------------------------------------------------------
echo
echo "RESULTS: $PASS passed, $FAIL failed"
if [ "$FAIL" -gt 0 ]; then exit 1; fi
echo "INTEGRATION OK"
