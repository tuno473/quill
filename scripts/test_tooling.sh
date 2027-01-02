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
# Shared JSON-RPC client. A background reader thread is required: a buffered
# stdout read can prefetch several notifications, so select()/readline() on the
# main thread would drop publishDiagnostics messages.
cat > "$work/lsp_common.py" <<'PYEOF'
import json, queue, subprocess, threading, time, urllib.parse

def uri_of(path):
    return "file://" + urllib.parse.quote(path)

def pos_of(text, needle, nth=0, extra=0):
    start = 0
    idx = -1
    for _ in range(nth + 1):
        idx = text.index(needle, start)
        start = idx + len(needle)
    off = idx + extra
    line = text.count("\n", 0, off)
    line_start = text.rfind("\n", 0, off) + 1
    return line, len(text[line_start:off].encode("utf-16-le")) // 2

def utf16_col_to_index(line, col):
    units = 0
    for i, ch in enumerate(line):
        if units >= col:
            return i
        units += len(ch.encode("utf-16-le")) // 2
    return len(line)

def byte_offset(text, pos):
    lines = text.split("\n")
    base = sum(len(l) + 1 for l in lines[:pos["line"]])
    return base + utf16_col_to_index(lines[pos["line"]], pos["character"])

def apply_edits(text, edits):
    spans = sorted(
        ((byte_offset(text, e["range"]["start"]),
          byte_offset(text, e["range"]["end"]),
          e["newText"]) for e in edits),
        reverse=True,
    )
    for s, t, new_text in spans:
        text = text[:s] + new_text + text[t:]
    return text

class Lsp:
    def __init__(self, q):
        self.p = subprocess.Popen([q, "lsp"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.responses = queue.Queue()
        self.notes = queue.Queue()
        self.pending_notes = []
        self._next_id = 1
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _read_loop(self):
        try:
            while True:
                headers = {}
                while True:
                    line = self.p.stdout.readline()
                    if not line:
                        raise EOFError("quill lsp closed stdout")
                    s = line.decode("ascii", "replace").strip()
                    if not s:
                        break
                    k, v = s.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
                n = int(headers["content-length"])
                body = self.p.stdout.read(n)
                if len(body) != n:
                    raise EOFError("short LSP body")
                msg = json.loads(body.decode("utf-8"))
                if "id" in msg and "method" not in msg:
                    self.responses.put(msg)
                else:
                    self.notes.put(msg)
        except Exception as e:
            err = {"__reader_error__": repr(e)}
            self.responses.put(err)
            self.notes.put(err)

    def send(self, obj):
        data = json.dumps(obj).encode("utf-8")
        self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
        self.p.stdin.flush()

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def request(self, method, params, error=False, timeout=10):
        rid = self._next_id
        self._next_id += 1
        self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        deadline = time.time() + timeout
        while True:
            remaining = deadline - time.time()
            if remaining <= 0:
                raise AssertionError("timed out waiting for %s response" % method)
            try:
                msg = self.responses.get(timeout=remaining)
            except queue.Empty:
                raise AssertionError("timed out waiting for %s response" % method)
            if "__reader_error__" in msg:
                raise AssertionError(msg["__reader_error__"])
            assert msg.get("id") == rid, (method, rid, msg)
            if error:
                assert "error" in msg, msg
                return msg["error"]
            assert "error" not in msg, (method, msg)
            return msg.get("result")

    def initialize(self, root_uri=None):
        params = {"capabilities": {}}
        if root_uri is not None:
            params["rootUri"] = root_uri
        result = self.request("initialize", params)
        self.notify("initialized", {})
        return result

    def _next_note(self, timeout):
        try:
            msg = self.notes.get(timeout=timeout)
        except queue.Empty:
            return None
        if "__reader_error__" in msg:
            raise AssertionError(msg["__reader_error__"])
        return msg

    def wait_publish(self, uri=None, pred=None, timeout=10):
        deadline = time.time() + timeout
        while True:
            for i, msg in enumerate(self.pending_notes):
                if msg.get("method") != "textDocument/publishDiagnostics":
                    continue
                params = msg["params"]
                if uri is not None and params["uri"] != uri:
                    continue
                if pred is not None and not pred(params["diagnostics"]):
                    continue
                return self.pending_notes.pop(i)["params"]
            remaining = deadline - time.time()
            if remaining <= 0:
                raise AssertionError(
                    "timed out waiting for publishDiagnostics uri=%r pending=%r"
                    % (uri, self.pending_notes))
            msg = self._next_note(min(remaining, 0.5))
            if msg is not None:
                self.pending_notes.append(msg)

    def drain(self, quiet=0.2, max_wait=10):
        deadline = time.time() + max_wait
        last = time.time()
        while time.time() < deadline:
            wait = min(quiet - (time.time() - last), deadline - time.time())
            if wait <= 0:
                break
            msg = self._next_note(min(wait, 0.05))
            if msg is not None:
                self.pending_notes.append(msg)
                last = time.time()
        out, self.pending_notes = self.pending_notes, []
        return out

    @staticmethod
    def publishes(msgs):
        return [m["params"] for m in msgs
                if m.get("method") == "textDocument/publishDiagnostics"]

    def finish(self, expect_rc=0):
        rc = self.p.wait(timeout=5)
        err = self.p.stderr.read().decode("utf-8", "replace")
        assert rc == expect_rc, (rc, err)
        assert err == "", err
PYEOF

cat > "$work/lsp_client.py" <<'PYEOF'
import os, sys
from lsp_common import Lsp

q = sys.argv[1]
c = Lsp(q)
caps = c.initialize()["capabilities"]
assert caps["textDocumentSync"] == 1, caps

uri = "file:///tmp/quill_lsp_test_%d.quill" % os.getpid()
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": uri, "languageId": "quill", "version": 1,
    "text": "fn main() {\n    let x: int = \"oops\";\n}\n"}})
