#!/usr/bin/env bash
# Permanent security regression checks for SSG-01, SSG-02, SSG-03, SSG-04,
# SSG-05, SSG-06 and SSG-07. Covers POSIX backslash confinement, output/ancestor/clean
# symlink refusal, template and partial symlink refusal, workdir symlink
# injection refusal, fatal abort before any writes, and positive valid builds
# (single-threaded and worker pool).
set -o pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
QUILL="$ROOT/target/release/quill"
BIN="$ROOT/ssg/src/.quill/main"
if [ -n "$SSG_BIN" ]; then BIN="$SSG_BIN"; fi
if [ -x "$QUILL" ]; then
    if ! (cd "$ROOT" && "$QUILL" build ssg/src/main.quill >/dev/null); then
        echo "error: failed to build ssg binary" >&2
        exit 1
    fi
fi
if [ ! -x "$BIN" ]; then echo "error: ssg binary not found at $BIN" >&2; exit 1; fi

TMPBASE="$TMPDIR"
if [ -z "$TMPBASE" ]; then TMPBASE=/tmp/quill; fi
mkdir -p "$TMPBASE"
WORK="$(mktemp -d "$TMPBASE/security-ssg.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
pass() { echo "ok - $*"; PASS=$((PASS+1)); }
fail() { echo "FAIL: $*" >&2; FAIL=$((FAIL+1)); }

run_site() {
    local d="$1"; shift
    (cd "$d" && "$BIN" "$@")
}

check_rc() {
    local name="$1" want="$2"; shift 2
    "$@" >"$WORK/last.out" 2>&1
    local got=$?
    if [ "$got" -eq "$want" ]; then
        pass "$name (rc=$got)"
    else
        fail "$name: expected rc=$want got $got"
        sed -n '1,40p' "$WORK/last.out" >&2
    fi
}

check_grep() {
    local name="$1" pat="$2"
    if grep -q -- "$pat" "$WORK/last.out"; then pass "$name"; else
        fail "$name: pattern not found: $pat"; sed -n '1,40p' "$WORK/last.out" >&2
    fi
}

check_file_grep() {
    local name="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file"; then pass "$name"; else
        fail "$name: pattern not found in $file: $pat"
    fi
}

check_file() {
    local name="$1" file="$2"
    if [ -f "$file" ]; then pass "$name"; else fail "$name: missing file $file"; fi
}

check_no_file() {
    local name="$1" file="$2"
    if [ -e "$file" ] || [ -L "$file" ]; then fail "$name: unexpected path $file"; else pass "$name"; fi
}

check_symlink() {
    local name="$1" p="$2"
    if [ -L "$p" ]; then pass "$name"; else fail "$name: not a symlink: $p"; fi
}

check_absent_index() {
    local name="$1" dir="$2" dist="$3" templates="$4"
    local hit
    hit="$(find "$dir" \( -path "$dist" -o -path "$templates" \) -prune -o -name index.html -print 2>/dev/null | head -1)"
    if [ -z "$hit" ]; then pass "$name"; else fail "$name: unexpected index.html at $hit"; fi
}

make_site() {
    local s="$1"
    mkdir -p "$s/content" "$s/templates" "$s/static"
    printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$s/site.json"
    printf '<html><body>{{ content }}</body></html>\n' > "$s/templates/page.html"
    printf '<html><body>INDEX {{ page.title }}{{#each pages}}<a href="{{ url }}">{{ title }}</a>{{/each}}</body></html>\n' > "$s/templates/index.html"
    printf 'static-ok\n' > "$s/static/app.txt"
    printf '# Home\n' > "$s/content/index.md"
}

echo "== SSG-01 POSIX backslash confinement =="
# Original PoC shape: a single Linux directory name containing backslashes.
T="$WORK/ssg01-basic"; S="$T/site"; make_site "$S"
mkdir -p "$S/content/a\\..\\..\\..\\escaped"
printf '# PWN\n\nhello\n' > "$S/content/a\\..\\..\\..\\escaped/pwn.md"
check_rc "SSG-01 basic backslash dir builds without traversal" 0 run_site "$S" build
check_file "SSG-01 output stays lexically inside dist" "$S/dist/a\\..\\..\\..\\escaped/pwn/index.html"
check_no_file "SSG-01 no escaped output outside site root" "$T/escaped/pwn/index.html"
check_absent_index "SSG-01 no index.html outside dist (basic)" "$T" "$S/dist" "$S/templates"

