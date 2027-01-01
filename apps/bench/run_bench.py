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
import datetime
import hashlib
import json
import os
import platform
import select
import shutil
import socket
import statistics
import struct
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
    "quill": "quill build --release (default cc: clang preferred on Unix, gcc fallback; -std=c11 -O3 -DNDEBUG, runtime-only LTO: -flto=thin for clang, -flto for gcc)",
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
# Full set: health concurrency ramp plus mixed (health+json+hello+echo) ramp.
HTTP_PROFILES = [
    ("health", 1, 500, 30, 3),
    ("health", 8, 5000, 100, 3),
    ("health", 32, 10000, 100, 3),
    ("health", 64, 10000, 100, 3),
    ("json", 8, 5000, 100, 3),
    ("hello", 8, 5000, 100, 3),
    ("echo_small", 8, 5000, 100, 3),
    ("echo_4k", 8, 2000, 50, 3),
    ("mixed", 1, 1000, 50, 3),
    ("mixed", 8, 5000, 100, 3),
    ("mixed", 32, 10000, 100, 3),
    ("mixed", 64, 10000, 100, 3),
]

HTTP_PROFILES_MEDIUM = [
    ("health", 1, 500, 30, 3),
    ("health", 8, 3000, 100, 3),
    ("health", 32, 5000, 100, 3),
    ("json", 8, 3000, 100, 3),
    ("echo_small", 8, 3000, 100, 3),
    ("echo_4k", 8, 1000, 50, 3),
    ("mixed", 1, 800, 50, 3),
    ("mixed", 8, 3000, 100, 3),
    ("mixed", 32, 5000, 100, 3),
]

HTTP_PROFILES_QUICK = [
    ("health", 1, 200, 20, 1),
    ("health", 8, 1000, 50, 1),
    ("health", 32, 1000, 50, 1),
    ("json", 8, 1000, 50, 1),
    ("echo_small", 8, 1000, 50, 1),
    ("echo_4k", 8, 500, 30, 1),
    ("mixed", 1, 400, 30, 1),
    ("mixed", 8, 1000, 50, 1),
    ("mixed", 32, 1000, 50, 1),
]

PROFILES = {
    "quick": {
        "rounds": 1, "compile_reps": 1, "large_reps": 1,
        "proc_sizes": [1000, 10000, 100000, 250000],
        "cli_sizes": [10000, 100000],
        "stability_sec": 0.0,
        "project_modules": 8, "project_functions": 12, "project_reps": 1,
        "http_profiles": HTTP_PROFILES_QUICK,
    },
    "medium": {
        "rounds": 7, "compile_reps": 3, "large_reps": 3,
        "proc_sizes": [1000, 10000, 100000, 250000, 500000],
        "cli_sizes": [10000, 100000],
        "stability_sec": 15.0,
        "project_modules": 16, "project_functions": 24, "project_reps": 2,
        "http_profiles": HTTP_PROFILES_MEDIUM,
    },
    "full": {
        "rounds": 15, "compile_reps": 15, "large_reps": 5,
        "proc_sizes": [1000, 10000, 100000, 250000, 500000, 1000000],
        "cli_sizes": [10000, 100000],
        "stability_sec": 60.0,
        "project_modules": 32, "project_functions": 32, "project_reps": 3,
        "http_profiles": HTTP_PROFILES,
    },
}

APP_SOURCES = {
    "processor": {
        "quill": [APPS / "json_processor/processor.quill"],
        "c": [APPS / "json_processor/processor.c"],
        "rust": [APPS / "json_processor/rust"],
        "go": [APPS / "json_processor/go/main.go"],
    },
    "cli": {
        "quill": [APPS / "notes_cli/cli.quill"],
        "c": [APPS / "notes_cli/cli.c"],
        "rust": [APPS / "notes_cli/rust"],
        "go": [APPS / "notes_cli/go/main.go"],
    },
    "server": {
        "quill": [APPS / "http_server/server.quill"],
        "c": [APPS / "http_server/server.c"],
        "rust": [APPS / "http_server/rust_server.rs"],
        "go": [APPS / "http_server/go/main.go"],
    },
}

HARNESS_SOURCES = [
    BENCH / "run_bench.py", BENCH / "gen_data.py", BENCH / "loadgen.c",
    BENCH / "measure.c", ROOT / "bench/suite/run.py",
]


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def run_measured(cmd, timeout=240.0, cwd=None):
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
            capture_output=True, text=True, timeout=timeout + 30, cwd=cwd,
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


def canonical_json_text_digest(text):
    obj = json.loads(text)
    blob = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return hashlib.sha256(blob).hexdigest()


def tree_manifest(paths, root=None):
    """sha256 metadata for files and directory trees (sorted, target/ ignored)."""
    out = []
    for p in paths:
        if p.is_dir():
            for f in sorted(p.rglob("*")):
                if not f.is_file() or "target" in f.parts:
                    continue
                out.append({
                    "path": str(f.relative_to(root)) if root else str(f),
                    "bytes": f.stat().st_size,
                    "sha256": sha_file(f),
                })
        elif p.is_file():
            out.append({
                "path": str(p.relative_to(root)) if root else str(p),
                "bytes": p.stat().st_size,
                "sha256": sha_file(p),
            })
    return out


def tree_digest(paths, root=None):
    h = hashlib.sha256()
    for entry in tree_manifest(paths, root):
        h.update(entry["path"].encode("utf-8") + b"\0")
        h.update(entry["sha256"].encode("ascii") + b"\n")
    return h.hexdigest()


def source_manifest():
    return {
        app: {impl: tree_manifest(paths, ROOT) for impl, paths in per_impl.items()}
        for app, per_impl in APP_SOURCES.items()
    }


def _proc_records(n):
    for i in range(n):
        yield {
            "id": i + 1,
            "name": "  Name%d  " % i,
            "group": "g%d" % (i % 4),
            "score": (i * 37) % 150,
            "tags": [" T%d " % (i % 7), "X"],
        }


def _cli_records(n):
    for i in range(n):
        yield {
            "id": i + 1,
            "title": "Task %d" % i,
            "priority": (i % 5) + 1,
            "done": (i % 3 == 0),
            "tag": "t%d" % (i % 7),
        }


def _write_json_array(path, records):
    tmp = path.with_name(path.name + ".tmp.%d" % os.getpid())
    with open(tmp, "w", encoding="utf-8") as f:
        f.write("[")
        first = True
        for rec in records:
            if not first:
                f.write(",")
            f.write(json.dumps(rec, separators=(",", ":"), ensure_ascii=False))
            first = False
        f.write("]")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def ensure_data(proc_sizes, cli_sizes):
    """Generate deterministic datasets in streaming form (matches gen_data.py)."""
    DATA.mkdir(parents=True, exist_ok=True)
    for n in proc_sizes:
        p = DATA / ("proc_%d.json" % n)
        if not p.exists():
            print("  generating %s (%d records)" % (p.name, n), flush=True)
            _write_json_array(p, _proc_records(n))
    for n in cli_sizes:
        p = DATA / ("cli_%d.json" % n)
        if not p.exists():
            print("  generating %s (%d records)" % (p.name, n), flush=True)
            _write_json_array(p, _cli_records(n))


def data_manifest(proc_sizes, cli_sizes):
    out = {}
    for kind, sizes in (("processor", proc_sizes), ("cli", cli_sizes)):
        prefix = "proc" if kind == "processor" else "cli"
        for n in sizes:
            p = DATA / ("%s_%d.json" % (prefix, n))
            out[p.name] = {
                "kind": kind,
                "records": n,
                "path": str(p.relative_to(ROOT)),
                "bytes": p.stat().st_size,
                "sha256": sha_file(p),
            }
    return out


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
        return dt, binp.stat().st_size, sha_file(binp)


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
    digests = {impl: {} for impl in impls}
    for rep_idx, order in enumerate(plan["rounds"]):
        for key in order:
            impl, app = key.split("/", 1)
            dt, size, digest = compile_once(impl, app, apps[app][impl])
            samples[impl][app].append(dt)
            sizes[impl][app] = size
            digests[impl][app] = digest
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
                "compiled_binary_sha256": digests[impl][app],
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


def _cmd_first_line(cmd):
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
        return (r.stdout or r.stderr).splitlines()[0].strip()
    except Exception:
        return None


def git_details():
    def g(args):
        try:
            return subprocess.check_output(
                ["git", "-C", str(ROOT)] + args,
                stderr=subprocess.DEVNULL, text=True,
            ).strip()
        except Exception:
            return None
    status = g(["status", "--porcelain", "--untracked-files=all"]) or ""
    dirty = [line for line in status.splitlines() if line.strip()]
    return {
        "git_branch": g(["rev-parse", "--abbrev-ref", "HEAD"]),
        "git_describe": g(["describe", "--always", "--dirty", "--tags"]),
        "commit_timestamp_utc": g(["show", "-s", "--format=%cI", "HEAD"]),
        "commit_subject": g(["show", "-s", "--format=%s", "HEAD"]),
        "dirty_paths_list": dirty,
    }


