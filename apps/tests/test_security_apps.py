#!/usr/bin/env python3
"""Permanent security regression tests for NET-01..05 and STD-01..02.

Runs the adversarial cases against all three implementations (Quill, C, Rust)
and checks the shared documented policy:
  * HTTP JSON depth limit 400 (401 rejected);
  * digits-only Content-Length: non-digit -> 400, overflow/oversized -> 413;
  * syntax/framing errors take precedence over size limits (400/501 before 413);
  * JSON strings reject invalid UTF-8 and unpaired surrogate escapes;
  * JSON processor trims only ASCII space/tab/CR/LF and folds only ASCII A-Z/a-z;
  * JSON processor accepts -0 as integer 0; rejects lone surrogates, invalid
    UTF-8, NUL in group keys, and over-deep nesting;
  * NET-05 pins the documented concurrency models: stalled/trickling
    clients get 408 within the bounded deadline, and four stalled clients
    delay /health only by a bounded timeout-scaled amount on the blocking
    C/Rust examples; Quill's nonblocking event loop must still serve a fast
    request while 128 slow clients are held open (see apps/http_server/README.md).

Usage: python3 apps/tests/test_security_apps.py [impl ...]
"""
import json
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BINS = {
    "quill": {
        "processor": ROOT / "json_processor/.quill/processor",
        "server": ROOT / "http_server/.quill/server",
    },
    "c": {
        "processor": ROOT / "json_processor/processor",
        "server": ROOT / "http_server/server",
    },
    "rust": {
        "processor": ROOT / "json_processor/processor_rs",
        "server": ROOT / "http_server/server_rs",
    },
}


class Report:
    def __init__(self):
        self.total = 0
        self.failures = []

    def check(self, impl, name, cond, detail=""):
        self.total += 1
        if not cond:
            self.failures.append((impl, name, detail))
            print(f"  FAIL [{impl}] {name}: {detail}")
        return cond


def run_proc(binp, data, args=(), timeout=15):
    with tempfile.TemporaryDirectory(prefix="quill_sec_proc_") as td:
        T = Path(td)
        inp = T / "in.json"
        out = T / "out.json"
        inp.write_bytes(data if isinstance(data, bytes) else data.encode("utf-8"))
        r = subprocess.run(
            [str(binp), str(inp), str(out)] + [str(a) for a in args],
            capture_output=True,
            timeout=timeout,
            stdin=subprocess.DEVNULL,
            env={"LC_ALL": "C.UTF-8", "PATH": "/usr/bin:/bin"},
        )
        parsed = None
        if out.exists():
            try:
                parsed = json.loads(out.read_text(encoding="utf-8"))
            except Exception as e:
                parsed = f"parse-error {e}"
        return r, parsed