# Nested backslash/.. shape that would escape to the parent of content.
T="$WORK/ssg01-nested"; S="$T/site"; make_site "$S"
mkdir -p "$S/content/nested/back\\..\\..\\..\\escaped3"
printf '# PWN\n\nhello\n' > "$S/content/nested/back\\..\\..\\..\\escaped3/pwn.md"
mkdir -p "$S/content/..\\..\\escaped4"
printf '# PWN\n\nhello\n' > "$S/content/..\\..\\escaped4/pwn.md"
check_rc "SSG-01 nested backslash/.. builds confined" 0 run_site "$S" build
check_no_file "SSG-01 no write to site/escaped3" "$S/escaped3/pwn/index.html"
check_no_file "SSG-01 no write to parent/escaped4" "$T/escaped4/pwn/index.html"
check_absent_index "SSG-01 no index.html outside dist (nested)" "$T" "$S/dist" "$S/templates"

echo "== SSG-02 output and ancestor symlink refusal =="
# Original PoC: output_dir itself is a symlink to outside.
T="$WORK/ssg02-out"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
ln -s ../outside "$S/dist"
check_rc "SSG-02 build refuses symlinked output_dir" 2 run_site "$S" build
check_grep "SSG-02 output symlink message" "symbolic link"
check_no_file "SSG-02 no outside write through output symlink" "$T/outside/index.html"
check_no_file "SSG-02 no outside static copy through output symlink" "$T/outside/app.txt"
check_symlink "SSG-02 output symlink not deleted" "$S/dist"

# Ancestor of output_dir is a symlink (config output_dir and --out).
T="$WORK/ssg02-ancestor"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
ln -s ../outside "$S/outlink"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"outlink/dist","incremental":false}' > "$S/site.json"
check_rc "SSG-02 build refuses symlinked output ancestor" 2 run_site "$S" build
check_grep "SSG-02 ancestor symlink message" "symbolic link"
check_no_file "SSG-02 no outside write through ancestor" "$T/outside/dist/index.html"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$S/site.json"
check_rc "SSG-02 --out refuses symlinked ancestor" 2 run_site "$S" build --out outlink/dist
check_no_file "SSG-02 --out ancestor wrote nothing" "$T/outside/dist/index.html"

# --clean with symlinked output root and symlinked ancestor.
T="$WORK/ssg02-clean-out"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
printf 'keep me\n' > "$T/outside/keep.txt"
ln -s ../outside "$S/dist"
check_rc "SSG-02 clean refuses symlinked output root" 2 run_site "$S" clean
check_file "SSG-02 clean preserved target file" "$T/outside/keep.txt"
check_symlink "SSG-02 clean preserved output symlink" "$S/dist"

T="$WORK/ssg02-clean-ancestor"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside/dist"
printf 'keep me\n' > "$T/outside/dist/keep.txt"
ln -s ../outside "$S/outlink"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"outlink/dist","incremental":false}' > "$S/site.json"
check_rc "SSG-02 clean refuses symlinked output ancestor" 2 run_site "$S" clean
check_file "SSG-02 clean ancestor preserved target" "$T/outside/dist/keep.txt"

# --clean when the output tree contains a symlink must not follow it.
T="$WORK/ssg02-clean-nested"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
printf 'keep me\n' > "$T/outside/keep.txt"
check_rc "SSG-02 setup valid build" 0 run_site "$S" build
ln -s "$T/outside" "$S/dist/evil"
check_rc "SSG-02 clean refuses output tree containing symlink" 2 run_site "$S" clean
check_file "SSG-02 clean nested preserved target" "$T/outside/keep.txt"
check_symlink "SSG-02 clean nested preserved symlink" "$S/dist/evil"
check_file "SSG-02 clean nested did not delete dist output" "$S/dist/index.html"

