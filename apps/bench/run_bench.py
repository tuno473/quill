#!/usr/bin/env python3
"""Reproducible benchmark harness for the Quill/C/Rust/Go applications.

Measures, under the same machine conditions:
  * JSON processor: wall time (median of reps) and peak RSS for 1k/10k/100k records
  * notes CLI: wall time and peak RSS for list/json/stats/validate/export/done/add
  * HTTP server: startup time, idle/peak RSS and loadgen throughput/latency (p50/p95/p99)

Run: python3 apps/bench/run_bench.py [--impls quill c rust go] [--quick]
Results: apps/bench/results/bench_<timestamp>.json and bench_latest.json
"""
import argparse
import hashlib
import json
import os
import platform
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

BENCH = Path(__file__).resolve().parent
APPS = BENCH.parent
DATA = BENCH / "data"
LOADGEN = BENCH / "loadgen"
MEASURE = BENCH / "measure"
RESULTS = BENCH / "results"
ROOT = APPS.parent
QUILL = ROOT / "target/release/quill"

sys.path.insert(0, str(ROOT / "bench" / "suite"))
import run as suite_run  # shared source_state() traceability helper

COMPILER_FLAGS = {
    "quill": "quill build --release (cc -std=c11 -O3 -DNDEBUG -flto)",
    "c": "gcc -O3 -DNDEBUG [-pthread for server] [-ljson-c for processor/cli]",
    "rust": "cargo build --release --offline (processor/cli); rustc -O --edition 2021 (server)",
    "go": "go build (default release)",
}

IMPLS = {
    "quill": {
        "cli": APPS / "notes_cli/.quill/cli",
        "processor": APPS / "json_processor/.quill/processor",
        "server": APPS / "http_server/.quill/server",
    },
    "c": {
        "cli": APPS / "notes_cli/tasks",
        "processor": APPS / "json_processor/processor",
        "server": APPS / "http_server/server",
    },
    "rust": {
        "cli": APPS / "notes_cli/tasks_rs",
        "processor": APPS / "json_processor/processor_rs",
        "server": APPS / "http_server/server_rs",
    },
    "go": {
        "cli": APPS / "notes_cli/tasks_go",
        "processor": APPS / "json_processor/processor_go",
        "server": APPS / "http_server/server_go",
    },
}

# (scenario, concurrency, requests, warmup, repetitions)
HTTP_PROFILES = [
    ("health", 1, 500, 30, 3),
    ("health", 8, 5000, 100, 3),
    ("health", 32, 10000, 100, 3),
    ("health", 64, 10000, 100, 3),
    ("json", 8, 5000, 100, 3),
    ("hello", 8, 5000, 100, 3),
    ("echo_small", 8, 5000, 100, 3),
    ("echo_4k", 8, 2000, 50, 3),
    ("mixed", 8, 5000, 100, 3),
]


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def run_measured(cmd, timeout=240.0):
    """Run a command through the tiny C 'measure' launcher.

    The launcher reports wall time and wait4 ru_maxrss for the child. Its own
    baseline RSS (~0.9 MB, statically linked) is included in ru_maxrss, so small
    runs carry a floor of about 1.5 MB; maxrss_kb is an upper bound.
    """
    with tempfile.TemporaryDirectory(prefix="qmeasure_") as td:
        fo = Path(td) / "stdout"
        fe = Path(td) / "stderr"
        r = subprocess.run(
            [str(MEASURE), str(fo), str(fe), "%.1f" % timeout] + [str(c) for c in cmd],
            capture_output=True, text=True, timeout=timeout + 30,
        )
        if r.returncode != 0 or not r.stdout.strip():
            raise RuntimeError("measure launcher failed rc=%s stderr=%r" % (r.returncode, r.stderr[:300]))
        m = json.loads(r.stdout.strip())
        if m.get("timed_out"):
            raise RuntimeError("command timed out: %r" % (cmd,))
        m["stdout"] = fo.read_text(encoding="utf-8", errors="replace") if fo.exists() else ""
        m["stderr"] = fe.read_text(encoding="utf-8", errors="replace") if fe.exists() else ""
        return m


