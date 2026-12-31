#!/usr/bin/env bash
# Tests for the tooling/interop milestone: `quill verify`, `quill lsp`,
# DWARF debug info (`--debug`) and C FFI (`extern fn` + `--link`).
# Exit codes: 0 PASS, 1 FAIL, 77 SKIP.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || { echo "error: build the compiler first (cargo build --release)"; exit 2; }
CC="${CC:-cc}"
TIMEOUT="${TEST_TIMEOUT:-120}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP tooling tests: timeout(1) is required"
    exit 77
fi
for tool in python3 readelf "$CC"; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "SKIP tooling tests: $tool not available"
        exit 77
    fi
done
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
fail=0
pass() { echo "ok   $1"; }
bad()  { echo "FAIL $1"; fail=1; }

# --- 1. quill verify ---------------------------------------------------------
cat > warn.quill <<'QEOF'
fn helper(x: int) -> int {
    return 1;
    let dead = 2;
}
fn main() {
    let unused_local = 3;
    let a = helper(1);
    println(a);
}
QEOF
cat > clean.quill <<'QEOF'
fn main() {
    let x = 2;
    println(x);
}
QEOF
cat > bad.quill <<'QEOF'
fn main() { let x = ; }
QEOF
out="$(run_bounded "$Q" verify warn.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q 'W001' \
    && printf '%s' "$out" | grep -q 'W002' \
    && printf '%s' "$out" | grep -q 'W003'; then
    pass "verify reports W001/W002/W003 with exit 0"
else
    bad "verify warnings (rc=$rc): $out"
fi
out="$(run_bounded "$Q" verify --json warn.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && [ "$(printf '%s\n' "$out" | grep -c '"severity":"warning"')" -eq 3 ]; then
    pass "verify --json emits warning diagnostics"
else
    bad "verify --json (rc=$rc): $out"
fi
run_bounded "$Q" verify --deny-warnings warn.quill >/dev/null 2>&1; rc=$?
[ $rc -eq 1 ] && pass "verify --deny-warnings exits 1" || bad "verify --deny-warnings rc=$rc"
out="$(run_bounded "$Q" verify clean.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && [ "$out" = "ok" ]; then
    pass "verify clean file reports ok"
else
    bad "verify clean (rc=$rc): $out"
fi
run_bounded "$Q" verify bad.quill >/dev/null 2>&1; rc=$?
[ $rc -eq 1 ] && pass "verify rejects syntax errors" || bad "verify syntax error rc=$rc"

# Diagnostics report columns in Unicode scalar values, not UTF-8 bytes.
cat > utf8.quill <<'QEOF'
fn main() {
    let s = "áéí";
    let x: int = "ñ";
}
QEOF
out="$(run_bounded "$Q" check utf8.quill 2>&1)"
if printf '%s' "$out" | grep -q 'utf8.quill:3:18'; then
    pass "diagnostic columns count characters, not UTF-8 bytes"
else
    bad "UTF-8 diagnostic column: $out"
fi

cat > fmtspace.quill <<'QEOF'
fn main() {
    let s = "x";
    println(s);
}
QEOF
run_bounded "$Q" fmt fmtspace.quill >/dev/null 2>&1
if grep -q 'let s = "x";' fmtspace.quill && ! grep -q 's ="x"' fmtspace.quill; then
    pass "formatter preserves space before string literal"
else
    bad "formatter string spacing: $(cat fmtspace.quill)"
fi

# --- 2. quill lsp ------------------------------------------------------------
cat > "$work/lsp_client.py" <<'PYEOF'
import json, os, subprocess, sys

q = sys.argv[1]
p = subprocess.Popen([q, "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

def send(obj):
    data = json.dumps(obj).encode()
    p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    p.stdin.flush()

def recv():
    headers = {}
    while True:
        line = p.stdout.readline()
        if not line:
            raise RuntimeError("unexpected EOF from quill lsp")
        line = line.decode().strip()
        if line == "":
            break
        k, v = line.split(":", 1)
        headers[k.lower()] = v.strip()
    return json.loads(p.stdout.read(int(headers["content-length"])).decode())

uri = "file:///tmp/quill_lsp_test_%d.quill" % os.getpid()
send({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}})
r = recv()
assert r["id"] == 1 and r["result"]["capabilities"]["textDocumentSync"] == 1, r
send({"jsonrpc":"2.0","method":"initialized","params":{}})

send({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
    "uri":uri,"languageId":"quill","version":1,
    "text":"fn main() {\n    let x: int = \"oops\";\n}\n"}}})
