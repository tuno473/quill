#!/usr/bin/env bash
# Build the Quill example apps from source and run the shared app suites
# (full functional + security) against the Quill implementation.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
Q="$ROOT/target/release/quill"
if [ ! -x "$Q" ]; then
    echo "error: release binary not found at $Q" >&2
    exit 1
fi
for src in apps/notes_cli/cli.quill apps/json_processor/processor.quill apps/http_server/server.quill; do
    if ! "$Q" build "$src" >/dev/null; then
        echo "error: failed to build $src" >&2
        exit 1
    fi
done
rc=0
python3 apps/tests/test_security_apps.py quill || rc=1
python3 apps/tests/run_tests.py quill || rc=1
exit "$rc"
