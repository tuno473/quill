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


def median_stats(xs, digits=3):
    ci = suite_run.median_ci(xs)
    return {
        "median": round(median(xs), digits),
        "ci95": [round(ci["lo"], digits), round(ci["hi"], digits)] if ci else None,
        "ci95_coverage": round(ci["coverage"], 6) if ci else None,
        "ci95_rank": [ci["rank_low"], ci["rank_high"]] if ci else None,
        "ci95_method": suite_run.median_ci_method(ci),
    }


def make_order(impls, rounds, seed, label):
    """Counterbalanced randomized order shared by every interleaved app phase."""
    plan = suite_run.make_execution_order(list(impls), 0, rounds, seed, label)
    return plan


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

def compile_once(impl, app, src):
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
        return dt, binp.stat().st_size


def bench_compile(impls, reps, seed):
    """Build every app/impl in a randomized balanced order on each repetition."""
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
    task_keys = [f"{impl}/{app}" for impl in sorted(impls)
                 for app in ("processor", "cli", "server")]
    plan = make_order(task_keys, reps, seed, "apps:compile")
    samples = {impl: {app: [] for app in apps} for impl in impls}
    sizes = {impl: {} for impl in impls}
    for rep_idx, order in enumerate(plan["rounds"]):
        for key in order:
            impl, app = key.split("/", 1)
            dt, size = compile_once(impl, app, apps[app][impl])
            samples[impl][app].append(dt)
            sizes[impl][app] = size
    out = {impl: {} for impl in impls}
    for impl in impls:
        for app in ("processor", "cli", "server"):
            xs = samples[impl][app]
            st = median_stats(xs, 1)
            out[impl][app] = {
                "reps": reps,
                "build_samples_ms": [round(x, 1) for x in xs],
                "build_median_ms": st["median"],
                "build_median_ci95_ms": st["ci95"],
                "build_median_ci95_coverage": st["ci95_coverage"],
                "build_median_ci95_method": st["ci95_method"],
                "build_min_ms": round(min(xs), 1),
                "build_max_ms": round(max(xs), 1),
                "binary_bytes": sizes[impl][app],
            }
            print("  compile %-6s %-9s median %8.1f ms  ci95 %s  bin %8d B" % (
                impl, app, out[impl][app]["build_median_ms"],
                out[impl][app]["build_median_ci95_ms"],
                out[impl][app]["binary_bytes"]), flush=True)
    return out, {"seed": plan["seed"], "scheme": plan["scheme"],
                 "orders": plan["rounds"]}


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


def wait_for_load(max_loadavg, timeout_s):
    """Gate the start of a run on a quiet host; record the wait."""
    if not max_loadavg or max_loadavg <= 0:
        return {"enabled": False, "max_loadavg": max_loadavg,
                "waited_s": 0.0, "loadavg_at_release": loadavg()}
    t0 = time.monotonic()
    while True:
        la = loadavg()
        elapsed = time.monotonic() - t0
        if la is None or la[0] <= max_loadavg:
            return {
                "enabled": True,
                "max_loadavg": max_loadavg,
                "waited_s": round(elapsed, 3),
                "loadavg_at_release": la,
            }
        if elapsed >= timeout_s:
            raise RuntimeError(
                "load gate timed out after %.1fs: loadavg %s > %.2f; "
                "wait for an idle host or pass --max-loadavg 0" % (
                    elapsed, la, max_loadavg))
        time.sleep(1.0)


