#!/usr/bin/env python3
import socket, subprocess, time, os, sys, json, random, itertools, tempfile
BASE = os.path.join(tempfile.gettempdir(), "quill-redteam-network", "http")
SERVERS = {"quill": BASE + "/.quill/server", "c": BASE + "/server_c", "rust": BASE + "/server_rs"}

def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p

def start(cmd, port):
    p = subprocess.Popen(["timeout", "120", cmd, str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=BASE)
    for _ in range(100):
        try: s = socket.create_connection(("127.0.0.1", port), timeout=0.2); s.close(); return p
        except OSError: time.sleep(0.05)
    return p

def req(addr, data):
    s = socket.socket(); s.settimeout(1.5)
    try:
        s.connect(addr); s.sendall(data); s.shutdown(socket.SHUT_WR)
        out = b""
        while True:
            try: b = s.recv(65536)
            except socket.timeout: return b"TIMEOUT"
            if not b: break
            out += b
            if len(out) > 50000: break
        line = out.split(b"\r\n",1)[0]
        return line
    except Exception as e:
        return ("ERR:"+type(e).__name__).encode()
    finally: s.close()

methods = ["GET","POST","get","G@T","","HEAD","OPTIONS"]
targets = ["/health","/json","/hello","/echo","/x","//health","/health?","/%68ealth","/he\talth","","/health "]
versions = ["HTTP/1.1","HTTP/1.0","HTTP/1.2","HTTP/2.0","http/1.1","HTTP/1.01",""]
sp = [" ","  ","\t"," \t"]
hnames = ["Content-Length","content-length","CONTENT-LENGTH","Transfer-Encoding","transfer-encoding","Host","X","X Y","X:Y","X\tY",""]
hvals = ["0","2","-1","+2"," 2 ","0002","8192","8193","99999999999999999999","identity","Identity"," identity ","chunked","identity, identity",""," gzip","2\t"]
seps = [": ",":",":\t"," : ","::"]

def gen(seed):
    rnd = random.Random(seed)
    m = rnd.choice(methods); t = rnd.choice(targets); v = rnd.choice(versions)
    sp1 = rnd.choice(sp) if rnd.random()<0.15 else " "
    sp2 = rnd.choice(sp) if rnd.random()<0.15 else " "
    rl = m + sp1 + t + sp2 + v
    lines = [rl]
    nh = rnd.randint(0,3)
    cl_total = None
    for _ in range(nh):
        hn = rnd.choice(hnames); hv = rnd.choice(hvals); sep = rnd.choice(seps)
        line = hn + sep + hv
        lines.append(line)
        if hn.lower() == "content-length":
            try: cl_total = int(hv.strip())
            except: pass
    term = rnd.choice(["\r\n\r\n", "\r\n\r\n", "\r\n\r\n", "\n\n"])
    body = b""
    if rnd.random()<0.5:
        body = rnd.choice([b"{}", b"[]", b"", b"{}EXTRA", b"\x00{}", b"{\"a\":1}"])
    raw = (("\r\n".join(lines) + term).encode("latin1")) + body
    return raw

if __name__ == "__main__":
    N = int(sys.argv[1]) if len(sys.argv)>1 else 1200
    ports = {k: free_port() for k in SERVERS}
    procs = {k: start(SERVERS[k], ports[k]) for k in SERVERS}
    divs = []
    try:
        for i in range(N):
            data = gen(i)
            res = {}
            for k in SERVERS:
                res[k] = req(("127.0.0.1", ports[k]), data)
            if len(set(res.values())) > 1:
                divs.append((i, data, res))
    finally:
        for p in procs.values():
            p.terminate()
            try: p.wait(timeout=2)
            except Exception: p.kill()
    print("total", N, "divergences", len(divs))
    with open(os.path.join(BASE, "fuzz_divs.json"), "w") as f:
        json.dump([(i, d.decode("latin1"), {k: v.decode("latin1") for k,v in r.items()}) for i,d,r in divs], f, indent=1)
    for i,d,r in divs[:30]:
        print(i, repr(d), {k:v.decode('latin1') if isinstance(v,bytes) else v for k,v in r.items()})