def sha_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def canonical_digest(path):
    """Semantic digest of a JSON file (key order and whitespace independent)."""
    with open(path, "r", encoding="utf-8") as f:
        obj = json.load(f)
    blob = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return hashlib.sha256(blob).hexdigest()


def median(xs):
    return statistics.median(xs)


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def proc_mem(pid):
    out = {"vm_rss_kb": None, "vm_hwm_kb": None}
    try:
        with open("/proc/%d/status" % pid, "r", encoding="utf-8") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    out["vm_rss_kb"] = int(line.split()[1])
                elif line.startswith("VmHWM:"):
                    out["vm_hwm_kb"] = int(line.split()[1])
    except OSError:
        pass
    return out

def bench_compile(impl, reps=2):
    """Build each app from its own source with the documented toolchain."""
    apps = {
        "processor": {
            "quill": APPS / "json_processor/processor.quill",
            "c": APPS / "json_processor/processor.c",
            "rust": APPS / "json_processor/rust",
            "go": APPS / "json_processor/go/main.go",
        },
        "cli": {
            "quill": APPS / "notes_cli/cli.quill",
            "c": APPS / "notes_cli/cli.c",
            "rust": APPS / "notes_cli/rust",
            "go": APPS / "notes_cli/go/main.go",
        },
        "server": {
            "quill": APPS / "http_server/server.quill",
            "c": APPS / "http_server/server.c",
            "rust": APPS / "http_server/rust_server.rs",
            "go": APPS / "http_server/go/main.go",
        },
    }
    out = {}
    for app, sources in apps.items():
        src = sources[impl]
        times, sizes = [], []
        for _ in range(reps):
            with tempfile.TemporaryDirectory(prefix="qbench_build_") as td:
                d = Path(td)
                t0 = time.perf_counter()
                if impl == "quill":
                    local = d / src.name
                    shutil.copyfile(src, local)
                    r = subprocess.run([str(QUILL), "build", src.name, "--release"],
                                       cwd=d, capture_output=True, text=True, timeout=180)
                    binp = d / ".quill" / src.stem
                elif impl == "c":
                    binp = d / app
                    cmd = ["gcc", "-O3", "-DNDEBUG", str(src), "-o", str(binp)]
                    if app == "server":
                        cmd.insert(3, "-pthread")
                    if app in ("processor", "cli"):
                        cmd += ["-ljson-c"]
                    r = subprocess.run(cmd, capture_output=True, text=True, timeout=180)
                elif impl == "rust":
                    if src.is_dir():
                        crate = d / "crate"
                        shutil.copytree(src, crate, ignore=shutil.ignore_patterns("target"))
                        target = d / "target"
                        env = dict(os.environ, CARGO_TARGET_DIR=str(target))
                        r = subprocess.run(["cargo", "build", "--release", "--offline"],
                                           cwd=crate, env=env, capture_output=True, text=True, timeout=300)
                        name = "processor_rs" if app == "processor" else "tasks_rs"
                        binp = target / "release" / name
                    else:
                        binp = d / "server_rs"
                        r = subprocess.run(["rustc", "-O", "--edition", "2021", str(src), "-o", str(binp)],
                                           capture_output=True, text=True, timeout=180)
                else:
                    binp = d / app
                    r = subprocess.run(["go", "build", "-o", str(binp), str(src)],
                                       capture_output=True, text=True, timeout=180)
                dt = (time.perf_counter() - t0) * 1000.0
                if r.returncode != 0 or not binp.exists():
                    raise RuntimeError("compile %s/%s failed rc=%s: %s" % (
                        impl, app, r.returncode, (r.stderr or r.stdout)[:400]))
                times.append(dt)
                sizes.append(binp.stat().st_size)
        out[app] = {
            "reps": reps,
            "build_median_ms": round(median(times), 1),
            "build_min_ms": round(min(times), 1),
            "build_max_ms": round(max(times), 1),
            "binary_bytes": sizes[-1],
        }
        print("  compile %-9s median %8.1f ms  bin %8d B" % (
            app, out[app]["build_median_ms"], out[app]["binary_bytes"]), flush=True)
    return out


def loadavg():
    try:
        return [float(x) for x in Path("/proc/loadavg").read_text().split()[:3]]
    except OSError:
        return None


