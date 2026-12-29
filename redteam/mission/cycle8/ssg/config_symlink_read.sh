#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 8 PoC (SSG-07): load_config read site.json (or a --config path) without
# checking symlinks. A site shipping site.json as a symlink to an external JSON
# file caused build to render the external title into dist pages and check to
# report ok.
set -u
SSG_BIN="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
mkdir -p /tmp/quill
WORK="$(mktemp -d /tmp/quill/ssgcfg.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/site/content" "$WORK/site/templates" "$WORK/site/static" "$WORK/outside"
printf '<html>{{{content}}}</html>\n' > "$WORK/site/templates/index.html"
printf '# Home\n\nbody\n' > "$WORK/site/content/index.md"
printf '%s\n' '{"title":"OUTSIDE_CONFIG_SECRET_4242","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}' > "$WORK/outside/site.json"
ln -s "$WORK/outside/site.json" "$WORK/site/site.json"

cd "$WORK/site" || exit 2
"$SSG_BIN" check >/dev/null 2>&1
CHK_RC=$?
"$SSG_BIN" build >/dev/null 2>&1
BUILD_RC=$?
if grep -rq 'OUTSIDE_CONFIG_SECRET_4242' "$WORK/site/dist" 2>/dev/null; then
    echo "VULNERABLE: build read external JSON through site.json symlink and published title"
    exit 0
fi
if [ "$CHK_RC" -eq 0 ]; then
    echo "VULNERABLE: check accepted symlinked config (rc=0)"
    exit 0
fi
echo "NOT REPRODUCED (check rc=$CHK_RC, build rc=$BUILD_RC, no external title published)"
exit 1