r = recv()
assert r["method"] == "textDocument/publishDiagnostics", r
d = r["params"]["diagnostics"]
assert any(x["severity"] == 1 for x in d), d

text = "fn helper(x: int) -> int {\n    return 1;\n}\nfn main() {\n    let unused = 2;\n    println(helper(1));\n}\n"
send({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},
    "contentChanges":[{"text":text}]}})
r = recv()
d = r["params"]["diagnostics"]
assert any(x.get("code") == "W001" and x["severity"] == 2 for x in d), d

send({"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},
    "position":{"line":0,"character":0}}})
r = recv()
assert "fn" in r["result"]["contents"]["value"], r
send({"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},
    "position":{"line":0,"character":3}}})
r = recv()
assert "fn helper(x: int) -> int" in r["result"]["contents"]["value"], r

send({"jsonrpc":"2.0","id":4,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},
    "position":{"line":5,"character":4}}})
r = recv()
labels = {i["label"] for i in r["result"]["items"]}
assert {"fn", "int", "helper"} <= labels, labels

send({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}})
r = recv()
assert r["method"] == "textDocument/publishDiagnostics" and r["params"]["diagnostics"] == [], r

send({"jsonrpc":"2.0","id":9,"method":"shutdown","params":None})
r = recv()
assert r["id"] == 9 and r["result"] is None, r
send({"jsonrpc":"2.0","method":"exit"})
rc = p.wait(timeout=5)
err = p.stderr.read().decode()
assert rc == 0, (rc, err)
assert err == "", err
PYEOF
if run_bounded python3 "$work/lsp_client.py" "$Q" > "$work/lsp.out" 2>&1; then
    pass "lsp: diagnostics, overlay changes, hover, completion, shutdown"
else
    bad "lsp client: $(tail -5 "$work/lsp.out")"
fi

# Navigation, workspace confinement and overlay cleanup with an import.
cat > "$work/lsp_nav_client.py" <<'PYEOF'
import json, os, subprocess, sys, urllib.parse

q = sys.argv[1]
ws = os.path.realpath(os.path.join(os.getcwd(), "lsp_nav_ws"))
outside_dir = os.path.join(os.getcwd(), "lsp_nav_outside")
os.makedirs(ws, exist_ok=True)
os.makedirs(outside_dir, exist_ok=True)

helper_src = (
    "fn add(x: int) -> int {\n"
    "    return x + 1;\n"
    "}\n"
    "fn ident[T](x: T) -> T {\n"
    "    return x;\n"
    "}\n"
    "/* 😀 */ fn emoji_fn(x: int) -> int { return x; }\n"
)
helper_path = os.path.join(ws, "helper.quill")
with open(helper_path, "w") as f:
    f.write(helper_src)
main_src = (
    "import helper;\n"
    "fn main() {\n"
    "    let x = helper.add(1);\n"
    "    println(helper.ident(x));\n"
    "}\n"
)
main_path = os.path.join(ws, "main.quill")
with open(main_path, "w") as f:
    f.write(main_src)
outside_path = os.path.join(outside_dir, "outside.quill")
with open(outside_path, "w") as f:
    f.write("fn secret() -> int { return 1; }\n")
escape_path = os.path.join(ws, "escape.quill")
os.symlink(outside_path, escape_path)

def uri_of(path):
    return "file://" + urllib.parse.quote(path)

helper_uri = uri_of(helper_path)
main_uri = uri_of(main_path)
ws_uri = uri_of(ws + "/")

p = subprocess.Popen([q, "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
next_id = 1

def send(obj):
    data = json.dumps(obj).encode()
    p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    p.stdin.flush()

def recv():
    headers = {}
    while True:
        line = p.stdout.readline()
        if not line:
            raise RuntimeError("unexpected EOF from quill lsp")
        line = line.decode().strip()
        if line == "":
            break
        k, v = line.split(":", 1)
        headers[k.lower()] = v.strip()
    return json.loads(p.stdout.read(int(headers["content-length"])).decode())

def request(method, params):
    global next_id
    rid = next_id
    next_id += 1
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
    r = recv()
    assert r.get("id") == rid, (method, r)
    return r.get("result")

def open_doc(uri, text):
    send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "quill", "version": 1, "text": text}}})
    r = recv()
    assert r["method"] == "textDocument/publishDiagnostics", r
    return r["params"]["diagnostics"]