# A pre-existing destination file symlink inside output_dir is refused
# before any write, and its target is untouched.
T="$WORK/ssg02-dest"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
printf 'KEEP\n' > "$T/outside/target.html"
check_rc "SSG-02 setup valid build for destination test" 0 run_site "$S" build
rm -f "$S/dist/index.html"
ln -s "$T/outside/target.html" "$S/dist/index.html"
check_rc "SSG-02 build refuses destination file symlink" 2 run_site "$S" build
check_file_grep "SSG-02 destination unchanged" "$T/outside/target.html" "KEEP"
check_symlink "SSG-02 destination symlink preserved" "$S/dist/index.html"

echo "== SSG-03 template/partial symlinks and fatal abort =="
# Original PoC: symlinked template directory.
T="$WORK/ssg03-tpl-dir"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside_tpl"
printf 'TOP SECRET {{ page.title }}\n' > "$T/outside_tpl/evil.html"
ln -s "$T/outside_tpl" "$S/templates/sub"
printf '%s\n' '---' 'template: sub/evil.html' '---' '# Pwn' > "$S/content/pwn.md"
check_rc "SSG-03 build refuses symlinked template directory" 1 run_site "$S" build
check_grep "SSG-03 template message" "symbolic link"
check_no_file "SSG-03 no output written for template dir symlink" "$S/dist/pwn/index.html"
check_no_file "SSG-03 no index written for template dir symlink" "$S/dist/index.html"

# Symlinked template file.
T="$WORK/ssg03-tpl-file"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside_tpl"
printf 'TOP SECRET\n' > "$T/outside_tpl/evil.html"
ln -s "$T/outside_tpl/evil.html" "$S/templates/evil.html"
printf '%s\n' '---' 'template: evil.html' '---' '# Pwn' > "$S/content/pwn.md"
check_rc "SSG-03 build refuses symlinked template file" 1 run_site "$S" build
check_grep "SSG-03 template file message" "symbolic link"
check_no_file "SSG-03 no output written for template file symlink" "$S/dist/pwn/index.html"
check_no_file "SSG-03 no index written for template file symlink" "$S/dist/index.html"

# Symlinked partials directory used by a template.
T="$WORK/ssg03-partial-dir"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside_tpl"
printf 'TOP SECRET\n' > "$T/outside_tpl/evil.html"
ln -s "$T/outside_tpl" "$S/templates/partials"
printf '{{> partials/evil.html}}\n' > "$S/templates/index.html"
check_rc "SSG-03 build refuses symlinked partial directory" 1 run_site "$S" build
check_grep "SSG-03 partial directory message" "symbolic link"
check_no_file "SSG-03 no output written for partial dir symlink" "$S/dist/index.html"

# Symlinked partial file in a real partials directory.
T="$WORK/ssg03-partial-file"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside_tpl" "$S/templates/partials"
printf 'TOP SECRET\n' > "$T/outside_tpl/evil.html"
ln -s "$T/outside_tpl/evil.html" "$S/templates/partials/evil.html"
printf '{{> partials/evil.html}}\n' > "$S/templates/index.html"
check_rc "SSG-03 build refuses symlinked partial file" 1 run_site "$S" build
check_grep "SSG-03 partial file message" "symbolic link"
check_no_file "SSG-03 no output written for partial file symlink" "$S/dist/index.html"

# Any error diagnostic aborts before writes in both single-thread and worker paths.
T="$WORK/ssg03-fatal"; S="$T/site"; make_site "$S"
printf '# Good\n\ngood body\n' > "$S/content/good.md"
printf '%s\n' '---' 'template: missing.html' '---' '# Bad' > "$S/content/bad.md"
for J in 1 2 4; do
    rm -rf "$S/dist"
    check_rc "SSG-03 fatal error aborts before writes (jobs=$J)" 1 run_site "$S" build --jobs "$J"
    check_grep "SSG-03 reports missing template (jobs=$J)" "missing.html"
    check_no_file "SSG-03 no good page written on fatal error (jobs=$J)" "$S/dist/good/index.html"
    check_no_file "SSG-03 no index written on fatal error (jobs=$J)" "$S/dist/index.html"
    check_no_file "SSG-03 no static copied on fatal error (jobs=$J)" "$S/dist/app.txt"
    check_no_file "SSG-03 no cache written on fatal error (jobs=$J)" "$S/.quill-ssg/cache.json"