def env_info():
    info = {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "kernel": platform.release(),
        "cpu_count": os.cpu_count(),
        "python": platform.python_version(),
        "loadavg_start": loadavg(),
    }
    for key, path in [
        ("cpu_governor", "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
        ("energy_performance_preference", "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
    ]:
        try:
            info[key] = Path(path).read_text().strip()
        except OSError:
            pass
    try:
        with open("/proc/cpuinfo", "r", encoding="utf-8") as f:
            for line in f:
                if line.startswith("model name"):
                    info["cpu_model"] = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    for name, cmd in [("gcc", ["gcc", "--version"]), ("clang", ["clang", "--version"]), ("rustc", ["rustc", "--version"]), ("go", ["go", "version"])]:
        try:
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
            info[name] = r.stdout.splitlines()[0]
        except Exception:
            pass
    bins = {}
    for impl, paths in IMPLS.items():
        bins[impl] = {
            k: {"size": p.stat().st_size, "sha256": sha_file(p)}
            for k, p in paths.items() if p.exists()
        }
    info["binaries"] = bins
    return info


# ---------------------------------------------------------------------------
# Processor benchmark
# ---------------------------------------------------------------------------

def bench_processor(binp, outdir):
    res = {}
    for n, reps in [(1000, 5), (10000, 5), (100000, 3)]:
        inpath = DATA / ("proc_%d.json" % n)
        walls, rss = [], []
        stdout = digest = None
        for r in range(reps):
            outp = outdir / ("proc_%d_%d.json" % (n, r))
            if outp.exists():
                outp.unlink()
            m = run_measured([binp, inpath, outp])
            if m["rc"] != 0:
                raise RuntimeError("processor rc=%s stderr=%r" % (m["rc"], m["stderr"][:400]))
            walls.append(m["wall_ms"])
            rss.append(m["maxrss_kb"])
            stdout = m["stdout"].strip()
            digest = canonical_digest(outp)
            outp.unlink()
        res[str(n)] = {
            "reps": reps,
            "stdout": stdout,
            "output_digest": digest,
            "wall_median_ms": round(median(walls), 3),
            "wall_min_ms": round(min(walls), 3),
            "wall_max_ms": round(max(walls), 3),
            "rss_max_kb": max(rss),
        }
        print("  processor %-6d median %8.2f ms  rss %7d kB  %s" % (
            n, res[str(n)]["wall_median_ms"], res[str(n)]["rss_max_kb"], stdout), flush=True)
    return res


# ---------------------------------------------------------------------------
# CLI benchmark
# ---------------------------------------------------------------------------

def bench_cli(binp, outdir):
    res = {}
    base = DATA / "cli_10000.json"

    # Startup: no arguments -> usage error (exit 1); measures process start cost.
    walls, rss = [], []
    for _ in range(30):
        m = run_measured([binp])
        if m["rc"] != 1:
            raise RuntimeError("cli startup rc=%s stderr=%r" % (m["rc"], m["stderr"][:200]))
        walls.append(m["wall_ms"])
        rss.append(m["maxrss_kb"])
    res["startup_ms"] = round(median(walls), 3)
    res["startup_rss_kb"] = max(rss)

    # (name, argv builder given workdir, expect_output_digest)
    def make_ops(d):
        work = d / "tasks_work.json"
        return [
            ("list_10k", lambda: [binp, "--file", base, "list"], False),
            ("list_json_10k", lambda: [binp, "--file", base, "list", "--json"], True),
            ("stats_10k", lambda: [binp, "--file", base, "stats"], False),
            ("validate_10k", lambda: [binp, "--file", base, "validate"], False),
            ("export_10k", lambda: [binp, "--file", base, "export", d / "export_out.json"], "export"),
            ("done_10k", lambda: [binp, "--file", work, "done", "9999"], False),
            ("add_10k", lambda: [binp, "--file", work, "add", "a new benchmark task", "--priority", "3", "--tag", "bench"], False),
        ], work

    for name in ["list_10k", "list_json_10k", "stats_10k", "validate_10k", "export_10k", "done_10k", "add_10k"]:
        walls, rss = [], []
        sig = None
        stdout_last = None
        reps = 5
        with tempfile.TemporaryDirectory(prefix="qbench_cli_") as td:
            d = Path(td)
            ops, work = make_ops(d)
            argv = dict((n, (fn, mode)) for n, fn, mode in ops)[name]
            for r in range(reps):
                if name in ("done_10k", "add_10k"):
                    shutil.copyfile(base, work)
                outp = d / "export_out.json"
                if outp.exists():
                    outp.unlink()
                m = run_measured(argv[0]())
                if m["rc"] != 0:
                    raise RuntimeError("cli %s rc=%s stderr=%r" % (name, m["rc"], m["stderr"][:300]))
                walls.append(m["wall_ms"])
                rss.append(m["maxrss_kb"])
                stdout_last = m["stdout"].strip()
                if argv[1] is True:
                    # Compare list --json semantically: field order may legitimately differ.
                    obj = json.loads(m["stdout"])
                    blob = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
                    sig = hashlib.sha256(blob).hexdigest()
                elif argv[1] == "export":
                    sig = canonical_digest(outp)
        entry = {
            "reps": reps,
            "wall_median_ms": round(median(walls), 3),
            "wall_min_ms": round(min(walls), 3),
            "wall_max_ms": round(max(walls), 3),
            "rss_max_kb": max(rss),
            "stdout": stdout_last if len(stdout_last) <= 80 else stdout_last[:80] + "...",
        }
        if sig:
            entry["sig"] = sig
        res[name] = entry
        print("  cli %-14s median %8.2f ms  rss %7d kB" % (
            name, entry["wall_median_ms"], entry["rss_max_kb"]), flush=True)
    return res


# ---------------------------------------------------------------------------
# HTTP benchmark
# ---------------------------------------------------------------------------

def wait_listen(proc, port, timeout=5.0):
    deadline = time.perf_counter() + timeout
    while time.perf_counter() < deadline:
        if proc.poll() is not None:
            raise RuntimeError("server exited early rc=%s" % proc.returncode)
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=0.2)
            s.close()
            return
        except OSError:
            time.sleep(0.0005)
    raise RuntimeError("server did not start listening")


def slow_probe(port, nslow=4, timeout=1.5):
    """Open N half-sent requests, then see whether a fast request still completes."""
    socks = []
    try:
        for _ in range(nslow):
            s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n")
            socks.append(s)
        time.sleep(0.25)
        t0 = time.perf_counter()
        ok = False
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=timeout + 0.5)
            s.settimeout(timeout)
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
            data = b""
            while True:
                b = s.recv(4096)
                if not b:
                    break
                data += b
            s.close()
            ok = data.startswith(b"HTTP/1.1 200 OK") and data.endswith(b'{"status":"ok"}\n')
        except Exception:
            ok = False
        elapsed = time.perf_counter() - t0
        return {"slow_connections": nslow, "fast_ok": ok,
                "fast_elapsed_s": round(elapsed, 3), "client_timeout_s": timeout}
    finally:
        for s in socks:
            try:
                s.close()
            except OSError:
                pass