class EnvMonitor:
    """Sample loadavg/frequency/temperature while the benchmark runs."""

    def __init__(self, interval=1.0):
        self.interval = interval
        self.t0 = None
        self.samples = []
        self.stop_event = threading.Event()
        self.thread = None

    def _take(self):
        la = loadavg()
        self.samples.append({
            "t_s": round(time.monotonic() - self.t0, 2),
            "loadavg1": la[0] if la else None,
            "cpu_freq_khz": suite_run.read_cpu_freq_khz("0"),
            "package_temp_c": suite_run.read_package_temp_c(),
        })

    def start(self):
        self.t0 = time.monotonic()
        self._take()

        def loop():
            while not self.stop_event.wait(self.interval):
                self._take()

        self.thread = threading.Thread(target=loop, daemon=True)
        self.thread.start()

    @staticmethod
    def _summary(values):
        if not values:
            return None
        return {
            "min": min(values),
            "median": round(statistics.median(values), 3),
            "max": max(values),
        }

    def stop(self):
        self.stop_event.set()
        if self.thread is not None:
            self.thread.join(timeout=2)
        self._take()
        loads = [s["loadavg1"] for s in self.samples if s["loadavg1"] is not None]
        freqs = [s["cpu_freq_khz"] for s in self.samples if s["cpu_freq_khz"] is not None]
        temps = [s["package_temp_c"] for s in self.samples if s["package_temp_c"] is not None]
        return {
            "duration_s": round(time.monotonic() - self.t0, 3),
            "sample_count": len(self.samples),
            "interval_s": self.interval,
            "loadavg1": self._summary(loads),
            "cpu_freq_khz": self._summary(freqs),
            "package_temp_c": self._summary(temps),
            "samples": self.samples,
        }


# ---------------------------------------------------------------------------
# Processor benchmark
# ---------------------------------------------------------------------------

def bench_processor(binps, outdir, impls, rounds, seed):
    res = {impl: {} for impl in impls}
    orders = {}
    for n, reps in [(1000, rounds), (10000, rounds), (100000, rounds)]:
        inpath = DATA / ("proc_%d.json" % n)
        plan = make_order(impls, reps, seed, "apps:processor:%d" % n)
        orders[str(n)] = {"seed": plan["seed"], "scheme": plan["scheme"],
                          "orders": plan["rounds"]}
        walls = {impl: [] for impl in impls}
        rss = {impl: [] for impl in impls}
        stdout = {impl: None for impl in impls}
        digest = {impl: None for impl in impls}
        for rep_idx, order in enumerate(plan["rounds"]):
            for impl in order:
                outp = outdir / ("proc_%d_%d_%s.json" % (n, rep_idx, impl))
                if outp.exists():
                    outp.unlink()
                m = run_measured([str(binps[impl]), str(inpath), str(outp)])
                if m["rc"] != 0:
                    raise RuntimeError("processor %s n=%d rc=%s stderr=%r" % (
                        impl, n, m["rc"], m["stderr"][:400]))
                walls[impl].append(m["wall_ms"])
                rss[impl].append(m["maxrss_kb"])
                cur_stdout = m["stdout"].strip()
                cur_digest = canonical_digest(outp)
                outp.unlink()
                if stdout[impl] is None:
                    stdout[impl], digest[impl] = cur_stdout, cur_digest
                elif (cur_stdout, cur_digest) != (stdout[impl], digest[impl]):
                    raise RuntimeError("unstable processor output for %s n=%d" % (impl, n))
        for impl in impls:
            xs = walls[impl]
            st = median_stats(xs, 3)
            res[impl][str(n)] = {
                "reps": reps,
                "stdout": stdout[impl],
                "output_digest": digest[impl],
                "wall_samples_ms": [round(x, 3) for x in xs],
                "wall_median_ms": st["median"],
                "wall_median_ci95_ms": st["ci95"],
                "wall_median_ci95_coverage": st["ci95_coverage"],
                "wall_median_ci95_method": st["ci95_method"],
                "wall_min_ms": round(min(xs), 3),
                "wall_max_ms": round(max(xs), 3),
                "rss_samples_kb": rss[impl],
                "rss_max_kb": max(rss[impl]),
            }
            print("  processor %-5s %-6d median %8.2f ms  ci95 %s  rss %7d kB" % (
                impl, n, res[impl][str(n)]["wall_median_ms"],
                res[impl][str(n)]["wall_median_ci95_ms"],
                res[impl][str(n)]["rss_max_kb"]), flush=True)
    return res, orders


# ---------------------------------------------------------------------------
# CLI benchmark
# ---------------------------------------------------------------------------

