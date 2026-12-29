#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 6 PoC: `quill-ssg check` (and build's validate_templates phase) reads a
# template file through a symlink inside templates/ instead of rejecting it;
# check reports ok for a build-rejected site, and a malformed tag in the
# external file is echoed in diagnostics.
set -u
SSG_BIN="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
mkdir -p /tmp/quill
WORK="$(mktemp -d /tmp/quill/ssgchk.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/site/content" "$WORK/site/templates" "$WORK/site/static" "$WORK/outside"
printf '%s\n' '{"title":"T","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$WORK/site/site.json"
printf '<html>{{{content}}}</html>\n' > "$WORK/site/templates/index.html"
printf 'OUTSIDE_SECRET_TEXT {{ TOP_SECRET_EXPR foo }} AFTER\n' > "$WORK/outside/leak.html"
ln -s "$WORK/outside/leak.html" "$WORK/site/templates/evil.html"
printf '%s\n' '---' 'template: evil.html' '---' '# Pwn' > "$WORK/site/content/pwn.md"

cd "$WORK/site" || exit 2
echo '--- check:'
"$SSG_BIN" check 2>&1
CHK_RC=$?
echo "check rc=$CHK_RC"
if "$SSG_BIN" check 2>&1 | grep -q "TOP_SECRET_EXPR"; then
  echo "VULNERABLE: check read the symlinked template outside the site root and echoed its content"
  exit 0
fi
echo "NOT REPRODUCED"
exit 1