def close_doc(uri):
    send({"jsonrpc": "2.0", "method": "textDocument/didClose",
          "params": {"textDocument": {"uri": uri}}})
    r = recv()
    assert r["method"] == "textDocument/publishDiagnostics" and r["params"]["diagnostics"] == [], r

send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
    "rootUri": ws_uri, "capabilities": {}}})
r = recv()
caps = r["result"]["capabilities"]
assert r["id"] == 1 and caps["definitionProvider"] and caps["referencesProvider"] and caps["documentSymbolProvider"], r
send({"jsonrpc": "2.0", "method": "initialized", "params": {}})

open_doc(main_uri, main_src)
open_doc(helper_uri, helper_src)

# Definition from the imported call `helper.add(1)` lands in helper.quill.
loc = request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}})
assert loc and loc["uri"] == helper_uri, loc
assert loc["range"]["start"]["line"] == 0 and loc["range"]["end"]["line"] >= 2, loc

# References span both the declaration and the call site.
refs = request("textDocument/references", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}})
assert isinstance(refs, list) and len(refs) >= 2, refs
ref_uris = {r["uri"] for r in refs}
assert ref_uris == {main_uri, helper_uri}, refs

# Document symbols cover functions with ranges.
syms = request("textDocument/documentSymbol", {"textDocument": {"uri": main_uri}})
main_sym = next(s for s in syms if s["name"] == "main")
assert main_sym["kind"] == 12, main_sym
assert main_sym["range"]["start"]["line"] == 1 and main_sym["range"]["end"]["line"] == 4, main_sym
hsyms = request("textDocument/documentSymbol", {"textDocument": {"uri": helper_uri}})
add_sym = next(s for s in hsyms if s["name"] == "add")
assert add_sym["kind"] == 12 and add_sym["range"]["end"]["line"] >= 2, add_sym
# Generic declarations keep their source names and spans (not monomorphized).
ident_sym = next(s for s in hsyms if s["name"] == "ident")
assert ident_sym["kind"] == 12 and ident_sym["range"]["start"]["line"] == 3, ident_sym
loc = request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 3, "character": 20}})
assert loc and loc["uri"] == helper_uri and loc["range"]["start"]["line"] == 3, loc
# LSP columns are UTF-16 code units; an emoji on the line shifts char offsets.
emoji_sym = next(s for s in hsyms if s["name"] == "emoji_fn")
assert emoji_sym["range"]["start"] == {"line": 6, "character": 9}, emoji_sym
hover = request("textDocument/hover", {
    "textDocument": {"uri": helper_uri}, "position": {"line": 6, "character": 20}})
assert "emoji_fn(x: int) -> int" in hover["contents"]["value"], hover

# Outside-workspace and escaping-symlink URIs are rejected: no publish, no symbols.
outside_uri = uri_of(outside_path)
send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
    "textDocument": {"uri": outside_uri, "languageId": "quill", "version": 1,
                     "text": "fn secret() -> int { return 1; }\n"}}})
assert request("textDocument/documentSymbol", {"textDocument": {"uri": outside_uri}}) == [], "outside URI accepted"
escape_uri = uri_of(escape_path)
send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
    "textDocument": {"uri": escape_uri, "languageId": "quill", "version": 1,
                     "text": "fn secret() -> int { return 1; }\n"}}})
assert request("textDocument/documentSymbol", {"textDocument": {"uri": escape_uri}}) == [], "symlink escape accepted"

# Closing drops the overlay so navigation falls back to the on-disk module.
open_doc(helper_uri, "fn other() -> int {\n    return 0;\n}\n")
assert request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}}) is None, "stale overlay used"
close_doc(helper_uri)
loc = request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}})
assert loc and loc["uri"] == helper_uri, ("overlay cleanup failed", loc)

