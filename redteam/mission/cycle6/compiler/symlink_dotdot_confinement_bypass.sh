#!/usr/bin/env bash
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
# Cycle 6 compiler/build robustness: source-entry and build-root symlink
# confinement added in 71faff8 (source_path_unsafe / build_root_unsafe /
# fmt_target_unsafe) is bypassed when a symlink component is followed by `..`
# (lexical normalize_abs collapses `link/..` to the project, while the kernel
# resolves the link first and then applies `..` in the link target). Without a
# quill.toml the fallback only checks the immediate parent, so a symlinked
# ancestor two or more levels above the entry also bypasses both checks.
set -u

QUILL_BIN="${QUILL_BIN:-$ROOT/target/release/quill}"
mkdir -p /tmp/quill
WORK="$(mktemp -d /tmp/quill/qc6sym.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

fail() { echo "NOT REPRODUCED: $1"; exit 1; }
vuln=0

# ---------------------------------------------------------------- case A ---
# Project with quill.toml; `link` -> outside/dir. The entry `link/../...`
# lexically normalizes to the project root (no symlink there), so the check
# passes, but the kernel resolves the link first and `..` lands in `outside`.
mkdir -p "$WORK/a/proj" "$WORK/a/outside/dir"
printf '[package]\nname="p"\nversion="0.1.0"\n' > "$WORK/a/proj/quill.toml"
printf 'fn main() { println("outside"); }\n' > "$WORK/a/outside/main.quill"
printf 'fn main(){\nlet x=1;\n  println(x);\n}\n' > "$WORK/a/outside/fmt.quill"
cp "$WORK/a/outside/fmt.quill" "$WORK/a/fmt.orig"
ln -s "$WORK/a/outside/dir" "$WORK/a/proj/link"

# Baseline: the direct symlinked path must be refused by the 71faff8 check.
( cd "$WORK/a/proj" && "$QUILL_BIN" build link/main.quill ) >"$WORK/a/simple.log" 2>&1
simple_rc=$?
cat "$WORK/a/simple.log"
if [ "$simple_rc" -eq 0 ] || ! grep -q "refusing to read through symbolic link" "$WORK/a/simple.log"; then
    fail "baseline direct symlink entry was not refused"
fi
echo "baseline: direct 'build link/main.quill' refused (rc=$simple_rc)"

( cd "$WORK/a/proj" && "$QUILL_BIN" build link/../main.quill ) >"$WORK/a/build.log" 2>&1
build_rc=$?
cat "$WORK/a/build.log"
if [ "$build_rc" -eq 0 ] && [ -f "$WORK/a/outside/.quill/main" ]; then
    echo "VULNERABLE(A-build): 'build link/../main.quill' wrote outside/.quill (rc=$build_rc):"
    ( cd "$WORK/a/outside/.quill" && ls -1 ) || true
    vuln=1
else
    echo "A-build not reproduced (rc=$build_rc)"
fi

( cd "$WORK/a/proj" && "$QUILL_BIN" fmt link/../fmt.quill ) >"$WORK/a/fmt.log" 2>&1
fmt_rc=$?
cat "$WORK/a/fmt.log"
if [ "$fmt_rc" -eq 0 ] && ! cmp -s "$WORK/a/fmt.orig" "$WORK/a/outside/fmt.quill"; then
    echo "VULNERABLE(A-fmt): 'fmt link/../fmt.quill' rewrote outside/fmt.quill:"
    diff -u "$WORK/a/fmt.orig" "$WORK/a/outside/fmt.quill" || true
    vuln=1
else
    echo "A-fmt not reproduced (rc=$fmt_rc)"
fi

# ---------------------------------------------------------------- case B ---
# No quill.toml in the project or any ancestor. `src` -> outside/dir and the
# entry is two real directories below `src`, so the fallback checks of the
# immediate parent/root see only real directories.
mkdir -p "$WORK/b/proj" "$WORK/b/outside/dir/sub/deeper"
printf 'fn main(){ println("deep"); }\n' > "$WORK/b/outside/dir/sub/deeper/main.quill"
printf 'fn main(){\nlet y=2;\n   println(y);\n}\n' > "$WORK/b/outside/dir/sub/deeper/fmt.quill"
cp "$WORK/b/outside/dir/sub/deeper/fmt.quill" "$WORK/b/fmt.orig"
ln -s "$WORK/b/outside/dir" "$WORK/b/proj/src"

( cd "$WORK/b/proj" && "$QUILL_BIN" build src/sub/deeper/main.quill ) >"$WORK/b/build.log" 2>&1
build_rc=$?
cat "$WORK/b/build.log"
if [ "$build_rc" -eq 0 ] && [ -f "$WORK/b/outside/dir/sub/deeper/.quill/main" ]; then
    echo "VULNERABLE(B-build): no-toml deep symlink ancestor wrote outside/.quill"
    vuln=1
else
    echo "B-build not reproduced (rc=$build_rc)"
fi

( cd "$WORK/b/proj" && "$QUILL_BIN" fmt src/sub/deeper/fmt.quill ) >"$WORK/b/fmt.log" 2>&1
fmt_rc=$?
cat "$WORK/b/fmt.log"
if [ "$fmt_rc" -eq 0 ] && ! cmp -s "$WORK/b/fmt.orig" "$WORK/b/outside/dir/sub/deeper/fmt.quill"; then
    echo "VULNERABLE(B-fmt): no-toml deep symlink ancestor rewrote outside file"
    vuln=1
else
    echo "B-fmt not reproduced (rc=$fmt_rc)"
fi

if [ "$vuln" -eq 1 ]; then
    echo "VULNERABLE: symlink confinement bypass reproduced"
    exit 0
fi
echo "NOT REPRODUCED"
exit 1