def bench_server(binp, quick=False, stability_sec=0.0):
    port = free_port()
    errf = tempfile.TemporaryFile()
    t0 = time.perf_counter()
    proc = subprocess.Popen(
        [str(binp), str(port)], stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL, stderr=errf,
    )
    res = {"port": port, "profiles": {}}
    try:
        try:
            wait_listen(proc, port)
        except Exception as e:
            errf.seek(0)
            raise RuntimeError("startup failed: %s; stderr=%r" % (e, errf.read().decode("utf-8", "replace")[:400]))
        res["startup_to_accept_ms"] = round((time.perf_counter() - t0) * 1000.0, 3)
        time.sleep(0.2)
        res["idle_rss"] = proc_mem(proc.pid)

        profiles = HTTP_PROFILES
        if quick:
            profiles = [(s, c, max(200, t // 5), w, 1) for s, c, t, w, _ in HTTP_PROFILES[:5]]

        for scen, conc, total, warm, reps in profiles:
            runs = []
            for _ in range(reps):
                r = subprocess.run(
                    [str(LOADGEN), str(port), scen, str(conc), str(total), str(warm)],
                    capture_output=True, text=True, timeout=120,
                )
                if not r.stdout.strip():
                    raise RuntimeError("loadgen failed rc=%s stderr=%r" % (r.returncode, r.stderr[:300]))
                runs.append(json.loads(r.stdout.strip()))
            key = "%s_c%d" % (scen, conc)
            entry = {
                "scenario": scen, "concurrency": conc, "requests": total, "warmup": warm,
                "reps": reps,
                "ok_total": sum(x["ok"] for x in runs),
                "errors_total": sum(x["errors"] for x in runs),
                "rps_median": round(median([x["rps"] for x in runs]), 1),
                "rps_min": round(min(x["rps"] for x in runs), 1),
                "rps_max": round(max(x["rps"] for x in runs), 1),
                "p50_ms_median": round(median([x["p50_ms"] for x in runs]), 4),
                "p95_ms_median": round(median([x["p95_ms"] for x in runs]), 4),
                "p99_ms_median": round(median([x["p99_ms"] for x in runs]), 4),
                "max_ms_max": round(max(x["max_ms"] for x in runs), 4),
                "duration_s_median": round(median([x["duration_s"] for x in runs]), 4),
            }
            res["profiles"][key] = entry
            print("  http %-16s rps %10.1f  p50 %7.3f ms  p95 %7.3f ms  p99 %7.3f ms  err %d" % (
                key, entry["rps_median"], entry["p50_ms_median"],
                entry["p95_ms_median"], entry["p99_ms_median"], entry["errors_total"]), flush=True)

        if stability_sec > 0:
            rps = res["profiles"].get("mixed_c8", {}).get("rps_median", 1000.0)
            total = max(2000, min(5000000, int(rps * stability_sec)))
            rss = []
            stop = threading.Event()

            def sample():
                while not stop.is_set():
                    m = proc_mem(proc.pid)
                    if m["vm_rss_kb"] is not None:
                        rss.append(m["vm_rss_kb"])
                    stop.wait(0.25)

            th = threading.Thread(target=sample, daemon=True)
            th.start()
            t0 = time.perf_counter()
            r = subprocess.run(
                [str(LOADGEN), str(port), "mixed", "8", str(total), "100"],
                capture_output=True, text=True, timeout=stability_sec * 3 + 120,
            )
            wall_s = time.perf_counter() - t0
            stop.set()
            th.join(timeout=2)
            if not r.stdout.strip():
                raise RuntimeError("stability loadgen failed rc=%s stderr=%r" % (r.returncode, r.stderr[:300]))
            ld = json.loads(r.stdout.strip())
            res["stability"] = {
                "scenario": "mixed", "concurrency": 8, "requests": total,
                "requested_seconds": stability_sec, "wall_s": round(wall_s, 3),
                "rps": round(ld["rps"], 1), "errors": ld["errors"],
                "p50_ms": round(ld["p50_ms"], 4), "p95_ms": round(ld["p95_ms"], 4),
                "p99_ms": round(ld["p99_ms"], 4),
                "rss_samples": len(rss),
                "rss_start_kb": rss[0] if rss else None,
                "rss_min_kb": min(rss) if rss else None,
                "rss_max_kb": max(rss) if rss else None,
                "rss_end_kb": rss[-1] if rss else None,
                "rss_growth_kb": (rss[-1] - rss[0]) if len(rss) >= 2 else None,
            }
            print("  stability mixed c8 %.1fs rps %.1f p99 %.3f ms err %d rss %s->%s kB" % (
                wall_s, ld["rps"], ld["p99_ms"], ld["errors"],
                rss[0] if rss else "-", rss[-1] if rss else "-"), flush=True)

        res["rss_after_load"] = proc_mem(proc.pid)
        try:
            res["slow_client_probe"] = slow_probe(port)
        except Exception as e:
            res["slow_client_probe"] = {"error": repr(e)}
        res["alive_after_bench"] = proc.poll() is None
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=3.0)
        except Exception:
            try:
                proc.kill()
                proc.wait(timeout=2.0)
            except Exception:
                pass
        errf.close()
    return res


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def print_summary(results, equivalence):
    print("\n=== Compilation from source (median ms / binary bytes) ===")
    for app in ["processor", "cli", "server"]:
        row = []
        for impl in results:
            e = results[impl].get("compile", {}).get(app)
            if e:
                row.append("%s: %.1f ms / %d B" % (impl, e["build_median_ms"], e["binary_bytes"]))
        print("  %-9s %s" % (app, " | ".join(row)))

    print("\n=== Processor (median wall ms / max RSS kB) ===")
    for n in ["1000", "10000", "100000"]:
        row = []
        for impl in results:
            e = results[impl]["processor"].get(n)
            if e:
                row.append("%s: %.2f ms / %d kB" % (impl, e["wall_median_ms"], e["rss_max_kb"]))
        print("  %-7s %s" % (n, " | ".join(row)))

    print("\n=== CLI (median wall ms / max RSS kB) ===")
    ops = ["startup_ms", "list_10k", "list_json_10k", "stats_10k", "validate_10k",
           "export_10k", "done_10k", "add_10k"]
    for op in ops:
        row = []
        for impl in results:
            e = results[impl]["cli"].get(op)
            if e is None:
                continue
            if op == "startup_ms":
                row.append("%s: %.3f ms / %d kB" % (impl, e, results[impl]["cli"]["startup_rss_kb"]))
            else:
                row.append("%s: %.2f ms / %d kB" % (impl, e["wall_median_ms"], e["rss_max_kb"]))
        print("  %-14s %s" % (op, " | ".join(row)))

    print("\n=== HTTP (median rps, p50/p95/p99 ms) ===")
    keys = []
    for impl in results:
        for k in results[impl]["server"]["profiles"]:
            if k not in keys:
                keys.append(k)
    for k in keys:
        row = []
        for impl in results:
            e = results[impl]["server"]["profiles"].get(k)
            if e:
                row.append("%s: %.0f rps p50=%.3f p95=%.3f p99=%.3f%s" % (
                    impl, e["rps_median"], e["p50_ms_median"], e["p95_ms_median"],
                    e["p99_ms_median"],
                    "" if e["errors_total"] == 0 else " ERR=%d" % e["errors_total"]))
        print("  %-14s %s" % (k, " | ".join(row)))

    print("\n=== Server start / memory / slow-client ===")
    for impl in results:
        s = results[impl]["server"]
        idle = s.get("idle_rss", {})
        after = s.get("rss_after_load", {})
        sp = s.get("slow_client_probe", {})
        print("  %-5s start=%.3f ms idle_rss=%s kB hwm=%s kB after_rss=%s kB slow_fast_ok=%s" % (
            impl, s.get("startup_to_accept_ms", -1), idle.get("vm_rss_kb"),
            after.get("vm_hwm_kb"), after.get("vm_rss_kb"), sp.get("fast_ok")))
        st = s.get("stability")
        if st:
            print("        stability %.1fs rps=%.1f p95=%.3f p99=%.3f err=%d rss=%s->%s kB max=%s" % (
                st["wall_s"], st["rps"], st["p95_ms"], st["p99_ms"], st["errors"],
                st["rss_start_kb"], st["rss_end_kb"], st["rss_max_kb"]))

    print("\n=== Output equivalence ===")
    for k, v in equivalence.items():
        print("  %-40s %s" % (k, "MATCH" if v else "MISMATCH"))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--impls", nargs="+", default=["quill", "c", "rust", "go"], choices=list(IMPLS.keys()))
    ap.add_argument("--quick", action="store_true", help="fewer HTTP requests and 1 rep per profile")
    ap.add_argument("--stability-sec", type=float, default=20.0,
                    help="sustained mixed HTTP load per server (0 disables; --quick forces 0)")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    if not LOADGEN.exists():
        subprocess.run(["gcc", "-O2", "-pthread", str(BENCH / "loadgen.c"), "-o", str(LOADGEN)], check=True)
    if not MEASURE.exists():
        r = subprocess.run(["gcc", "-O2", "-static", str(BENCH / "measure.c"), "-o", str(MEASURE)],
                           capture_output=True)
        if r.returncode != 0:
            subprocess.run(["gcc", "-O2", str(BENCH / "measure.c"), "-o", str(MEASURE)], check=True)
    if not (DATA / "proc_100000.json").exists():
        subprocess.run([sys.executable, str(DATA.parent / "gen_data.py")], check=True)

    RESULTS.mkdir(parents=True, exist_ok=True)
    for impl in args.impls:
        for name, p in IMPLS[impl].items():
            if not p.exists():
                print("missing binary for %s %s: %s" % (impl, name, p))
                return 2

    env = dict(os.environ)
    env["LC_ALL"] = "C.UTF-8"

    results = {}
    with tempfile.TemporaryDirectory(prefix="qbench_out_") as td:
        outdir = Path(td)
        for impl in args.impls:
            print("[%s]" % impl, flush=True)
            entry = {}
            print(" processor", flush=True)
            entry["processor"] = bench_processor(IMPLS[impl]["processor"], outdir)
            print(" cli", flush=True)
            entry["cli"] = bench_cli(IMPLS[impl]["cli"], outdir)
            print(" server", flush=True)
            entry["server"] = bench_server(
                IMPLS[impl]["server"], quick=args.quick,
                stability_sec=0.0 if args.quick else args.stability_sec)
            print(" compile", flush=True)
            entry["compile"] = bench_compile(impl)
            results[impl] = entry

    # Cross-implementation equivalence of observable outputs.
    equivalence = {}
    impls = list(results.keys())
    for n in ["1000", "10000", "100000"]:
        vals = {i: (results[i]["processor"][n]["stdout"], results[i]["processor"][n]["output_digest"]) for i in impls}
        equivalence["processor_%s_stdout_and_digest" % n] = len(set(vals.values())) == 1
    for op in ["list_json_10k", "export_10k"]:
        vals = {i: results[i]["cli"][op].get("sig") for i in impls}
        equivalence["cli_%s_digest" % op] = len(set(vals.values())) == 1
    for op in ["done_10k", "add_10k", "validate_10k", "stats_10k"]:
        vals = {i: results[i]["cli"][op]["stdout"] for i in impls}
        equivalence["cli_%s_stdout" % op] = len(set(vals.values())) == 1
    for k in results[impls[0]]["server"]["profiles"]:
        vals = {i: results[i]["server"]["profiles"][k]["errors_total"] for i in impls}
        equivalence["http_%s_zero_errors" % k] = all(v == 0 for v in vals.values())

    report = {
        "meta": {
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            "source": suite_run.source_state(),
            "env": env_info(),
            "loadavg_end": loadavg(),
            "quick": args.quick,
            "impls": impls,
            "compiler_flags": COMPILER_FLAGS,
            "execution_order": {
                "impl_order": impls,
                "per_impl": ["processor", "cli", "server", "compile"],
                "interleaved": False,
                "method": "one implementation at a time, in --impls order; HTTP profiles and CLI operations in fixed listed order",
            },
            "method": {
                "http": "loadgen.c, one TCP connection per request (servers answer Connection: close), warmup before timing, median of repetitions",
                "wall": "CLOCK_MONOTONIC around fork/exec/wait in bench/measure.c",
                "rss": "wait4 ru_maxrss (kB), upper bound: includes the statically linked measure launcher (~0.9 MB baseline); small runs have a ~1.5 MB floor",
                "server_rss": "/proc/<pid>/status VmRSS (idle) and VmHWM (peak, read after load)",
                "compile": "fresh temp output per rep, documented toolchain; compiler/registry caches allowed, Rust target dir clean per rep",
                "stability": "mixed HTTP load at concurrency 8 for roughly --stability-sec, /proc VmRSS sampled every 0.25 s",
            },
            "notes": [
                "The Go apps are benchmark comparison ports. They use encoding/json, which accepts invalid UTF-8 and lone surrogate escapes, so they are not part of apps/tests/test_security_apps.py and do not claim parity with the strict JSON policy of the Quill/C/Rust examples.",
                "C and Rust servers use four blocking workers and can delay a fast request behind slow connections; Quill and Go do not in the slow-client probe. See apps/http_server/README.md.",
            ],
        },
        "equivalence": equivalence,
        "results": results,
    }
    stamp = time.strftime("%Y%m%d_%H%M%S")
    outpath = Path(args.out) if args.out else RESULTS / ("bench_%s.json" % stamp)
    outpath.write_text(json.dumps(report, indent=2), encoding="utf-8")
    (RESULTS / "bench_latest.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print_summary(results, equivalence)
    print("\nResults written to %s" % outpath)
    return 0


if __name__ == "__main__":
    sys.exit(main())
