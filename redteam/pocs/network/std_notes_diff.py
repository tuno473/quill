#!/usr/bin/env python3
import subprocess, os, tempfile, shutil, json

ROOT = "/tmp/quill/redteam_network/std"
BINS = {
    "quill": [ROOT + "/notes/.quill/cli"],
    "c": [ROOT + "/notes/tasks_c_asan"],
    "rust": [os.path.abspath(os.path.join(os.path.dirname(__file__), "../../..", "apps/notes_cli/rust/target/release/tasks_rs"))],
}
ENV = dict(os.environ, ASAN_OPTIONS="detect_leaks=0")

task_file_seeds = [
  None,
  b'',
  b'{"version":1,"tasks":[]}',
  b'{"version":1,"next_id":1,"tasks":[]}',
  b'{"version":1,"next_id":5,"tasks":[]}',
  b'{"version":1,"tasks":[{"id":1,"title":"a","priority":2,"done":false,"tag":"x"}]}',
  b'{"version":1,"tasks":[{"id":3,"title":"c","priority":1,"done":true,"tag":""}]}',
  b'{"version":1,"next_id":"x","tasks":[]}',
  b'{"version":1,"tasks":[{"id":"1","title":"a","priority":2,"done":false,"tag":""}]}',
  b'{"version":1,"tasks":[{"id":1,"title":"a","priority":2,"done":false,"tag":"","extra":1}]}',
  b'{"version":1,"tasks":[{"id":1,"title":"a","priority":2,"done":false,"tag":"x"}],"next_id":7}',
  b'{"tasks":[]}',
  b'{"version":1,"tasks":[],"config":{}}',
  b'null', b'[]', b'{bad',
]
cfg_seeds = [
  None, b'', b'{}',
  b'{"default_priority":2,"max_title":50}',
  b'{"default_priority":0}',
  b'{"default_priority":10,"max_title":1}',
  b'{"default_priority":-1}',
  b'{"file":"other.json"}',
  b'{"default_priority":99999999999999999999}',
  b'{"default_priority":"2"}',
  b'{"unknown":1}',
]
cmds = [
  ["add","hello"], ["add","hello","--priority","3"], ["add","hello","--tag","t"],
  ["add","hello","--priority","-1"], ["add","hello","--priority","99999999999999999999"],
  ["add",""], ["add","   "], ["add","x"*200],
  ["list"], ["list","--json"], ["list","--pending"],
  ["done","1"], ["done","0"], ["done","-1"], ["done","abc"], ["done","99999999999999999999"],
  ["remove","1"], ["remove","abc"], ["stats"], ["stats","--json"],
  ["validate"], ["export","out.json"], ["export","/nonexistent/x.json"],
  ["validate","extra"], ["add"], ["bogus"],
]

def run(binp, data, cfg, cmd):
    d = tempfile.mkdtemp(prefix="tn_", dir=ROOT)
    try:
        f = os.path.join(d,"tasks.json"); c = os.path.join(d,"cfg.json")
        if data is not None: open(f,"wb").write(data)
        if cfg is not None: open(c,"wb").write(cfg)
        args = ["timeout","5"] + binp + ["--file",f,"--config",c] + cmd
        p = subprocess.run(args, capture_output=True, env=ENV, timeout=8, cwd=d)
        out = open(f,"rb").read() if os.path.exists(f) else None
        exp = open(os.path.join(d,"out.json"),"rb").read() if os.path.exists(os.path.join(d,"out.json")) else None
        return p.returncode, p.stdout, p.stderr, out, exp
    except Exception as e:
        return ("ERR", str(e).encode(), b"", None, None)
    finally:
        shutil.rmtree(d, ignore_errors=True)

def norm_rc_io(r):
    rc, so, se, f, exp = r
    return (rc, f, exp)

def norm_full(r):
    rc, so, se, f, exp = r
    return (rc, so, f, exp)

divs = 0
for data in task_file_seeds:
    for cfg in cfg_seeds:
        for cmd in cmds:
            # only run full cross-product where data/cfg small: too big; filter
            pass
# sample structured subset: each data x one cmd rotation, each cfg x one cmd rotation
import itertools, random
rnd = random.Random(7)
cases = []
for i,data in enumerate(task_file_seeds):
    for cmd in rnd.sample(cmds, 6): cases.append((data, None, cmd))
for i,cfg in enumerate(cfg_seeds):
    for cmd in rnd.sample(cmds, 6): cases.append((None, cfg, cmd))
cases += [(None,None,c) for c in cmds]
cases += [(b'{"version":1,"tasks":[{"id":1,"title":"a","priority":2,"done":false,"tag":""}]}', c, cmd) for c in cfg_seeds for cmd in [["add","hi"],["list"],["stats"],["validate"]]]

seen = set()
for data, cfg, cmd in cases:
    key=(data,cfg,tuple(cmd))
    if key in seen: continue
    seen.add(key)
    res = {k: run(b, data, cfg, cmd) for k,b in BINS.items()}
    fulls = {k: norm_full(res[k]) for k in BINS}
    # compare only rc+stdout+file; stderr paths include tmpdir? no, same tmp dirs differ per bin (different temp dirs) - compare rc/stdout/file
    ks = {k: json.dumps([fulls[k][0], fulls[k][1].decode('utf-8','replace'), fulls[k][2].decode('utf-8','replace') if fulls[k][2] else None, fulls[k][3].decode('utf-8','replace') if fulls[k][3] else None]) for k in BINS}
    if len(set(ks.values())) > 1:
        divs += 1
        if divs <= 25:
            print("="*60); print("DIV data=", repr(data)[:80], "cfg=", repr(cfg), "cmd=", cmd)
            for k in BINS:
                rc, so, se, f, exp = res[k]
                print(" ", k, "rc=", rc, "stdout=", so.decode('utf-8','replace').strip()[:150], "stderr=", se.decode('utf-8','replace').strip()[:150])
                if f is not None: print("      file=", f[:220].decode('utf-8','replace'))
print("TOTAL", len(seen), "DIVERGENCES", divs)