def test_processor(impl, binp, rep):
    def ck(name, cond, detail=""):
        return rep.check(impl, "processor:" + name, cond, detail)

    # STD-01: ASCII-only trim and case folding, identical across implementations.
    unicode_recs = [
        {"id": 1, "name": "  ÑANDÚ  ", "group": " g ", "score": 60, "tags": ["  Á  "]},
        {"id": 2, "name": "İSTANBUL", "group": "ß", "score": 60, "tags": ["Σ"]},
        {"id": 3, "name": "foo", "group": " h ", "score": 60,
         "tags": [" tag　"]},
        {"id": 4, "name": "  Alpha\t", "group": "\tcore\r\n", "score": 60,
         "tags": [" A\n"]},
    ]
    r, out = run_proc(binp, json.dumps(unicode_recs, ensure_ascii=False))
    ck("ascii policy rc0", r.returncode == 0 and r.stderr == b"",
       f"rc={r.returncode} err={r.stderr!r}")
    items = out.get("items", []) if isinstance(out, dict) else []
    got = [(i.get("name"), i.get("group"), i.get("tags")) for i in items]
    expected = [
        ("ÑandÚ", "G", ["Á"]),
        ("İstanbul", "ß", ["Σ"]),
        ("foo", " H ", [" tag　"]),
        ("alpha", "CORE", ["a"]),
    ]
    ck("ascii policy items", got == expected, f"got {got!r}")
    groups = out.get("groups", {}) if isinstance(out, dict) else {}
    ck("ascii policy groups", groups == {
        "G": {"count": 1, "sum_score": 120, "max_score": 120},
        "ß": {"count": 1, "sum_score": 120, "max_score": 120},
        " H ": {"count": 1, "sum_score": 120, "max_score": 120},
        "CORE": {"count": 1, "sum_score": 120, "max_score": 120},
    }, f"got {groups!r}")

    # STD-02: -0 is integer 0 in id and score positions.
    raw = b'[{"id":-0,"name":"x","group":"g","score":-0,"tags":[]}]'
    r, out = run_proc(binp, raw, args=("-100",))
    ck("-0 accepted as int 0 rc0", r.returncode == 0 and r.stderr == b"",
       f"rc={r.returncode} err={r.stderr!r}")
    ok = (isinstance(out, dict) and out.get("kept") == 1 and out.get("sum_score") == 0
          and len(out.get("items", [])) == 1
          and out["items"][0].get("id") == 0 and out["items"][0].get("score") == 0)
    ck("-0 id/score become 0", ok, f"got {out!r}")

    # STD-02 / NET-04 policy: lone surrogates, bad pairs and invalid UTF-8 rejected.
    bad = {
        "lone high surrogate": b'[{"id":1,"name":"a\\ud800b","group":"g","score":60,"tags":[]}]',
        "lone low surrogate": b'[{"id":1,"name":"a\\udc00b","group":"g","score":60,"tags":[]}]',
        "bad surrogate pair": b'[{"id":1,"name":"a\\ud800\\u0041b","group":"g","score":60,"tags":[]}]',
        "invalid utf8 byte": b'[{"id":1,"name":"a\xffb","group":"g","score":60,"tags":[]}]',
        "overlong utf8": b'[{"id":1,"name":"a\xc0\xafb","group":"g","score":60,"tags":[]}]',
        "utf8 surrogate": b'[{"id":1,"name":"a\xed\xa0\x80b","group":"g","score":60,"tags":[]}]',
        "NUL in group": b'[{"id":1,"name":"a","group":"g\\u0000x","score":60,"tags":[]}]',
        "deep nesting": b"[" * 1000 + b"0" + b"]" * 1000,
    }
    for name, data in bad.items():
        r, out = run_proc(binp, data)
        ck(f"rejects {name}", r.returncode == 3 and r.stderr.startswith(b"error:"),
           f"rc={r.returncode} err={r.stderr!r}")

    # Valid surrogate pair and valid 4-byte UTF-8 accepted and preserved.
    raw = b'[{"id":1,"name":"a\\ud83d\\ude00b","group":"g","score":60,"tags":[]}]'
    r, out = run_proc(binp, raw)
    ok = (r.returncode == 0 and isinstance(out, dict) and out.get("kept") == 1
          and out["items"][0].get("name") == "a😀b")
    ck("valid surrogate pair accepted", ok, f"rc={r.returncode} out={out!r} err={r.stderr!r}")


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def start_server(binp, port):
    proc = subprocess.Popen(
        [str(binp), str(port)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
    )
    deadline = time.time() + 5.0
    while time.time() < deadline:
        if proc.poll() is not None:
            err = proc.stderr.read().decode("utf-8", "replace") if proc.stderr else ""
            raise RuntimeError(f"server exited early rc={proc.returncode}: {err!r}")
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=0.2)
            s.close()
            return proc
        except OSError:
            time.sleep(0.02)
    proc.terminate()
    raise RuntimeError("server did not start listening")


def raw_status(port, data, timeout=3.0):
    s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
    s.settimeout(timeout)
    s.sendall(data)
    chunks = []
    while True:
        try:
            b = s.recv(65536)
        except (socket.timeout, ConnectionResetError):
            break
        if not b:
            break
        chunks.append(b)
    s.close()
    resp = b"".join(chunks)
    line = resp.split(b"\r\n", 1)[0].decode("latin1", "replace")
    code = None
    parts = line.split()
    if len(parts) >= 2:
        try:
            code = int(parts[1])
        except ValueError:
            pass
    return code, resp