done

# Markdown error (E206) also aborts before any writes with jobs=2.
T="$WORK/ssg03-md-fatal"; S="$T/site"; make_site "$S"
printf '# Good\n' > "$S/content/good.md"
printf '# Bad\n\n~~~\nunclosed fence\n' > "$S/content/bad.md"
check_rc "SSG-03 markdown error aborts before writes (jobs=2)" 1 run_site "$S" build --jobs 2
check_no_file "SSG-03 no good page written on markdown error" "$S/dist/good/index.html"
check_no_file "SSG-03 no static copied on markdown error" "$S/dist/app.txt"

# Symlink in static walker is fatal before writes.
T="$WORK/ssg03-static"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside_static"
printf 'LEAK\n' > "$T/outside_static/secret.txt"
ln -s "$T/outside_static" "$S/static/leak"
check_rc "SSG-03 static symlink is fatal" 1 run_site "$S" build
check_grep "SSG-03 static message" "symbolic link"
check_no_file "SSG-03 no output written for static symlink" "$S/dist/index.html"
check_no_file "SSG-03 static symlink not copied" "$S/dist/leak/secret.txt"

echo "== SSG-04 ancestor symlink of configured source directories =="
# A symlink inside the site root used as an ancestor of content_dir,
# templates_dir or static_dir must be refused before any read or write.
make_outside_ssg04() {
    local s="$1" out="$2"
    mkdir -p "$out/content" "$out/templates" "$out/static" "$out/sub/content"
    printf '# Secret\n\nOUTSIDE_CONTENT_SECRET\n' > "$out/content/index.md"
    printf '<html><body>OUTSIDE_TEMPLATE_SECRET {{ content }}</body></html>\n' > "$out/templates/page.html"
    printf '<html><body>OUTSIDE_TEMPLATE_SECRET {{ page.title }}</body></html>\n' > "$out/templates/index.html"
    printf 'OUTSIDE_STATIC_SECRET\n' > "$out/static/secret.txt"
    printf '# Nested\n\nOUTSIDE_NESTED_SECRET\n' > "$out/sub/content/index.md"
    ln -s "$out" "$s/link"
}
check_no_leak() {
    local name="$1" dir="$2" pat="$3"
    if [ ! -e "$dir" ]; then pass "$name"; return; fi
    if grep -rq -- "$pat" "$dir" 2>/dev/null; then fail "$name: leaked $pat under $dir"; else pass "$name"; fi
}
ssg04_assert_refused() {
    local tag="$1" s="$2"
    rm -rf "$s/dist"
    check_rc "SSG-04 build refuses $tag ancestor symlink" 2 run_site "$s" build
    check_grep "SSG-04 $tag message" "symbolic link"
    check_no_file "SSG-04 $tag no dist index written" "$s/dist/index.html"
    check_rc "SSG-04 check refuses $tag ancestor symlink" 2 run_site "$s" check
    check_grep "SSG-04 check $tag message" "symbolic link"
}

# content_dir under symlinked ancestor
T="$WORK/ssg04-content"; S="$T/site"; make_site "$S"; make_outside_ssg04 "$S" "$T/outside"
printf '%s\n' '{"title":"X","content_dir":"link/content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$S/site.json"
ssg04_assert_refused "content" "$S"
check_no_leak "SSG-04 content secret not published" "$S/dist" "OUTSIDE_CONTENT_SECRET"

# templates_dir under symlinked ancestor
T="$WORK/ssg04-templates"; S="$T/site"; make_site "$S"; make_outside_ssg04 "$S" "$T/outside"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"link/templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$S/site.json"
ssg04_assert_refused "templates" "$S"

