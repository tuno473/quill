#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
# Third-audit finding SSG-04: configured content/templates/static directories
# whose *ancestor* under the project root is a symlink escape the site root.
# resolve_confined() only lstat-checks the base path itself and the components
# of `rel`, never the ancestors of `base`; walk_files()/copy_static()/template
# reads then follow intermediate symlinks and publish files from outside.
#
# Precondition: a project contains a symlink directory entry referenced by a
# path component of content_dir / templates_dir / static_dir (e.g. a link
# committed to a repo, or an untrusted site project built by a trusted host).
# The output directory's own ancestors ARE checked, so this is read-escape
# into the generated site, not an arbitrary write.
set -u
SSG_BIN="${SSG_BIN:-$ROOT/ssg/src/.quill/main}"
WORK="$(mktemp -d /tmp/quill-ssg04.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/outside/content" "$WORK/outside/templates" "$WORK/outside/static" "$WORK/site"
printf '# SECRET\n\nTOPSECRET_CONTENT\n' > "$WORK/outside/content/secret.md"
printf '<html><body>{{{content}}}</body></html>\n' > "$WORK/outside/templates/page.html"
printf '<html><body>INDEX {{{content}}}</body></html>\n' > "$WORK/outside/templates/index.html"
printf 'TOPSECRET_STATIC\n' > "$WORK/outside/static/leak.txt"
cat > "$WORK/site/site.json" <<'EOF'
{"title":"T","content_dir":"link/content","templates_dir":"link/templates","static_dir":"link/static","output_dir":"dist"}
EOF
ln -s ../outside "$WORK/site/link"
cd "$WORK/site" || exit 2
"$SSG_BIN" build
RC=$?
echo "build rc=$RC"
if grep -rq "TOPSECRET" dist 2>/dev/null; then
  echo "VULNERABLE: files from outside site root were published:"
  grep -rn "TOPSECRET" dist
  exit 0
fi
echo "NOT REPRODUCED"
exit 1
