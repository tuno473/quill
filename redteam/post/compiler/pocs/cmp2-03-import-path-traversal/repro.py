#!/usr/bin/env python3
"""CMP2-03: import paths are joined directly to the importing file's directory,
so absolute paths and '..' escape the project root and compile outside files."""
import os, shutil, subprocess, sys, tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../../..", "target/release/quill"))
base = "/tmp/quill/redteam/compiler"
os.makedirs(base, exist_ok=True)
work = tempfile.mkdtemp(prefix="cmp2_03_", dir=base)
outside = os.path.join(base, "cmp2_03_outside.quill")
try:
    with open(outside, "w") as f:
        f.write("fn secret() -> int { 123 }\n")
    with open(os.path.join(work, "main.quill"), "w") as f:
        # Absolute path without the .quill suffix; loader appends it.
        f.write(f'import "{outside[:-6]}" as o\nfn main() {{ println("out=", o.secret()); }}\n')
    r = subprocess.run([Q, "run", "main.quill"], cwd=work,
                       capture_output=True, text=True, timeout=60)
    print(r.stdout + r.stderr)
    assert r.returncode == 0 and "out=123" in r.stdout, "expected outside module to compile"
    print("CONFIRMED: import resolved a .quill file outside the project root")
finally:
    shutil.rmtree(work, ignore_errors=True)
    if os.path.exists(outside):
        os.remove(outside)
