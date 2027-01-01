#!/usr/bin/env bash
# Phase 18 LSP tests: contextual member/import completion, workspace symbols,
# UTF-16 positions, multi-file overlays, confinement and large documents.
# Exit codes: 0 PASS, 1 FAIL, 77 SKIP, 2 missing binary/tooling.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || { echo "error: build the compiler first (cargo build --release)"; exit 2; }
if ! command -v python3 >/dev/null 2>&1; then
    echo "SKIP phase18 LSP tests: python3 not available"
    exit 77
fi
TIMEOUT="${TEST_TIMEOUT:-180}"
if command -v timeout >/dev/null 2>&1; then
    run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
else
    run_bounded() { "$@"; }
fi
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cat > "$work/phase18_client.py" <<'PYEOF'
import json, os, queue, subprocess, sys, threading, time, traceback

q = sys.argv[1]
base = os.path.realpath(sys.argv[2])
ws = os.path.join(base, "ws")
outside = os.path.join(base, "outside")
os.makedirs(os.path.join(ws, "lib", "greeting"), exist_ok=True)
os.makedirs(os.path.join(ws, "src"), exist_ok=True)
os.makedirs(os.path.join(ws, ".git"), exist_ok=True)
os.makedirs(os.path.join(ws, "target"), exist_ok=True)
os.makedirs(os.path.join(ws, "node_modules"), exist_ok=True)
os.makedirs(os.path.join(ws, ".quill"), exist_ok=True)
os.makedirs(outside, exist_ok=True)

util_src = (
    "struct UtilData { count: int, label: str }\n"
    "enum UtilKind { Alpha, Beta }\n"
    "fn helper(x: int) -> int { return x + 1; }\n"
    "fn program() -> str { return \"util\"; }\n"
)
greet_src = (
    "struct Greeting { text: str }\n"
    "fn greet() -> str { return \"hi\"; }\n"
)
symbols_src = (
    "struct AlphaPoint { x: int, y: int }\n"
    "enum AlphaKind { One, Two }\n"
    "fn alpha_helper() -> int { return 1; }\n"
)
navlib_src = (
    "fn add(n: int) -> int {\n"
    "    return n + 1;\n"
    "}\n"
)
refmain_src = (
    "import navlib;\n"
    "fn main() {\n"
    "    let x = navlib.add(1);\n"
    "    println(navlib.add(x));\n"
    "}\n"
)
files = {
    os.path.join(ws, "main.quill"): "fn app_entry() -> int { return 0; }\n",
    os.path.join(ws, "lib", "util.quill"): util_src,
    os.path.join(ws, "lib", "greeting", "mod.quill"): greet_src,
    os.path.join(ws, "symbols.quill"): symbols_src,
    os.path.join(ws, "src", "corelib.quill"): "fn core_fn() -> int { return 5; }\n",
    os.path.join(ws, "navlib.quill"): navlib_src,
    os.path.join(ws, "refmain.quill"): refmain_src,
    os.path.join(ws, ".git", "ignored.quill"): "fn ignored_git_fn() -> int { return 1; }\n",
    os.path.join(ws, "target", "ignored.quill"): "fn ignored_target_fn() -> int { return 1; }\n",
    os.path.join(ws, "node_modules", "ignored.quill"): "fn ignored_nm_fn() -> int { return 1; }\n",
    os.path.join(ws, ".quill", "ignored.quill"): "fn ignored_quill_fn() -> int { return 1; }\n",
    os.path.join(outside, "outside.quill"): "fn secret_outside_fn() -> int { return 1; }\n",
}
for path, text in files.items():
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)
try:
    os.symlink(os.path.join(outside, "outside.quill"), os.path.join(ws, "escape.quill"))
    os.symlink(outside, os.path.join(ws, "escape_dir"))
except OSError:
    pass
fifo_path = os.path.join(ws, "fifo.quill")
if hasattr(os, "mkfifo"):
    try:
        os.mkfifo(fifo_path)
    except OSError:
        pass

def uri_of(path):
    from urllib.parse import quote
    return "file://" + quote(path)