# Two URIs for one canonical file: closing one keeps the other doc's overlay.
helper_uri2 = "file://localhost" + urllib.parse.quote(helper_path)
open_doc(helper_uri, helper_src)
open_doc(helper_uri2, "fn other() -> int {\n    return 0;\n}\n")
close_doc(helper_uri)
assert request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}}) is None, "overlay dropped while duplicate URI open"
close_doc(helper_uri2)
loc = request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}})
assert loc and loc["uri"] == helper_uri, ("duplicate URI overlay cleanup failed", loc)

# Cleanup also holds when the closed file no longer exists on disk: recreate
# it with different content first so a stale overlay is observable.
open_doc(helper_uri, helper_src)
os.unlink(helper_path)
with open(helper_path, "w") as f:
    f.write("fn other() -> int {\n    return 0;\n}\n")
close_doc(helper_uri)
assert request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}}) is None, "overlay survived deleted-file close"
with open(helper_path, "w") as f:
    f.write(helper_src)
loc = request("textDocument/definition", {
    "textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 20}})
assert loc and loc["uri"] == helper_uri, ("disk fallback after deleted-file close failed", loc)

send({"jsonrpc": "2.0", "id": 99, "method": "shutdown", "params": None})
r = recv()
assert r["id"] == 99 and r["result"] is None, r
send({"jsonrpc": "2.0", "method": "exit"})
rc = p.wait(timeout=5)
err = p.stderr.read().decode()
assert rc == 0, (rc, err)
assert err == "", err

# Implicit root: anchor once at the first document; a later document outside
# that root is rejected instead of moving the root and invalidating the first.
imp_a = os.path.join(os.getcwd(), "lsp_implicit_a")
imp_b = os.path.join(os.getcwd(), "lsp_implicit_b")
os.makedirs(imp_a, exist_ok=True)
os.makedirs(imp_b, exist_ok=True)
a_path = os.path.join(imp_a, "a.quill")
b_path = os.path.join(imp_b, "b.quill")
with open(a_path, "w") as f:
    f.write("fn main() {\n    println(1);\n}\n")
with open(b_path, "w") as f:
    f.write("fn beta() -> int { return 2; }\n")
a_uri = uri_of(a_path)
b_uri = uri_of(b_path)
p = subprocess.Popen([q, "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}})
r = recv()
assert r["id"] == 1, r
send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
open_doc(a_uri, "fn main() {\n    println(1);\n}\n")
send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
    "textDocument": {"uri": b_uri, "languageId": "quill", "version": 1, "text": "fn beta() -> int { return 2; }\n"}}})
assert request("textDocument/documentSymbol", {"textDocument": {"uri": b_uri}}) == [], "second root accepted"
send({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
    "textDocument": {"uri": a_uri, "version": 2},
    "contentChanges": [{"text": "fn main() {\n    println(2);\n}\n"}]}})
r = recv()
assert r["method"] == "textDocument/publishDiagnostics", r
assert not any(d.get("severity") == 1 for d in r["params"]["diagnostics"]), r
send({"jsonrpc": "2.0", "id": 99, "method": "shutdown", "params": None})
r = recv()
assert r["id"] == 99 and r["result"] is None, r
send({"jsonrpc": "2.0", "method": "exit"})
rc = p.wait(timeout=5)
err = p.stderr.read().decode()
assert rc == 0, (rc, err)
assert err == "", err
PYEOF
if run_bounded python3 "$work/lsp_nav_client.py" "$Q" > "$work/lsp_nav.out" 2>&1; then
    pass "lsp: import navigation, workspace confinement, overlay cleanup"
else
    bad "lsp navigation client: $(tail -5 "$work/lsp_nav.out")"
fi

# --- 3. DWARF -----------------------------------------------------------------
rm -rf .quill
if run_bounded "$Q" build --debug --emit-c clean.quill >/dev/null 2>&1 \
    && grep -q '#line' .quill/clean.c \
    && readelf --debug-dump=decodedline .quill/clean 2>/dev/null | grep -q 'clean\.quill'; then
    pass "DWARF: --debug maps .quill lines and emits debug info"
else
    bad "DWARF: debug build lacks .quill line mapping"
