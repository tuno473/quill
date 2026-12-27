#!/usr/bin/env python3
import socket, subprocess, time, os, sys, json, signal, tempfile

BASE = os.path.join(tempfile.gettempdir(), "quill-redteam-network", "http")
SERVERS = {
    "quill": [BASE + "/.quill/server"],
    "c": [BASE + "/server_c"],
    "rust": [BASE + "/server_rs"],
}

def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p

def raw(name, data):
    if isinstance(data, str):
        data = data.encode("latin1")
    return (name, data, None)

def cases():
    C = []
    def add(name, d, pre=None): C.append((name, d.encode("latin1") if isinstance(d,str) else d, pre))
    add("get_health", "GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
    add("get_health_10", "GET /health HTTP/1.0\r\n\r\n")
    add("get_health_nohost", "GET /health HTTP/1.1\r\n\r\n")
    add("post_echo", "POST /echo HTTP/1.1\r\nContent-Length: 7\r\n\r\n{\"a\":1}")
    add("post_echo_empty", "POST /echo HTTP/1.1\r\nContent-Length: 0\r\n\r\n")
    add("post_echo_invalid", "POST /echo HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}")  # actually valid; placeholder
    add("head_health", "HEAD /health HTTP/1.1\r\n\r\n")
    add("get_echo", "GET /echo HTTP/1.1\r\n\r\n")
    add("post_health", "POST /health HTTP/1.1\r\nContent-Length: 0\r\n\r\n")
    add("unknown_path", "GET /nope HTTP/1.1\r\n\r\n")
    add("query_health", "GET /health?x=1 HTTP/1.1\r\n\r\n")
    add("double_space_reqline", "GET  /health HTTP/1.1\r\n\r\n")
    add("tab_reqline", "GET\t/health\tHTTP/1.1\r\n\r\n")
    add("extra_part_reqline", "GET /health HTTP/1.1 x\r\n\r\n")
    add("missing_version", "GET /health\r\n\r\n")
    add("http12", "GET /health HTTP/1.2\r\n\r\n")
    add("lower_method", "get /health HTTP/1.1\r\n\r\n")
    add("lower_http", "GET /health http/1.1\r\n\r\n")
    add("target_no_slash", "GET health HTTP/1.1\r\n\r\n")
    add("absolute_uri", "GET http://x/health HTTP/1.1\r\n\r\n")
    add("star_target", "OPTIONS * HTTP/1.1\r\n\r\n")
    add("nul_in_reqline", b"GET /health\x00 HTTP/1.1\r\n\r\n")
    add("high_byte_path", b"GET /he\x80alth HTTP/1.1\r\n\r\n")
    add("empty_reqline", "\r\n\r\n")
    add("leading_crlf", "\r\nGET /health HTTP/1.1\r\n\r\n")
    add("bare_lf", "GET /health HTTP/1.1\nHost: x\n\n")
    add("crlf_mixed_lf", "GET /health HTTP/1.1\r\nHost: x\n\r\n")
    add("bare_cr_header", "GET /health HTTP/1.1\r\nHost: x\ry\r\n\r\n")
    add("no_colon_header", "GET /health HTTP/1.1\r\nBogus\r\n\r\n")
    add("space_before_colon", "GET /health HTTP/1.1\r\nHost : x\r\n\r\n")
    add("empty_header_name", "GET /health HTTP/1.1\r\n: x\r\n\r\n")
    add("obs_fold", "GET /health HTTP/1.1\r\nHost: x\r\n y\r\n\r\n")
    add("dup_cl_same", "POST /echo HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}")
    add("dup_cl_diff", "POST /echo HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}")
    add("cl_case_mix", "POST /echo HTTP/1.1\r\ncOnTeNt-LeNgTh: 2\r\n\r\n{}")
    add("cl_plus", "POST /echo HTTP/1.1\r\nContent-Length: +2\r\n\r\n{}")
    add("cl_neg", "POST /echo HTTP/1.1\r\nContent-Length: -1\r\n\r\n")
    add("cl_leading_zero", "POST /echo HTTP/1.1\r\nContent-Length: 0002\r\n\r\n{}")
    add("cl_ws", "POST /echo HTTP/1.1\r\nContent-Length: \t 2 \t\r\n\r\n{}")
    add("cl_empty", "POST /echo HTTP/1.1\r\nContent-Length:\r\n\r\n{}")
    add("cl_hex", "POST /echo HTTP/1.1\r\nContent-Length: 0x2\r\n\r\n{}")
    add("cl_huge", "POST /echo HTTP/1.1\r\nContent-Length: 999999999999999999999999999999999999\r\n\r\n{}")
    add("cl_u64overflow", "POST /echo HTTP/1.1\r\nContent-Length: 18446744073709551616\r\n\r\n{}")
    add("cl_8192", "POST /echo HTTP/1.1\r\nContent-Length: 8192\r\n\r\n" + "[" + "1,"*4094 + "1" + "]")
    add("cl_8193", "POST /echo HTTP/1.1\r\nContent-Length: 8193\r\n\r\n")
    add("te_chunked", "POST /echo HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")
    add("te_identity", "POST /echo HTTP/1.1\r\nTransfer-Encoding: identity\r\nContent-Length: 2\r\n\r\n{}")
    add("te_identity_only", "POST /echo HTTP/1.1\r\nTransfer-Encoding: identity\r\n\r\n{}")
    add("te_identity_upper", "POST /echo HTTP/1.1\r\nTransfer-Encoding: IDENTITY\r\nContent-Length: 2\r\n\r\n{}")
    add("te_gzip", "POST /echo HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n")
    add("te_empty", "POST /echo HTTP/1.1\r\nTransfer-Encoding:\r\n\r\n")
    add("te_dup", "POST /echo HTTP/1.1\r\nTransfer-Encoding: identity\r\nTransfer-Encoding: identity\r\n\r\n")
    add("te_chunked_upper", "POST /echo HTTP/1.1\r\nTransfer-Encoding: CHUNKED\r\n\r\n")
    add("te_list", "POST /echo HTTP/1.1\r\nTransfer-Encoding: identity, identity\r\n\r\n")
    add("te_obs_fold", "POST /echo HTTP/1.1\r\nTransfer-Encoding: \r\n identity\r\nContent-Length: 2\r\n\r\n{}")
    add("cl_and_te", "POST /echo HTTP/1.1\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n{}")
    add("cl_te_identity", "POST /echo HTTP/1.1\r\nContent-Length: 2\r\nTransfer-Encoding: identity\r\n\r\n{}")
    add("header_high_byte", b"GET /health HTTP/1.1\r\nX-A: \x80\xff\r\n\r\n")
    add("header_del", b"GET /health HTTP/1.1\r\nX-A: a\x7fb\r\n\r\n")
    add("header_tab_val", "GET /health HTTP/1.1\r\nX-A: a\tb\r\n\r\n")
    add("header_nul_val", b"GET /health HTTP/1.1\r\nX-A: a\x00b\r\n\r\n")
    add("header_colon_in_val", "GET /health HTTP/1.1\r\nX-A: a:b:c\r\n\r\n")
    add("header_empty_val", "GET /health HTTP/1.1\r\nX-A:\r\n\r\n")
    add("header_space_name", "GET /health HTTP/1.1\r\nX A: b\r\n\r\n")
    add("header_bang_name", "GET /health HTTP/1.1\r\nX!A: b\r\n\r\n")
    add("header_paren_name", "GET /health HTTP/1.1\r\nX(A: b\r\n\r\n")
    add("hdr_8191", "GET /health HTTP/1.1\r\nX: " + "a"*(8191-len("GET /health HTTP/1.1\r\nX: ")-4) + "\r\n\r\n")
    add("hdr_8192", "GET /health HTTP/1.1\r\nX: " + "a"*(8192-len("GET /health HTTP/1.1\r\nX: ")-4) + "\r\n\r\n")
    add("hdr_8193", "GET /health HTTP/1.1\r\nX: " + "a"*(8193-len("GET /health HTTP/1.1\r\nX: ")-4) + "\r\n\r\n")
    add("extra_bytes_after_body", "POST /echo HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}GET /health HTTP/1.1\r\n\r\n")
    add("pipelined", "GET /health HTTP/1.1\r\n\r\nGET /json HTTP/1.1\r\n\r\n")
    add("truncated_body", "POST /echo HTTP/1.1\r\nContent-Length: 10\r\n\r\n{}")
    add("cl0_with_body", "POST /echo HTTP/1.1\r\nContent-Length: 0\r\n\r\n{}")
    add("keepalive_hdr", "GET /health HTTP/1.1\r\nConnection: keep-alive\r\n\r\n")
    add("traversal_raw", "GET /../etc/passwd HTTP/1.1\r\n\r\n")
    add("traversal_enc", "GET /%2e%2e/%2e%2e/etc/passwd HTTP/1.1\r\n\r\n")
    # JSON validity cases
    J = [
      ("json_depth_127", "["*127 + "0" + "]"*127),
      ("json_depth_128", "["*128 + "0" + "]"*128),
      ("json_depth_129", "["*129 + "0" + "]"*129),
      ("json_lone_high", '"\\ud800"'),
      ("json_high_low", '"\\ud800\\udc00"'),
      ("json_lone_low", '"\\udc00"'),
      ("json_leading_zero", "01"),
      ("json_neg_zero", "-0"),
      ("json_big_num", "1e999"),
      ("json_trailing_comma", "[1,]"),
      ("json_nul_raw", '"a\x00b"'),
      ("json_bom", "\xef\xbb\xbf{}"),
      ("json_valid_ws", " \t\r\n[1,2,3] "),
      ("json_bad_utf8", b'"\xc3\x28"'),
    ]
    for n, j in J:
        if isinstance(j, str): j = j.encode("latin1")
        add(n, b"POST /echo HTTP/1.1\r\nContent-Length: " + str(len(j)).encode() + b"\r\n\r\n" + j)
    return C

def run_case(addr, data, pre=None):
    fam = socket.AF_INET; s = socket.socket(fam, socket.SOCK_STREAM); s.settimeout(2.0)
    try:
        s.connect(addr)
        s.sendall(data)
        try: s.shutdown(socket.SHUT_WR)
        except OSError: pass
        out = b""
        t0 = time.time()
        try:
            while True:
                b = s.recv(65536)
                if not b: break
                out += b
                if len(out) > 200000: break
        except socket.timeout:
            out += b"<TIMEOUT>"
        return out
    except Exception as e:
        return ("<ERR %r>" % (e,)).encode()
    finally:
        s.close()

def start(cmd, port):
    env = dict(os.environ)
    p = subprocess.Popen(["timeout", "90"] + cmd + [str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=BASE, env=env)
    # wait for port
    for _ in range(100):
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=0.2); s.close(); break
        except OSError: time.sleep(0.05)
    return p

def norm(resp):
    if resp.startswith(b"<ERR") or resp.startswith(b"<TIMEOUT") or b"<TIMEOUT>" in resp:
        return resp.decode("latin1", "replace")
    head, sep, body = resp.partition(b"\r\n\r\n")
    lines = head.split(b"\r\n")
    # strip Date etc none
    hdrs = []
    cl = None
    for l in lines[1:]:
        if l.lower().startswith(b"content-length:"):
            cl = int(l.split(b":",1)[1].strip() or b"-1")
        hdrs.append(l.decode("latin1", "replace"))
    return {"status": lines[0].decode("latin1","replace") if lines else "", "headers": hdrs, "cl": cl, "body_len": len(body), "body": body[:200].decode("latin1","replace")}

def run_server(name, cmd, port):
    p = start(cmd, port)
    results = {}
    try:
        addr = ("127.0.0.1", port)
        for cname, data, pre in cases():
            resp = run_case(addr, data)
            results[cname] = {"raw_len": len(resp), "parsed": norm(resp)}
    finally:
        p.terminate()
        try: p.wait(timeout=3)
        except Exception: p.kill()
    return results

if __name__ == "__main__":
    all_res = {}
    for name, cmd in SERVERS.items():
        port = free_port()
        print("running", name, "port", port, file=sys.stderr)
        all_res[name] = run_server(name, cmd, port)
    outpath = os.path.join(BASE, "diff_results.json")
    with open(outpath, "w") as f: json.dump(all_res, f, indent=1)
    names = list(cases())
    for cname, _, _ in names:
        vals = {s: all_res[s][cname]["parsed"] for s in SERVERS}
        key = {s: json.dumps(vals[s], sort_keys=True) for s in SERVERS}
        if len(set(key.values())) > 1:
            print("="*70); print("DIVERGENCE", cname)
            for s in SERVERS:
                print(" ", s, ":", key[s][:500])
        else:
            print("same", cname, "->", key["quill"][:160])