# static_dir under symlinked ancestor
T="$WORK/ssg04-static"; S="$T/site"; make_site "$S"; make_outside_ssg04 "$S" "$T/outside"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"link/static","output_dir":"dist","incremental":false}' > "$S/site.json"
ssg04_assert_refused "static" "$S"
check_no_leak "SSG-04 static secret not published" "$S/dist" "OUTSIDE_STATIC_SECRET"

# Deeper ancestor symlink (link/sub/content)
T="$WORK/ssg04-nested"; S="$T/site"; make_site "$S"; make_outside_ssg04 "$S" "$T/outside"
printf '%s\n' '{"title":"X","content_dir":"link/sub/content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$S/site.json"
ssg04_assert_refused "nested content" "$S"
check_no_leak "SSG-04 nested secret not published" "$S/dist" "OUTSIDE_NESTED_SECRET"

echo "== SSG-05: incremental workdir symlinks cannot inject worker jobs/results =="
# Untrusted site ships .quill-ssg-work/w0/jobs.jsonl as a symlink to a payload.
T="$WORK/ssg05-jobs"; S="$T/site"; make_site "$S"; mkdir -p "$T/secret"
MARK="CYCLE6_SSG_WORKDIR_SECRET_OUTSIDE_SITE"
printf '%s\n' "$MARK" > "$T/secret/secret.html"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false,"jobs":2}' > "$S/site.json"
printf '# One\n\nfirst\n' > "$S/content/one.md"
printf '# Two\n\nsecond\n' > "$S/content/two.md"
: > "$S/payload.jsonl"
for ID in 0 1 2 3; do
    printf '{"id":%s,"file":"attacker","body":"","body_start_line":1,"output":"x","templates_dir":"%s","template":"secret.html","context":{}}\n' \
        "$ID" "$T/secret" >> "$S/payload.jsonl"
done
mkdir -p "$S/.quill-ssg-work/w0"
ln -s ../../payload.jsonl "$S/.quill-ssg-work/w0/jobs.jsonl"
check_rc "SSG-05 build refuses nested workdir symlink" 1 run_site "$S" build
check_grep "SSG-05 workdir symlink message" "symbolic link"
check_no_file "SSG-05 no dist index written" "$S/dist/index.html"
if [ -e "$S/dist" ] && grep -rq -- "$MARK" "$S/dist" 2>/dev/null; then
    fail "SSG-05 outside secret was published"
else
    pass "SSG-05 outside secret not published"
fi

# Same class: attacker-planted results.json symlink must be refused too.
T="$WORK/ssg05-results"; S="$T/site"; make_site "$S"; mkdir -p "$T/secret"
printf '%s\n' "$MARK" > "$T/secret/secret.html"
printf '%s\n' '{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false,"jobs":2}' > "$S/site.json"
printf '# One\n\nfirst\n' > "$S/content/one.md"
printf '# Two\n\nsecond\n' > "$S/content/two.md"
printf '%s\n' '[]' > "$S/payload.jsonl"
mkdir -p "$S/.quill-ssg-work/w0"
ln -s ../../payload.jsonl "$S/.quill-ssg-work/w0/results.json"
check_rc "SSG-05 build refuses symlinked worker results file" 1 run_site "$S" build
check_grep "SSG-05 results symlink message" "symbolic link"
check_no_file "SSG-05 results symlink produced no index" "$S/dist/index.html"

echo "== SSG-06: check refuses symlinked template files and does not echo external content =="
T="$WORK/ssg06-check-tpl"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside_tpl"
printf 'OUTSIDE_SECRET_TEXT {{ TOP_SECRET_EXPR foo }}\n' > "$T/outside_tpl/evil.html"
ln -s "$T/outside_tpl/evil.html" "$S/templates/evil.html"
printf '%s\n' '---' 'template: evil.html' '---' '# Pwn' > "$S/content/pwn.md"
check_rc "SSG-06 check refuses symlinked template file" 1 run_site "$S" check
check_grep "SSG-06 template symlink message" "symbolic link"
if grep -q 'OUTSIDE_SECRET_TEXT' "$WORK/last.out"; then
    fail "SSG-06 check echoed external template content"