d = c.wait_publish(uri)["diagnostics"]
assert any(x["severity"] == 1 for x in d), d

text = "fn helper(x: int) -> int {\n    return 1;\n}\nfn main() {\n    let unused = 2;\n    println(helper(1));\n}\n"
c.notify("textDocument/didChange", {"textDocument": {"uri": uri, "version": 2},
    "contentChanges": [{"text": text}]})
d = c.wait_publish(uri)["diagnostics"]
assert any(x.get("code") == "W001" and x["severity"] == 2 for x in d), d

r = c.request("textDocument/hover", {"textDocument": {"uri": uri},
    "position": {"line": 0, "character": 0}})
assert "fn" in r["contents"]["value"], r
r = c.request("textDocument/hover", {"textDocument": {"uri": uri},
    "position": {"line": 0, "character": 3}})
assert "fn helper(x: int) -> int" in r["contents"]["value"], r

r = c.request("textDocument/completion", {"textDocument": {"uri": uri},
    "position": {"line": 5, "character": 4}})
labels = {i["label"] for i in r["items"]}
assert {"fn", "int", "helper"} <= labels, labels

c.notify("textDocument/didClose", {"textDocument": {"uri": uri}})
p = c.wait_publish(uri)
assert p["diagnostics"] == [], p

assert c.request("shutdown", None) is None
c.send({"jsonrpc": "2.0", "method": "exit"})
c.finish()
PYEOF
if run_bounded python3 "$work/lsp_client.py" "$Q" > "$work/lsp.out" 2>&1; then
    pass "lsp: diagnostics, overlay changes, hover, completion, shutdown"
else
    bad "lsp client: $(tail -5 "$work/lsp.out")"
fi

# Navigation, workspace confinement and overlay cleanup with an import.
cat > "$work/lsp_nav_client.py" <<'PYEOF'
import os, sys, urllib.parse
from lsp_common import Lsp, uri_of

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

helper_uri = uri_of(helper_path)
main_uri = uri_of(main_path)
ws_uri = uri_of(ws + "/")

c = Lsp(q)
caps = c.initialize(ws_uri)["capabilities"]
assert caps["definitionProvider"] and caps["referencesProvider"] and caps["documentSymbolProvider"], caps
assert caps.get("renameProvider") is True, caps

def request(method, params, **kw):
    return c.request(method, params, **kw)

def open_doc(uri, text):
    c.notify("textDocument/didOpen", {"textDocument": {
        "uri": uri, "languageId": "quill", "version": 1, "text": text}})
    return c.wait_publish(uri)["diagnostics"]

def close_doc(uri):
    c.notify("textDocument/didClose", {"textDocument": {"uri": uri}})
    p = c.wait_publish(uri)
    assert p["diagnostics"] == [], p

def definition(uri, line, ch):
    return request("textDocument/definition", {
        "textDocument": {"uri": uri}, "position": {"line": line, "character": ch}})

def references(uri, line, ch):
    return request("textDocument/references", {
        "textDocument": {"uri": uri}, "position": {"line": line, "character": ch}})

open_doc(main_uri, main_src)
open_doc(helper_uri, helper_src)

# Definition from the imported call `helper.add(1)` lands in helper.quill.
loc = definition(main_uri, 2, 20)
assert loc and loc["uri"] == helper_uri, loc
assert loc["range"]["start"]["line"] == 0 and loc["range"]["end"]["line"] >= 2, loc

# References span both the declaration and the call site.
refs = references(main_uri, 2, 20)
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
loc = definition(main_uri, 3, 20)
assert loc and loc["uri"] == helper_uri and loc["range"]["start"]["line"] == 3, loc
# LSP columns are UTF-16 code units; an emoji on the line shifts char offsets.
emoji_sym = next(s for s in hsyms if s["name"] == "emoji_fn")
assert emoji_sym["range"]["start"] == {"line": 6, "character": 9}, emoji_sym
hover = request("textDocument/hover", {
    "textDocument": {"uri": helper_uri}, "position": {"line": 6, "character": 20}})
assert "emoji_fn(x: int) -> int" in hover["contents"]["value"], hover

# Outside-workspace and escaping-symlink URIs are rejected: no publish, no symbols.
outside_uri = uri_of(outside_path)
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": outside_uri, "languageId": "quill", "version": 1,
    "text": "fn secret() -> int { return 1; }\n"}})
assert request("textDocument/documentSymbol", {"textDocument": {"uri": outside_uri}}) == [], "outside URI accepted"
escape_uri = uri_of(escape_path)
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": escape_uri, "languageId": "quill", "version": 1,
    "text": "fn secret() -> int { return 1; }\n"}})
assert request("textDocument/documentSymbol", {"textDocument": {"uri": escape_uri}}) == [], "symlink escape accepted"

# Closing drops the overlay so navigation falls back to the on-disk module.
open_doc(helper_uri, "fn other() -> int {\n    return 0;\n}\n")
assert definition(main_uri, 2, 20) is None, "stale overlay used"
close_doc(helper_uri)
loc = definition(main_uri, 2, 20)
assert loc and loc["uri"] == helper_uri, ("overlay cleanup failed", loc)

