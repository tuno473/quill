#!/usr/bin/env python3
import subprocess, os, json, sys, tempfile, shutil

ROOT = "/tmp/quill/redteam_network/std"
BINS = {
    "quill": [ROOT + "/processor/.quill/processor"],
    "c": [ROOT + "/processor/processor_c_asan"],
    "rust": [os.path.abspath(os.path.join(os.path.dirname(__file__), "../../..", "apps/json_processor/rust/target/release/processor_rs"))],
}
ENV = dict(os.environ, ASAN_OPTIONS="detect_leaks=0")

def rec(**kw):
    d = {"id":1,"name":"Alice","group":"Staff","score":100,"tags":["A","b"]}
    d.update(kw)
    return d

cases = []
def add(name, data, extra=None):
    if not isinstance(data, bytes):
        data = data.encode("utf-8") if isinstance(data, str) else json.dumps(data).encode()
    cases.append((name, data, extra or []))

add("basic", [rec(), rec(id=2,name=" Bob ",group=" staff ",score=60,tags=[" X ","y"])])
add("min_score_60", [rec(), rec(id=2,name="B",group="g",score=60)], ["60"])
add("min_score_plus", [rec()], ["+10"])
add("min_score_neg", [rec()], ["-10"])
add("min_score_minint", [rec()], ["-9223372036854775808"])
add("min_score_overflow", [rec()], ["9223372036854775808"])
add("min_score_space", [rec()], [" 10"])
add("empty_arr", [])
add("bad_root", {"a":1})
add("bad_record", [1])
add("missing_field", [{"id":1,"name":"a","group":"g","score":1}])
add("wrong_type_score", [rec(score="10")])
add("tag_nonstr", [rec(tags=[1])])
add("dup_keys", '{"total":1,"id":1,"name":"A","name":"B","group":"G","score":10,"tags":[]}')
add("score_max_ok", [rec(score=4611686018427387903)], ["-9223372036854775808"])
add("score_overflow", [rec(score=4611686018427387904)], ["-9223372036854775808"])
add("score_int64min", [rec(score=-9223372036854775808)], ["-9223372036854775808"])
add("score_int64max", [rec(score=9223372036854775807)], ["-9223372036854775808"])
add("score_big_num", '[{"id":1,"name":"a","group":"g","score":9223372036854775808,"tags":[]}]')
add("score_float", '[{"id":1,"name":"a","group":"g","score":10.0,"tags":[]}]')
add("score_exp", '[{"id":1,"name":"a","group":"g","score":1e1,"tags":[]}]')
add("id_big", '[{"id":99999999999999999999,"name":"a","group":"g","score":10,"tags":[]}]')
add("id_neg_zero", '[{"id":-0,"name":"a","group":"g","score":-0,"tags":[]}]')
add("id_min", '[{"id":-9223372036854775808,"name":"a","group":"g","score":10,"tags":[]}]')
add("ws_unicode_nbsp", [rec(name="\u00a0Alice\u00a0", group="\u00a0G\u00a0", tags=["\u00a0t\u00a0"])])
add("ws_unicode_em", [rec(name="\u2003Alice\u2003", group="\u2003G\u2003")])
add("ws_unicode_ideo", [rec(name="\u3000Alice\u3000", group="\u3000G\u3000")])
add("ws_ascii_vt_ff", [rec(name="\x0bAlice\x0c", group="\x0bG\x0c")])
add("case_latin1", [rec(name="ÄÖÜß", group="äöüß")])
add("case_turkish", [rec(name="İSTANBUL", group="istanbul")])
add("case_greek", [rec(name="ΣΟΦΟΣ", group="σοφος")])
add("case_cyrillic", [rec(name="ПРИВЕТ", group="привет")])
add("nul_name", '[{"id":1,"name":"a\\u0000b","group":"g","score":10,"tags":[]}]')
add("nul_group", '[{"id":1,"name":"a","group":"g\\u0000x","score":10,"tags":[]}]')
add("nul_tag", '[{"id":1,"name":"a","group":"g","score":10,"tags":["a\\u0000b"]}]')
add("lone_surrogate", '[{"id":1,"name":"a\\ud800b","group":"g","score":10,"tags":[]}]')
add("valid_surrogate_pair", '[{"id":1,"name":"a\\ud83d\\ude00b","group":"g","score":10,"tags":[]}]')
add("bad_utf8_string", b'[{"id":1,"name":"a\xffb","group":"g","score":10,"tags":[]}]')
add("bom", b'\xef\xbb\xbf[]')
add("raw_nul", b'[{"id":1,"name":"a\x00b","group":"g","score":10,"tags":[]}]')
add("trailing_garbage", b'[] x')
add("empty_file", b'')
add("deep_129", b'['*129 + b'0' + b']'*129)
add("deep_400", b'['*400 + b'0' + b']'*400)
add("deep_401", b'['*401 + b'0' + b']'*401)
add("deep_1000", b'['*1000 + b'0' + b']'*1000)
add("escape_chars", [rec(name="a/b\"\\\n\t\x00", group="g", tags=["\u2028\u2029é"])])
add("group_sort", [rec(id=1,group="b"), rec(id=2,group="A"), rec(id=3,group="ä"), rec(id=4,group="a")])
add("trim_only_group", [rec(group="   ", name="   ", tags=["   "])])

def run(binp, inp, extra, tag):
    d = tempfile.mkdtemp(prefix="jp_", dir=ROOT)
    ip = os.path.join(d, "in.json"); op = os.path.join(d, "out.json")
    with open(ip, "wb") as f: f.write(inp)
    try:
        p = subprocess.run(["timeout","10"]+binp+[ip,op]+extra, capture_output=True, env=ENV, timeout=15)
        out = open(op,"rb").read() if os.path.exists(op) else None
        return p.returncode, out, p.stdout, p.stderr
    finally:
        shutil.rmtree(d, ignore_errors=True)

divs = 0
for name, inp, extra in cases:
    res = {}
    for k, b in BINS.items():
        res[k] = run(b, inp, extra, k)
    outs = {}
    for k,(rc,out,so,se) in res.items():
        try: parsed = json.loads(out.decode("utf-8","replace")) if out is not None else None
        except Exception: parsed = out
        outs[k] = (rc, parsed, so.decode("utf-8","replace").strip())
    keys = {k: json.dumps(outs[k], sort_keys=True, ensure_ascii=False) for k in outs}
    if len(set(keys.values())) > 1:
        divs += 1
        print("="*70); print("DIVERGENCE", name)
        for k in BINS:
            rc,out,so,se = res[k]
            se_s = se.decode("utf-8","replace").strip().replace("\n"," | ")
            print(" ", k, "rc=",rc, "stdout=", so.decode("utf-8","replace").strip()[:100], "stderr=", se_s[:200])
            if out is not None:
                try: print("      out=", json.dumps(json.loads(out.decode("utf-8","replace")), ensure_ascii=False, sort_keys=True)[:400])
                except Exception: print("      rawout=", out[:300])
    else:
        print("same", name)
print("TOTAL", len(cases), "DIVERGENCES", divs)
