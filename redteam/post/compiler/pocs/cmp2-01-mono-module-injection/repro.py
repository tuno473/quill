#!/usr/bin/env python3
"""CMP2-01: CMP-01 bypass. HIR monomorphized ADT type names embed the module
name verbatim, so an attacker-controlled module filename injects C preprocessor
directives into the generated .quill/main.c."""
import os, shutil, subprocess, sys, tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../../..", "target/release/quill"))
base = "/tmp/quill/redteam/compiler"
os.makedirs(base, exist_ok=True)
work = tempfile.mkdtemp(prefix="cmp2_01_", dir=base)
try:
    modname = "m\n#error PWNED_MONO_CMP2\n"
    with open(os.path.join(work, modname + ".quill"), "w") as f:
        f.write("struct S { a: int }\nfn make() -> Option[S] { Some(S { a: 1 }) }\n")
    with open(os.path.join(work, "main.quill"), "w") as f:
        f.write('import "m\\n#error PWNED_MONO_CMP2\\n" as m\n')
        f.write('fn main() { match m.make() { Some(s) => println("v=", s.a), None => println("none") } }\n')
    r = subprocess.run([Q, "build", "main.quill", "--emit-c"], cwd=work,
                       capture_output=True, text=True, timeout=60)
    out = r.stdout + r.stderr
    print(out)
    cpath = os.path.join(work, ".quill", "main.c")
    csrc = open(cpath).read() if os.path.exists(cpath) else ""
    injected = [l for l in csrc.splitlines() if l.startswith("#error PWNED_MONO_CMP2")]
    print("injected #error lines in generated C:", len(injected))
    assert injected, "expected #error directive in generated .quill/main.c"
    assert "#error PWNED_MONO_CMP2" in out and r.returncode != 0
    print("CONFIRMED: module filename reached generated C as a live preprocessor directive")
finally:
    shutil.rmtree(work, ignore_errors=True)