# Two URIs for one canonical file: closing one keeps the other doc's overlay.
helper_uri2 = "file://localhost" + urllib.parse.quote(helper_path)
open_doc(helper_uri, helper_src)
open_doc(helper_uri2, "fn other() -> int {\n    return 0;\n}\n")
close_doc(helper_uri)
assert definition(main_uri, 2, 20) is None, "overlay dropped while duplicate URI open"
close_doc(helper_uri2)
loc = definition(main_uri, 2, 20)
assert loc and loc["uri"] == helper_uri, ("duplicate URI overlay cleanup failed", loc)

# Cleanup also holds when the closed file no longer exists on disk: recreate
# it with different content first so a stale overlay is observable.
open_doc(helper_uri, helper_src)
os.unlink(helper_path)
with open(helper_path, "w") as f:
    f.write("fn other() -> int {\n    return 0;\n}\n")
close_doc(helper_uri)
assert definition(main_uri, 2, 20) is None, "overlay survived deleted-file close"
with open(helper_path, "w") as f:
    f.write(helper_src)
loc = definition(main_uri, 2, 20)
assert loc and loc["uri"] == helper_uri, ("disk fallback after deleted-file close failed", loc)

assert c.request("shutdown", None) is None
c.send({"jsonrpc": "2.0", "method": "exit"})
c.finish()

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
c2 = Lsp(q)
c2.initialize()
c2.notify("textDocument/didOpen", {"textDocument": {
    "uri": a_uri, "languageId": "quill", "version": 1,
    "text": "fn main() {\n    println(1);\n}\n"}})
c2.wait_publish(a_uri)
c2.notify("textDocument/didOpen", {"textDocument": {
    "uri": b_uri, "languageId": "quill", "version": 1,
    "text": "fn beta() -> int { return 2; }\n"}})
assert c2.request("textDocument/documentSymbol", {"textDocument": {"uri": b_uri}}) == [], "second root accepted"
c2.notify("textDocument/didChange", {"textDocument": {"uri": a_uri, "version": 2},
    "contentChanges": [{"text": "fn main() {\n    println(2);\n}\n"}]})
p = c2.wait_publish(a_uri)
assert not any(d.get("severity") == 1 for d in p["diagnostics"]), p
assert c2.request("shutdown", None) is None
c2.send({"jsonrpc": "2.0", "method": "exit"})
c2.finish()
PYEOF
if run_bounded python3 "$work/lsp_nav_client.py" "$Q" > "$work/lsp_nav.out" 2>&1; then
    pass "lsp: import navigation, workspace confinement, overlay cleanup"
else
    bad "lsp navigation client: $(tail -5 "$work/lsp_nav.out")"
fi

# Contextual completion (members, builtins, imports) and workspace/symbol.
cat > "$work/lsp_context_client.py" <<'PYEOF'
import os, sys
from lsp_common import Lsp, pos_of, uri_of

q = sys.argv[1]
ws = os.path.realpath(os.path.join(os.getcwd(), "lsp_ctx_ws"))
outside = os.path.realpath(os.path.join(os.getcwd(), "lsp_ctx_outside"))
os.makedirs(os.path.join(ws, "src", "foo"), exist_ok=True)
os.makedirs(outside, exist_ok=True)

helper_path = os.path.join(ws, "src", "helper.quill")
helper_src = (
    "struct Point {\n"
    "    x: int,\n"
    "    y: int,\n"
    "}\n"
    "fn add(a: int, b: int) -> int {\n"
    "    return a + b;\n"
    "}\n"
)
with open(helper_path, "w") as f:
    f.write(helper_src)
bar_path = os.path.join(ws, "src", "foo", "bar.quill")
with open(bar_path, "w") as f:
    f.write("fn nested_fn() -> int {\n    return 3;\n}\n")
with open(os.path.join(outside, "secret.quill"), "w") as f:
    f.write("fn leak_zz() -> int {\n    return 1;\n}\n")
os.symlink(os.path.join(outside, "secret.quill"), os.path.join(ws, "src", "evil.quill"))

main_path = os.path.join(ws, "src", "main.quill")
main_src = (
    "import helper;\n"
    "struct Vec2 {\n"
    "    x: int,\n"
    "    y: int,\n"
    "}\n"
    "fn main() {\n"
    "    let p = Vec2 { x: 1, y: 2 };\n"
    "    let s = \"hi\";\n"
    "    let r = helper.add(1, 2);\n"
    "    println(r);\n"
    "}\n"
)
with open(main_path, "w") as f:
    f.write(main_src)
main_uri = uri_of(main_path)

c = Lsp(q)
caps = c.initialize(uri_of(ws + "/"))["capabilities"]
assert caps["completionProvider"]["triggerCharacters"] == [".", ":"], caps
assert caps.get("workspaceSymbolProvider") is True, caps
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": main_uri, "languageId": "quill", "version": 1, "text": main_src}})
c.wait_publish(main_uri)

def wsym(query):
    return c.request("workspace/symbol", {"query": query})

r = wsym("nested")
assert any(s["name"] == "nested_fn" and s["location"]["uri"] == uri_of(bar_path)
           for s in r), r
r = wsym("add")
assert any(s["name"] == "add" and s["location"]["uri"] == uri_of(helper_path)
           for s in r), r
r = wsym("Point")
assert any(s["name"] == "Point" and s["kind"] == 23 and
           s["location"]["uri"] == uri_of(helper_path) for s in r), r

