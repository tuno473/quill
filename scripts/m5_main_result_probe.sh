#!/usr/bin/env bash
# Compile and run tiny Result-returning `main` programs through the workspace
# compiler and verify the documented exit-code / stderr contract:
#   Err(_) -> stderr "error: <msg>\n", exit 1
#   Ok(()) -> exit 0, empty stderr
#   Ok(n)  -> exit n, empty stderr (for Result[int, str])
# Exit 0 = contract holds, nonzero = regression or build failure. Used by
# scripts/mutation_check.sh as a fast M5 check.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || Q="$ROOT/target/debug/quill"
[ -x "$Q" ] || { echo "error: build the compiler first"; exit 2; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0

probe() {
    local name="$1" src="$2" exp_rc="$3" exp_err="$4"
    local d="$work/$name"
    mkdir -p "$d"
    printf '%s\n' "$src" > "$d/main.quill"
    if ! (cd "$d" && "$Q" build main.quill >/dev/null 2>&1); then
        echo "FAIL $name: build failed"
        fail=1
        return
    fi
    local err="$d/err.txt" rc=0 got_err want_err
    (cd "$d" && ./.quill/main 2>"$err") || rc=$?
    # Append a sentinel so the comparison preserves any trailing newline.
    got_err="$(cat "$err"; printf x)"
    if [ -n "$exp_err" ]; then
        want_err="${exp_err}"$'\n'"x"
    else
        want_err="x"
    fi
    if [ "$rc" != "$exp_rc" ] || [ "$got_err" != "$want_err" ]; then
        echo "FAIL $name: rc=$rc (want $exp_rc) stderr=[$got_err] (want [$want_err])"
        fail=1
    fi
}

probe err_unit 'fn main() -> Result[(), str] {
    return Err("boom");
}' 1 "error: boom"

probe ok_unit 'fn main() -> Result[(), str] {
    return Ok(());
}' 0 ""

probe ok_int 'fn main() -> Result[int, str] {
    return Ok(7);
}' 7 ""

probe err_int 'fn main() -> Result[int, str] {
    return Err("int failure");
}' 1 "error: int failure"

if [ $fail -ne 0 ]; then exit 1; fi
exit 0
