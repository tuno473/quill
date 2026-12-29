#!/usr/bin/env python3
"""CMP3-02: MinGW asm-alias export bypasses the identifier probe.

On x86_64-windows-gnu MinGW headers declare `stat` as
`__MINGW_ASM_CALL(stat64i32)`, so the runtime object references the symbol
`stat64i32` (no leading underscore). The source-level declaration probe only
knows C identifiers and accepts `extern fn stat64i32() -> int { return 0 }`.
The generated definition then interposes the runtime's `stat()` call, making
`fs.exists()` report nonexistent paths as present.

Expected on a fixed build: `quill build` fails with E032 for the exported
symbol and this script prints `NOT REPRODUCED` and exits 1. Exit 0 means the
bypass still works (pre-fix on fa7e819 it printed `missing=yes` under Wine).
Cross-compile + Wine only; not a native Windows host test.
"""
import os
import shutil
import subprocess
import sys
import tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../..", "target/release/quill"))
BASE = "/tmp/quill/redteam/third/compiler"
os.makedirs(BASE, exist_ok=True)
TARGET = "x86_64-windows-gnu"


def main() -> int:
    if not shutil.which("zig"):
        print("SKIP: zig not available")
        return 77
    work = tempfile.mkdtemp(prefix="cmp3_02_", dir=BASE)
    try:
        proj = os.path.join(work, "proj")
        os.makedirs(os.path.join(proj, "src"))
        with open(os.path.join(proj, "src", "main.quill"), "w") as f:
            f.write(
                "import fs;\n"
                "extern fn stat64i32() -> int { return 0 }\n"
                "fn main() {\n"
                '    if fs.exists("/definitely/not/here/xyz") { println("missing=yes"); }'
                ' else { println("missing=no"); }\n'
                '    if fs.exists(".") { println("dot=yes"); } else { println("dot=no"); }\n'
                "}\n"
            )
        wrapper = os.path.join(work, "zigcc")
        with open(wrapper, "w") as f:
            f.write(
                "#!/usr/bin/env bash\n"
                "syntax=0\n"
                "args=()\n"
                'for a in "$@"; do\n'
                '  case "$a" in\n'
                "    -pthread|-lm) ;;\n"
                "    -fsyntax-only) syntax=1 ;;\n"
                '    *) args+=("$a") ;;\n'
                "  esac\n"
                "done\n"
                'if [ "$syntax" = 1 ]; then\n'
                f'  exec zig cc -target {TARGET} "${{args[@]}}" -c -o "{work}/probe.o"\n'
                "fi\n"
                f'exec zig cc -target {TARGET} "${{args[@]}}"\n'
            )
        os.chmod(wrapper, 0o755)
        build = subprocess.run(
            [Q, "build", "src/main.quill", "--cc", wrapper, "--link", "-lws2_32"],
            cwd=proj, capture_output=True, text=True, timeout=180,
        )
        if build.returncode != 0:
            out = build.stdout + build.stderr
            if "E032" in out and "stat64i32" in out:
                print("NOT REPRODUCED: exported stat64i32 rejected with E032")
                print(out.strip().splitlines()[-1] if out.strip() else "")
                return 1
            print("BUILD FAILED for an unexpected reason")
            print(out[-2000:])
            return 2
        exe = os.path.join(proj, "src", ".quill", "main")
        if not os.path.isfile(exe):
            print("BUILD reported success but binary is missing")
            return 2
        if not shutil.which("wine"):
            print("built; wine not available to run the Windows binary (inconclusive)")
            return 77
        exe_path = exe + ".exe"
        shutil.copyfile(exe, exe_path)
        env = dict(os.environ, WINEDEBUG="-all")
        run = subprocess.run(["wine", exe_path], cwd=proj, env=env,
                             capture_output=True, text=True, timeout=120)
        lines = [l for l in run.stdout.splitlines() if "=" in l]
        print("wine output:", " ".join(lines))
        if "missing=yes" in run.stdout:
            print("CONFIRMED: exported stat64i32 interposes runtime stat()")
            return 0
        print("built and ran, but interposition was not observed")
        return 2
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
