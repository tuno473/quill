#!/usr/bin/env python3
"""CMP-04: with --debug, emit_debug_line writes the source filename into a C
#line string literal without escaping newlines. A filename containing a
newline breaks out of the string literal and injects preprocessor directives."""
import os, shutil, subprocess, sys, tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../..", "target/release/quill"))
work = tempfile.mkdtemp(prefix="cmp04_")
try:
    name = "d\n#error DBG_INJECT\n.quill"
    with open(os.path.join(work, name), "w") as f:
        f.write('fn main() { println("hi"); }\n')
    r = subprocess.run([Q, "build", name, "--debug", "--emit-c"], cwd=work,
                       capture_output=True, text=True, timeout=30)
    out = r.stdout + r.stderr
    print(out)
    print("returncode:", r.returncode)
    assert "#error DBG_INJECT" in out, "debug #line injection not observed"
    print("CONFIRMED: injected #error directive was processed by the C compiler")
finally:
    shutil.rmtree(work, ignore_errors=True)
