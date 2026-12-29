#!/usr/bin/env python3
"""CMP3-01: exported-symbol validation probe misses POSIX runtime symbols.

`check_exported_symbols` (src/main.rs) compiles export_probe.c with
`-std=c11` and no feature-test macros, and does not include <dirent.h> or
<signal.h>. glibc only declares POSIX.1-2008/GNU symbols under feature-test
macros, whereas runtime/quill_rt.c defines _GNU_SOURCE/_POSIX_C_SOURCE itself
and calls them. An exported `extern fn` named after such a symbol therefore
passes E032 + the probe, is emitted with a mismatched C signature, and
interposes the runtime's own libc call at link time.

This script builds and runs small Quill programs that export those names and
shows the resulting silent misbehaviour (wrong file permissions, broken
fs.list_dir, bogus time.clock_ms, no-op time.sleep_ms).
"""
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile

Q = sys.argv[1] if len(sys.argv) > 1 else os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../..", "target/release/quill"))
BASE = "/tmp/quill/redteam/third/compiler"
os.makedirs(BASE, exist_ok=True)
WORK = tempfile.mkdtemp(prefix="cmp3_01_", dir=BASE)
TIMEOUT = 30

# 13 POSIX/libc names the runtime calls that pass the probe under -std=c11.
# See runtime/quill_rt.c references in the report.
NAMES = [
    "accept4", "clock_gettime", "closedir", "fchmod", "fchown",
    "freeaddrinfo", "getaddrinfo", "lstat", "nanosleep", "opendir",
    "readdir", "usleep", "kill",
]


def build(proj, src, env=None, emit_c=False):
    os.makedirs(proj, exist_ok=True)
    with open(os.path.join(proj, "main.quill"), "w") as f:
        f.write(src)
    e = dict(os.environ)
    e.update(env or {})
    cmd = [Q, "build", "main.quill"] + (["--emit-c"] if emit_c else [])
    return subprocess.run(cmd, cwd=proj, capture_output=True, text=True,
                          timeout=TIMEOUT, env=e)


def run(proj):
    return subprocess.run([os.path.join(proj, ".quill", "main")], cwd=proj,
                          capture_output=True, text=True, timeout=10)


def case(name, src, env=None):
    proj = os.path.join(WORK, name)
    r = build(proj, src, env=env)
    if r.returncode != 0:
        raise AssertionError(f"{name}: build failed rc={r.returncode}\n{r.stdout}{r.stderr}")
    rr = run(proj)
    if rr.returncode != 0:
        raise AssertionError(f"{name}: run failed rc={rr.returncode}\n{rr.stdout}{rr.stderr}")
    return proj, rr.stdout.strip()


