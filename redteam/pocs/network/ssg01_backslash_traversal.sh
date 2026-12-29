#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# SSG-01: backslash directory name in content/ causes path traversal on output.
set -u
SSG_BIN="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
WORK="$(mktemp -d /tmp/quill-ssg01.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
SITE="$WORK/site"
mkdir -p "$SITE/content" "$SITE/templates" "$SITE/static"
cat > "$SITE/site.json" <<'EOF'
{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}
EOF
printf '<html><body>{{ page.title }} {{ content }}</body></html>\n' > "$SITE/templates/page.html"
printf '<html><body>INDEX {{ page.title }}</body></html>\n' > "$SITE/templates/index.html"
# A single Linux directory whose name contains backslashes and ".." segments.
# normalize_path() turns '\' into '/', so the output path escapes the site root.
mkdir -p "$SITE/content/a\\..\\..\\..\\escaped"
printf '# PWN\n\nhello\n' > "$SITE/content/a\\..\\..\\..\\escaped/pwn.md"
(cd "$SITE" && "$SSG_BIN" build)
RC=$?
echo "build exit code: $RC"
if [ -f "$WORK/escaped/pwn/index.html" ]; then
  echo "VULNERABLE: wrote outside site root: $WORK/escaped/pwn/index.html"
  ls -la "$WORK/escaped" "$WORK/escaped/pwn"
  exit 0
fi
echo "NOT REPRODUCED"
exit 1
