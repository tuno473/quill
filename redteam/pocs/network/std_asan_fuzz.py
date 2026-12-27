#!/usr/bin/env python3
import subprocess, os, random, tempfile, shutil, sys, json

ROOT = os.path.join(tempfile.gettempdir(), "quill-redteam-network", "std")
ENV = dict(os.environ, ASAN_OPTIONS="detect_leaks=0")
PROC = ROOT + "/processor/processor_c_asan"
TASKS = ROOT + "/notes/tasks_c_asan"

seeds = [
 b'[{"id":1,"name":"A","group":"G","score":60,"tags":["x"]}]',
 b'[]', b'{"a":1}', b'[{"id":-9223372036854775808,"name":"a","group":"g","score":-9223372036854775808,"tags":[]}]',
 b'[{"id":1,"name":"\\u0000\\ud800\\ud83d\\ude00","group":"\\u00df","score":60,"tags":["\\uffff"]}]',
 b'[{"id":1,"name":"a","group":"g","score":60,"tags":[]},{"id":2,"name":"b","group":"G","score":60,"tags":[]}]',
]
seen = set()
hits = []

def check(p, tag):
    if b"AddressSanitizer" in p.stderr or b"runtime error:" in p.stderr or p.returncode not in (0,1,2,3,4) and p.returncode > 0 and p.returncode != 124:
        if tag not in seen:
            seen.add(tag); hits.append((tag, p.returncode, p.stderr[:800]))

# --- processor fuzz ---
rnd = random.Random(1234)
for i in range(350):
    if i < len(seeds):
        data = seeds[i]
    else:
        data = bytearray(rnd.choice(seeds))
        for _ in range(rnd.randint(1, 6)):
            op = rnd.choice(["ins","del","flip","trunc","dup","swap"])
            if not data: break
            pos = rnd.randrange(len(data))
            if op == "ins": data.insert(pos, rnd.choice([0,0x22,0x5b,0x5d,0x7b,0x7d,0x5c,0x2c,0x3a,0x2d,0xff,0x80,0x0a,rnd.randrange(256)]))
            elif op == "del": del data[pos]
            elif op == "flip": data[pos] ^= 1 << rnd.randrange(8)
            elif op == "trunc": data = data[:pos]
            elif op == "dup": data = data + data[pos:pos+rnd.randint(1,20)]
            else:
                j = rnd.randrange(len(data)); data[pos], data[j] = data[j], data[pos]
        data = bytes(data)
    d = tempfile.mkdtemp(prefix="fzp_", dir=ROOT)
    try:
        ip = os.path.join(d, "in.json"); op = os.path.join(d, "out.json")
        open(ip, "wb").write(data)
        extra = rnd.choice([[], ["60"], ["-9223372036854775808"], ["abc"]])
        p = subprocess.run(["timeout","5",PROC,ip,op]+extra, capture_output=True, env=ENV, timeout=8)
        check(p, "proc:"+repr(data[:60]))
    except subprocess.TimeoutExpired:
        hits.append(("proc-timeout", i, repr(data[:200])))
    finally:
        shutil.rmtree(d, ignore_errors=True)

# --- notes fuzz: data file and config file ---
def run_tasks(args, data=None, cfg=None):
    d = tempfile.mkdtemp(prefix="fzn_", dir=ROOT)
    try:
        f = os.path.join(d, "tasks.json"); c = os.path.join(d, "cfg.json")
        if data is not None: open(f,"wb").write(data)
        if cfg is not None: open(c,"wb").write(cfg)
        full = ["timeout","5",TASKS,"--file",f,"--config",c]+args
        p = subprocess.run(full, capture_output=True, env=ENV, timeout=8, cwd=d)
        out = open(f,"rb").read() if os.path.exists(f) else None
        return p, out
    finally:
        shutil.rmtree(d, ignore_errors=True)

task_seeds = [
 b'{"version":1,"tasks":[]}',
 b'{"version":1,"tasks":[{"id":1,"title":"a","priority":2,"done":false,"tag":"x"}]}',
 b'{"version":1,"next_id":5,"tasks":[]}',
 b'{}', b'[]', b'null', b'', b'{"version":2,"tasks":[]}',
]
cfg_seeds = [ b'{}', b'{"default_priority":2,"max_title":50}', b'{"default_priority":-5}', b'{"max_title":0}', b'{"default_priority":99999999999999999999}', b'null', b'[]', b'' ]
cmds = [["add","hello"],["add","x","--priority","3","--tag","t"],["list"],["list","--json"],["list","--pending"],["done","1"],["remove","1"],["stats"],["validate"],["export","out.json"],["add",""],["done","abc"],["done","9999999999999999999999"],["add","t","--priority"],["bogus"]]
rnd = random.Random(99)
for i in range(350):
    data = rnd.choice(task_seeds); cfg = rnd.choice(cfg_seeds)
    cmd = rnd.choice(cmds)
    if i % 3 == 0:
        data = bytearray(data)
        for _ in range(rnd.randint(1,4)):
            if not data: break
            op = rnd.choice(["ins","del","flip"])
            pos = rnd.randrange(len(data))
            if op=="ins": data.insert(pos, rnd.randrange(256))
            elif op=="del": del data[pos]
            else: data[pos] ^= 1 << rnd.randrange(8)
        data = bytes(data)
    try:
        p, out = run_tasks(cmd, data, cfg)
        check(p, "tasks:"+repr(cmd)+repr(data[:40]))
    except subprocess.TimeoutExpired:
        hits.append(("tasks-timeout", i, repr(cmd)+repr(data[:100])))

print("PROCESSOR/TASKS ASAN HITS:", len(hits))
for h in hits[:20]: print(h)