overlay_src = main_src + "fn added_fn() -> int {\n    return 9;\n}\n"
c.notify("textDocument/didChange", {"textDocument": {"uri": main_uri, "version": 2},
    "contentChanges": [{"text": overlay_src}]})
c.wait_publish(main_uri)
r = wsym("added")
assert any(s["name"] == "added_fn" and s["location"]["uri"] == main_uri
           for s in r), r
r = wsym("")
assert not any(s["name"] == "leak_zz" for s in r), "symlink escaped workspace"
assert not any("lsp_ctx_outside" in s["location"]["uri"] for s in r), r

comp_src = (
    "import helper;\n"
    "import \n"
    "import h\n"
    "struct Vec2 {\n"
    "    x: int,\n"
    "    y: int,\n"
    "}\n"
    "fn main() {\n"
    "    let p = Vec2 { x: 1, y: 2 };\n"
    "    let s = \"hi\";\n"
    "    let a = p.\n"
    "    let b = s.\n"
    "    let c = helper.\n"
    "    let d = Vec2 { };\n"
    "    let e = json.\n"
    "}\n"
)
c.notify("textDocument/didChange", {"textDocument": {"uri": main_uri, "version": 3},
    "contentChanges": [{"text": comp_src}]})
c.wait_publish(main_uri)

def completion(line, ch):
    return c.request("textDocument/completion", {"textDocument": {"uri": main_uri},
        "position": {"line": line, "character": ch}})

def labels(r):
    return {i["label"] for i in r["items"]}

line, ch = pos_of(comp_src, "let a = p.", 0, len("let a = p."))
ls = labels(completion(line, ch))
assert {"x", "y"} <= ls, (line, ch, ls)

line, ch = pos_of(comp_src, "let b = s.", 0, len("let b = s."))
ls = labels(completion(line, ch))
assert {"trim", "len"} <= ls, ls

line, ch = pos_of(comp_src, "let c = helper.", 0, len("let c = helper."))
ls = labels(completion(line, ch))
assert "add" in ls, ls

line, ch = pos_of(comp_src, "import \n", 0, len("import "))
r = completion(line, ch)
ls = labels(r)
assert "helper" in ls and "foo/bar" in ls, ls
assert "main" not in ls and "evil" not in ls, ls
item = next(i for i in r["items"] if i["label"] == "foo/bar")
assert item["textEdit"]["newText"] == '"foo/bar"', item
assert item["textEdit"]["range"] == {
    "start": {"line": line, "character": 7},
    "end": {"line": line, "character": 7}}, item

line, ch = pos_of(comp_src, "import h\n", 0, len("import h"))
ls = labels(completion(line, ch))
assert ls == {"helper"}, ls

assert c.request("shutdown", None) is None
c.send({"jsonrpc": "2.0", "method": "exit"})
c.finish()
PYEOF
if run_bounded python3 "$work/lsp_context_client.py" "$Q" > "$work/lsp_ctx.out" 2>&1; then
    pass "lsp: contextual completion and workspace/symbol"
else
    bad "lsp context client: $(tail -8 "$work/lsp_ctx.out")"
fi

# Transport bounds: oversized Content-Length or headers must terminate the
# server immediately instead of allocating a body or buffering forever.
cat > "$work/lsp_transport_client.py" <<'PYEOF'
import subprocess, sys, time

q = sys.argv[1]
MAX_MESSAGE = 16 * 1024 * 1024

