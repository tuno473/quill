#!/usr/bin/env python3
"""CMP2-02: CMP-03 residual gap. exported_symbol_error's fixed denylist does not
cover C header types/macros or Quill runtime enum constants, so exporting one of
these names bypasses E032 and fails later in the C compiler with an internal
'C backend failed (this is a compiler bug)' error."""
import os, shutil, subprocess, sys, tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../../..", "target/release/quill"))
base = "/tmp/quill/redteam/compiler"
os.makedirs(base, exist_ok=True)
work = tempfile.mkdtemp(prefix="cmp2_02_", dir=base)
candidates = [
    "FILE", "fpos_t", "div_t", "ldiv_t", "lldiv_t", "intmax_t", "uintmax_t",
    "NAN", "INFINITY", "HUGE_VAL", "FP_NAN", "QJ_ARR", "QK_STR",
]
controls = ["int", "q_add_i"]  # rejection paths fixed by CMP-03
try:
    bypassed, blocked = [], []
    for name in candidates + controls:
        with open(os.path.join(work, "e.quill"), "w") as f:
            f.write(f'extern fn {name}() -> int {{ return 1 }}\nfn main() {{ println("ok") }}\n')
        r = subprocess.run([Q, "build", "e.quill"], cwd=work,
                           capture_output=True, text=True, timeout=60)
        out = r.stdout + r.stderr
        if "E032" in out:
            blocked.append(name)
        elif "C backend failed" in out:
            bypassed.append(name)
        else:
            print(f"UNEXPECTED for {name} rc={r.returncode}: {out[:200]}")
    print("rejected with E032:", blocked)
    print("bypassed validation, failed in C compiler:", len(bypassed), bypassed)
    assert "int" in blocked and "q_add_i" in blocked, "controls must be rejected"
    assert len(bypassed) >= 8, "expected several denylist gaps"
    print("CONFIRMED: export denylist is incomplete; accepted names hit C backend failure")
finally:
    shutil.rmtree(work, ignore_errors=True)
