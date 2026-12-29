#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# SSG-02: output_dir symlink is followed, writing outside the project root.
set -u
SSG_BIN="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
WORK="$(mktemp -d /tmp/quill-ssg02.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/site/content" "$WORK/site/templates" "$WORK/escaped2"
cat > "$WORK/site/site.json" <<'EOF'
{"title":"X","content_dir":"content","templates_dir":"templates","output_dir":"dist","incremental":false}
EOF
printf '<html>{{ content }}</html>\n' > "$WORK/site/templates/index.html"
printf '<html>{{ page.title }}</html>\n' > "$WORK/site/templates/page.html"
printf '# Home\n' > "$WORK/site/content/index.md"
ln -s ../escaped2 "$WORK/site/dist"
(cd "$WORK/site" && "$SSG_BIN" build)
RC=$?
echo "build exit code: $RC"
if [ -f "$WORK/escaped2/index.html" ]; then
  echo "VULNERABLE: wrote through dist symlink to $WORK/escaped2/index.html"
  ls -la "$WORK/site/dist" "$WORK/escaped2"
  exit 0
fi
echo "NOT REPRODUCED"
exit 1