def bench_cli(binps, impls, rounds, seed):
    res = {impl: {} for impl in impls}
    orders = {}
    base = DATA / "cli_10000.json"
    op_names = ["list_10k", "list_json_10k", "stats_10k", "validate_10k",
                "export_10k", "done_10k", "add_10k"]

    # Startup: no arguments -> usage error (exit 1); measures process start cost.
    startup_reps = max(30, rounds)
    plan = make_order(impls, startup_reps, seed, "apps:cli:startup")
    orders["startup"] = {"seed": plan["seed"], "scheme": plan["scheme"],
                         "orders": plan["rounds"]}
    walls = {impl: [] for impl in impls}
    rss = {impl: [] for impl in impls}
    for order in plan["rounds"]:
        for impl in order:
            m = run_measured([str(binps[impl])])
            if m["rc"] != 1:
                raise RuntimeError("cli %s startup rc=%s stderr=%r" % (
                    impl, m["rc"], m["stderr"][:200]))
            walls[impl].append(m["wall_ms"])
            rss[impl].append(m["maxrss_kb"])
    for impl in impls:
        st = median_stats(walls[impl], 3)
        res[impl]["startup_ms"] = st["median"]
        res[impl]["startup_median_ci95_ms"] = st["ci95"]
        res[impl]["startup_median_ci95_coverage"] = st["ci95_coverage"]
        res[impl]["startup_median_ci95_method"] = st["ci95_method"]
        res[impl]["startup_samples_ms"] = [round(x, 3) for x in walls[impl]]
        res[impl]["startup_rss_kb"] = max(rss[impl])
        res[impl]["startup_rss_samples_kb"] = rss[impl]

    with tempfile.TemporaryDirectory(prefix="qbench_cli_") as td:
        root = Path(td)
        for name in op_names:
            plan = make_order(impls, rounds, seed, "apps:cli:%s" % name)
            orders[name] = {"seed": plan["seed"], "scheme": plan["scheme"],
                            "orders": plan["rounds"]}
            walls = {impl: [] for impl in impls}
            rss = {impl: [] for impl in impls}
            sig = {impl: None for impl in impls}
            stdout_last = {impl: None for impl in impls}
            dirs = {impl: root / ("%s_%s" % (impl, name)) for impl in impls}
            for d in dirs.values():
                d.mkdir(parents=True, exist_ok=True)

            def argv_for(impl, d):
                binp = str(binps[impl])
                work = d / "tasks_work.json"
                if name == "list_10k":
                    return [binp, "--file", str(base), "list"], False
                if name == "list_json_10k":
                    return [binp, "--file", str(base), "list", "--json"], True
                if name == "stats_10k":
                    return [binp, "--file", str(base), "stats"], False
                if name == "validate_10k":
                    return [binp, "--file", str(base), "validate"], False
                if name == "export_10k":
                    return [binp, "--file", str(base), "export", str(d / "export_out.json")], "export"
                if name == "done_10k":
                    return [binp, "--file", str(work), "done", "9999"], False
                return [binp, "--file", str(work), "add", "a new benchmark task",
                        "--priority", "3", "--tag", "bench"], False

            for order in plan["rounds"]:
                for impl in order:
                    d = dirs[impl]
                    work = d / "tasks_work.json"
                    if name in ("done_10k", "add_10k"):
                        shutil.copyfile(base, work)
                    outp = d / "export_out.json"
                    if outp.exists():
                        outp.unlink()
                    argv, mode = argv_for(impl, d)
                    m = run_measured(argv)
                    if m["rc"] != 0:
                        raise RuntimeError("cli %s %s rc=%s stderr=%r" % (
                            impl, name, m["rc"], m["stderr"][:300]))
                    walls[impl].append(m["wall_ms"])
                    rss[impl].append(m["maxrss_kb"])
                    stdout_last[impl] = m["stdout"].strip()
                    if mode is True:
                        # Field order may legitimately differ between implementations.
                        obj = json.loads(m["stdout"])
                        blob = json.dumps(obj, sort_keys=True, separators=(",", ":"),
                                          ensure_ascii=False).encode("utf-8")
                        sig[impl] = hashlib.sha256(blob).hexdigest()
                    elif mode == "export":
                        sig[impl] = canonical_digest(outp)
            for impl in impls:
                xs = walls[impl]
                st = median_stats(xs, 3)
                entry = {
                    "reps": rounds,
                    "wall_samples_ms": [round(x, 3) for x in xs],
                    "wall_median_ms": st["median"],
                    "wall_median_ci95_ms": st["ci95"],
                    "wall_median_ci95_coverage": st["ci95_coverage"],
                    "wall_median_ci95_method": st["ci95_method"],
                    "wall_min_ms": round(min(xs), 3),
                    "wall_max_ms": round(max(xs), 3),
                    "rss_samples_kb": rss[impl],
                    "rss_max_kb": max(rss[impl]),
                    "stdout": (stdout_last[impl] if len(stdout_last[impl]) <= 80
                               else stdout_last[impl][:80] + "..."),
                }
                if sig[impl]:
                    entry["sig"] = sig[impl]
                res[impl][name] = entry
                print("  cli %-6s %-14s median %8.2f ms  ci95 %s  rss %7d kB" % (
                    impl, name, entry["wall_median_ms"], entry["wall_median_ci95_ms"],
                    entry["rss_max_kb"]), flush=True)
    return res, orders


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