def pos_of(text, needle, nth=0, backward=0):
    start = 0
    idx = -1
    for _ in range(nth + 1):
        idx = text.index(needle, start)
        start = idx + len(needle)
    off = idx + len(needle) - backward
    line = text.count("\n", 0, off)
    ls = text.rfind("\n", 0, off) + 1
    col = len(text[ls:off].encode("utf-16-le")) // 2
    return line, col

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

    def initialize(self, root_uri):
        result = self.request("initialize", {"capabilities": {}, "rootUri": root_uri})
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

    def wait_publish(self, uri, pred=None, timeout=10):
        deadline = time.time() + timeout
        while True:
            for i, msg in enumerate(self.pending_notes):
                if msg.get("method") != "textDocument/publishDiagnostics":
                    continue
                params = msg["params"]
                if params["uri"] != uri:
                    continue
                if pred is not None and not pred(params["diagnostics"]):
                    continue
                return self.pending_notes.pop(i)["params"]
            remaining = deadline - time.time()
            if remaining <= 0:
                raise AssertionError("timed out waiting for publishDiagnostics %r" % uri)
            msg = self._next_note(min(remaining, 0.5))
            if msg is not None:
                self.pending_notes.append(msg)

    def drain(self, quiet=0.15, max_wait=5):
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
        self.pending_notes = []

    def finish(self, expect_rc=0):
        rc = self.p.wait(timeout=5)
        err = self.p.stderr.read().decode("utf-8", "replace")
        assert rc == expect_rc, (rc, err)

root_uri = uri_of(ws + "/")
c = Lsp(q)
ws_uri = uri_of(ws)
outside_uri = uri_of(os.path.join(outside, "outside.quill"))
scratch_path = os.path.join(ws, "scratch.quill")
scratch_uri = uri_of(scratch_path)
version = [1]

def did_open(uri, text):
    c.notify("textDocument/didOpen", {"textDocument": {
        "uri": uri, "languageId": "quill", "version": 1, "text": text}})

def did_change(uri, text):
    version[0] += 1
    c.notify("textDocument/didChange", {"textDocument": {"uri": uri, "version": version[0]},
                                        "contentChanges": [{"text": text}]})

def close(uri):
    c.notify("textDocument/didClose", {"textDocument": {"uri": uri}})

def completion(uri, text, needle, nth=0, backward=0, update=True):
    if update:
        did_change(uri, text)
    line, ch = pos_of(text, needle, nth, backward)
    return c.request("textDocument/completion", {
        "textDocument": {"uri": uri},
        "position": {"line": line, "character": ch}})

def labels(r):
    assert r.get("isIncomplete") is False, r
    return [i["label"] for i in r["items"]]

def items_by_label(r):
    out = {}
    for i in r["items"]:
        out.setdefault(i["label"], i)
    return out

checks = []
def check(name):
    checks.append(name)
    print("ok   " + name)