def post(body, headers=()):
    if isinstance(body, str):
        body = body.encode("utf-8")
    h = b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: " + str(len(body)).encode() + b"\r\n"
    for extra in headers:
        h += extra if isinstance(extra, bytes) else extra.encode("latin1")
        h += b"\r\n"
    return h + b"\r\n" + body


def test_http(impl, binp, rep):
    def ck(name, cond, detail=""):
        return rep.check(impl, "http:" + name, cond, detail)

    port = free_port()
    proc = None
    try:
        proc = start_server(binp, port)
    except Exception as e:
        ck("server startup", False, str(e))
        return
    try:
        # NET-01: shared JSON nesting limit is 400.
        ck("json depth 400 accepted",
           raw_status(port, post(b"[" * 400 + b"0" + b"]" * 400))[0] == 200)
        ck("json depth 401 rejected",
           raw_status(port, post(b"[" * 401 + b"0" + b"]" * 401))[0] == 400)

        # NET-02: digits-only Content-Length overflow -> 413, non-digits -> 400.
        for cl in (b"999999999999999999999999999999999999", b"18446744073709551616"):
            req = b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: " + cl + b"\r\n\r\n{}"
            ck(f"cl overflow {cl[:8].decode()} -> 413", raw_status(port, req)[0] == 413)
        ck("cl non-digit -> 400", raw_status(port, b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: +2\r\n\r\n")[0] == 400)
        ck("cl whitespace -> 400", raw_status(port, b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 2 2\r\n\r\n")[0] == 400)

        # NET-03: syntax/framing precedence over size limits.
        bad_hdr_big = (b"GET /health HTTP/1.1\r\nHost: x\r\nX Y: z\r\n"
                       b"Content-Length: 99999\r\n\r\n")
        ck("malformed header + huge CL -> 400", raw_status(port, bad_hdr_big)[0] == 400)
        te_cl_big = (b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 99999\r\n"
                     b"Transfer-Encoding: chunked\r\n\r\n")
        ck("TE+CL + huge CL -> 400", raw_status(port, te_cl_big)[0] == 400)
        te_gzip = b"POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\n"
        ck("unsupported TE -> 501", raw_status(port, te_gzip)[0] == 501)
        ck("chunked no CL -> 501", raw_status(port, b"POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n")[0] == 501)

        # NET-04: strict UTF-8 and surrogate pairing in JSON strings.
        strict = [
            ("lone high", b'"\\ud800"', 400),
            ("lone low", b'"\\udc00"', 400),
            ("bad surrogate pair", b'"\\ud800\\u0041"', 400),
            ("valid surrogate pair", b'"\\ud800\\udc00"', 200),
            ("emoji pair", b'"\\ud83d\\ude00"', 200),
            ("invalid utf8", b'"\xc3\x28"', 400),
            ("overlong utf8", b'"\xc0\x80"', 400),
            ("utf8 encoded surrogate", b'"\xed\xa0\x80"', 400),
            ("utf8 out of range", b'"\xf4\x90\x80\x80"', 400),
            ("valid 4-byte utf8", b'"\xf0\x9f\x98\x80"', 200),
            ("raw NUL", b'"a\x00b"', 400),
            ("raw control", b'"a\x1fb"', 400),
        ]
        for name, body, want in strict:
            got, _ = raw_status(port, post(body))
            ck(f"json strict {name} -> {want}", got == want, f"got {got}")

        # NET-05 (documented limitation, see apps/http_server/README.md):
        # per-connection deadlines stay bounded (408) and four stalled clients
        # delay /health only by a bounded timeout-scaled amount. Sustained
        # replenishment of slow connections can still starve workers; see
        # redteam/post/net05/pocs/net05_bounded.py for that measurement.
        def read_first_line(sock, timeout):
            buf = b""
            end = time.monotonic() + timeout
            while b"\r\n" not in buf and time.monotonic() < end:
                sock.settimeout(max(0.01, end - time.monotonic()))
                try:
                    chunk = sock.recv(4096)
                except OSError:
                    break
                if not chunk:
                    break
                buf += chunk
            return buf.split(b"\r\n", 1)[0].decode("latin1", "replace")

        t0 = time.monotonic()
        s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
        try:
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: ")
            line = read_first_line(s, 4.5)
        finally:
            s.close()
        dt = time.monotonic() - t0
        ck("slow idle client -> 408 bounded",
           line.startswith("HTTP/1.1 408") and dt < 4.0,
           f"line={line!r} elapsed={dt:.2f}s")

        t0 = time.monotonic()
        s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
        buf = b""
        next_send = t0 + 0.15
        end = t0 + 6.0
        try:
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: ")
            while time.monotonic() < end and b"\r\n" not in buf:
                now = time.monotonic()
                if now >= next_send:
                    try:
                        s.sendall(b"a")
                    except OSError:
                        pass
                    next_send = now + 0.15
                s.settimeout(0.02)
                try:
                    chunk = s.recv(4096)
                except OSError:
                    continue
                if not chunk:
                    break
                buf += chunk
        finally:
            s.close()
        dt = time.monotonic() - t0
        line = buf.split(b"\r\n", 1)[0].decode("latin1", "replace")
        ck("trickled client -> 408 bounded",
           line.startswith("HTTP/1.1 408") and dt < 4.0,
           f"line={line!r} elapsed={dt:.2f}s")

        stalled = []
        try:
            for _ in range(4):
                s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
                s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: ")
                stalled.append(s)
            time.sleep(0.1)
            t0 = time.monotonic()
            code, _ = raw_status(port, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n",
                                 timeout=8.0)
            dt = time.monotonic() - t0
        finally:
            for s in stalled:
                try:
                    s.close()
                except OSError:
                    pass
        ck("4 stalled clients delay /health bounded", code == 200 and dt < 6.0,
           f"code={code} elapsed={dt:.2f}s")

        # Quill's event loop keeps slow clients in connection state instead of
        # blocking worker threads, so 128 simultaneous slow clients must not
        # delay a fast request.
        if impl == "quill":
            many = []
            try:
                for _ in range(128):
                    s = socket.create_connection(("127.0.0.1", port), timeout=3.0)
                    s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: ")
                    many.append(s)
                time.sleep(0.1)
                t0 = time.monotonic()
                code, _ = raw_status(port, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n",
                                     timeout=2.0)
                dt = time.monotonic() - t0
            finally:
                for s in many:
                    try:
                        s.close()
                    except OSError:
                        pass
            ck("quill serves fast request with 128 slow clients",
               code == 200 and dt < 1.0,
               f"code={code} elapsed={dt:.2f}s")
    finally:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()


def main():
    selected = sys.argv[1:] or list(BINS.keys())
    for s in selected:
        if s not in BINS:
            print(f"unknown impl {s!r}; choose from {list(BINS.keys())}")
            return 2
    rep = Report()
    for impl in selected:
        bins = BINS[impl]
        missing = [k for k, v in bins.items() if not v.exists()]
        if missing:
            print(f"[{impl}] missing binaries: {missing}")
            rep.check(impl, "binaries", False, f"missing {missing}")
            continue
        before = len(rep.failures)
        n = rep.total
        for fn, key in [(test_processor, "processor"), (test_http, "server")]:
            try:
                fn(impl, bins[key], rep)
            except Exception as e:
                rep.check(impl, f"{key}:exception", False, repr(e))
        print(f"[{impl}] {rep.total - n - (len(rep.failures) - before)} passed, {len(rep.failures) - before} failed")
    print(f"TOTAL checks={rep.total} passed={rep.total - len(rep.failures)} failed={len(rep.failures)}")
    if rep.failures:
        print("FAILURES:")
        for impl, name, detail in rep.failures:
            print(f"  [{impl}] {name}: {detail}")
        return 1
    print("ALL APP SECURITY TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