try:
    # 1. Every one of the 13 names is accepted by the frontend and probe.
    for n in NAMES:
        r = build(os.path.join(WORK, "probe_" + n),
                  f'extern fn {n}() -> int {{ return 0 }}\n'
                  f'fn main() {{ println("ok"); }}\n')
        assert r.returncode == 0, f"{n} was rejected (rc={r.returncode}): {r.stdout}{r.stderr}"
    print(f"BYPASS: {len(NAMES)}/{len(NAMES)} POSIX/libc names pass E032 + export probe")

    # 2. opendir: runtime's fs.list_dir calls the exported stub instead of libc.
    _, ctrl = case("opendir_ctrl",
                   'fn main() { println("count=", fs.list_dir(".").len()); }\n')
    ctrl_count = int(re.search(r"count=(\d+)", ctrl).group(1))
    assert ctrl_count > 0, ctrl
    proj, stub = case("opendir_stub",
                      'extern fn opendir() -> int { return 0 }\n'
                      'fn main() { println("count=", fs.list_dir(".").len()); }\n')
    stub_count = int(re.search(r"count=(\d+)", stub).group(1))
    assert stub_count == 0, f"expected 0 entries, got {stub}\n{stub}"
    print(f"OPENDIR: control count={ctrl_count}, exported opendir stub -> count={stub_count}")

    # 3. Legacy backend is affected too.
    _, legacy = case("opendir_legacy",
                     'extern fn opendir() -> int { return 0 }\n'
                     'fn main() { println("count=", fs.list_dir(".").len()); }\n',
                     env={"QUILL_BACKEND": "legacy"})
    assert legacy.endswith("count=0"), legacy
    print(f"OPENDIR legacy backend: {legacy}")

    # 4. fchmod: fs.write_atomic's permission preservation is silently skipped.
    src_ctrl = 'fn main() { println("w=", fs.write_atomic("p.txt", "newdata")); }\n'
    src_stub = ('extern fn fchmod() -> int { return 0 }\n'
                'fn main() { println("w=", fs.write_atomic("p.txt", "newdata")); }\n')
    pc = os.path.join(WORK, "fchmod_ctrl")
    os.makedirs(pc, exist_ok=True)
    open(os.path.join(pc, "p.txt"), "w").write("old")
    os.chmod(os.path.join(pc, "p.txt"), 0o600)
    build(pc, src_ctrl)
    run(pc)
    ctrl_mode = stat.S_IMODE(os.stat(os.path.join(pc, "p.txt")).st_mode)
    ps = os.path.join(WORK, "fchmod_stub")
    os.makedirs(ps, exist_ok=True)
    open(os.path.join(ps, "p.txt"), "w").write("old")
    os.chmod(os.path.join(ps, "p.txt"), 0o600)
    build(ps, src_stub)
    run(ps)
    stub_mode = stat.S_IMODE(os.stat(os.path.join(ps, "p.txt")).st_mode)
    assert ctrl_mode == 0o600 and stub_mode == 0o644, (oct(ctrl_mode), oct(stub_mode))
    print(f"FCHMOD: control keeps {oct(ctrl_mode)}, exported fchmod stub widens to {oct(stub_mode)}")

    # 5. clock_gettime: uninitialized timespec -> garbage time.clock_ms().
    _, ctrl_t = case("clock_ctrl", 'fn main() { println("t=", time.clock_ms()); }\n')
    _, stub_t = case("clock_stub", 'extern fn clock_gettime() -> int { return 0 }\n'
                     'fn main() { println("t=", time.clock_ms()); }\n')
    ct = int(re.search(r"t=(-?\d+)", ctrl_t).group(1))
    st = int(re.search(r"t=(-?\d+)", stub_t).group(1))
    assert abs(st - ct) > 10000, (ct, st)
    print(f"CLOCK_GETTIME: control t={ct}, exported clock_gettime stub -> t={st} (garbage)")

    # 6. nanosleep: time.sleep_ms no longer sleeps.
    _, ctrl_s = case("sleep_ctrl",
                     "fn main() { let a = time.clock_ms(); time.sleep_ms(60); "
                     'let b = time.clock_ms(); println("dt=", b - a); }\n')
    _, stub_s = case("sleep_stub", 'extern fn nanosleep() -> int { return 0 }\n'
                     "fn main() { let a = time.clock_ms(); time.sleep_ms(60); "
                     'let b = time.clock_ms(); println("dt=", b - a); }\n')
    cs = int(re.search(r"dt=(-?\d+)", ctrl_s).group(1))
    ss = int(re.search(r"dt=(-?\d+)", stub_s).group(1))
    assert cs >= 30 and ss < 20, (cs, ss)
    print(f"NANOSLEEP: control dt={cs}ms, exported nanosleep stub -> dt={ss}ms")

    # 7. getaddrinfo: emitted signature int64_t getaddrinfo(void) conflicts with
    #    libc's int getaddrinfo(const char*, const char*, const struct addrinfo*,
    #    struct addrinfo**) and interposes runtime/net.c's resolver call.
    p = os.path.join(WORK, "gai_stub")
    r = build(p, 'extern fn getaddrinfo() -> int { return 0 }\n'
                 'fn main() { println("r=", net.tcp_connect("127.0.0.1", 9)); }\n',
              emit_c=True)
    assert r.returncode == 0, f"getaddrinfo build failed: {r.stdout}{r.stderr}"
    csrc = open(os.path.join(p, ".quill", "main.c")).read()
    assert "int64_t getaddrinfo(void)" in csrc, "stub signature missing from generated C"
    assert run(p).returncode == 0
    print("GETADDRINFO: exported getaddrinfo passes validation and links; generated C "
          "declares int64_t getaddrinfo(void); runtime q_net_tcp_connect call binds to the stub")
    print("CONFIRMED: CMP3-01 export-probe bypass + runtime symbol interposition")
finally:
    shutil.rmtree(WORK, ignore_errors=True)
