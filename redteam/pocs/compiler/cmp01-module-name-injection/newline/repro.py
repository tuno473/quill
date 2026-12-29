#!/usr/bin/env python3
"""CMP-01: module filename is copied verbatim into C identifiers, allowing
C preprocessor directive injection into the generated .quill/main.c."""
import os, shutil, subprocess, sys, tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../../..", "target/release/quill"))
work = tempfile.mkdtemp(prefix="cmp01_")
try:
    modname = "m\n#error PWNED_BY_MODULE_NAME\n"
    with open(os.path.join(work, modname + ".quill"), "w") as f:
        f.write("fn twice(x: int) -> int { x * 2 }\n")
    with open(os.path.join(work, "main.quill"), "w") as f:
        f.write('import "m\\n#error PWNED_BY_MODULE_NAME\\n" as h;\n')
        f.write("fn main() { println(h.twice(21)); }\n")
    r = subprocess.run([Q, "build", "main.quill", "--emit-c"], cwd=work,
                       capture_output=True, text=True, timeout=30)
    out = r.stdout + r.stderr
    print(out)
    print("returncode:", r.returncode)
    assert "#error PWNED_BY_MODULE_NAME" in out, "preprocessor injection not observed"
    print("CONFIRMED: injected #error directive was processed by the C compiler")
finally:
    shutil.rmtree(work, ignore_errors=True)