def reject(payload, label):
    start = time.time()
    p = subprocess.Popen([q, "lsp"], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = p.communicate(payload, timeout=5)
    except subprocess.TimeoutExpired:
        p.kill()
        p.communicate()
        raise AssertionError("%s: server hung" % label)
    elapsed = time.time() - start
    assert p.returncode != 0, (label, p.returncode, out, err)
    assert elapsed < 5, (label, elapsed)
    assert b"panic" not in err, (label, err)

reject(("Content-Length: %d\r\n\r\n" % (MAX_MESSAGE + 1)).encode(),
       "Content-Length over 16 MiB")
reject(("Content-Length: %d\r\n\r\n" % (1 << 40)).encode(),
       "absurd Content-Length")
reject(b"X-Fill: " + b"a" * 8192 + b"\r\n\r\n{}", "header line over 8 KiB")
reject(b"X-Fill: " + b"a" * 70000 + b"\r\n\r\n{}", "huge header line")
many = b"".join(b"X-Fill%d: %s\r\n" % (i, b"a" * 600) for i in range(110)) + b"\r\n{}"
reject(many, "total headers over 64 KiB")
reject(b"X-Test: 1\r\n\r\n{}", "missing Content-Length")
reject(b"Content-Length: nope\r\n\r\n{}", "invalid Content-Length")
reject(b"Content-Length: 2\r\nContent-Length: 3\r\n\r\n{}", "conflicting Content-Length")
PYEOF
if run_bounded python3 "$work/lsp_transport_client.py" "$Q" > "$work/lsp_transport.out" 2>&1; then
    pass "lsp: transport rejects oversized/malformed frames promptly"
else
    bad "lsp transport client: $(tail -5 "$work/lsp_transport.out")"
fi

# Safe module reads: importing a FIFO, external symlink or >16 MiB file must
# neither block the server nor read/expose their contents.
cat > "$work/lsp_safety_client.py" <<'PYEOF'
import json, os, sys, time
from lsp_common import Lsp, pos_of, uri_of

q = sys.argv[1]
ws = os.path.realpath(os.path.join(os.getcwd(), "lsp_safety_ws"))
outside = os.path.realpath(os.path.join(os.getcwd(), "lsp_safety_outside"))
os.makedirs(ws, exist_ok=True)
os.makedirs(outside, exist_ok=True)

secret = os.path.join(outside, "secret.quill")
with open(secret, "w") as f:
    f.write("fn secret_leak_zz() -> int {\n    let secret_marker_zz = 7;\n    return secret_marker_zz;\n}\n")
os.symlink(secret, os.path.join(ws, "evil.quill"))
fifo = os.path.join(ws, "pipe.quill")
if os.path.exists(fifo):
    os.unlink(fifo)
os.mkfifo(fifo)
big = os.path.join(ws, "big.quill")
with open(big, "wb") as f:
    f.truncate(16 * 1024 * 1024 + 4096)

main_src = (
    "import evil;\n"
    "import pipe;\n"
    "import big;\n"
    "fn main() {\n"
    "    println(evil.secret_leak_zz());\n"
    "    println(pipe.value());\n"
    "    println(big.value());\n"
    "}\n"
)
main_path = os.path.join(ws, "main.quill")
with open(main_path, "w") as f:
    f.write(main_src)
main_uri = uri_of(main_path)

c = Lsp(q)
c.initialize(uri_of(ws + "/"))
start = time.time()
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": main_uri, "languageId": "quill", "version": 1, "text": main_src}})
c.wait_publish(main_uri, timeout=5)
assert time.time() - start < 5, "diagnostics blocked on unsafe module"

for needle, extra in [("evil.secret_leak_zz", 5), ("pipe.value", 5), ("big.value", 4)]:
    line, ch = pos_of(main_src, needle, 0, extra)
    pos = {"line": line, "character": ch}
    loc = c.request("textDocument/definition", {
        "textDocument": {"uri": main_uri}, "position": pos}, timeout=5)
    assert loc is None, (needle, loc)
    refs = c.request("textDocument/references", {
        "textDocument": {"uri": main_uri}, "position": pos}, timeout=5)
    assert refs == [], (needle, refs)

syms = c.request("textDocument/documentSymbol", {
    "textDocument": {"uri": main_uri}}, timeout=5)
assert [s["name"] for s in syms] == ["main"], syms
pubs = c.publishes(c.drain(quiet=0.2, max_wait=5))
assert all(p["uri"] == main_uri for p in pubs), pubs
assert all("secret_marker_zz" not in json.dumps(p) for p in pubs), pubs

assert c.request("shutdown", None) is None
c.send({"jsonrpc": "2.0", "method": "exit"})
c.finish()
PYEOF
if run_bounded python3 "$work/lsp_safety_client.py" "$Q" > "$work/lsp_safety.out" 2>&1; then
    pass "lsp: module reads reject FIFO, external symlink and >16 MiB files"
else
    bad "lsp safety client: $(tail -5 "$work/lsp_safety.out")"
fi

# Scope-aware navigation and rename: homonyms, locals, UTF-16, overlay.
cat > "$work/lsp_scope_client.py" <<'PYEOF'
import os, sys
from lsp_common import Lsp, apply_edits, pos_of, uri_of

q = sys.argv[1]
ws = os.path.realpath(os.path.join(os.getcwd(), "lsp_scope_ws"))
os.makedirs(ws, exist_ok=True)

lib_src = (
    "/* ñ😀 */ fn value(x: int) -> int {\n"
    "    return x + 1;\n"
    "}\n"
    "fn caller() -> int {\n"
    "    return value(1);\n"
    "}\n"
    "fn helper() -> int {\n"
    "    let value = 2;\n"
    "    return value;\n"
    "}\n"
)
main_src = (
    "import lib;\n"
    "fn value() -> int {\n"
    "    return 9;\n"
    "}\n"
    "fn own() -> int {\n"
    "    return value();\n"
    "}\n"
    "fn main() {\n"
    "    let value = lib.value(4);\n"
    "    println(lib.value(value));\n"
    "}\n"
)
stale_main = "fn main() {\n    println(123);\n}\n"
extra_src = "fn value() -> int {\n    return 3;\n}\n"
amb_src = "fn value() -> int { return 1; }\nfn value() -> int { return 2; }\n"

lib_path = os.path.join(ws, "lib.quill")
main_path = os.path.join(ws, "main.quill")
extra_path = os.path.join(ws, "extra.quill")
amb_path = os.path.join(ws, "amb.quill")
with open(lib_path, "w") as f:
    f.write(lib_src)
with open(main_path, "w") as f:
    f.write(stale_main)
with open(extra_path, "w") as f:
    f.write(extra_src)
with open(amb_path, "w") as f:
    f.write(amb_src)

lib_uri = uri_of(lib_path)
main_uri = uri_of(main_path)
extra_uri = uri_of(extra_path)
amb_uri = uri_of(amb_path)

c = Lsp(q)
c.initialize(uri_of(ws + "/"))

def open_doc(uri, text):
    c.notify("textDocument/didOpen", {"textDocument": {
        "uri": uri, "languageId": "quill", "version": 1, "text": text}})
    return c.wait_publish(uri)["diagnostics"]

# main.quill on disk is stale: everything below must use the overlay text.
assert open_doc(main_uri, main_src) == []
assert open_doc(lib_uri, lib_src) == []
assert open_doc(extra_uri, extra_src) == []
open_doc(amb_uri, amb_src)

def definition(uri, pos):
    return c.request("textDocument/definition", {
        "textDocument": {"uri": uri},
        "position": {"line": pos[0], "character": pos[1]}})

def references(uri, pos):
    return c.request("textDocument/references", {
        "textDocument": {"uri": uri},
        "position": {"line": pos[0], "character": pos[1]}})

def rename(uri, pos, new_name):
    return c.request("textDocument/rename", {
        "textDocument": {"uri": uri},
        "position": {"line": pos[0], "character": pos[1]},
        "newName": new_name})

def rename_error(uri, pos, new_name, needle):
    err = c.request("textDocument/rename", {
        "textDocument": {"uri": uri},
        "position": {"line": pos[0], "character": pos[1]},
        "newName": new_name}, error=True)
    assert err.get("code") == -32602, err
    assert needle in err.get("message", ""), err

qpos = pos_of(main_src, "lib.value", 0, 4)
local_pos = pos_of(main_src, "let value", 0, 4)
arg_pos = pos_of(main_src, "lib.value(value)", 0, 10)
own_pos = pos_of(main_src, "return value()", 0, 7)

# Qualified use resolves through the explicit import alias.
loc = definition(main_uri, qpos)
assert loc and loc["uri"] == lib_uri and loc["range"]["start"]["line"] == 0, loc
# A local binding never jumps to a module function.
assert definition(main_uri, local_pos) is None
# Unqualified use resolves in the current module, not another homonym.
loc = definition(main_uri, own_pos)
assert loc and loc["uri"] == main_uri and loc["range"]["start"]["line"] == 1, loc

# References for lib.value: lib decl + lib unqualified use + main qualified
# uses only. No locals, no main's own `value`, no extra.quill homonym.
refs = references(main_uri, qpos)
assert isinstance(refs, list), refs
by_uri = {}
for r in refs:
    by_uri.setdefault(r["uri"], []).append(
        (r["range"]["start"]["line"], r["range"]["start"]["character"]))
assert set(by_uri) == {lib_uri, main_uri}, refs
lib_decl = pos_of(lib_src, "fn value", 0, 3)
lib_call = pos_of(lib_src, "return value(1)", 0, 7)
assert sorted(by_uri[lib_uri]) == sorted([lib_decl, lib_call]), by_uri
qpos2 = pos_of(main_src, "lib.value", 1, 4)
assert sorted(by_uri[main_uri]) == sorted([qpos, qpos2]), by_uri

# Local references stay inside the enclosing function.
refs = references(main_uri, local_pos)
assert {r["uri"] for r in refs} == {main_uri}, refs
local_locs = sorted((r["range"]["start"]["line"], r["range"]["start"]["character"]) for r in refs)
assert local_locs == sorted([local_pos, arg_pos]), refs
# A homonym in an unrelated module only references its own module.
extra_pos = pos_of(extra_src, "fn value", 0, 3)
refs = references(extra_uri, extra_pos)
assert len(refs) == 1 and refs[0]["uri"] == extra_uri, refs
assert refs[0]["range"]["start"]["line"] == 0, refs

# Rename from the qualified use edits lib's decl + use and main's qualified
# uses only; UTF-16 columns and overlay positions are used; disk is untouched.
edit = rename(main_uri, qpos, "valor")
assert isinstance(edit, dict) and "changes" in edit, edit
changes = edit["changes"]
assert set(changes) == {lib_uri, main_uri}, changes
assert len(changes[lib_uri]) == 2 and len(changes[main_uri]) == 2, changes
assert all(e["newText"] == "valor" for arr in changes.values() for e in arr), changes
expected_lib = lib_src.replace("fn value", "fn valor", 1).replace(
    "return value(1)", "return valor(1)", 1)
assert apply_edits(lib_src, changes[lib_uri]) == expected_lib
expected_main = main_src.replace("lib.value", "lib.valor")
assert apply_edits(main_src, changes[main_uri]) == expected_main
decl_edit = next(e for e in changes[lib_uri] if e["range"]["start"]["line"] == 0)
byte_col = len(lib_src[:lib_src.index("value")].encode("utf-8"))
assert decl_edit["range"]["start"]["character"] == lib_decl[1] == 13, decl_edit
assert decl_edit["range"]["start"]["character"] != byte_col, decl_edit
assert open(lib_path).read() == lib_src
assert open(main_path).read() == stale_main

# Locals, builtins/stdlib, import aliases, ambiguous declarations, reserved
# names and collisions are rejected as JSON-RPC errors.
rename_error(main_uri, local_pos, "valor", "local")
rename_error(main_uri, pos_of(main_src, "println", 0, 2), "print2", "not a renameable")
rename_error(main_uri, pos_of(main_src, "import lib", 0, 7), "other", "import alias")
rename_error(lib_uri, lib_decl, "fn", "reserved")
rename_error(lib_uri, lib_decl, "1bad", "invalid identifier")
rename_error(lib_uri, lib_decl, "caller", "already declared")
amb_pos = pos_of(amb_src, "fn value", 0, 3)
rename_error(amb_uri, amb_pos, "other", "ambiguous")

assert c.request("shutdown", None) is None
c.send({"jsonrpc": "2.0", "method": "exit"})
c.finish()
PYEOF
if run_bounded python3 "$work/lsp_scope_client.py" "$Q" > "$work/lsp_scope.out" 2>&1; then
    pass "lsp: scope-aware navigation and safe rename (UTF-16, overlay)"
else
    bad "lsp scope client: $(tail -5 "$work/lsp_scope.out")"
fi

# Imported diagnostics: publish under the real imported URI, clear on fix,
# close and stale import removal, without duplicate publications.
cat > "$work/lsp_diag_client.py" <<'PYEOF'
import os, sys
from lsp_common import Lsp, uri_of

q = sys.argv[1]
ws = os.path.realpath(os.path.join(os.getcwd(), "lsp_diag_ws"))
os.makedirs(ws, exist_ok=True)
lib_src = "fn value() -> int {\n    return \"bad\";\n}\n"
lib_fixed = "fn value() -> int {\n    return 1;\n}\n"
main_src = "import lib;\nfn main() {\n    println(lib.value());\n}\n"
main_fixed = "fn main() {\n    println(1);\n}\n"
lib_path = os.path.join(ws, "lib.quill")
main_path = os.path.join(ws, "main.quill")
with open(lib_path, "w") as f:
    f.write(lib_src)
with open(main_path, "w") as f:
    f.write(main_src)
lib_uri = uri_of(lib_path)
main_uri = uri_of(main_path)

c = Lsp(q)
c.initialize(uri_of(ws + "/"))
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": main_uri, "languageId": "quill", "version": 1, "text": main_src}})

# main imports disk lib with a type error: both open main and unopened lib
# are published once, under their real URIs.
main_pub = c.wait_publish(main_uri)
assert main_pub["diagnostics"] == [], main_pub
lib_pub = c.wait_publish(lib_uri, pred=lambda d: any(x.get("code") == "E121" for x in d))
assert any(x.get("code") == "E121" and x["severity"] == 1 for x in lib_pub["diagnostics"]), lib_pub
extra = c.publishes(c.drain(quiet=0.2, max_wait=5))
assert extra == [], extra

# Removing the import clears the unopened imported file's stale diagnostics.
c.notify("textDocument/didChange", {"textDocument": {"uri": main_uri, "version": 2},
    "contentChanges": [{"text": main_fixed}]})
cleared = c.wait_publish(lib_uri)
assert cleared["diagnostics"] == [], cleared
assert c.wait_publish(main_uri)["diagnostics"] == []

# Reintroducing the import reports the imported error once more.
c.notify("textDocument/didChange", {"textDocument": {"uri": main_uri, "version": 3},
    "contentChanges": [{"text": main_src}]})
assert c.wait_publish(main_uri)["diagnostics"] == []
lib_pub = c.wait_publish(lib_uri, pred=lambda d: any(x.get("code") == "E121" for x in d))
assert any(x.get("code") == "E121" for x in lib_pub["diagnostics"]), lib_pub
assert c.publishes(c.drain(quiet=0.2, max_wait=5)) == []

# Fixing the imported file through an overlay clears its diagnostics.
c.notify("textDocument/didOpen", {"textDocument": {
    "uri": lib_uri, "languageId": "quill", "version": 1, "text": lib_fixed}})
assert c.wait_publish(lib_uri)["diagnostics"] == []
assert c.publishes(c.drain(quiet=0.2, max_wait=5)) == []

# Closing the fixed overlay falls back to the bad disk file: empty then E121.
c.notify("textDocument/didClose", {"textDocument": {"uri": lib_uri}})
assert c.wait_publish(lib_uri)["diagnostics"] == []
lib_pub = c.wait_publish(lib_uri, pred=lambda d: any(x.get("code") == "E121" for x in d))
assert any(x.get("code") == "E121" for x in lib_pub["diagnostics"]), lib_pub

# Closing the importer clears both its own diagnostics and the stale import.
c.notify("textDocument/didClose", {"textDocument": {"uri": main_uri}})
assert c.wait_publish(main_uri)["diagnostics"] == []
assert c.wait_publish(lib_uri)["diagnostics"] == []
left = c.publishes(c.drain(quiet=0.2, max_wait=5))
assert left == [], left

assert c.request("shutdown", None) is None
c.send({"jsonrpc": "2.0", "method": "exit"})
c.finish()
PYEOF
if run_bounded python3 "$work/lsp_diag_client.py" "$Q" > "$work/lsp_diag.out" 2>&1; then
    pass "lsp: imported diagnostics published under real URI and cleared"
else
    bad "lsp diagnostics client: $(tail -5 "$work/lsp_diag.out")"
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

out="$(run_bounded "$Q" fmt --check --json nope.quill 2>/dev/null)"; rc=$?
if [ $rc -eq 1 ] && printf '%s' "$out" | grep -q '"code":"E000"' \
    && printf '%s' "$out" | grep -q 'cannot read nope.quill'; then
    pass "fmt --json reports unreadable files as E000 on stdout"
else
    bad "fmt --json unreadable (rc=$rc): $out"
fi
out="$(run_bounded "$Q" ast --json nope.quill 2>/dev/null)"; rc=$?
if [ $rc -eq 1 ] && printf '%s' "$out" | grep -q '"code":"E000"' \
    && printf '%s' "$out" | grep -q 'cannot read nope.quill'; then
    pass "ast --json reports unreadable files as E000 on stdout"
else
    bad "ast --json unreadable (rc=$rc): $out"
fi
if printf '%s' "$out" | grep -q 'No such file or directory'; then
    pass "ast --json keeps the OS cause for unreadable files"
else
    bad "ast --json missing OS cause: $out"
fi

out="$(run_bounded "$Q" skills language 2>&1)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q '^# Quill Language Reference'; then
    pass "skills language embeds the language reference"
else
    bad "skills language (rc=$rc)"
fi
out="$(run_bounded "$Q" skills list --json 2>&1)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q '"name":"language"'; then
    pass "skills list includes the language reference"
else
    bad "skills list language (rc=$rc): $out"
fi
out="$(run_bounded "$Q" skills does_not_exist --json 2>/dev/null)"; rc=$?
if [ $rc -eq 2 ] && printf '%s' "$out" | grep -q '"schema":"quill-skills/1"' \
    && printf '%s' "$out" | grep -q '"ok":false' \
    && printf '%s' "$out" | grep -q 'unknown skill reference'; then
    pass "skills --json reports unknown references as JSON"
else
    bad "skills unknown reference --json (rc=$rc): $out"
fi
out="$(run_bounded "$Q" skills list --json --bogus 2>/dev/null)"; rc=$?
if [ $rc -eq 2 ] && printf '%s' "$out" | grep -q '"ok":false' \
    && printf '%s' "$out" | grep -q 'unknown flag'; then
    pass "skills --json reports unknown flags as JSON"
else
    bad "skills unknown flag --json (rc=$rc): $out"
fi

mkdir -p testfail/src testfail/tests
printf '[package]\nname = "testfail"\nversion = "0.1.0"\n' > testfail/quill.toml
printf 'fn main() {}\n' > testfail/src/main.quill
cat > testfail/tests/basic_test.quill <<'QEOF'
fn test_bad() {
    let x: int = "oops";
}
QEOF
out="$(cd testfail && run_bounded "$Q" test --json 2>/dev/null)"; rc=$?
if [ $rc -eq 1 ] && printf '%s' "$out" | grep -q '"file":"tests/basic_test.quill"' \
    && printf '%s' "$out" | grep -q 'E135' \
    && printf '%s' "$out" | grep -q 'tests/basic_test.quill:2:18' \
    && ! printf '%s' "$out" | grep -q '\.quill_test_'; then
    pass "test --json failure message carries the first diagnostic and real path"
else
    bad "test --json build failure (rc=$rc): $out"
fi

mkdir -p testimport/src testimport/tests
printf '[package]\nname = "testimport"\nversion = "0.1.0"\n' > testimport/quill.toml
printf 'fn main() {}\n' > testimport/src/main.quill
cat > testimport/src/lib.quill <<'QEOF'
fn count_even(xs: [int]) -> int {
    var count = 0;
    for x in xs {
        if x % 2 == 0 {
            count += 1;
        }
    }
    return count;
}
QEOF
cat > testimport/tests/count_even_test.quill <<'QEOF'
import lib;
fn test_count_even() {
    assert(lib.count_even([1, 2, 3, 4]) == 2);
}
QEOF
out="$(cd testimport && run_bounded "$Q" test --json tests/count_even_test.quill 2>/dev/null)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q '"passed":1' \
    && printf '%s' "$out" | grep -q '"tests":1' \
    && ! ls -a testimport/tests | grep -q '\.quill_test_'; then
    pass "test imports src/<module>.quill and leaves no temp file"
else
    bad "test src import (rc=$rc): $out"
fi
out="$(cd testimport && run_bounded "$Q" check --json tests/count_even_test.quill 2>/dev/null)"; rc=$?
if [ $rc -eq 0 ] && [ -z "$out" ]; then
    pass "check agrees with test on resolvable src/ imports"
else
    bad "check src import (rc=$rc): $out"
fi
cat > testimport/tests/missing_test.quill <<'QEOF'
import nosuch;
fn test_x() {
}
QEOF
out_check="$(cd testimport && run_bounded "$Q" check --json tests/missing_test.quill 2>/dev/null)"; rc_c=$?
out_test="$(cd testimport && run_bounded "$Q" test --json tests/missing_test.quill 2>/dev/null)"; rc_t=$?
if [ $rc_c -eq 1 ] && [ $rc_t -eq 1 ] \
    && printf '%s' "$out_check" | grep -q 'E020' \
    && printf '%s' "$out_test" | grep -q 'E020'; then
    pass "check and test both reject a missing import"
else
    bad "missing import consistency (check rc=$rc_c: $out_check; test rc=$rc_t: $out_test)"
fi
out="$(cd testimport && run_bounded "$Q" test --json nope.quill 2>/dev/null)"; rc=$?
if [ $rc -eq 2 ] && printf '%s' "$out" | grep -q '"schema":"quill-test/1"' \
    && printf '%s' "$out" | grep -q 'nope.quill' \
    && printf '%s' "$out" | grep -q 'does not exist'; then
    pass "test --json missing target reports the path in JSON"
else
    bad "test --json missing target (rc=$rc): $out"
fi
run_bounded "$Q" fmt testimport/tests/count_even_test.quill >/dev/null 2>&1
out="$(run_bounded "$Q" fmt testimport/tests/count_even_test.quill 2>&1)"; rc=$?
if [ $rc -eq 0 ] && [ "$out" = "ok tests/count_even_test.quill" ]; then
    pass "fmt reports ok when the file is already formatted"
else
    bad "fmt unchanged message (rc=$rc): $out"
fi
cat > testimport/tests/two_funcs_test.quill <<'QEOF'
fn test_one() {
    assert(1 == 1);
}
fn test_two() {
    assert(2 == 2);
}
QEOF
out="$(cd testimport && run_bounded "$Q" test --json tests/two_funcs_test.quill 2>/dev/null)"; rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q '"passed":1' \
    && printf '%s' "$out" | grep -q '"tests":2'; then
    pass "test --json top-level tests counts test_* functions"
else
    bad "test --json function count (rc=$rc): $out"
fi

if [ $fail -ne 0 ]; then
    echo "FAIL tooling tests"
    exit 1
fi
echo "PASS tooling tests"
exit 0