def run_loadgen(port, scen, conc, total, warm):
    r = subprocess.run(
        [str(LOADGEN), str(port), scen, str(conc), str(total), str(warm)],
        capture_output=True, text=True, timeout=120,
    )
    if not r.stdout.strip():
        raise RuntimeError("loadgen failed rc=%s stderr=%r" % (
            r.returncode, r.stderr[:300]))
    return json.loads(r.stdout.strip())


def start_server_once(binp, port):
    """Start a server on port and return (proc, errf, startup_ms)."""
    errf = tempfile.TemporaryFile()
    t0 = time.perf_counter()
    proc = subprocess.Popen(
        [str(binp), str(port)], stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL, stderr=errf,
    )
    try:
        wait_listen(proc, port)
    except Exception as e:
        errf.seek(0)
        msg = errf.read().decode("utf-8", "replace")[:400]
        try:
            proc.kill()
            proc.wait(timeout=2.0)
        except Exception:
            pass
        errf.close()
        raise RuntimeError("startup failed: %s; stderr=%r" % (e, msg))
    return proc, errf, (time.perf_counter() - t0) * 1000.0


def stop_server(proc, errf=None):
    try:
        proc.terminate()
        proc.wait(timeout=3.0)
    except Exception:
        try:
            proc.kill()
            proc.wait(timeout=2.0)
        except Exception:
            pass
    if errf is not None:
        errf.close()