fi
# Only real source lines 1..5 should map to clean.quill (no inherited glue lines).
lines="$(readelf --debug-dump=decodedline .quill/clean 2>/dev/null \
    | awk '$1 == "clean.quill" && $2 ~ /^[0-9]+$/ { print $2 }' | sort -un)"
if [ -n "$lines" ] && printf '%s\n' "$lines" | awk '$1 < 1 || $1 > 5 { bad=1 } END { exit bad ? 1 : 0 }'; then
    pass "DWARF: only real .quill source lines are mapped"
else
    bad "DWARF: mapped lines exceed the source file: $(printf '%s' "$lines" | tr '\n' ' ')"
fi
rm -rf .quill
run_bounded "$Q" build --emit-c clean.quill >/dev/null 2>&1
if [ "$(grep -c '#line' .quill/clean.c || true)" -eq 0 ] \
    && [ "$(readelf -S .quill/clean 2>/dev/null | grep -c debug || true)" -eq 0 ]; then
    pass "default build unchanged (no #line, no debug sections)"
else
    bad "default build unexpectedly contains debug artifacts"
fi

if run_bounded "$Q" build --native clean.quill >/dev/null 2>&1 \
    && [ "$(run_bounded ./.quill/clean)" = "2" ]; then
    pass "--native builds a working host-tuned binary"
else
    bad "--native build failed"
fi

# --- 4. FFI -------------------------------------------------------------------
cat > add.c <<'CEOF'
long long add_ints(long long a, long long b) { return a + b; }
long long answer(void) { return 7; }
CEOF
cat > ffi.quill <<'QEOF'
extern fn add_ints(a: int, b: int) -> int;
extern fn answer() -> int;
fn main() {
    println(add_ints(40, 2));
    println(answer());
}
QEOF
if run_bounded "$Q" build --link add.c ffi.quill >/dev/null 2>&1; then
    out="$(run_bounded ./.quill/ffi 2>&1)"; rc=$?
    if [ $rc -eq 0 ] && [ "$(printf '%s\n' "$out" | tr '\n' ' ')" = "42 7 " ]; then
        pass "FFI: extern fn prototypes + --link run correctly"
    else
        bad "FFI run (rc=$rc): $out"
    fi
else
    bad "FFI build with --link failed"
fi
out="$(run_bounded "$Q" verify ffi.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && [ "$out" = "ok" ]; then
    pass "FFI declarations verify cleanly"
else
    bad "FFI verify (rc=$rc): $out"
fi

# --- 5. Concurrent builds ----------------------------------------------------
# Two `quill build` processes in the same project share .quill (runtime
# sources, runtime object, generated C, binary). They must serialize instead of
# linking a half-written object or racing on the output path.
cat > race.quill <<'QEOF'
fn main() {
    println("race-ok");
}
QEOF
race_bad=0
for i in 1 2 3 4 5; do
    rm -rf .quill
    run_bounded "$Q" build race.quill > race1.log 2>&1 & p1=$!
    run_bounded "$Q" build race.quill > race2.log 2>&1 & p2=$!
    wait $p1; r1=$?
    wait $p2; r2=$?
    out="$(run_bounded ./.quill/race 2>&1)"; rr=$?
    if [ $r1 -ne 0 ] || [ $r2 -ne 0 ] || [ $rr -ne 0 ] || [ "$out" != "race-ok" ]; then
        race_bad=1
        echo "  iter $i rc=$r1/$r2/$rr out=$out" >&2
        cat race1.log race2.log >&2
        break
    fi
done
if [ $race_bad -eq 0 ]; then
    pass "concurrent builds serialize and produce a working binary"
else
    bad "concurrent builds raced"
fi


# --- 6. AI-first CLI contract regressions -----------------------------------
out="$(run_bounded "$Q" verify warn.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q 'prefix the name with _'; then
    pass "verify lint hints are English"
else
    bad "verify lint hint (rc=$rc): $out"
fi