else
    pass "SSG-06 check did not echo external template content"
fi
check_rc "SSG-06 build also refuses symlinked template file" 1 run_site "$S" build
check_grep "SSG-06 build template symlink message" "symbolic link"
check_no_file "SSG-06 no output written after template symlink refusal" "$S/dist/index.html"

echo "== SSG-07: symlinked config path is refused (check and build, leaf and ancestor) =="
T="$WORK/ssg07-leaf"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
printf '%s\n' '{"title":"OUTSIDE_CONFIG_SECRET_4242","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$T/outside/site.json"
rm "$S/site.json"
ln -s "$T/outside/site.json" "$S/site.json"
check_rc "SSG-07 check refuses symlinked config file" 2 run_site "$S" check
check_grep "SSG-07 check config symlink message" "symbolic link"
if grep -q 'OUTSIDE_CONFIG_SECRET_4242' "$WORK/last.out"; then
    fail "SSG-07 check echoed external config content"
else
    pass "SSG-07 check did not echo external config content"
fi
check_rc "SSG-07 build refuses symlinked config file" 2 run_site "$S" build
check_grep "SSG-07 build config symlink message" "symbolic link"
check_no_file "SSG-07 build wrote no output" "$S/dist/index.html"
check_rc "SSG-07 clean refuses symlinked config file" 2 run_site "$S" clean

T="$WORK/ssg07-anc"; S="$T/site"; make_site "$S"; mkdir -p "$T/outside"
printf '%s\n' '{"title":"OUTSIDE_CONFIG_SECRET_4242","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$T/outside/site.json"
ln -s "$T/outside" "$S/cfgdir"
check_rc "SSG-07 build refuses symlinked config ancestor via --config" 2 run_site "$S" build --config cfgdir/site.json
check_grep "SSG-07 ancestor config symlink message" "symbolic link"
check_no_file "SSG-07 ancestor config wrote no output" "$S/dist/index.html"

# Explicit --config through a symlink from a parent cwd.
ln -s "$T/outside/site.json" "$T/cfg-link.json"
check_rc "SSG-07 explicit --config symlink refused from parent cwd" 2 run_site "$T" check --config cfg-link.json
check_grep "SSG-07 explicit config symlink message" "symbolic link"

# Positive: real config still builds via --config and from a parent cwd.
T="$WORK/ssg07-pos"; S="$T/site"; make_site "$S"
check_rc "SSG-07 real config build succeeds" 0 run_site "$S" build --config site.json
check_file "SSG-07 real config wrote index" "$S/dist/index.html"
check_rc "SSG-07 parent cwd --config site/site.json succeeds" 0 run_site "$T" build --config site/site.json
check_rc "SSG-07 parent cwd --config site/site.json check succeeds" 0 run_site "$T" check --config site/site.json

echo "== Positive: valid builds still succeed =="
T="$WORK/positive"; S="$T/site"; make_site "$S"
printf '# About\n\nabout body\n' > "$S/content/about.md"
printf '# Post\n\npost body\n' > "$S/content/post.md"
check_rc "valid build with jobs=2 succeeds" 0 run_site "$S" build --jobs 2
check_file "valid build index written" "$S/dist/index.html"
check_file "valid build page written" "$S/dist/about/index.html"
check_file "valid build second page written" "$S/dist/post/index.html"
check_file "valid build static copied" "$S/dist/app.txt"
check_file_grep "valid build renders content" "$S/dist/about/index.html" "about body"
check_file_grep "valid build index links pages" "$S/dist/index.html" "about"
check_rc "valid incremental rebuild succeeds" 0 run_site "$S" build --jobs 2
check_rc "valid clean succeeds" 0 run_site "$S" clean
check_no_file "valid clean removed dist" "$S/dist/index.html"

echo
echo "RESULTS: $PASS passed, $FAIL failed"
if [ "$FAIL" -ne 0 ]; then exit 1; fi
echo "SECURITY SSG REGRESSION OK"
