#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
QUILL="$ROOT/target/release/quill"
cd "$ROOT"
"$QUILL" build ssg/src/fuzz.quill >/dev/null
exec "$ROOT/ssg/src/.quill/fuzz" "$@"