cat > notes.txt <<'QEOF'
not quill source
QEOF
cat > invalid.quill <<'QEOF'
fn main( {
QEOF
run_bounded "$Q" fmt notes.txt >/dev/null 2>&1; rc=$?
[ $rc -eq 1 ] && pass "fmt rejects non-.quill files" || bad "fmt non-quill rc=$rc"
out="$(run_bounded "$Q" fmt invalid.quill --json 2>&1)"; rc=$?
if [ $rc -eq 1 ] && printf '%s' "$out" | grep -q '"code":"E002"' && grep -q 'fn main( {' invalid.quill; then
    pass "fmt validates syntax and reports NDJSON without writing"
else
    bad "fmt invalid (rc=$rc): $out"
fi

run_bounded "$Q" check --release --json >/dev/null 2>&1; rc=$?
[ $rc -eq 2 ] && pass "unsupported per-command flag exits 2" || bad "check --release rc=$rc"
run_bounded "$Q" new "" >/dev/null 2>&1; rc=$?
[ $rc -eq 2 ] && pass "new rejects empty project name" || bad "new empty rc=$rc"

mkdir -p subproj/src/sub
printf '[package]\nname = "subproj"\nversion = "0.1.0"\n' > subproj/quill.toml
printf 'fn helper() -> int { return 7; }\n' > subproj/src/helper.quill
printf 'import helper;\nfn main() { println(helper.helper()); }\n' > subproj/src/sub/main.quill
out="$(cd subproj && run_bounded "$Q" check --json src/sub/main.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && [ -z "$out" ]; then
    pass "explicit subdirectory entry resolves project root imports"
else
    bad "subdirectory entry (rc=$rc): $out"
fi
out="$(cd subproj && run_bounded "$Q" context --json src/sub/main.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q '"entry":"src/sub/main.quill"' \
    && ! printf '%s' "$out" | grep -q "$work"; then
    pass "context uses project-relative paths for subdirectory entry"
else
    bad "subdirectory context (rc=$rc): $out"
fi
if (cd subproj && run_bounded "$Q" build src/sub/main.quill >/dev/null 2>&1) \
    && [ -x subproj/.quill/main ] && [ ! -d subproj/src/sub/.quill ]; then
    pass "explicit entry builds into project-root .quill"
else
    bad "subdirectory entry build cache location"
fi
(cd subproj && run_bounded "$Q" clean >/dev/null 2>&1)
[ ! -d subproj/.quill ] && pass "clean removes project-root .quill" || bad "clean left .quill"

mkdir -p leakproj/src leakproj/tests
printf '[package]\nname = "leakproj"\nversion = "0.1.0"\n' > leakproj/quill.toml
printf 'fn main() { println("outside"); }\n' > leak-outside.quill
ln -s "$work/leak-outside.quill" leakproj/src/main.quill
out="$(cd leakproj && run_bounded "$Q" context --json 2>&1)"; rc=$?
if [ $rc -eq 1 ] && printf '%s' "$out" | grep -q '"entry":"src/main.quill"' \
    && printf '%s' "$out" | grep -q '"file":"src/main.quill"' \
    && ! printf '%s' "$out" | grep -q '\.\./' \
    && ! printf '%s' "$out" | grep -q "$work"; then
    pass "context symlink diagnostic stays project-relative"
else
    bad "context symlink diagnostic (rc=$rc): $out"
fi
ln -s "$work/leak-outside.quill" leakproj/tests/b_test.quill
out="$(cd leakproj && run_bounded "$Q" test --json 2>&1)"; rc=$?
if [ $rc -eq 1 ] && printf '%s' "$out" | grep -q '"file":"tests/b_test.quill"' \
    && ! printf '%s' "$out" | grep -q '\.\./' \
    && ! printf '%s' "$out" | grep -q "$work"; then
    pass "test symlink diagnostic stays project-relative"
else
    bad "test symlink diagnostic (rc=$rc): $out"
fi

mkdir -p argsproj
cat > argsproj/main.quill <<'QEOF'
import os;
fn main() {
    let a = os.args();
    println(a.len());
    for i in 1..a.len() { println(a[i]); }
}
QEOF
out="$(cd argsproj && run_bounded "$Q" run main.quill -- alpha beta 2>&1)"; rc=$?
if [ $rc -eq 0 ] && [ "$(printf '%s\n' "$out" | tr '\n' ' ')" = "3 alpha beta " ]; then
    pass "run forwards program arguments after --"
else
    bad "run -- args (rc=$rc): $out"
fi

if [ $fail -ne 0 ]; then
    echo "FAIL tooling tests"
    exit 1
fi
echo "PASS tooling tests"
exit 0