try:
    caps = c.initialize(root_uri)["capabilities"]
    assert caps["textDocumentSync"] == 1, caps
    assert caps.get("workspaceSymbolProvider") is True, caps
    assert "completionProvider" in caps and "." in caps["completionProvider"].get("triggerCharacters", []), caps
    check("initialize advertises workspaceSymbolProvider and completion triggers")

    # --- Diagnostics + global fallback unchanged ---------------------------
    diag_uri = uri_of(os.path.join(ws, "diag.quill"))
    did_open(diag_uri, "fn main() {\n    let x: int = \"oops\";\n}\n")
    pub = c.wait_publish(diag_uri)
    assert any(d.get("severity") == 1 for d in pub["diagnostics"]), pub
    did_change(diag_uri, "fn main() {\n    let x = 1;\n    println(x);\n}\n")
    pub = c.wait_publish(diag_uri, lambda ds: all(d.get("severity") != 1 for d in ds))
    close(diag_uri)

    fallback_text = (
        "fn helper(x: int) -> int {\n"
        "    return 1;\n"
        "}\n"
        "fn main() {\n"
        "    let unused = 2;\n"
        "    println(helper(1));\n"
        "}\n"
    )
    did_open(scratch_uri, fallback_text)
    r = completion(scratch_uri, fallback_text, "println(helper(1));", backward=len("println(helper(1));"), update=False)
    flabels = set(labels(r))
    assert {"fn", "int", "helper"} <= flabels, flabels
    assert "let" in flabels and len(r["items"]) > 3, flabels
    check("global completion fallback retains keywords, types and top-level symbols")

    # --- Struct member completion: param/local/inferred/self/chains -------
    member_src = (
        "struct Inner { value: int, name: str }\n"
        "struct Point { x: int, y: int, color: str, inner: Inner }\n"
        "impl Show for Point {\n"
        "    fn make(self) -> Inner { return Inner { value: 1, name: \"n\" }; }\n"
        "}\n"
        "fn use_param(p: Point) {\n"
        "    p.\n"
        "}\n"
        "fn use_local(p: Point) {\n"
        "    let a: Point = p;\n"
        "    a.\n"
        "}\n"
        "fn use_infer(p: Point) {\n"
        "    let b = Point { x: 1, y: 2, color: \"red\", inner: Inner { value: 1, name: \"n\" } };\n"
        "    b.\n"
        "}\n"
        "fn use_chain(p: Point) {\n"
        "    p.inner.\n"
        "    p.make().\n"
        "}\n"
        "fn use_var(p: Point) {\n"
        "    var v: Point = p;\n"
        "    var w = Point { x: 1, y: 2, color: \"b\", inner: Inner { value: 1, name: \"n\" } };\n"
        "    v.\n"
        "    w.\n"
        "}\n"
        "impl Render for Point {\n"
        "    fn use_self(self) {\n"
        "        self.\n"
        "    }\n"
        "}\n"
        "fn prefix(p: Point) {\n"
        "    p.co\n"
        "    p.C\n"
        "}\n"
    )
    for marker, label in [("fn use_param(p: Point) {\n    p.", "param"),
                          ("fn use_local(p: Point) {\n    let a: Point = p;\n    a.", "local"),
                          ("fn use_infer(p: Point) {\n    let b = Point { x: 1, y: 2, color: \"red\", inner: Inner { value: 1, name: \"n\" } };\n    b.", "inferred"),
                          ("fn use_var(p: Point) {\n    var v: Point = p;\n    var w = Point { x: 1, y: 2, color: \"b\", inner: Inner { value: 1, name: \"n\" } };\n    v.", "var explicit"),
                          ("fn use_var(p: Point) {\n    var v: Point = p;\n    var w = Point { x: 1, y: 2, color: \"b\", inner: Inner { value: 1, name: \"n\" } };\n    v.\n    w.", "var inferred"),
                          ("impl Render for Point {\n    fn use_self(self) {\n        self.", "self")]:
        r = completion(scratch_uri, member_src, marker)
        by = items_by_label(r)
        for field, detail in [("x", "int"), ("y", "int"), ("color", "str"), ("inner", "Inner")]:
            assert field in by, (label, field, by.keys())
            assert by[field]["kind"] == 5 and by[field]["detail"] == detail, (label, by[field])
        assert by["make"]["kind"] == 2 and "fn make(self) -> Inner" in by["make"]["detail"], by["make"]
        ls = labels(r)
        assert len(ls) == len(set(ls)), ("duplicate labels", label, ls)
    check("member completion resolves struct fields/methods for param, local, inferred and self receivers")

    r = completion(scratch_uri, member_src, "    p.inner.")
    by = items_by_label(r)
    assert {"value", "name"} <= set(by) and "x" not in by, by
    assert by["value"]["kind"] == 5 and by["value"]["detail"] == "int", by
    r = completion(scratch_uri, member_src, "    p.make().")
    by = items_by_label(r)
    assert {"value", "name"} <= set(by) and "x" not in by, by
    check("member completion follows field and method-call chains")

    r1 = completion(scratch_uri, member_src, "    p.co")
    assert labels(r1) == ["color"], r1
    r2 = completion(scratch_uri, member_src, "    p.C")
    assert labels(r2) == [], r2
    r3 = completion(scratch_uri, member_src, "fn use_param(p: Point) {\n    p.")
    r4 = c.request("textDocument/completion", {
        "textDocument": {"uri": scratch_uri},
        "position": {"line": 6, "character": 6}})
    r4["isIncomplete"] = False
    assert r3 == r4, "repeat completion was not deterministic"
    check("member completion filters by case-sensitive prefix and is deterministic")

    # --- Builtin value methods and builtin modules --------------------------
    builtin_src = (
        "import os;\n"
        "import cli;\n"
        "import json;\n"
        "import fs;\n"
        "import math;\n"
        "import time;\n"
        "import thread;\n"
        "import net;\n"
        "fn builtins() {\n"
        "    let s = \"hi\"; s.\n"
        "    let xs = [1, 2]; xs.\n"
        "    let m = Map.new(); m.\n"
        "    let j = json.parse(\"{}\"); j.\n"
        "    let i = 1; i.\n"
        "    let f = 1.0; f.\n"
        "    let b = true; b.\n"
        "    let o = Some(1); o.\n"
        "    let r: Result[int, str] = Ok(1); r.\n"
        "    os.\n"
        "    cli.\n"
        "    fs.\n"
        "    json.\n"
        "    math.\n"
        "    time.\n"
        "    thread.\n"
        "    net.\n"
        "}\n"
    )
    expected_methods = [
        ("let s = \"hi\"; s.", "str", ["len", "split", "to_int"]),
        ("let xs = [1, 2]; xs.", "array", ["len", "push", "pop", "join"]),
        ("let m = Map.new(); m.", "Map", ["len", "get", "set", "keys", "values"]),
        ("let j = json.parse(\"{}\"); j.", "Json", ["kind", "get", "as_int", "stringify"]),
        ("let i = 1; i.", "int", ["abs", "to_str", "to_float"]),
        ("let f = 1.0; f.", "float", ["abs", "to_int", "floor"]),
        ("let b = true; b.", "bool", ["to_str"]),
        ("let o = Some(1); o.", "Option", ["is_some", "unwrap", "ok_or"]),
        ("let r: Result[int, str] = Ok(1); r.", "Result", ["is_ok", "unwrap", "ok", "err"]),
    ]
    for marker, cat, names in expected_methods:
        r = completion(scratch_uri, builtin_src, marker)
        by = items_by_label(r)
        for n in names:
            assert n in by, (cat, n, list(by))
            assert by[n]["kind"] == 2 and "fn " + n in by[n]["detail"], (cat, n, by[n])
    expected_mods = [
        ("    os.", ["args", "env", "getenv", "cwd", "platform", "exit"]),
        ("    cli.", ["args", "env", "cwd"]),
        ("    fs.", ["read", "try_read", "write", "exists"]),
        ("    json.", ["parse", "try_parse", "is_valid", "stringify"]),
        ("    math.", ["pi", "abs", "sqrt", "pow"]),
        ("    time.", ["clock_ms", "unix", "now", "sleep_ms"]),
        ("    thread.", ["spawn", "join"]),
        ("    net.", ["tcp_connect", "accept", "send", "recv", "poll_read"]),
    ]
    for marker, names in expected_mods:
        r = completion(scratch_uri, builtin_src, marker)
        by = items_by_label(r)
        for n in names:
            assert n in by, (marker, n, list(by))
            assert by[n]["kind"] == 3 and "fn " + n in by[n]["detail"], (marker, n, by[n])
    r = completion(scratch_uri, "import os;\nfn main() {\n    os.e\n}\n", "    os.e")
    assert labels(r) == ["env", "exit"], r
    check("builtin module and builtin value method completion (str/array/Map/Json/int/float/bool/Option/Result)")

    # --- Imported module completion + prefix + overlay ----------------------
    util_path = os.path.join(ws, "lib", "util.quill")
    util_uri = uri_of(util_path)
    newmod_path = os.path.join(ws, "lib", "newmod.quill")
    newmod_uri = uri_of(newmod_path)
    import_src = (
        "import \"lib/util\" as u;\n"
        "import \"lib/newmod\" as n;\n"
        "fn main() {\n"
        "    u.\n"
        "    n.\n"
        "    u.he\n"
        "    u.HE\n"
        "}\n"
    )
    did_open(newmod_uri, "fn fresh_fn() -> int { return 7; }\nstruct NewThing { v: int }\n")
    r = completion(scratch_uri, import_src, "    u.")
    by = items_by_label(r)
    for fn_name in ["helper", "program"]:
        assert fn_name in by and by[fn_name]["kind"] == 3, (fn_name, by.get(fn_name))
        assert "fn " + fn_name in by[fn_name]["detail"], by[fn_name]
    assert by["UtilData"]["kind"] == 22 and "struct UtilData" in by["UtilData"]["detail"], by["UtilData"]
    assert by["UtilKind"]["kind"] == 13 and "enum UtilKind" in by["UtilKind"]["detail"], by["UtilKind"]
    r = completion(scratch_uri, import_src, "    u.he")
    assert labels(r) == ["helper"], r
    r = completion(scratch_uri, import_src, "    u.HE")
    assert labels(r) == [], r
    r = completion(scratch_uri, import_src, "    n.")
    by = items_by_label(r)
    assert "fresh_fn" in by and by["fresh_fn"]["kind"] == 3, by
    assert "NewThing" in by and by["NewThing"]["kind"] == 22, by
    check("imported module completion resolves disk modules and unsaved overlay modules with prefix filtering")

    did_open(util_uri, "fn changed_fn() -> int { return 2; }\nstruct Fresh { v: int }\n")
    r = completion(scratch_uri, import_src, "    u.", update=False)
    by = items_by_label(r)
    assert "changed_fn" in by and "Fresh" in by and "helper" not in by, list(by)
    did_change(util_uri, "fn latest_fn() -> int { return 3; }\n")
    r = completion(scratch_uri, import_src, "    n.", update=False)
    assert "fresh_fn" in items_by_label(r)
    close(util_uri)
    r = completion(scratch_uri, import_src, "    u.", update=False)
    by = items_by_label(r)
    assert "helper" in by and "changed_fn" not in by and "latest_fn" not in by, list(by)
    close(newmod_uri)
    check("multi-file overlay changes drive imported completion and didClose restores disk content")

    mod_import_src = (
        "import \"lib/greeting\";\n"
        "import \"corelib\" as c;\n"
        "fn main() {\n"
        "    greeting.\n"
        "    c.\n"
        "}\n"
    )
    r = completion(scratch_uri, mod_import_src, "    greeting.")
    by = items_by_label(r)
    assert "greet" in by and by["greet"]["kind"] == 3, by
    assert "Greeting" in by and by["Greeting"]["kind"] == 22, by
    r = completion(scratch_uri, mod_import_src, "    c.", update=False)
    by = items_by_label(r)
    assert "core_fn" in by and by["core_fn"]["kind"] == 3, by
    check("import completion resolves mod.quill directories, unaliased imports and root src/ modules")

    # --- Import path completion --------------------------------------------
    r = completion(scratch_uri, "import ", "import ")
    ls = labels(r)
    assert "lib/util" in ls and "lib/greeting" in ls, ls
    assert "main" in ls and "symbols" in ls and "src/corelib" in ls, ls
    assert all(not x.endswith(".quill") and not x.startswith("/") for x in ls), ls
    for bad in ["escape", "fifo", ".git/ignored", "target/ignored",
                "node_modules/ignored", ".quill/ignored", "escape_dir/outside"]:
        assert bad not in ls, (bad, ls)
    assert ls == sorted(ls), ls
    by = items_by_label(r)
    assert by["lib/greeting"]["textEdit"]["newText"] == '"lib/greeting"', by["lib/greeting"]
    assert by["lib/util"]["textEdit"]["newText"] == '"lib/util"', by["lib/util"]
    assert by["main"]["textEdit"]["newText"] == "main", by["main"]
    assert by["src/corelib"]["textEdit"]["newText"] == '"src/corelib"', by["src/corelib"]
    r = completion(scratch_uri, "import \"lib/", "import \"lib/")
    ls = labels(r)
    assert ls == ["lib/greeting", "lib/util"], ls
    assert all(x.startswith("lib/") for x in ls), ls
    r = completion(scratch_uri, "import \"lib/g", "import \"lib/g")
    assert labels(r) == ["lib/greeting"], r
    te = r["items"][0]["textEdit"]
    assert te["newText"] == '"lib/greeting"', te
    assert te["range"] == {"start": {"line": 0, "character": 7},
                           "end": {"line": 0, "character": 13}}, te
    r = completion(scratch_uri, "import lib/", "import lib/")
    ls = labels(r)
    assert ls == ["lib/greeting", "lib/util"], ls
    i = list(labels(r)).index("lib/greeting")
    assert r["items"][i]["textEdit"]["newText"] == '"lib/greeting"', r["items"][i]
    r = completion(scratch_uri, "    import ", "    import ")
    te = items_by_label(r)["lib/util"]["textEdit"]
    assert te["range"] == {"start": {"line": 0, "character": 11},
                           "end": {"line": 0, "character": 11}}, te
    check("import path completion uses bounded workspace-relative module names, valid textEdits and excludes symlinks/special dirs")

    # --- UTF-16 non-BMP positions ------------------------------------------
    utf16_src = (
        "struct Point { x: int, y: int, color: str }\n"
        "fn f(p: Point) {\n"
        "    let s = \"😀\"; let q = p; q.co\n"
        "}\n"
    )
    line, col = pos_of(utf16_src, "q.co")
    raw = utf16_src.split("\n")[line]
    assert col != len(raw), "test line must contain a non-BMP char before the cursor"
    r = completion(scratch_uri, utf16_src, "q.co")
    assert labels(r) == ["color"], r
    utf16_src2 = (
        "struct Point { x: int, y: int, color: str }\n"
        "fn f() {\n"
        "    let s = \"😀\"; let q: Point = mk(); q.\n"
        "}\n"
    )
    r = completion(scratch_uri, utf16_src2, "let q: Point = mk(); q.")
    by = items_by_label(r)
    assert {"x", "y", "color"} <= set(by), by
    check("completion positions use UTF-16 code units with non-BMP chars before the cursor")

    # --- Unparseable / incomplete document fallback -------------------------
    broken_src = (
        "struct Point { x: int, y: int, color: str }\n"
        "fn main() {\n"
        "    let p: Point = mk();\n"
        "    p."
    )
    r = completion(scratch_uri, broken_src, "    p.")
    by = items_by_label(r)
    assert {"x", "y", "color"} <= set(by), by
    check("member completion works on incomplete/unparseable documents")

    # --- Existing navigation/rename smoke check ----------------------------
    refmain_uri = uri_of(os.path.join(ws, "refmain.quill"))
    navlib_uri = uri_of(os.path.join(ws, "navlib.quill"))
    did_open(refmain_uri, refmain_src)
    did_open(navlib_uri, navlib_src)
    qline, qcol = pos_of(refmain_src, "navlib.add", backward=len("navlib.add") - 7)
    loc = c.request("textDocument/definition", {
        "textDocument": {"uri": refmain_uri},
        "position": {"line": qline, "character": qcol}})
    assert loc and loc["uri"] == navlib_uri and loc["range"]["start"]["line"] == 0, loc
    refs = c.request("textDocument/references", {
        "textDocument": {"uri": refmain_uri},
        "position": {"line": qline, "character": qcol}})
    assert isinstance(refs, list) and {r["uri"] for r in refs} == {refmain_uri, navlib_uri}, refs
    edit = c.request("textDocument/rename", {
        "textDocument": {"uri": refmain_uri},
        "position": {"line": qline, "character": qcol},
        "newName": "plus"})
    assert set(edit.get("changes", {})) == {refmain_uri, navlib_uri}, edit
    for edits in edit["changes"].values():
        assert edits and all(e["newText"] == "plus" for e in edits), edits
    close(refmain_uri)
    close(navlib_uri)
    check("existing definition, references and rename behavior still works")

    close(scratch_uri)

    # --- Workspace symbols ---------------------------------------------------
    syms = c.request("workspace/symbol", {"query": ""})
    assert isinstance(syms, list) and syms, syms
    by_name = {}
    for s in syms:
        assert "name" in s and "kind" in s and "location" in s, s
        loc = s["location"]
        assert loc["uri"].startswith(ws_uri), (loc, ws_uri)
        rng = loc["range"]
        assert rng["start"]["line"] <= rng["end"]["line"] >= 0, rng
        by_name.setdefault(s["name"], s)
    for name, kind in [("alpha_helper", 12), ("AlphaPoint", 23), ("AlphaKind", 10),
                       ("helper", 12), ("UtilData", 23), ("UtilKind", 10),
                       ("greet", 12), ("Greeting", 23), ("app_entry", 12),
                       ("core_fn", 12)]:
        assert name in by_name, (name, sorted(by_name))
        assert by_name[name]["kind"] == kind, (name, by_name[name])
    for bad in ["ignored_git_fn", "ignored_target_fn", "ignored_nm_fn",
                "ignored_quill_fn", "secret_outside_fn"]:
        assert bad not in by_name, ("unexpected symbol", bad, by_name.get(bad))
    assert "fifo.quill" not in json.dumps(syms), "fifo leaked into workspace symbols"
    low = c.request("workspace/symbol", {"query": "alphapoint"})
    assert low and all("alphapoint" in s["name"].lower() for s in low), low
    assert any(s["name"] == "AlphaPoint" and s["kind"] == 23 for s in low), low
    low2 = c.request("workspace/symbol", {"query": "ALPHA_HELPER"})
    assert any(s["name"] == "alpha_helper" and s["kind"] == 12 for s in low2), low2
    assert c.request("workspace/symbol", {"query": "zzz_no_such_symbol"}) == []
    assert c.request("workspace/symbol", {"query": "secret_outside"}) == []
    repeat = c.request("workspace/symbol", {"query": ""})
    assert repeat == syms, "workspace/symbol result order/content is not deterministic"

    # Unsaved open document is included; closing removes it.
    unsaved_uri = uri_of(os.path.join(ws, "lib", "unsaved.quill"))
    did_open(unsaved_uri, "fn overlayed_symbol() -> int { return 9; }\n")
    up = c.request("workspace/symbol", {"query": "overlayed_symbol"})
    assert len(up) == 1 and up[0]["name"] == "overlayed_symbol" and up[0]["kind"] == 12, up
    assert up[0]["location"]["uri"] == unsaved_uri, up
    close(unsaved_uri)
    assert c.request("workspace/symbol", {"query": "overlayed_symbol"}) == []
    check("workspace/symbol filters case-insensitively, is deterministic, confined and overlay-aware")

    # --- Large document (5000 lines) no panic and timely --------------------
    big_lines = ["struct Point { x: int, y: int, color: str }", "fn big() {"]
    for i in range(4996):
        big_lines.append("    let v%d: int = %d;" % (i, i))
    big_lines.append("    let p: Point = mk();")
    big_lines.append("    p.")
    big_lines.append("}")
    big_src = "\n".join(big_lines) + "\n"
    assert big_src.count("\n") >= 5000, big_src.count("\n")
    did_open(scratch_uri, "fn main() {}\n")
    c.drain()
    did_change(scratch_uri, big_src)
    c.wait_publish(scratch_uri, timeout=15)
    t0 = time.time()
    r = completion(scratch_uri, big_src, "    p.", update=False)
    elapsed = time.time() - t0
    by = items_by_label(r)
    assert {"x", "y", "color"} <= set(by), by
    assert elapsed < 5.0, ("completion on 5000-line document was slow: %.2fs" % elapsed)
    close(scratch_uri)
    check("5000-line document completion succeeds without panic (%.3fs)" % elapsed)

    assert c.request("shutdown", None) is None
    c.send({"jsonrpc": "2.0", "method": "exit"})
    c.finish()

    # --- Workspace file bound (500) ----------------------------------------
    many_ws = os.path.join(base, "many_ws")
    os.makedirs(many_ws, exist_ok=True)
    for i in range(520):
        sub = os.path.join(many_ws, "d%02d" % (i // 20))
        os.makedirs(sub, exist_ok=True)
        with open(os.path.join(sub, "f%03d.quill" % i), "w", encoding="utf-8") as f:
            f.write("fn fn_%03d() -> int { return 1; }\n" % i)
    c2 = Lsp(q)
    try:
        c2.initialize(uri_of(many_ws + "/"))
        many_syms = c2.request("workspace/symbol", {"query": ""})
        assert len(many_syms) == 500, len(many_syms)
        many_uri = uri_of(os.path.join(many_ws, "scratch.quill"))
        c2.notify("textDocument/didOpen", {"textDocument": {
            "uri": many_uri, "languageId": "quill", "version": 1, "text": "import "}})
        mline, mcol = 0, 7
        many_r = c2.request("textDocument/completion", {
            "textDocument": {"uri": many_uri},
            "position": {"line": mline, "character": mcol}})
        many_labels = [i["label"] for i in many_r["items"]]
        assert len(many_labels) == 500, len(many_labels)
        assert many_labels == sorted(many_labels), "bounded import labels not sorted"
        assert c2.request("shutdown", None) is None
        c2.send({"jsonrpc": "2.0", "method": "exit"})
        c2.finish()
    finally:
        if c2.p.poll() is None:
            c2.p.kill()
    check("workspace scans and import completions are bounded to 500 files")
except Exception:
    traceback.print_exc()
    try:
        c.p.kill()
    except Exception:
        pass
    sys.exit(1)
PYEOF

if run_bounded python3 "$work/phase18_client.py" "$Q" "$work" > "$work/out" 2>&1; then
    cat "$work/out"
    echo "PASS phase18 LSP tests"
    exit 0
else
    cat "$work/out"
    echo "FAIL phase18 LSP tests"
    exit 1
fi