def bench_server(binps, impls, quick=False, stability_sec=0.0, rounds=15, seed=20261230):
    ports = {impl: free_port() for impl in impls}
    procs, errfs = {}, {}
    res = {impl: {"port": ports[impl], "profiles": {}} for impl in impls}
    orders = {}
    try:
        # Repeated cold starts, interleaved across implementations.
        startup_reps = 1 if quick else rounds
        start_plan = make_order(impls, startup_reps, seed, "apps:server:startup")
        orders["startup"] = {"seed": start_plan["seed"],
                             "scheme": start_plan["scheme"],
                             "orders": start_plan["rounds"]}
        startup_samples = {impl: [] for impl in impls}
        for order in start_plan["rounds"]:
            for impl in order:
                port = free_port()
                proc, errf, dt_ms = start_server_once(binps[impl], port)
                startup_samples[impl].append(dt_ms)
                stop_server(proc, errf)
        for impl in impls:
            xs = startup_samples[impl]
            st = median_stats(xs, 3)
            res[impl]["startup_reps"] = startup_reps
            res[impl]["startup_samples_ms"] = [round(x, 3) for x in xs]
            res[impl]["startup_to_accept_ms"] = st["median"]
            res[impl]["startup_median_ci95_ms"] = st["ci95"]
            res[impl]["startup_median_ci95_coverage"] = st["ci95_coverage"]
            res[impl]["startup_median_ci95_method"] = st["ci95_method"]
            res[impl]["startup_min_ms"] = round(min(xs), 3)
            res[impl]["startup_max_ms"] = round(max(xs), 3)

        # Long-lived processes for the HTTP profiles.
        boot_plan = make_order(impls, 1, seed, "apps:server:boot")
        orders["boot"] = {"seed": boot_plan["seed"],
                          "scheme": boot_plan["scheme"],
                          "orders": boot_plan["rounds"]}
        for impl in boot_plan["rounds"][0]:
            proc, errf, _ = start_server_once(binps[impl], ports[impl])
            procs[impl] = proc
            errfs[impl] = errf
            time.sleep(0.2)
            res[impl]["idle_rss"] = proc_mem(proc.pid)

        profiles = HTTP_PROFILES
        if quick:
            profiles = [(s, c, max(200, t // 5), w, 1)
                        for s, c, t, w, _ in HTTP_PROFILES[:5]]

        for scen, conc, total, warm, profile_reps in profiles:
            reps = 1 if quick else rounds
            plan = make_order(impls, reps, seed, "apps:http:%s:%d" % (scen, conc))
            orders["%s_c%d" % (scen, conc)] = {
                "seed": plan["seed"], "scheme": plan["scheme"],
                "orders": plan["rounds"],
            }
            runs = {impl: [] for impl in impls}
            for order in plan["rounds"]:
                for impl in order:
                    runs[impl].append(run_loadgen(
                        ports[impl], scen, conc, total, warm))
            key = "%s_c%d" % (scen, conc)
            for impl in impls:
                xs = runs[impl]
                rps = [x["rps"] for x in xs]
                p50 = [x["p50_ms"] for x in xs]
                p95 = [x["p95_ms"] for x in xs]
                p99 = [x["p99_ms"] for x in xs]
                duration = [x["duration_s"] for x in xs]
                rs = median_stats(rps, 1)
                s50 = median_stats(p50, 4)
                s95 = median_stats(p95, 4)
                s99 = median_stats(p99, 4)
                sd = median_stats(duration, 4)
                entry = {
                    "scenario": scen, "concurrency": conc, "requests": total,
                    "warmup": warm, "reps": reps,
                    "ok_total": sum(x["ok"] for x in xs),
                    "errors_total": sum(x["errors"] for x in xs),
                    "errors_samples": [x["errors"] for x in xs],
                    "rps_samples": [round(x, 1) for x in rps],
                    "rps_median": rs["median"],
                    "rps_median_ci95": rs["ci95"],
                    "rps_median_ci95_coverage": rs["ci95_coverage"],
                    "rps_median_ci95_method": rs["ci95_method"],
                    "rps_min": round(min(rps), 1),
                    "rps_max": round(max(rps), 1),
                    "p50_ms_samples": [round(x, 4) for x in p50],
                    "p50_ms_median": s50["median"],
                    "p50_ms_median_ci95": s50["ci95"],
                    "p50_ms_median_ci95_method": s50["ci95_method"],
                    "p95_ms_samples": [round(x, 4) for x in p95],
                    "p95_ms_median": s95["median"],
                    "p95_ms_median_ci95": s95["ci95"],
                    "p95_ms_median_ci95_method": s95["ci95_method"],
                    "p99_ms_samples": [round(x, 4) for x in p99],
                    "p99_ms_median": s99["median"],
                    "p99_ms_median_ci95": s99["ci95"],
                    "p99_ms_median_ci95_method": s99["ci95_method"],
                    "max_ms_max": round(max(x["max_ms"] for x in xs), 4),
                    "duration_s_samples": [round(x, 4) for x in duration],
                    "duration_s_median": sd["median"],
                    "duration_s_median_ci95": sd["ci95"],
                    "duration_s_median_ci95_method": sd["ci95_method"],
                }
                res[impl]["profiles"][key] = entry
                print("  http %-6s %-14s rps %10.1f  ci95 %s  p50 %7.3f  p95 %7.3f  p99 %7.3f  err %d" % (
                    impl, key, rs["median"], rs["ci95"], s50["median"],
                    s95["median"], s99["median"], entry["errors_total"]), flush=True)

        if stability_sec > 0:
            plan = make_order(impls, 1, seed, "apps:server:stability")
            orders["stability"] = {"seed": plan["seed"],
                                   "scheme": plan["scheme"],
                                   "orders": plan["rounds"]}
            for impl in plan["rounds"][0]:
                rps_est = res[impl]["profiles"].get(
                    "mixed_c8", {}).get("rps_median", 1000.0)
                total = max(2000, min(5000000, int(rps_est * stability_sec)))
                rss = []
                stop = threading.Event()
                proc = procs[impl]

                def sample():
                    while not stop.is_set():
                        m = proc_mem(proc.pid)
                        if m["vm_rss_kb"] is not None:
                            rss.append(m["vm_rss_kb"])
                        stop.wait(0.25)

                th = threading.Thread(target=sample, daemon=True)
                th.start()
                t0 = time.perf_counter()
                try:
                    r = subprocess.run(
                        [str(LOADGEN), str(ports[impl]), "mixed", "8",
                         str(total), "100"],
                        capture_output=True, text=True,
                        timeout=stability_sec * 3 + 120,
                    )
                    wall_s = time.perf_counter() - t0
                finally:
                    stop.set()
                    th.join(timeout=2)
                if not r.stdout.strip():
                    raise RuntimeError("stability loadgen failed for %s rc=%s stderr=%r" % (
                        impl, r.returncode, r.stderr[:300]))
                ld = json.loads(r.stdout.strip())
                res[impl]["stability"] = {
                    "scenario": "mixed", "concurrency": 8, "requests": total,
                    "requested_seconds": stability_sec, "wall_s": round(wall_s, 3),
                    "rps": round(ld["rps"], 1), "errors": ld["errors"],
                    "p50_ms": round(ld["p50_ms"], 4),
                    "p95_ms": round(ld["p95_ms"], 4),
                    "p99_ms": round(ld["p99_ms"], 4),
                    "rss_samples": len(rss),
                    "rss_start_kb": rss[0] if rss else None,
                    "rss_min_kb": min(rss) if rss else None,
                    "rss_max_kb": max(rss) if rss else None,
                    "rss_end_kb": rss[-1] if rss else None,
                    "rss_growth_kb": (rss[-1] - rss[0]) if len(rss) >= 2 else None,
                }
                print("  stability %-6s mixed c8 %.1fs rps %.1f p99 %.3f err %d rss %s->%s kB" % (
                    impl, wall_s, ld["rps"], ld["p99_ms"], ld["errors"],
                    rss[0] if rss else "-", rss[-1] if rss else "-"), flush=True)

        probe_plan = make_order(impls, 1, seed, "apps:server:probe")
        orders["probe"] = {"seed": probe_plan["seed"],
                           "scheme": probe_plan["scheme"],
                           "orders": probe_plan["rounds"]}
        for impl in probe_plan["rounds"][0]:
            res[impl]["rss_after_load"] = proc_mem(procs[impl].pid)
            try:
                res[impl]["slow_client_probe"] = slow_probe(ports[impl])
            except Exception as e:
                res[impl]["slow_client_probe"] = {"error": repr(e)}
            res[impl]["alive_after_bench"] = procs[impl].poll() is None
    finally:
        for impl, proc in procs.items():
            stop_server(proc, errfs.get(impl))
    return res, orders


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
    ap.add_argument("--quick", action="store_true", help="fewer HTTP requests and 1 rep per profile/startup/compile")
    ap.add_argument("--rounds", type=int, default=15,
                    help="interleaved rounds per app measurement (default 15; >=6 gives an exact 95%% median CI)")
    ap.add_argument("--compile-reps", type=int, default=None,
                    help="build rounds per implementation/app (default: --rounds)")
    ap.add_argument("--seed", type=int, default=20261230)
    ap.add_argument("--max-loadavg", type=float, default=1.0,
                    help="wait until 1-min loadavg is <= this before timing (0 disables)")
    ap.add_argument("--load-timeout", type=float, default=900.0,
                    help="maximum seconds to wait for the load gate")
    ap.add_argument("--monitor-interval", type=float, default=1.0,
                    help="seconds between loadavg/frequency/temperature samples during the run")
    ap.add_argument("--stability-sec", type=float, default=20.0,
                    help="sustained mixed HTTP load per server (0 disables; --quick forces 0)")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    if args.rounds < 1:
        ap.error("--rounds must be >= 1")
    timing_rounds = 1 if args.quick else args.rounds
    compile_reps = 1 if args.quick else (args.compile_reps if args.compile_reps is not None else args.rounds)
    if compile_reps < 1:
        ap.error("--compile-reps must be >= 1")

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
    impls = list(args.impls)
    for impl in impls:
        for name, p in IMPLS[impl].items():
            if not p.exists():
                print("missing binary for %s %s: %s" % (impl, name, p))
                return 2

    env = dict(os.environ)
    env["LC_ALL"] = "C.UTF-8"

    gate = wait_for_load(args.max_loadavg, args.load_timeout)
    monitor = EnvMonitor(args.monitor_interval)
    monitor.start()
    results = {impl: {} for impl in impls}
    orders = {}
    try:
        envmeta = env_info()
        with tempfile.TemporaryDirectory(prefix="qbench_out_") as td:
            outdir = Path(td)
            print(" processor (interleaved %d rounds)" % timing_rounds, flush=True)
            proc_res, orders["processor"] = bench_processor(
                {impl: IMPLS[impl]["processor"] for impl in impls},
                outdir, impls, timing_rounds, args.seed)
            print(" cli (interleaved %d rounds)" % timing_rounds, flush=True)
            cli_res, orders["cli"] = bench_cli(
                {impl: IMPLS[impl]["cli"] for impl in impls},
                impls, timing_rounds, args.seed)
            print(" server (interleaved %d rounds)" % timing_rounds, flush=True)
            srv_res, orders["server"] = bench_server(
                {impl: IMPLS[impl]["server"] for impl in impls},
                impls, quick=args.quick,
                stability_sec=0.0 if args.quick else args.stability_sec,
                rounds=timing_rounds, seed=args.seed)
            print(" compile (interleaved %d rounds, randomized balanced order)" % compile_reps, flush=True)
            comp_res, orders["compile"] = bench_compile(impls, compile_reps, args.seed)
            for impl in impls:
                results[impl]["processor"] = proc_res[impl]
                results[impl]["cli"] = cli_res[impl]
                results[impl]["server"] = srv_res[impl]
                results[impl]["compile"] = comp_res[impl]
    finally:
        monitor_summary = monitor.stop()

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

    ci = suite_run.median_ci(list(range(timing_rounds)))
    report = {
        "meta": {
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            "source": suite_run.source_state(),
            "env": envmeta,
            "load_gate": gate,
            "load_monitor": monitor_summary,
            "loadavg_end": loadavg(),
            "quick": args.quick,
            "rounds": timing_rounds,
            "compile_reps": compile_reps,
            "seed": args.seed,
            "impls": impls,
            "statistics": {
                "primary": "median",
                "ci95": "exact distribution-free order-statistic interval for the median",
                "rounds_ci95_coverage": round(ci["coverage"], 6) if ci else None,
                "rounds_ci95_rank": [ci["rank_low"], ci["rank_high"]] if ci else None,
                "note": "with fewer than 6 samples no exact distribution-free 95% interval for the median exists; ci fields are null",
            },
            "compiler_flags": COMPILER_FLAGS,
            "execution_order": {
                "seeded": True,
                "seed": args.seed,
                "interleaved": True,
                "method": (
                    "every measured phase runs all implementations in a counterbalanced randomized order "
                    "on each round; processor sizes, CLI operations, HTTP profiles and compile tasks are "
                    "interleaved round-robin across implementations; compile task order is reshuffled "
                    "per round; startup/stability/probe orders are randomized too"
                ),
            },
            "execution_order_plans": orders,
            "method": {
                "http": "loadgen.c, one TCP connection per request (servers answer Connection: close), warmup before timing; implementations interleaved per round, median of rounds",
                "wall": "CLOCK_MONOTONIC around fork/exec/wait in bench/measure.c",
                "rss": "wait4 ru_maxrss (kB), upper bound: includes the statically linked measure launcher (~0.9 MB baseline); small runs have a ~1.5 MB floor",
                "server_rss": "/proc/<pid>/status VmRSS (idle) and VmHWM (peak, read after load)",
                "startup": "fresh process + listening socket per repetition, interleaved across implementations; median with exact 95% order-statistic CI",
                "compile": "fresh temp output per rep, documented toolchain; compiler/registry caches allowed, Rust target dir clean per rep; randomized balanced order across implementation/app tasks",
                "stability": "mixed HTTP load at concurrency 8 for roughly --stability-sec, /proc VmRSS sampled every 0.25 s",
                "load_control": "start gated on 1-min loadavg; loadavg, CPU frequency and package temperature sampled continuously while timing",
            },
            "notes": [
                "The Go apps are benchmark comparison ports. They use encoding/json, which accepts invalid UTF-8 and lone surrogate escapes, so they are not part of apps/tests/test_security_apps.py and do not claim parity with the strict JSON policy of the Quill/C/Rust examples.",
                "C and Rust servers use four blocking workers and can delay a fast request behind slow connections; Quill and Go do not in the slow-client probe. See apps/http_server/README.md.",
                "The load gate reduces interference but is not full CPU isolation: without root, the host governor and other scheduling activity cannot be pinned or disabled.",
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