def public_path(path):
    """Repo-relative for in-tree binaries, absolute for system tools."""
    p = Path(path).resolve()
    try:
        return str(p.relative_to(ROOT))
    except ValueError:
        return str(p)


def toolchain_info():
    out = {}
    for name, cmd, path in [
        ("quill", [str(QUILL), "--version"], QUILL),
        ("cc", ["cc", "--version"], shutil.which("cc")),
        ("gcc", ["gcc", "--version"], shutil.which("gcc")),
        ("clang", ["clang", "--version"], shutil.which("clang")),
        ("rustc", ["rustc", "--version"], shutil.which("rustc")),
        ("cargo", ["cargo", "--version"], shutil.which("cargo")),
        ("go", ["go", "version"], shutil.which("go")),
        ("python", [sys.executable, "--version"], sys.executable),
    ]:
        entry = {"version": _cmd_first_line(cmd)}
        if path:
            p = Path(path).resolve()
            entry["path"] = public_path(p)
            if p.is_file():
                entry["sha256"] = sha_file(p)
        out[name] = entry
    return out


def env_info(impls):
    info = {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "kernel": platform.release(),
        "kernel_version": platform.version(),
        "cpu_count": os.cpu_count(),
        "python": platform.python_version(),
        "python_implementation": platform.python_implementation(),
        "loadavg_start": loadavg(),
        "environment": {
            k: os.environ.get(k) for k in
            ("LC_ALL", "LANG", "CFLAGS", "LDFLAGS", "CC", "RUSTFLAGS", "GOFLAGS", "QEMU_CPU")
            if os.environ.get(k)
        },
    }
    for key, path in [
        ("cpu_governor", "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
        ("energy_performance_preference", "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
        ("cpu_max_freq_khz", "/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"),
    ]:
        try:
            raw = Path(path).read_text().strip()
            info[key] = int(raw) if key == "cpu_max_freq_khz" else raw
        except (OSError, ValueError):
            pass
    try:
        meminfo = {}
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal:"):
                meminfo["mem_total_kb"] = int(line.split()[1])
                break
        info.update(meminfo)
    except OSError:
        pass
    try:
        with open("/proc/cpuinfo", "r", encoding="utf-8") as f:
            for line in f:
                if line.startswith("model name"):
                    info["cpu_model"] = line.split(":", 1)[1].strip()
                    break
        info["os_release"] = {
            k: v.strip('"') for line in Path("/etc/os-release").read_text().splitlines()
            if "=" in line for k, v in [line.split("=", 1)]
        } if Path("/etc/os-release").exists() else {}
    except OSError:
        pass
    libc_name, libc_ver = platform.libc_ver()
    info["libc"] = " ".join(x for x in (libc_name, libc_ver) if x) or None
    for name, cmd in [("gcc", ["gcc", "--version"]), ("clang", ["clang", "--version"]),
                      ("rustc", ["rustc", "--version"]), ("go", ["go", "version"]),
                      ("cc", ["cc", "--version"])]:
        info[name] = _cmd_first_line(cmd)
    info["toolchains"] = toolchain_info()
    bins = {}
    for impl in impls:
        bins[impl] = {}
        for k, p in IMPLS[impl].items():
            if p.exists():
                bins[impl][k] = {
                    "path": str(p.relative_to(ROOT)),
                    "size": p.stat().st_size,
                    "sha256": sha_file(p),
                }
    # Keep every known implementation's binaries in the manifest even when a
    # subset is benchmarked, so prior artifacts remain attributable.
    for impl, paths in IMPLS.items():
        if impl not in bins:
            bins[impl] = {
                k: {"path": str(p.relative_to(ROOT)), "size": p.stat().st_size,
                    "sha256": sha_file(p)}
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

    def __init__(self, interval=1.0, max_temp_c=None):
        self.interval = interval
        self.max_temp_c = max_temp_c
        self.t0 = None
        self.samples = []
        self.stop_event = threading.Event()
        self.thread = None
        self.violation = None

    def _take(self):
        la = loadavg()
        freqs = []
        for p in sorted(Path("/sys/devices/system/cpu").glob("cpu*/cpufreq/scaling_cur_freq")):
            try:
                freqs.append(int(p.read_text().strip()))
            except (OSError, ValueError):
                continue
        sample = {
            "t_s": round(time.monotonic() - self.t0, 2),
            "loadavg1": la[0] if la else None,
            "loadavg5": la[1] if la else None,
            "loadavg15": la[2] if la else None,
            "cpu_freq_khz": suite_run.read_cpu_freq_khz("0"),
            "cpu_freq_all_max_khz": max(freqs) if freqs else None,
            "cpu_freq_all_min_khz": min(freqs) if freqs else None,
            "package_temp_c": suite_run.read_package_temp_c(),
        }
        self.samples.append(sample)
        temp = sample["package_temp_c"]
        if (temp is not None and self.max_temp_c is not None
                and self.max_temp_c > 0 and temp > self.max_temp_c
                and self.violation is None):
            self.violation = (
                "CPU package temperature %.1f C exceeds thermal gate %.1f C "
                "at t=%ss; stopping benchmark"
                % (temp, self.max_temp_c, sample["t_s"]))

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
        loads5 = [s["loadavg5"] for s in self.samples if s["loadavg5"] is not None]
        loads15 = [s["loadavg15"] for s in self.samples if s["loadavg15"] is not None]
        freqs = [s["cpu_freq_khz"] for s in self.samples if s["cpu_freq_khz"] is not None]
        freqs_max = [s["cpu_freq_all_max_khz"] for s in self.samples
                     if s["cpu_freq_all_max_khz"] is not None]
        temps = [s["package_temp_c"] for s in self.samples if s["package_temp_c"] is not None]
        return {
            "duration_s": round(time.monotonic() - self.t0, 3),
            "sample_count": len(self.samples),
            "interval_s": self.interval,
            "loadavg1": self._summary(loads),
            "loadavg5": self._summary(loads5),
            "loadavg15": self._summary(loads15),
            "cpu_freq_khz": self._summary(freqs),
            "cpu_freq_all_max_khz": self._summary(freqs_max),
            "package_temp_c": self._summary(temps),
            "thermal_gate_c": self.max_temp_c,
            "thermal_violation": self.violation,
            "samples": self.samples,
        }


# ---------------------------------------------------------------------------
# Processor benchmark
# ---------------------------------------------------------------------------

def bench_processor(binps, outdir, impls, size_reps, seed):
    """Benchmark processor at each (record_count, reps) pair.

    The canonical semantic digest of the output is computed once per impl/size;
    later reps compare the raw sha256 first (and fall back to canonical only if
    the raw bytes change), so 500k/1M outputs are not re-parsed every round.
    """
    res = {impl: {} for impl in impls}
    orders = {}
    for n, reps in size_reps:
        inpath = DATA / ("proc_%d.json" % n)
        input_meta = {
            "path": str(inpath.relative_to(ROOT)),
            "bytes": inpath.stat().st_size,
            "sha256": sha_file(inpath),
        }
        plan = make_order(impls, reps, seed, "apps:processor:%d" % n)
        orders[str(n)] = {"seed": plan["seed"], "scheme": plan["scheme"],
                          "orders": plan["rounds"]}
        walls = {impl: [] for impl in impls}
        rss = {impl: [] for impl in impls}
        stdout = {impl: None for impl in impls}
        digest = {impl: None for impl in impls}
        raw_sig = {impl: None for impl in impls}
        out_bytes = {impl: None for impl in impls}
        for rep_idx, order in enumerate(plan["rounds"]):
            for impl in order:
                outp = outdir / ("proc_%d_%d_%s.json" % (n, rep_idx, impl))
                if outp.exists():
                    outp.unlink()
                m = run_measured([str(binps[impl]), str(inpath), str(outp)],
                                 timeout=300.0)
                if m["rc"] != 0:
                    raise RuntimeError("processor %s n=%d rc=%s stderr=%r" % (
                        impl, n, m["rc"], m["stderr"][:400]))
                walls[impl].append(m["wall_ms"])
                rss[impl].append(m["maxrss_kb"])
                cur_stdout = m["stdout"].strip()
                raw = sha_file(outp)
                cur_out_bytes = outp.stat().st_size
                if stdout[impl] is None:
                    stdout[impl] = cur_stdout
                    digest[impl] = canonical_digest(outp)
                    raw_sig[impl] = raw
                    out_bytes[impl] = cur_out_bytes
                else:
                    if cur_stdout != stdout[impl]:
                        raise RuntimeError("unstable processor stdout for %s n=%d" % (impl, n))
                    if raw != raw_sig[impl]:
                        if canonical_digest(outp) != digest[impl]:
                            raise RuntimeError("unstable processor output for %s n=%d" % (impl, n))
                outp.unlink()
        for impl in impls:
            xs = walls[impl]
            st = median_stats(xs, 3)
            res[impl][str(n)] = {
                "reps": reps,
                "input": input_meta,
                "stdout": stdout[impl],
                "output_digest": digest[impl],
                "output_raw_sha256": raw_sig[impl],
                "output_bytes": out_bytes[impl],
                "wall_samples_ms": [round(x, 3) for x in xs],
                "wall_median_ms": st["median"],
                "wall_median_ci95_ms": st["ci95"],
                "wall_median_ci95_coverage": st["ci95_coverage"],
                "wall_median_ci95_rank": st["ci95_rank"],
                "wall_median_ci95_method": st["ci95_method"],
                "wall_min_ms": round(min(xs), 3),
                "wall_max_ms": round(max(xs), 3),
                "rss_samples_kb": rss[impl],
                "rss_max_kb": max(rss[impl]),
            }
            print("  processor %-5s %-7d median %9.2f ms  ci95 %s  rss %8d kB" % (
                impl, n, res[impl][str(n)]["wall_median_ms"],
                res[impl][str(n)]["wall_median_ci95_ms"],
                res[impl][str(n)]["rss_max_kb"]), flush=True)
    return res, orders


# ---------------------------------------------------------------------------
# CLI benchmark
# ---------------------------------------------------------------------------

def cli_size_label(n):
    if n >= 1000 and n % 1000 == 0:
        return "%dk" % (n // 1000)
    return str(n)


def cli_ops_for(n):
    label = cli_size_label(n)
    return [
        ("list_" + label, "list", n),
        ("list_json_" + label, "list_json", n),
        ("list_pending_" + label, "list_pending", n),
        ("stats_" + label, "stats", n),
        ("validate_" + label, "validate", n),
        ("export_" + label, "export", n),
        ("done_" + label, "done", n),
        ("add_" + label, "add", n),
        ("remove_" + label, "remove", n),
    ]


def bench_cli(binps, impls, size_reps, seed):
    res = {impl: {} for impl in impls}
    orders = {}

    # Startup: no arguments -> usage error (exit 1); measures process start cost.
    startup_reps = max(30, max(reps for _, reps in size_reps))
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
        for base_n, rounds in size_reps:
            base = DATA / ("cli_%d.json" % base_n)
            for name, kind, n in cli_ops_for(base_n):
                plan = make_order(impls, rounds, seed, "apps:cli:%s" % name)
                orders[name] = {"seed": plan["seed"], "scheme": plan["scheme"],
                                "orders": plan["rounds"]}
                walls = {impl: [] for impl in impls}
                rss = {impl: [] for impl in impls}
                sig = {impl: None for impl in impls}
                raw_sig = {impl: None for impl in impls}
                stdout_last = {impl: None for impl in impls}
                dirs = {impl: root / ("%s_%s" % (impl, name)) for impl in impls}
                for d in dirs.values():
                    d.mkdir(parents=True, exist_ok=True)
                mutating = kind in ("done", "add", "remove")

                def argv_for(impl, d):
                    binp = str(binps[impl])
                    work = d / "tasks_work.json"
                    if kind == "list":
                        return [binp, "--file", str(base), "list"], None
                    if kind == "list_json":
                        return [binp, "--file", str(base), "list", "--json"], "json"
                    if kind == "list_pending":
                        return [binp, "--file", str(base), "list", "--pending"], None
                    if kind == "stats":
                        return [binp, "--file", str(base), "stats"], None
                    if kind == "validate":
                        return [binp, "--file", str(base), "validate"], None
                    if kind == "export":
                        return [binp, "--file", str(base), "export",
                                str(d / "export_out.json")], "export"
                    if kind == "done":
                        return [binp, "--file", str(work), "done", str(n - 1)], None
                    if kind == "remove":
                        return [binp, "--file", str(work), "remove", str(n // 2)], None
                    return [binp, "--file", str(work), "add", "a new benchmark task",
                            "--priority", "3", "--tag", "bench"], None

                for order in plan["rounds"]:
                    for impl in order:
                        d = dirs[impl]
                        work = d / "tasks_work.json"
                        if mutating:
                            shutil.copyfile(base, work)
                        outp = d / "export_out.json"
                        if outp.exists():
                            outp.unlink()
                        argv, mode = argv_for(impl, d)
                        m = run_measured(argv, timeout=180.0)
                        if m["rc"] != 0:
                            raise RuntimeError("cli %s %s rc=%s stderr=%r" % (
                                impl, name, m["rc"], m["stderr"][:300]))
                        walls[impl].append(m["wall_ms"])
                        rss[impl].append(m["maxrss_kb"])
                        stdout_last[impl] = m["stdout"].strip()
                        if mode == "json":
                            raw = hashlib.sha256(m["stdout"].encode("utf-8")).hexdigest()
                            if sig[impl] is None:
                                sig[impl] = canonical_json_text_digest(m["stdout"])
                                raw_sig[impl] = raw
                            elif raw != raw_sig[impl]:
                                if canonical_json_text_digest(m["stdout"]) != sig[impl]:
                                    raise RuntimeError("unstable cli json output for %s %s" % (
                                        impl, name))
                        elif mode == "export":
                            raw = sha_file(outp)
                            if sig[impl] is None:
                                sig[impl] = canonical_digest(outp)
                                raw_sig[impl] = raw
                            elif raw != raw_sig[impl]:
                                if canonical_digest(outp) != sig[impl]:
                                    raise RuntimeError("unstable cli export for %s %s" % (
                                        impl, name))
                for impl in impls:
                    xs = walls[impl]
                    st = median_stats(xs, 3)
                    entry = {
                        "reps": rounds,
                        "dataset_records": n,
                        "input": {
                            "path": str(base.relative_to(ROOT)),
                            "bytes": base.stat().st_size,
                            "sha256": sha_file(base),
                        },
                        "wall_samples_ms": [round(x, 3) for x in xs],
                        "wall_median_ms": st["median"],
                        "wall_median_ci95_ms": st["ci95"],
                        "wall_median_ci95_coverage": st["ci95_coverage"],
                        "wall_median_ci95_rank": st["ci95_rank"],
                        "wall_median_ci95_method": st["ci95_method"],
                        "wall_min_ms": round(min(xs), 3),
                        "wall_max_ms": round(max(xs), 3),
                        "rss_samples_kb": rss[impl],
                        "rss_max_kb": max(rss[impl]),
                        "stdout": (stdout_last[impl] if len(stdout_last[impl]) <= 80
                                   else stdout_last[impl][:80] + "..."),
                        "stdout_sha256": hashlib.sha256(
                            stdout_last[impl].encode("utf-8")).hexdigest(),
                    }
                    if sig[impl]:
                        entry["sig"] = sig[impl]
                    res[impl][name] = entry
                    print("  cli %-6s %-18s median %8.2f ms  ci95 %s  rss %8d kB" % (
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


def _health_request(port, timeout):
    """One keep-alive-free /health request; returns (ok, elapsed_s)."""
    t0 = time.perf_counter()
    s = None
    try:
        s = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        s.settimeout(timeout)
        s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
        data = b""
        while True:
            b = s.recv(4096)
            if not b:
                break
            data += b
        ok = (data.startswith(b"HTTP/1.1 200 OK")
              and data.endswith(b'{"status":"ok"}\n'))
    except OSError:
        ok = False
    finally:
        if s is not None:
            try:
                s.close()
            except OSError:
                pass
    return ok, time.perf_counter() - t0


def _slow_detection(port, nslow, trickle, max_wait):
    """Open N partial-header connections and time response/close from the server."""
    partial = b"GET /health HTTP/1.1\r\nHost: x\r\n"
    socks = {}
    started = {}
    next_send = {}
    bufs = {}
    detect_at = {}
    close_at = {}
    failed = 0
    try:
        for i in range(nslow):
            try:
                s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
                s.setblocking(False)
                s.sendall(partial)
            except OSError:
                failed += 1
                continue
            socks[i] = s
            started[i] = time.perf_counter()
            bufs[i] = b""
            next_send[i] = started[i] + 0.15 if trickle else None
        pending = set(socks)
        deadline = time.perf_counter() + max_wait
        while pending and time.perf_counter() < deadline:
            now = time.perf_counter()
            wait = 0.05
            if trickle:
                for i in list(pending):
                    if now >= next_send[i]:
                        try:
                            socks[i].send(b"a")
                        except OSError:
                            pass
                        next_send[i] = now + 0.15
                earliest = min(next_send[i] for i in pending)
                wait = max(0.0, min(wait, earliest - time.perf_counter()))
            readable, _, _ = select.select([socks[i] for i in pending], [], [], wait)
            for sock in readable:
                i = next(k for k, v in socks.items() if v is sock)
                try:
                    chunk = sock.recv(4096)
                except (BlockingIOError, InterruptedError):
                    continue
                except OSError:
                    chunk = b""
                if chunk:
                    bufs[i] += chunk
                    if i not in detect_at:
                        detect_at[i] = time.perf_counter() - started[i]
                else:
                    close_at[i] = time.perf_counter() - started[i]
                    pending.discard(i)
        responses = 0
        for i in socks:
            line = bufs[i].split(b"\r\n", 1)[0] if bufs[i] else b""
            if line.startswith(b"HTTP/1.1 408"):
                responses += 1
        det = sorted(detect_at.values())
        clo = sorted(close_at.values())
        return {
            "mode": "trickle" if trickle else "idle",
            "connections": nslow,
            "connect_failures": failed,
            "responses_408": responses,
            "no_response": nslow - len(detect_at),
            "detect_median_s": round(statistics.median(det), 3) if det else None,
            "detect_max_s": round(max(det), 3) if det else None,
            "close_max_s": round(max(clo), 3) if clo else None,
        }
    finally:
        for s in socks.values():
            try:
                s.close()
            except OSError:
                pass


def _fast_load(port, duration, conc=8, req_timeout=1.0):
    """Closed-loop concurrent /health load for a fixed wall window."""
    stop_at = time.perf_counter() + duration
    lat = []
    ok_total = [0]
    err_total = [0]
    lock = threading.Lock()
    barrier = threading.Barrier(conc)

    def worker():
        barrier.wait()
        loc = []
        okc = 0
        errc = 0
        while time.perf_counter() < stop_at:
            ok, dt = _health_request(port, req_timeout)
            loc.append(dt)
            if ok:
                okc += 1
            else:
                errc += 1
        with lock:
            lat.extend(loc)
            ok_total[0] += okc
            err_total[0] += errc

    threads = [threading.Thread(target=worker, daemon=True) for _ in range(conc)]
    t0 = time.perf_counter()
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=duration + req_timeout + 2.0)
    wall = time.perf_counter() - t0
    xs = sorted(lat)
    n = len(xs)
    p50 = xs[int(0.50 * (n - 1))] * 1000.0 if n else None
    p95 = xs[int(0.95 * (n - 1))] * 1000.0 if n else None
    p99 = xs[int(0.99 * (n - 1))] * 1000.0 if n else None
    return {
        "concurrency": conc,
        "requests": n,
        "ok": ok_total[0],
        "errors": err_total[0],
        "wall_s": round(wall, 3),
        "rps": round(n / wall, 1) if wall > 0 else 0.0,
        "p50_ms": round(p50, 3) if p50 is not None else None,
        "p95_ms": round(p95, 3) if p95 is not None else None,
        "p99_ms": round(p99, 3) if p99 is not None else None,
        "max_ms": round(xs[-1] * 1000.0, 3) if n else None,
    }


def _mixed_slow_load(port, duration, slow_count, conc=4, req_timeout=1.0):
    """Compare fast /health load alone vs while slow connections are maintained."""
    clean = _fast_load(port, duration, conc, req_timeout)
    stop = threading.Event()
    lock = threading.Lock()
    active = [0]
    peak_active = [0]
    socks = []

    def slow_worker():
        while not stop.is_set():
            s = None
            try:
                s = socket.create_connection(("127.0.0.1", port), timeout=1.0)
                s.settimeout(0.05)
                s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n")
                with lock:
                    socks.append(s)
                    active[0] += 1
                    peak_active[0] = max(peak_active[0], active[0])
                until = time.perf_counter() + 2.5
                while not stop.is_set() and time.perf_counter() < until:
                    time.sleep(0.15)
                    try:
                        s.sendall(b"a")
                    except OSError:
                        break
                    try:
                        chunk = s.recv(4096)
                    except socket.timeout:
                        continue
                    except OSError:
                        break
                    if not chunk or chunk.startswith(b"HTTP/"):
                        break
            except OSError:
                pass
            finally:
                if s is not None:
                    with lock:
                        if s in socks:
                            socks.remove(s)
                        active[0] -= 1
                    try:
                        s.close()
                    except OSError:
                        pass

    slow_threads = [threading.Thread(target=slow_worker, daemon=True)
                    for _ in range(slow_count)]
    try:
        for t in slow_threads:
            t.start()
        wait_until = time.perf_counter() + 1.0
        while active[0] < slow_count and time.perf_counter() < wait_until:
            time.sleep(0.01)
        time.sleep(0.1)
        mixed = _fast_load(port, duration, conc, req_timeout)
    finally:
        stop.set()
        with lock:
            leftover = list(socks)
            socks.clear()
        for s in leftover:
            try:
                s.close()
            except OSError:
                pass
        for t in slow_threads:
            t.join(timeout=3.0)
    ratio = (round(mixed["rps"] / clean["rps"], 3)
             if clean["rps"] > 0 else None)
    p99_ratio = (round(mixed["p99_ms"] / clean["p99_ms"], 2)
                 if clean["p99_ms"] and mixed["p99_ms"] is not None else None)
    return {
        "slow_connections": slow_count,
        "peak_slow_active": peak_active[0],
        "clean": clean,
        "mixed": mixed,
        "rps_ratio_mixed_to_clean": ratio,
        "p99_ratio_mixed_to_clean": p99_ratio,
    }


def _open_slow(port, nslow, partial=b"GET /health HTTP/1.1\r\nHost: x\r\n"):
    """Open slow partial-header clients; return (sockets, connect_failures)."""
    socks = []
    failed = 0
    for _ in range(nslow):
        s = None
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=1.0)
            s.sendall(partial)
            socks.append(s)
        except OSError:
            failed += 1
            if s is not None:
                try:
                    s.close()
                except OSError:
                    pass
    return socks, failed

def _close_socks(socks, abort=False):
    for s in socks:
        if abort:
            try:
                s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                             struct.pack("ii", 1, 0))
            except OSError:
                pass
        try:
            s.close()
        except OSError:
            pass

def _saturation_probe(port, nslow=128, duration=1.5, conc=8, timeout=1.0):
    """Fast /health load while the server holds N slow partial-header clients."""
    socks, failed = _open_slow(port, nslow)
    connected = len(socks)
    try:
        time.sleep(0.25)
        fast = _fast_load(port, duration, conc, timeout)
    finally:
        _close_socks(socks)
    recovery_ok, recovery_s = _health_request(port, timeout)
    return {
        "slow_connections": nslow,
        "slow_connected": connected,
        "connect_failures": failed,
        "fast": fast,
        "recovery_ok": recovery_ok,
        "recovery_ms": round(recovery_s * 1000.0, 3),
    }

def _disconnect_probe(port, rounds=3, per_round=16, timeout=1.0):
    """Abrupt disconnects (RST and mid-request close) must not wedge the server."""
    aborted = 0
    health_ok = 0
    fast = {}
    for r in range(rounds):
        socks, _ = _open_slow(port, per_round)
        aborted += len(socks)
        _close_socks(socks, abort=True)
        for _ in range(per_round):
            try:
                s = socket.create_connection(("127.0.0.1", port), timeout=1.0)
                s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
            except OSError:
                continue
            if r % 2 == 0:
                try:
                    s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                                 struct.pack("ii", 1, 0))
                except OSError:
                    pass
            try:
                s.close()
            except OSError:
                pass
        ok, _ = _health_request(port, timeout)
        health_ok += 1 if ok else 0
        if r == rounds - 1:
            fast = _fast_load(port, 0.5, 4, timeout)
    return {
        "rounds": rounds,
        "connections_aborted": aborted,
        "fast_health_ok": health_ok,
        "post_disconnect_load": fast,
    }

def slow_probe(port, nslow=4, timeout=1.5, mixed_duration=1.5,
               saturation_slow=128, disconnect_rounds=3):
    """Measure slow-client detection, fast-request isolation/recovery and mixed load."""
    detect_idle = _slow_detection(port, nslow, trickle=False, max_wait=timeout + 1.5)
    recovery_after_timeout_ok, recovery_after_timeout_s = _health_request(port, timeout)
    detect_trickle = _slow_detection(port, nslow, trickle=True, max_wait=timeout + 2.5)

    slow = []
    fast_samples = []
    try:
        for _ in range(nslow):
            s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n")
            slow.append(s)
        time.sleep(0.25)
        for _ in range(3):
            ok, dt = _health_request(port, timeout)
            fast_samples.append((ok, dt))
    finally:
        for s in slow:
            try:
                s.close()
            except OSError:
                pass
    recovery_ok, recovery_s = _health_request(port, timeout)
    mixed = _mixed_slow_load(port, mixed_duration, slow_count=16)
    saturation = _saturation_probe(port, nslow=saturation_slow)
    disconnect = _disconnect_probe(port, rounds=disconnect_rounds)
    first_ok, first_dt = fast_samples[0] if fast_samples else (False, 0.0)
    return {
        "slow_connections": nslow,
        "fast_ok": first_ok,
        "fast_elapsed_s": round(first_dt, 3),
        "client_timeout_s": timeout,
        "fast_during_slow_ok": all(ok for ok, _ in fast_samples),
        "fast_during_slow_samples_s": [round(dt, 4) for _, dt in fast_samples],
        "detect_idle": detect_idle,
        "detect_trickle": detect_trickle,
        "recovery_after_timeout_ok": recovery_after_timeout_ok,
        "recovery_after_timeout_s": round(recovery_after_timeout_s, 4),
        "recovery_after_close_ok": recovery_ok,
        "recovery_after_close_s": round(recovery_s, 4),
        "mixed_slow_load": mixed,
        "saturation": saturation,
        "disconnect": disconnect,
    }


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


def bench_server(binps, impls, profile="full", http_profiles=None,
                 stability_sec=0.0, stability_scenario="mixed",
                 stability_conc=8, rounds=15, seed=20261230):
    profiles = http_profiles or HTTP_PROFILES
    quick = profile == "quick"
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
            key = "%s_c%d" % (scen, conc)
            for impl in plan["rounds"][0]:
                rps_est = res[impl]["profiles"].get(
                    "%s_c%d" % (stability_scenario, min(stability_conc, 8)),
                    res[impl]["profiles"].get("mixed_c8", {})).get("rps_median", 1000.0)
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
                        [str(LOADGEN), str(ports[impl]), stability_scenario,
                         str(stability_conc), str(total), "100"],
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
                    "scenario": stability_scenario, "concurrency": stability_conc,
                    "requests": total,
                    "requested_seconds": stability_sec, "wall_s": round(wall_s, 3),
                    "time_ratio": round(wall_s / stability_sec, 3) if stability_sec else None,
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
                print("  stability %-6s %s c%d %.1fs rps %.1f p99 %.3f err %d rss %s->%s kB" % (
                    impl, stability_scenario, stability_conc, wall_s, ld["rps"],
                    ld["p99_ms"], ld["errors"],
                    rss[0] if rss else "-", rss[-1] if rss else "-"), flush=True)

        probe_plan = make_order(impls, 1, seed, "apps:server:probe")
        orders["probe"] = {"seed": probe_plan["seed"],
                           "scheme": probe_plan["scheme"],
                           "orders": probe_plan["rounds"]}
        for impl in probe_plan["rounds"][0]:
            res[impl]["rss_after_load"] = proc_mem(procs[impl].pid)
            before = proc_mem(procs[impl].pid)
            try:
                probe = slow_probe(ports[impl])
            except Exception as e:
                probe = {"error": repr(e)}
            after = proc_mem(procs[impl].pid)
            probe["rss_before_kb"] = before.get("vm_rss_kb")
            probe["rss_after_kb"] = after.get("vm_rss_kb")
            probe["rss_hwm_kb"] = after.get("vm_hwm_kb")
            if before.get("vm_rss_kb") is not None and after.get("vm_rss_kb") is not None:
                probe["rss_delta_kb"] = after["vm_rss_kb"] - before["vm_rss_kb"]
            res[impl]["slow_client_probe"] = probe
            res[impl]["alive_after_bench"] = procs[impl].poll() is None
    finally:
        for impl, proc in procs.items():
            stop_server(proc, errfs.get(impl))
    return res, orders


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

# ---------------------------------------------------------------------------
# Generated larger project (multi-module, same semantics in all 4 languages)
# ---------------------------------------------------------------------------

PROJECT_COMPILERS = {
    "quill": ("quill", "quill"),
    "c": ("gcc", "c"),
    "rust": ("rustc", "rust"),
    "go": ("go", "go"),
}


def _write_generated_project(root, impl, modules, funcs):
    mod_names = ["m%02d" % i for i in range(modules)]

    def fn_body(i, j):
        return (i * 31 + j), (
            "    var v = x + %d;\n"
            "    var k = 0;\n"
            "    while k < 4 {\n"
            "        v = (v * 1103515245 + 12345 + k) %% 2147483647;\n"
            "        k += 1;\n"
            "    }\n"
            "    return v;\n" % (i * 31 + j)
        )

    if impl == "quill":
        src = root / "src"
        src.mkdir(parents=True)
        for i, mod in enumerate(mod_names):
            parts = []
            for j in range(funcs):
                c, body = fn_body(i, j)
                parts.append("fn f_%d_%d(x: int) -> int {\n" % (i, j) + body + "}\n")
            (src / (mod + ".quill")).write_text("\n".join(parts), encoding="utf-8")
        lines = ["import os;"] + ["import %s;" % m for m in mod_names]
        lines += ["", "fn main() {", "    let args = os.args();",
                  "    let x = args.len() + 12345;", "    var acc = 0;"]
        for i, mod in enumerate(mod_names):
            for j in range(funcs):
                lines.append("    acc = acc + %s.f_%d_%d(x);" % (mod, i, j))
        lines += ["    println(acc);", "}"]
        (src / "main.quill").write_text("\n".join(lines) + "\n", encoding="utf-8")
        cmd = [str(QUILL), "build", "src/main.quill", "--release"]
        binp = root / "src/.quill/main"

    elif impl == "c":
        for i, mod in enumerate(mod_names):
            parts = []
            for j in range(funcs):
                c, _ = fn_body(i, j)
                parts.append(
                    "long long f_%d_%d(long long x){long long v=x+%d;"
                    "for(long long k=0;k<4;k++){v=(v*1103515245LL+12345+k)%%2147483647LL;}"
                    "return v;}" % (i, j, c))
            (root / (mod + ".c")).write_text("\n".join(parts) + "\n", encoding="utf-8")
        lines = ["#include <stdio.h>", "#include <stdlib.h>"]
        for i, mod in enumerate(mod_names):
            for j in range(funcs):
                lines.append("long long f_%d_%d(long long);" % (i, j))
        lines += ["int main(int argc, char **argv) {",
                  "    long long x = argc + 12345;", "    long long acc = 0;"]
        for i, mod in enumerate(mod_names):
            for j in range(funcs):
                lines.append("    acc += f_%d_%d(x);" % (i, j))
        lines += ['    printf("%lld\\n", acc);', "    return 0;", "}"]
        (root / "main.c").write_text("\n".join(lines) + "\n", encoding="utf-8")
        cmd = ["gcc", "-O3", "-DNDEBUG", "main.c"] + [m + ".c" for m in mod_names] + ["-o", "app"]
        binp = root / "app"

    elif impl == "rust":
        for i, mod in enumerate(mod_names):
            parts = []
            for j in range(funcs):
                c, _ = fn_body(i, j)
                parts.append(
                    "pub fn f_%d_%d(x: i64) -> i64 { let mut v = x + %d; "
                    "let mut k = 0i64; while k < 4 { "
                    "v = (v * 1103515245 + 12345 + k) %% 2147483647; k += 1; } v }" % (i, j, c))
            (root / (mod + ".rs")).write_text("\n".join(parts) + "\n", encoding="utf-8")
        lines = ["mod %s;" % m for m in mod_names]
        lines += ["", "fn main() {",
                  "    let args: Vec<String> = std::env::args().collect();",
                  "    let x = args.len() as i64 + 12345;", "    let mut acc: i64 = 0;"]
        for i, mod in enumerate(mod_names):
            for j in range(funcs):
                lines.append("    acc += %s::f_%d_%d(x);" % (mod, i, j))
        lines += ['    println!("{}", acc);', "}"]
        (root / "main.rs").write_text("\n".join(lines) + "\n", encoding="utf-8")
        cmd = ["rustc", "-O", "--edition", "2021", "main.rs", "-o", "app"]
        binp = root / "app"

    elif impl == "go":
        for i, mod in enumerate(mod_names):
            parts = ["package main"]
            for j in range(funcs):
                c, _ = fn_body(i, j)
                parts.append(
                    "func f_%d_%d(x int64) int64 { v := x + %d; "
                    "for k := int64(0); k < 4; k++ { "
                    "v = (v*1103515245 + 12345 + k) %% 2147483647 }; return v }" % (i, j, c))
            (root / (mod + ".go")).write_text("\n".join(parts) + "\n", encoding="utf-8")
        lines = ["package main", 'import ("fmt"; "os")', "",
                 "func main() {",
                 "    x := int64(len(os.Args)) + 12345",
                 "    var acc int64 = 0"]
        for i, mod in enumerate(mod_names):
            for j in range(funcs):
                lines.append("    acc += f_%d_%d(x)" % (i, j))
        lines += ["    fmt.Println(acc)", "}"]
        (root / "main.go").write_text("\n".join(lines) + "\n", encoding="utf-8")
        cmd = ["go", "build", "-o", "app", "main.go"] + [m + ".go" for m in mod_names]
        binp = root / "app"
    else:
        raise ValueError(impl)
    return cmd, binp


def bench_generated_project(impls, modules, funcs, reps, seed):
    available = []
    for impl, (compiler, _) in PROJECT_COMPILERS.items():
        has_tool = QUILL.exists() if impl == "quill" else bool(shutil.which(compiler))
        if impl in impls and has_tool:
            available.append(impl)
    if not available:
        return None, {}
    with tempfile.TemporaryDirectory(prefix="qbench_proj_") as td:
        root = Path(td)
        templates = {}
        sources = {}
        for impl in available:
            d = root / ("template_" + impl)
            d.mkdir()
            cmd, binp = _write_generated_project(d, impl, modules, funcs)
            templates[impl] = (d, cmd, binp.relative_to(d))
            manifest = tree_manifest([d], d)
            sources[impl] = {
                "source_tree_sha256": tree_digest([d], d),
                "source_files": len(manifest),
                "source_bytes": sum(e["bytes"] for e in manifest),
                "source_lines": sum(
                    (d / e["path"]).read_text(encoding="utf-8").count("\n") for e in manifest),
                "files": manifest,
            }
        plan = make_order(available, reps, seed, "apps:generated_project")
        build_ms = {i: [] for i in available}
        build_rss = {i: [] for i in available}
        run_ms = {i: [] for i in available}
        run_stdout = {i: None for i in available}
        binary_meta = {i: None for i in available}
        for rep_idx, order in enumerate(plan["rounds"]):
            for impl in order:
                src_dir, cmd, rel_bin = templates[impl]
                work = root / ("build_%s_%d" % (impl, rep_idx))
                shutil.copytree(src_dir, work)
                mb = run_measured(cmd, timeout=300.0, cwd=work)
                if mb["rc"] != 0:
                    raise RuntimeError("generated project %s build rc=%s stderr=%r" % (
                        impl, mb["rc"], mb["stderr"][:300]))
                binp = work / rel_bin
                if not binp.exists():
                    raise RuntimeError("generated project %s produced no binary" % impl)
                build_ms[impl].append(mb["wall_ms"])
                build_rss[impl].append(mb["maxrss_kb"])
                binary_meta[impl] = {
                    "bytes": binp.stat().st_size,
                    "sha256": sha_file(binp),
                }
                mr = run_measured([str(binp)], timeout=60.0, cwd=work)
                if mr["rc"] != 0:
                    raise RuntimeError("generated project %s run rc=%s stderr=%r" % (
                        impl, mr["rc"], mr["stderr"][:300]))
                run_ms[impl].append(mr["wall_ms"])
                cur = mr["stdout"].strip()
                if run_stdout[impl] is None:
                    run_stdout[impl] = cur
                elif run_stdout[impl] != cur:
                    raise RuntimeError("generated project %s unstable stdout" % impl)
                shutil.rmtree(work)
        out_impls = {}
        orders = {"seed": plan["seed"], "scheme": plan["scheme"], "orders": plan["rounds"]}
        for impl in available:
            bs = build_ms[impl]
            rs = run_ms[impl]
            st_b = median_stats(bs, 1)
            st_r = median_stats(rs, 3)
            out_impls[impl] = {
                "reps": reps,
                "build_samples_ms": [round(x, 1) for x in bs],
                "build_median_ms": st_b["median"],
                "build_median_ci95_ms": st_b["ci95"],
                "build_median_ci95_coverage": st_b["ci95_coverage"],
                "build_median_ci95_rank": st_b["ci95_rank"],
                "build_median_ci95_method": st_b["ci95_method"],
                "build_rss_max_kb": max(build_rss[impl]),
                "run_samples_ms": [round(x, 3) for x in rs],
                "run_median_ms": st_r["median"],
                "run_median_ci95_ms": st_r["ci95"],
                "run_median_ci95_method": st_r["ci95_method"],
                "stdout": run_stdout[impl],
                "compiled_binary": binary_meta[impl],
            }
            print("  project %-5s %dx%d funcs  build %8.1f ms  run %7.3f ms  bin %d B  out=%s" % (
                impl, modules, funcs, st_b["median"], st_r["median"],
                binary_meta[impl]["bytes"], run_stdout[impl]), flush=True)
        result = {
            "modules": modules,
            "functions_per_module": funcs,
            "function_count": modules * funcs,
            "sources": sources,
            "impls": out_impls,
        }
        return result, orders


def print_summary(results, equivalence, generated_project=None):
    print("\n=== Compilation from source (median ms / binary bytes) ===")
    for app in ["processor", "cli", "server"]:
        row = []
        for impl in results:
            e = results[impl].get("compile", {}).get(app)
            if e:
                row.append("%s: %.1f ms / %d B" % (impl, e["build_median_ms"], e["binary_bytes"]))
        print("  %-9s %s" % (app, " | ".join(row)))

    print("\n=== Processor (median wall ms / max RSS kB) ===")
    proc_sizes = sorted({k for impl in results for k in results[impl]["processor"]}, key=int)
    for n in proc_sizes:
        row = []
        for impl in results:
            e = results[impl]["processor"].get(n)
            if e:
                row.append("%s: %.2f ms / %d kB" % (impl, e["wall_median_ms"], e["rss_max_kb"]))
        print("  %-7s %s" % (n, " | ".join(row)))

    print("\n=== CLI (median wall ms / max RSS kB) ===")
    first_cli = next(iter(results.values()))["cli"]
    ops = ["startup_ms"] + [k for k, v in first_cli.items()
                            if isinstance(v, dict) and "wall_median_ms" in v]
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
        print("  %-18s %s" % (op, " | ".join(row)))

    if generated_project:
        print("\n=== Generated multi-module project (%d modules x %d funcs, %d funcs) ===" % (
            generated_project["modules"], generated_project["functions_per_module"],
            generated_project["function_count"]))
        for impl, e in generated_project["impls"].items():
            print("  %-5s sources=%d files/%d B/%d lines  build=%.1f ms  run=%.3f ms  bin=%d B  out=%s" % (
                impl, generated_project["sources"][impl]["source_files"],
                generated_project["sources"][impl]["source_bytes"],
                generated_project["sources"][impl]["source_lines"],
                e["build_median_ms"], e["run_median_ms"],
                e["compiled_binary"]["bytes"], e["stdout"]))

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
        print("  %-5s start=%.3f ms idle_rss=%s kB hwm=%s kB after_rss=%s kB slow_fast_ok=%s fast_s=%s" % (
            impl, s.get("startup_to_accept_ms", -1), idle.get("vm_rss_kb"),
            after.get("vm_hwm_kb"), after.get("vm_rss_kb"), sp.get("fast_ok"),
            sp.get("fast_elapsed_s")))
        if sp:
            di = sp.get("detect_idle", {})
            dt = sp.get("detect_trickle", {})
            ml = sp.get("mixed_slow_load", {})
            print("        detect idle=%.3fs trickle=%.3fs close=%.3fs recovery=%.3fs fast_during=%s" % (
                di.get("detect_median_s") or -1, dt.get("detect_median_s") or -1,
                max(di.get("close_max_s") or 0, dt.get("close_max_s") or 0),
                sp.get("recovery_after_close_s", -1),
                sp.get("fast_during_slow_samples_s")))
            if ml:
                print("        mixed slow c%d clean=%.0f rps/%.3fms p99  mixed=%.0f rps/%.3fms p99 err=%d ratio=%s" % (
                    ml.get("slow_connections", 0),
                    ml.get("clean", {}).get("rps", -1), ml.get("clean", {}).get("p99_ms") or -1,
                    ml.get("mixed", {}).get("rps", -1), ml.get("mixed", {}).get("p99_ms") or -1,
                    ml.get("mixed", {}).get("errors", -1), ml.get("rps_ratio_mixed_to_clean")))
            sat = sp.get("saturation", {})
            if sat:
                sf = sat.get("fast", {})
                print("        saturation slow c%d connected=%d fail=%d: fast=%.0f rps p50=%.3f p95=%.3f p99=%.3f ms err=%d recovery=%s rss_delta=%s kB" % (
                    sat.get("slow_connections", 0), sat.get("slow_connected", 0),
                    sat.get("connect_failures", 0), sf.get("rps", -1),
                    sf.get("p50_ms") or -1, sf.get("p95_ms") or -1,
                    sf.get("p99_ms") or -1, sf.get("errors", -1),
                    sat.get("recovery_ok"), sp.get("rss_delta_kb")))
            dc = sp.get("disconnect", {})
            if dc:
                pl = dc.get("post_disconnect_load", {})
                print("        disconnect aborted=%d rounds=%d health=%d/%d post=%.0f rps p95=%.3f ms err=%d" % (
                    dc.get("connections_aborted", 0), dc.get("rounds", 0),
                    dc.get("fast_health_ok", 0), dc.get("rounds", 0),
                    pl.get("rps", -1), pl.get("p95_ms") or -1, pl.get("errors", -1)))
        st = s.get("stability")
        if st:
            print("        stability %.1fs rps=%.1f p95=%.3f p99=%.3f err=%d rss=%s->%s kB max=%s" % (
                st["wall_s"], st["rps"], st["p95_ms"], st["p99_ms"], st["errors"],
                st["rss_start_kb"], st["rss_end_kb"], st["rss_max_kb"]))

    print("\n=== Output equivalence ===")
    for k, v in equivalence.items():
        print("  %-40s %s" % (k, "MATCH" if v else "MISMATCH"))


def iso_utc(ts=None):
    dt = datetime.datetime.fromtimestamp(
        time.time() if ts is None else ts, datetime.timezone.utc)
    return dt.isoformat(timespec="seconds").replace("+00:00", "Z")


def write_json_durable(path, obj):
    """Atomic write + fsync file/dir + sha256 sidecar for benchmark evidence."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    data = json.dumps(obj, indent=2)
    tmp = path.with_name(path.name + ".tmp.%d" % os.getpid())
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
    try:
        dfd = os.open(path.parent, os.O_DIRECTORY)
        try:
            os.fsync(dfd)
        finally:
            os.close(dfd)
    except OSError:
        pass
    digest = hashlib.sha256(data.encode("utf-8")).hexdigest()
    sidecar = path.with_name(path.name + ".sha256")
    with open(sidecar, "w", encoding="utf-8") as f:
        f.write("%s  %s\n" % (digest, path.name))
        f.flush()
        os.fsync(f.fileno())
    return digest, sidecar


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--impls", nargs="+", default=["quill", "c", "rust", "go"], choices=list(IMPLS.keys()))
    ap.add_argument("--profile", choices=list(PROFILES.keys()), default="full",
                    help="quick/medium/full workload, rounds and stability defaults")
    ap.add_argument("--quick", action="store_true", help="alias for --profile quick")
    ap.add_argument("--rounds", type=int, default=None,
                    help="interleaved rounds per app measurement (default from profile: 1/7/15)")
    ap.add_argument("--compile-reps", type=int, default=None,
                    help="build rounds per implementation/app (default from profile)")
    ap.add_argument("--large-reps", type=int, default=None,
                    help="rounds for processor/CLI datasets >100k records (default from profile)")
    ap.add_argument("--proc-sizes", nargs="+", type=int, default=None,
                    help="processor JSON record counts (default from profile)")
    ap.add_argument("--cli-sizes", nargs="+", type=int, default=None,
                    help="notes CLI dataset record counts (default from profile)")
    ap.add_argument("--seed", type=int, default=20261230)
    ap.add_argument("--max-loadavg", type=float, default=1.0,
                    help="wait until 1-min loadavg is <= this before timing (0 disables)")
    ap.add_argument("--load-timeout", type=float, default=900.0,
                    help="maximum seconds to wait for the load gate")
    ap.add_argument("--monitor-interval", type=float, default=1.0,
                    help="seconds between loadavg/frequency/temperature samples during the run")
    ap.add_argument("--max-temp-c", type=float,
                    default=float(os.environ.get("BENCH_MAX_TEMP_C", str(suite_run.THERMAL_GATE_C))),
                    help="abort if CPU package temp exceeds this C (default 95; <=0 disables)")
    ap.add_argument("--stability-sec", type=float, default=None,
                    help="sustained HTTP load per server in seconds (profile defaults: 0/15/60; 0 disables)")
    ap.add_argument("--stability-scenario", default="mixed",
                    choices=["health", "json", "hello", "echo_small", "echo_4k", "mixed"])
    ap.add_argument("--stability-concurrency", type=int, default=8)
    ap.add_argument("--project-modules", type=int, default=None,
                    help="generated multi-module project size (default from profile)")
    ap.add_argument("--project-functions", type=int, default=None,
                    help="functions per generated module (default from profile)")
    ap.add_argument("--project-reps", type=int, default=None,
                    help="generated project build repetitions (default from profile)")
    ap.add_argument("--skip-project", action="store_true",
                    help="skip the generated multi-module project benchmark")
    ap.add_argument("--out", default=None,
                    help="write report to this path (does not update bench_latest.json)")
    ap.add_argument("--publish-latest", action="store_true",
                    help="also update apps/bench/results/bench_latest.json")
    ap.add_argument("--no-publish-latest", action="store_true",
                    help="never update bench_latest.json")
    args = ap.parse_args()

    profile = "quick" if args.quick else args.profile
    prof = PROFILES[profile]
    rounds = args.rounds if args.rounds is not None else prof["rounds"]
    if rounds < 1:
        ap.error("--rounds must be >= 1")
    compile_reps = args.compile_reps if args.compile_reps is not None else prof["compile_reps"]
    if compile_reps < 1:
        ap.error("--compile-reps must be >= 1")
    large_reps = args.large_reps if args.large_reps is not None else prof["large_reps"]
    if large_reps < 1:
        ap.error("--large-reps must be >= 1")
    proc_sizes = sorted(set(args.proc_sizes or prof["proc_sizes"]))
    cli_sizes = sorted(set(args.cli_sizes or prof["cli_sizes"]))
    if any(n < 1 for n in proc_sizes + cli_sizes):
        ap.error("dataset sizes must be >= 1")
    stability_sec = args.stability_sec if args.stability_sec is not None else prof["stability_sec"]
    if stability_sec < 0:
        ap.error("--stability-sec must be >= 0")
    project_modules = args.project_modules or prof["project_modules"]
    project_functions = args.project_functions or prof["project_functions"]
    project_reps = args.project_reps or prof["project_reps"]
    http_profiles = prof["http_profiles"]
    max_temp_c = args.max_temp_c if args.max_temp_c is not None and args.max_temp_c > 0 else None
    try:
        suite_run.check_thermal_gate(suite_run.read_package_temp_c(), max_temp_c, "startup")
    except suite_run.ThermalThrottleError as exc:
        print("\nABORT: thermal gate: %s" % exc, file=sys.stderr)
        return 3

    def reps_for(n):
        return rounds if n <= 100000 else min(rounds, large_reps)

    proc_size_reps = [(n, reps_for(n)) for n in proc_sizes]
    cli_size_reps = [(n, reps_for(n)) for n in cli_sizes]

    if not LOADGEN.exists():
        subprocess.run(["gcc", "-O2", "-pthread", str(BENCH / "loadgen.c"), "-o", str(LOADGEN)], check=True)
    if not MEASURE.exists():
        r = subprocess.run(["gcc", "-O2", "-static", str(BENCH / "measure.c"), "-o", str(MEASURE)],
                           capture_output=True)
        if r.returncode != 0:
            subprocess.run(["gcc", "-O2", str(BENCH / "measure.c"), "-o", str(MEASURE)], check=True)

    impls = list(args.impls)
    for impl in impls:
        for name, p in IMPLS[impl].items():
            if not p.exists():
                print("missing binary for %s %s: %s" % (impl, name, p))
                return 2

    started_wall = time.time()
    started_mono = time.monotonic()
    started_utc = iso_utc(started_wall)
    timeline = []

    def run_phase(name, fn):
        t0 = time.time()
        m0 = time.monotonic()
        value = fn()
        if monitor.violation is not None:
            raise suite_run.ThermalThrottleError(monitor.violation)
        timeline.append({
            "phase": name,
            "started_utc": iso_utc(t0),
            "duration_s": round(time.monotonic() - m0, 3),
        })
        return value

    ensure_data(proc_sizes, cli_sizes)
    env = dict(os.environ)
    env["LC_ALL"] = "C.UTF-8"

    gate = wait_for_load(args.max_loadavg, args.load_timeout)
    source_start = suite_run.source_state()
    envmeta = env_info(impls)
    monitor = EnvMonitor(args.monitor_interval, max_temp_c)
    monitor.start()
    results = {impl: {} for impl in impls}
    orders = {}
    generated_project = None
    project_orders = {}
    thermal_abort = None
    try:
        with tempfile.TemporaryDirectory(prefix="qbench_out_") as td:
            outdir = Path(td)
            print(" processor (interleaved rounds per size; profile=%s)" % profile, flush=True)
            proc_res, orders["processor"] = run_phase("processor", lambda: bench_processor(
                {impl: IMPLS[impl]["processor"] for impl in impls},
                outdir, impls, proc_size_reps, args.seed))
            print(" cli (interleaved rounds per op; profile=%s)" % profile, flush=True)
            cli_res, orders["cli"] = run_phase("cli", lambda: bench_cli(
                {impl: IMPLS[impl]["cli"] for impl in impls},
                impls, cli_size_reps, args.seed))
            print(" server (profile=%s, stability=%.1fs %s c%d)" % (
                profile, stability_sec, args.stability_scenario, args.stability_concurrency), flush=True)
            srv_res, orders["server"] = run_phase("server", lambda: bench_server(
                {impl: IMPLS[impl]["server"] for impl in impls},
                impls, profile=profile, http_profiles=http_profiles,
                stability_sec=stability_sec,
                stability_scenario=args.stability_scenario,
                stability_conc=args.stability_concurrency,
                rounds=rounds, seed=args.seed))
            print(" compile (interleaved %d rounds, randomized balanced order)" % compile_reps, flush=True)
            comp_res, orders["compile"] = run_phase("compile", lambda: bench_compile(
                impls, compile_reps, args.seed))
            if not args.skip_project:
                print(" generated project (%d modules x %d funcs, %d reps)" % (
                    project_modules, project_functions, project_reps), flush=True)
                generated_project, project_orders = run_phase("generated_project", lambda: bench_generated_project(
                    impls, project_modules, project_functions, project_reps, args.seed))
                if project_orders:
                    orders["generated_project"] = project_orders
            for impl in impls:
                results[impl]["processor"] = proc_res[impl]
                results[impl]["cli"] = cli_res[impl]
                results[impl]["server"] = srv_res[impl]
                results[impl]["compile"] = comp_res[impl]
    except suite_run.ThermalThrottleError as exc:
        thermal_abort = exc
    finally:
        monitor_summary = monitor.stop()
    if thermal_abort is None and monitor.violation is not None:
        thermal_abort = suite_run.ThermalThrottleError(monitor.violation)
    if thermal_abort is not None:
        print("\nABORT: thermal gate: %s" % thermal_abort, file=sys.stderr)
        return 3
    source_end = suite_run.source_state()
    data_meta = data_manifest(proc_sizes, cli_sizes)

    # Cross-implementation equivalence of observable outputs.
    equivalence = {}
    impls = list(results.keys())
    proc_keys = sorted({k for i in impls for k in results[i]["processor"]}, key=int)
    for n in proc_keys:
        vals = {i: (results[i]["processor"][n]["stdout"],
                    results[i]["processor"][n]["output_digest"]) for i in impls}
        equivalence["processor_%s_stdout_and_digest" % n] = len(set(vals.values())) == 1
    first_cli = results[impls[0]]["cli"]
    for op in [k for k, v in first_cli.items()
               if isinstance(v, dict) and "wall_median_ms" in v]:
        vals = set()
        for i in impls:
            e = results[i]["cli"][op]
            vals.add(("sig", e.get("sig")) if "sig" in e else ("stdout", e.get("stdout_sha256")))
        equivalence["cli_%s_parity" % op] = len(vals) == 1
    server_keys = list(results[impls[0]]["server"]["profiles"])
    for k in server_keys:
        vals = {i: results[i]["server"]["profiles"][k]["errors_total"] for i in impls}
        equivalence["http_%s_zero_errors" % k] = all(v == 0 for v in vals.values())
    if any("stability" in results[i]["server"] for i in impls):
        vals = {i: results[i]["server"].get("stability", {}).get("errors") for i in impls}
        equivalence["http_stability_zero_errors"] = all(v == 0 for v in vals.values())
    if generated_project:
        vals = {i: generated_project["impls"][i]["stdout"] for i in generated_project["impls"]}
        equivalence["generated_project_stdout"] = len(set(vals.values())) == 1

    source_meta = dict(source_start)
    source_meta.update(git_details())
    toolchains = envmeta["toolchains"]
    measured_binaries = {}
    for impl, entries in envmeta["binaries"].items():
        for name, e in entries.items():
            measured_binaries["%s/%s" % (impl, name)] = e
    for name, p in [("loadgen", LOADGEN), ("measure", MEASURE)]:
        if p.exists():
            measured_binaries["harness/" + name] = {
                "path": str(p.relative_to(ROOT)), "size": p.stat().st_size,
                "sha256": sha_file(p),
            }
    for name, e in toolchains.items():
        if e.get("path") and e.get("sha256"):
            measured_binaries["toolchain/" + name] = {
                "path": e["path"], "sha256": e["sha256"],
            }

    ci = suite_run.median_ci(list(range(rounds)))
    finished_wall = time.time()
    stamp = time.strftime("%Y%m%d_%H%M%S")
    outpath = Path(args.out) if args.out else RESULTS / ("bench_%s.json" % stamp)
    publish_latest = args.publish_latest or (not args.out and not args.no_publish_latest)
    report = {
        "meta": {
            "schema": "quill.app_benchmark/2",
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            "timestamp_utc": iso_utc(finished_wall),
            "started_utc": started_utc,
            "finished_utc": iso_utc(finished_wall),
            "duration_s": round(time.monotonic() - started_mono, 3),
            "timezone": time.strftime("%Z %z"),
            "source": source_meta,
            "source_end": source_end,
            "source_stable_during_run": source_start == source_end,
            "env": envmeta,
            "config": {
                "profile": profile,
                "quick": profile == "quick",
                "rounds": rounds,
                "compile_reps": compile_reps,
                "large_reps": large_reps,
                "proc_sizes": proc_sizes,
                "cli_sizes": cli_sizes,
                "reps_by_proc_size": {str(n): r for n, r in proc_size_reps},
                "reps_by_cli_size": {str(n): r for n, r in cli_size_reps},
                "http_profiles": [
                    {"scenario": s, "concurrency": c, "requests": t, "warmup": w}
                    for s, c, t, w, _ in http_profiles
                ],
                "stability_sec": stability_sec,
                "stability_scenario": args.stability_scenario,
                "stability_concurrency": args.stability_concurrency,
                "project_modules": project_modules,
                "project_functions": project_functions,
                "project_reps": project_reps,
                "project_skipped": args.skip_project,
                "seed": args.seed,
                "impls": impls,
                "max_loadavg": args.max_loadavg,
                "load_timeout": args.load_timeout,
                "monitor_interval": args.monitor_interval,
                "max_temp_c": max_temp_c,
                "out": str(outpath),
                "publish_latest": publish_latest,
                "command_line": sys.argv,
            },
            "toolchains": toolchains,
            "compiler_flags": COMPILER_FLAGS,
            "sources": source_manifest(),
            "artifacts": {
                "measured_binaries": measured_binaries,
                "data": data_meta,
                "harness_sources": {
                    str(p.relative_to(ROOT)): {
                        "bytes": p.stat().st_size, "sha256": sha_file(p),
                    } for p in HARNESS_SOURCES if p.exists()
                },
                "harness_sources_sha256": tree_digest(
                    [p for p in HARNESS_SOURCES if p.exists()], ROOT),
            },
            "load_gate": gate,
            "load_monitor": monitor_summary,
            "loadavg_end": loadavg(),
            "cpu_governor_end": _read_text("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
            "rounds": rounds,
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
            "execution_order": {
                "seeded": True,
                "seed": args.seed,
                "interleaved": True,
                "phase_sequence": [p["phase"] for p in timeline],
                "method": (
                    "every measured phase runs all implementations in a counterbalanced randomized order "
                    "on each round; processor sizes, CLI operations, HTTP profiles and compile tasks are "
                    "interleaved round-robin across implementations; compile task order is reshuffled "
                    "per round; startup/stability/probe/project orders are randomized too; the exact "
                    "per-round task order is recorded in execution_order_plans"
                ),
            },
            "phase_timeline": timeline,
            "execution_order_plans": orders,
            "method": {
                "http": "loadgen.c, one TCP connection per request (servers answer Connection: close), warmup before timing; implementations interleaved per round, median of rounds; profiles include health and mixed (health+json+hello+echo) concurrency ramps 1/8/32/64",
                "wall": "CLOCK_MONOTONIC around fork/exec/wait in bench/measure.c",
                "rss": "wait4 ru_maxrss (kB), upper bound: includes the statically linked measure launcher (~0.9 MB baseline); small runs have a ~1.5 MB floor",
                "server_rss": "/proc/<pid>/status VmRSS (idle) and VmHWM (peak, read after load)",
                "startup": "fresh process + listening socket per repetition, interleaved across implementations; median with exact 95% order-statistic CI",
                "compile": "fresh temp output per rep, documented toolchain; compiler/registry caches allowed, Rust target dir clean per rep; randomized balanced order across implementation/app tasks",
                "stability": "mixed/specified HTTP scenario for roughly --stability-sec, /proc VmRSS sampled every 0.25 s",
                "generated_project": "harness-generated multi-module project (no committed binaries): fresh temp source copy per rep, full build then measured run; stdout checksum parity across quill/c/rust/go",
                "load_control": "start gated on 1-min loadavg; loadavg(1/5/15), CPU frequency (cpu0 and all-core min/max) and package temperature sampled continuously while timing; abort (exit 3, no report) if any sample exceeds --max-temp-c (default 95 C; sampled, not a hardware throttle interrupt)",
                "traceability": "exact git commit/worktree state at start and end, dirty paths, command line/config, compiler versions, sha256 of measured binaries/sources/datasets and per-round execution order; report written atomically with fsync and .sha256 sidecar",
            },
            "notes": [
                "The Go apps are benchmark comparison ports. They use encoding/json, which accepts invalid UTF-8 and lone surrogate escapes, so they are not part of apps/tests/test_security_apps.py and do not claim parity with the strict JSON policy of the Quill/C/Rust examples.",
                "C and Rust servers use four blocking workers and can delay a fast request behind slow connections; Quill and Go do not in the slow-client probe. See apps/http_server/README.md.",
                "The load gate reduces interference but is not full CPU isolation: without root, the host governor and other scheduling activity cannot be pinned or disabled.",
                "A dirty worktree (other agents/edits) is recorded in meta.source; results are diagnostic evidence, not publishable benchmark baselines, unless worktree_dirty is false.",
                "Generated project measures compile scaling and cold binary run of a generated multi-module structure; it is not a real application workload. Generated binaries live only in temp dirs.",
            ],
            "durability": {
                "atomic_write": True,
                "fsync_file": True,
                "fsync_dir": True,
                "sha256_sidecar": str(outpath.with_name(outpath.name + ".sha256")),
                "written_utc": iso_utc(),
                "published_latest": publish_latest,
            },
        },
        "equivalence": equivalence,
        "generated_project": generated_project,
        "results": results,
    }
    digest, sidecar = write_json_durable(outpath, report)
    if publish_latest:
        write_json_durable(RESULTS / "bench_latest.json", report)
    print_summary(results, equivalence, generated_project)
    print("\nResults written to %s (sha256 %s)" % (outpath, digest))
    print("Sidecar written to %s" % sidecar)
    return 0


def _read_text(path):
    try:
        return Path(path).read_text().strip()
    except OSError:
        return None


if __name__ == "__main__":
    sys.exit(main())
