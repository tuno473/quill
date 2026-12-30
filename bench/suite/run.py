#!/usr/bin/env python3
"""Reproducible cross-language benchmark runner for Quill (Phase 9)."""
import argparse
import glob
import hashlib
import json
import math
import os
import platform
import random
import shutil
import statistics
import subprocess
import tempfile
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SUITE = os.path.join(ROOT, "bench", "suite")
BENCH = os.path.join(ROOT, "bench")
RESULTS_DIR = os.path.join(SUITE, "results")
QUILL = os.path.join(ROOT, "target", "release", "quill")

COMPILER_FLAGS = {
    "quill": "--release (cc -std=c11 -O3 -DNDEBUG -flto)",
    "c": "gcc -std=c11 -D_POSIX_C_SOURCE=200809L -O3 -lm; -fwrapv on scalar workloads",
    "cpp": "g++ -std=c++20 -O3; -fwrapv on scalar workloads",
    "rust": "rustc -O; -C overflow-checks=off on scalar workloads",
    "go": "go build",
}

SCALAR_WORKLOADS = {
    "scalar", "bench", "scalar_mod_var", "scalar_mul_mod",
    "scalar_neg_div", "scalar_branch",
}


def get_version(cmd):
    try:
        out = subprocess.check_output(cmd, stderr=subprocess.STDOUT, text=True)
        return out.splitlines()[0].strip()
    except Exception as e:
        return f"unavailable ({e})"


def file_sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def git_output(args):
    try:
        return subprocess.check_output(
            ["git", "-C", ROOT] + args, stderr=subprocess.DEVNULL, text=True
        ).strip()
    except Exception:
        return None


def source_state():
    """Identify the exact compiler code measured, including dirty/untracked files."""
    commit = git_output(["rev-parse", "HEAD"])
    tree = git_output(["rev-parse", "HEAD^{tree}"])
    status = git_output(["status", "--porcelain", "--untracked-files=all"]) or ""
    try:
        raw = subprocess.check_output(
            ["git", "-C", ROOT, "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
            stderr=subprocess.DEVNULL,
        )
        paths = sorted({p.decode("utf-8", "surrogateescape") for p in raw.split(b"\0") if p})
    except Exception:
        paths = []
    result_prefixes = (
        "bench/blood/results/",
        "bench/suite/results/",
        "apps/bench/results/",
    )
    paths = [p for p in paths if not p.startswith(result_prefixes)]
    digest = hashlib.sha256()
    for rel in paths:
        p = os.path.join(ROOT, rel)
        if os.path.islink(p):
            data = b"symlink\0" + os.readlink(p).encode("utf-8", "surrogateescape")
        elif os.path.isfile(p):
            with open(p, "rb") as f:
                data = f.read()
        else:
            data = b"missing"
        digest.update(rel.encode("utf-8", "surrogateescape") + b"\0")
        digest.update(hashlib.sha256(data).digest())
    return {
        "git_commit": commit,
        "git_tree": tree,
        "worktree_sha256": digest.hexdigest(),
        "worktree_dirty": bool(status.strip()),
        "dirty_paths": len([line for line in status.splitlines() if line.strip()]),
    }


def read_os_release():
    info = {}
    try:
        with open("/etc/os-release") as f:
            for line in f:
                if "=" in line:
                    k, v = line.rstrip("\n").split("=", 1)
                    info[k] = v.strip('"')
    except OSError:
        pass
    return {k: info.get(k) for k in ("ID", "PRETTY_NAME", "VERSION_ID") if info.get(k)}


def read_cpu_max_freq_khz(cpu):
    cpu = (cpu or "0").split(",")[0].split("-")[0]
    try:
        with open(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_max_freq") as f:
            return int(f.read().strip())
    except (OSError, ValueError):
        return None


def system_meta(taskset=""):
    libc_name, libc_ver = platform.libc_ver()
    return {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "os_release": read_os_release(),
        "libc": (" ".join(x for x in (libc_name, libc_ver) if x) or None),
        "kernel": platform.release(),
        "hardware": get_hardware(),
        "loadavg_start": [round(x, 2) for x in os.getloadavg()],
        "cpu_control": {
            "governor": read_cpu_text(taskset, "scaling_governor"),
            "energy_performance_preference": read_cpu_text(taskset, "energy_performance_preference"),
            "scaling_driver": read_cpu_text(taskset, "scaling_driver"),
            "cpu_max_freq_khz": read_cpu_max_freq_khz(taskset),
        },
    }


def get_hardware():
    cpu_model = platform.processor() or "unknown"
    try:
        with open("/proc/cpuinfo") as f:
            for line in f:
                if line.startswith("model name"):
                    cpu_model = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    mem_kib = None
    try:
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith("MemTotal:"):
                    mem_kib = int(line.split()[1])
                    break
    except OSError:
        pass
    return {
        "cpu_model": cpu_model,
        "cpu_count": os.cpu_count(),
        "mem_total_kib": mem_kib,
        "kernel": platform.release(),
    }


def build_and_time(cmd, cwd):
    t0 = time.perf_counter()
    p = subprocess.run(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    dt_ms = (time.perf_counter() - t0) * 1000.0
    if p.returncode != 0:
        raise RuntimeError(f"build failed ({' '.join(cmd)}):\n{p.stderr}")
    return dt_ms


RSS_HELPER_C = r"""
#define _GNU_SOURCE
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>

extern char **environ;

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    pid_t pid;
    if (posix_spawn(&pid, argv[1], NULL, NULL, &argv[1], environ) != 0) return 127;
    int status = 0;
    struct rusage ru;
    if (wait4(pid, &status, 0, &ru) < 0) return 127;
    clock_gettime(CLOCK_MONOTONIC, &t1);
    double ms = (t1.tv_sec - t0.tv_sec) * 1000.0 + (t1.tv_nsec - t0.tv_nsec) / 1e6;
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) return 1;
    fprintf(stderr, "MEASURE %.3f %ld\n", ms, ru.ru_maxrss);
    return 0;
}
"""


def build_rss_helper(work_dir):
    src = os.path.join(work_dir, "measure_rss.c")
    bin_path = os.path.join(work_dir, "measure_rss")
    with open(src, "w") as f:
        f.write(RSS_HELPER_C)
    build_and_time(["gcc", "-O2", src, "-o", bin_path], work_dir)
    return bin_path


def run_with_rss(helper, binary, taskset=""):
    cmd = ["taskset", "-c", taskset, helper, binary] if taskset else [helper, binary]
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"run failed ({binary}): rc={p.returncode} stderr={p.stderr}")
    dt_ms = 0.0
    rss = 0
    for line in p.stderr.splitlines():
        if line.startswith("MEASURE "):
            _, ms_s, rss_s = line.split()
            dt_ms = float(ms_s)
            rss = int(rss_s)
    return dt_ms, rss, p.stdout.strip()


def iqr(xs):
    if len(xs) < 4:
        return 0.0
    q = statistics.quantiles(xs, n=4)
    return round(q[2] - q[0], 3)


T95 = {
    1: 12.706, 2: 4.303, 3: 3.182, 4: 2.776, 5: 2.571, 6: 2.447, 7: 2.365,
    8: 2.306, 9: 2.262, 10: 2.228, 11: 2.201, 12: 2.179, 13: 2.160,
    14: 2.145, 15: 2.131, 16: 2.120, 17: 2.110, 18: 2.101, 19: 2.093,
    20: 2.086, 21: 2.080, 22: 2.074, 23: 2.069, 24: 2.064, 25: 2.060,
    26: 2.056, 27: 2.052, 28: 2.048, 29: 2.045, 30: 2.042, 40: 2.021,
    60: 2.000, 120: 1.980,
}


def t_critical_95(df):
    if df <= 0:
        return 0.0
    if df in T95:
        return T95[df]
    keys = sorted(T95)
    if df > keys[-1]:
        return 1.960
    lo = max(k for k in keys if k < df)
    hi = min(k for k in keys if k > df)
    x, x0, x1 = 1.0 / df, 1.0 / lo, 1.0 / hi
    return T95[lo] + (T95[hi] - T95[lo]) * (x - x0) / (x1 - x0)


def median_ci(xs, confidence=0.95):
    """Exact distribution-free order-statistic interval for the median.

    [x_(k), x_(n-k+1)] covers the population median with probability
    1 - 2 * P(Binomial(n, 0.5) <= k-1).  The largest k reaching the
    requested confidence gives the narrowest such interval.  With fewer
    than 6 samples no 95% interval exists without extra assumptions.
    """
    vals = sorted(xs)
    n = len(vals)
    if n < 6:
        return None
    tail = 0
    total = 1 << n
    best = None
    for k in range(1, n // 2 + 1):
        tail += math.comb(n, k - 1)
        coverage = 1.0 - 2.0 * tail / total
        if coverage < confidence:
            break
        best = {
            "lo": vals[k - 1],
            "hi": vals[n - k],
            "rank_low": k,
            "rank_high": n - k + 1,
            "n": n,
            "coverage": coverage,
        }
    return best


def median_ci_method(ci):
    if ci is None:
        return "unavailable: exact distribution-free 95% interval requires n >= 6"
    return (
        f"exact distribution-free order-statistic interval "
        f"[x({ci['rank_low']}), x({ci['rank_high']})], n={ci['n']}, "
        f"coverage={ci['coverage'] * 100:.2f}%"
    )


def summarize_samples(xs):
    n = len(xs)
    mean = statistics.mean(xs)
    stdev = statistics.stdev(xs) if n >= 2 else 0.0
    half = t_critical_95(n - 1) * stdev / math.sqrt(n) if n >= 2 else 0.0
    ci = median_ci(xs)
    median_ci_ms = [round(ci["lo"], 3), round(ci["hi"], 3)] if ci else None
    method = median_ci_method(ci)
    return {
        "median_ms": round(statistics.median(xs), 3),
        "median_ci95_ms": median_ci_ms,
        "median_ci95_coverage": round(ci["coverage"], 6) if ci else None,
        "median_ci95_rank": [ci["rank_low"], ci["rank_high"]] if ci else None,
        "median_ci95_method": method,
        "mean_ms": round(mean, 3),
        "min_ms": round(min(xs), 3),
        "max_ms": round(max(xs), 3),
        "iqr_ms": iqr(xs),
        "stdev_ms": round(stdev, 3),
        # ci95_* is the interval for the reported (median) statistic.  The
        # mean interval remains available explicitly for backwards analysis.
        "ci95_ms": median_ci_ms,
        "ci95_method": method,
        "mean_ci95_ms": [round(mean - half, 3), round(mean + half, 3)],
        "mean_ci95_method": "two-sided Student t interval for the mean (95%)",
    }


def balanced_order(langs, rounds, rng):
    """Counterbalance language order across rounds.

    Two languages use randomized ABBA/BAAB pairs (each language runs first and
    second once per pair). More languages use randomized cyclic rotations of a
    shuffled order per block, so every language occupies every position once per
    complete block.
    """
    langs = list(langs)
    if rounds <= 0 or not langs:
        return []
    if len(langs) == 1:
        return [langs[:] for _ in range(rounds)]
    if len(langs) == 2:
        a, b = langs
        out = []
        while len(out) < rounds:
            pair = ([a, b], [b, a]) if rng.random() < 0.5 else ([b, a], [a, b])
            out.extend([list(pair[0]), list(pair[1])])
        return out[:rounds]
    n = len(langs)
    out = []
    while len(out) < rounds:
        base = langs[:]
        rng.shuffle(base)
        direction = 1 if rng.random() < 0.5 else -1
        for j in range(n):
            rot = (j * direction) % n
            out.append(base[rot:] + base[:rot])
            if len(out) == rounds:
                break
    return out


def make_execution_order(langs, warmup, rounds, base_seed, workload):
    seed = int.from_bytes(
        hashlib.sha256(f"{base_seed}:{workload}".encode()).digest()[:8], "big"
    )
    rng = random.Random(seed)
    scheme = (
        "abba/baab pairs randomized"
        if len(langs) == 2
        else "balanced Latin-block rotations randomized"
        if len(langs) > 2
        else "single language"
    )
    return {
        "scheme": scheme,
        "seed": seed,
        "warmup": balanced_order(langs, warmup, rng),
        "rounds": balanced_order(langs, rounds, rng),
    }


def read_package_temp_c():
    for hwmon in glob.glob("/sys/class/hwmon/hwmon*"):
        try:
            with open(os.path.join(hwmon, "name")) as f:
                if f.read().strip() != "coretemp":
                    continue
            with open(os.path.join(hwmon, "temp1_input")) as f:
                return round(int(f.read().strip()) / 1000.0, 1)
        except (OSError, ValueError):
            pass
    for zone in glob.glob("/sys/class/thermal/thermal_zone*"):
        try:
            with open(os.path.join(zone, "type")) as f:
                if f.read().strip() != "x86_pkg_temp":
                    continue
            with open(os.path.join(zone, "temp")) as f:
                return round(int(f.read().strip()) / 1000.0, 1)
        except (OSError, ValueError):
            pass
    return None


def read_cpu_freq_khz(cpu):
    cpu = (cpu or "0").split(",")[0].split("-")[0]
    try:
        with open(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_cur_freq") as f:
            return int(f.read().strip())
    except (OSError, ValueError):
        return None


def read_cpu_text(cpu, name):
    cpu = (cpu or "0").split(",")[0].split("-")[0]
    try:
        with open(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/{name}") as f:
            return f.read().strip()
    except OSError:
        return None


def wait_for_cool(max_temp_c, timeout_s):
    deadline = time.monotonic() + timeout_s
    while True:
        temp = read_package_temp_c()
        if temp is None or temp <= max_temp_c or time.monotonic() >= deadline:
            return temp
        time.sleep(0.5)


def new_telemetry():
    return {"freq_khz": [], "package_temp_c": []}


def sample_telemetry(telemetry, cpu):
    freq = read_cpu_freq_khz(cpu)
    temp = read_package_temp_c()
    if freq is not None:
        telemetry["freq_khz"].append(freq)
    if temp is not None:
        telemetry["package_temp_c"].append(temp)


def finish_telemetry(telemetry):
    out = {}
    for key, xs in telemetry.items():
        if xs:
            out[key] = {
                "min": min(xs),
                "median": round(statistics.median(xs), 3),
                "max": max(xs),
            }
    return out


def make_workloads():
    return [
        ("startup", {
            "quill": ("quill", os.path.join(SUITE, "startup.quill")),
            "c": ("c", os.path.join(SUITE, "startup.c")),
            "cpp": ("cpp", os.path.join(SUITE, "startup.cpp")),
            "rust": ("rust", os.path.join(SUITE, "startup.rs")),
            "go": ("go", os.path.join(SUITE, "startup.go")),
        }),
        ("scalar", {
            "quill": ("quill", os.path.join(BENCH, "bench.quill")),
            "c": ("c", os.path.join(BENCH, "bench.c")),
            "cpp": ("cpp", os.path.join(SUITE, "scalar.cpp")),
            "rust": ("rust", os.path.join(BENCH, "bench.rs")),
            "go": ("go", os.path.join(SUITE, "scalar.go")),
        }),
        ("mem_rc", {
            "quill": ("quill", os.path.join(BENCH, "mem.quill")),
            "c": ("c", os.path.join(BENCH, "mem.c")),
            "cpp": ("cpp", os.path.join(SUITE, "mem_rc.cpp")),
            "rust": ("rust", os.path.join(BENCH, "mem.rs")),
            "go": ("go", os.path.join(SUITE, "mem_rc.go")),
        }),
        ("containers", {
            "quill": ("quill", os.path.join(BENCH, "containers.quill")),
            "c": ("c", os.path.join(BENCH, "containers.c")),
            "cpp": ("cpp", os.path.join(SUITE, "containers.cpp")),
            "rust": ("rust", os.path.join(BENCH, "containers.rs")),
            "go": ("go", os.path.join(SUITE, "containers.go")),
        }),
        ("str_ops", {
            "quill": ("quill", os.path.join(SUITE, "str_ops.quill")),
            "c": ("c", os.path.join(SUITE, "str_ops.c")),
            "cpp": ("cpp", os.path.join(SUITE, "str_ops.cpp")),
            "rust": ("rust", os.path.join(SUITE, "str_ops.rs")),
            "go": ("go", os.path.join(SUITE, "str_ops.go")),
        }),
        ("json_rt", {
            "quill": ("quill", os.path.join(SUITE, "json_rt.quill")),
            "c": ("c", os.path.join(SUITE, "json_rt.c")),
            "cpp": ("cpp", os.path.join(SUITE, "json_rt.cpp")),
            "rust": ("rust", os.path.join(SUITE, "json_rt.rs")),
            "go": ("go", os.path.join(SUITE, "json_rt.go")),
        }),
        ("scalar_mod_var", {
            "quill": ("quill", os.path.join(SUITE, "scalar_mod_var.quill")),
            "c": ("c", os.path.join(SUITE, "scalar_mod_var.c")),
            "cpp": ("cpp", os.path.join(SUITE, "scalar_mod_var.cpp")),
            "rust": ("rust", os.path.join(SUITE, "scalar_mod_var.rs")),
            "go": ("go", os.path.join(SUITE, "scalar_mod_var.go")),
        }),
        ("scalar_mul_mod", {
            "quill": ("quill", os.path.join(SUITE, "scalar_mul_mod.quill")),
            "c": ("c", os.path.join(SUITE, "scalar_mul_mod.c")),
            "cpp": ("cpp", os.path.join(SUITE, "scalar_mul_mod.cpp")),
            "rust": ("rust", os.path.join(SUITE, "scalar_mul_mod.rs")),
            "go": ("go", os.path.join(SUITE, "scalar_mul_mod.go")),
        }),
        ("scalar_neg_div", {
            "quill": ("quill", os.path.join(SUITE, "scalar_neg_div.quill")),
            "c": ("c", os.path.join(SUITE, "scalar_neg_div.c")),
            "cpp": ("cpp", os.path.join(SUITE, "scalar_neg_div.cpp")),
            "rust": ("rust", os.path.join(SUITE, "scalar_neg_div.rs")),
            "go": ("go", os.path.join(SUITE, "scalar_neg_div.go")),
        }),
        ("scalar_branch", {
            "quill": ("quill", os.path.join(SUITE, "scalar_branch.quill")),
            "c": ("c", os.path.join(SUITE, "scalar_branch.c")),
            "cpp": ("cpp", os.path.join(SUITE, "scalar_branch.cpp")),
            "rust": ("rust", os.path.join(SUITE, "scalar_branch.rs")),
            "go": ("go", os.path.join(SUITE, "scalar_branch.go")),
        }),
    ]


def compile_entry(lang, src, out_dir):
    stem = os.path.splitext(os.path.basename(src))[0]
    d = os.path.join(out_dir, lang, stem)
    os.makedirs(d, exist_ok=True)
    scalar = stem in SCALAR_WORKLOADS
    if lang == "quill":
        dst = os.path.join(d, f"{stem}.quill")
        shutil.copy2(src, dst)
        cold_ms = build_and_time([QUILL, "build", dst, "--release"], d)
        warm_ms = build_and_time([QUILL, "build", dst, "--release"], d)
        bin_path = os.path.join(d, ".quill", stem)
    elif lang == "c":
        bin_path = os.path.join(d, stem)
        extra = ["-fwrapv"] if scalar else []
        cmd = ["gcc", "-std=c11", "-D_POSIX_C_SOURCE=200809L", "-O3", *extra, src, "-o", bin_path, "-lm"]
        cold_ms = build_and_time(cmd, d)
        warm_ms = build_and_time(cmd, d)
    elif lang == "cpp":
        bin_path = os.path.join(d, stem)
        extra = ["-fwrapv"] if scalar else []
        cmd = ["g++", "-std=c++20", "-O3", *extra, src, "-o", bin_path]
        cold_ms = build_and_time(cmd, d)
        warm_ms = build_and_time(cmd, d)
    elif lang == "rust":
        bin_path = os.path.join(d, stem)
        extra = ["-C", "overflow-checks=off"] if scalar else []
        cmd = ["rustc", "-O", *extra, src, "-o", bin_path]
        cold_ms = build_and_time(cmd, d)
        warm_ms = build_and_time(cmd, d)
    elif lang == "go":
        bin_path = os.path.join(d, stem)
        cold_ms = build_and_time(["go", "build", "-o", bin_path, src], d)
        warm_ms = build_and_time(["go", "build", "-o", bin_path, src], d)
    else:
        raise ValueError(lang)
    return bin_path, round(cold_ms, 2), round(warm_ms, 2), os.path.getsize(bin_path)


def main():
    parser = argparse.ArgumentParser(description="Quill cross-language benchmark suite")
    parser.add_argument(
        "--output",
        default=os.path.join(RESULTS_DIR, "phase9.json"),
        help="Output JSON path (default: bench/suite/results/phase9.json; never overwrites baseline.json unless explicitly passed)",
    )
    parser.add_argument("--rounds", type=int, default=int(os.environ.get("BENCH_ROUNDS", "15")))
    parser.add_argument("--warmup", type=int, default=int(os.environ.get("BENCH_WARMUP", "3")))
    parser.add_argument("--taskset", default="", help="optional CPU list, passed to taskset -c")
    parser.add_argument("--cool-below", type=float, default=None, help="wait until package temp <= C between workloads")
    parser.add_argument("--cool-timeout", type=float, default=120.0, help="max seconds to wait for cooling")
    parser.add_argument("--seed", type=int, default=20261230, help="seed for balanced execution-order randomization")
    args = parser.parse_args()

    out_path = os.path.abspath(args.output)
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    baseline_path = os.path.join(RESULTS_DIR, "baseline.json")
    baseline = None
    if os.path.exists(baseline_path):
        with open(baseline_path) as f:
            baseline = json.load(f)

    source = source_state()
    sysmeta = system_meta(args.taskset)
    workloads = make_workloads()
    meta = {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "git_commit": source["git_commit"],
        "source": source,
        **sysmeta,
        "rounds": args.rounds,
        "warmup": args.warmup,
        "statistics": {
            "primary": "median",
            "ci95": "exact distribution-free order-statistic interval for the median",
            "rounds_ci95_coverage": (
                round(median_ci(list(range(args.rounds)))["coverage"], 6)
                if median_ci(list(range(args.rounds))) is not None
                else None
            ),
        },
        "taskset": args.taskset or None,
        "cool_below_c": args.cool_below,
        "cool_timeout_s": args.cool_timeout,
        "order": {
            "seed": args.seed,
            "algorithm": "ABBA/BAAB randomized pairs (2 languages); randomized balanced Latin-block rotations (more languages)",
            "workload_order": [name for name, _ in workloads],
        },
        "compiler_flags": COMPILER_FLAGS,
        "scalar_overflow_policy": (
            "64-bit signed two's-complement wrapping on scalar workloads: "
            "Quill explicit wrapping_*, Blood @overflow(wrap), C/C++ -fwrapv, "
            "Rust -C overflow-checks=off, Go native; division checks stay per language"
        ),
        "compilers": {
            "quill": get_version([QUILL, "--version"]),
            "cc": get_version(["cc", "--version"]),
            "gcc": get_version(["gcc", "--version"]),
            "g++": get_version(["g++", "--version"]),
            "rustc": get_version(["rustc", "--version"]),
            "go": get_version(["go", "version"]),
        },
        "binaries": {
            "quill_compiler": {
                "path": os.path.relpath(QUILL, ROOT),
                "sha256": file_sha256(QUILL) if os.path.isfile(QUILL) else None,
            },
        },
    }
    report = {"meta": meta, "workloads": {}}

    with tempfile.TemporaryDirectory(prefix="quill_bench_") as work_dir:
        helper = build_rss_helper(work_dir)
        for wname, entries in workloads:
            cooled_c = wait_for_cool(args.cool_below, args.cool_timeout) if args.cool_below is not None else None
            execution_order = make_execution_order(
                list(entries.keys()), args.warmup, args.rounds, args.seed, wname
            )
            print(f"\n== {wname} order_seed={execution_order['seed']} order={execution_order['scheme']}")
            if args.cool_below is not None:
                print(f"  cool_before={cooled_c} C (target <= {args.cool_below} C)")
            bins = {}
            wdata = {}
            telemetry = new_telemetry()
            for lang, (_, src) in entries.items():
                bin_path, cold_ms, warm_ms, size_b = compile_entry(lang, src, work_dir)
                bins[lang] = bin_path
                wdata[lang] = {
                    "compile_cold_ms": cold_ms,
                    "compile_warm_ms": warm_ms,
                    "binary_bytes": size_b,
                    "binary_sha256": file_sha256(bin_path),
                    "samples_ms": [],
                    "rss_kib": [],
                    "stdout": None,
                }
            for order in execution_order["warmup"]:
                for lang in order:
                    run_with_rss(helper, bins[lang], args.taskset)
            langs = list(bins.keys())
            for order in execution_order["rounds"]:
                for lang in order:
                    sample_telemetry(telemetry, args.taskset)
                    dt_ms, rss, out = run_with_rss(helper, bins[lang], args.taskset)
                    sample_telemetry(telemetry, args.taskset)
                    wdata[lang]["samples_ms"].append(round(dt_ms, 3))
                    wdata[lang]["rss_kib"].append(rss)
                    if wdata[lang]["stdout"] is None:
                        wdata[lang]["stdout"] = out
                    elif wdata[lang]["stdout"] != out:
                        raise RuntimeError(f"unstable stdout for {wname}/{lang}: {wdata[lang]['stdout']!r} != {out!r}")
            ref_lang = langs[0]
            ref_out = wdata[ref_lang]["stdout"]
            for lang in langs[1:]:
                if wdata[lang]["stdout"] != ref_out:
                    raise RuntimeError(f"stdout mismatch on {wname}: {ref_lang}={ref_out!r} vs {lang}={wdata[lang]['stdout']!r}")
            for lang in langs:
                xs = wdata[lang]["samples_ms"]
                rss = wdata[lang]["rss_kib"]
                wdata[lang].update(summarize_samples(xs))
                wdata[lang]["peak_rss_kib"] = max(rss)
                print(
                    f"  {lang:<6} median={wdata[lang]['median_ms']:>8.3f} ms  "
                    f"mean={wdata[lang]['mean_ms']:>8.3f}  "
                    f"stdev={wdata[lang]['stdev_ms']:>6.3f}  "
                    f"median_ci95={wdata[lang]['median_ci95_ms']}  "
                    f"mean_ci95={wdata[lang]['mean_ci95_ms']}  "
                    f"iqr={wdata[lang]['iqr_ms']:>6.3f}  "
                    f"rss={wdata[lang]['peak_rss_kib']:>6} KiB  "
                    f"bin={wdata[lang]['binary_bytes']:>8} B  "
                    f"build={wdata[lang]['compile_warm_ms']:>7.1f} ms"
                )
            report["workloads"][wname] = wdata
            report["workloads"][wname]["telemetry"] = finish_telemetry(telemetry)
            report["workloads"][wname]["execution_order"] = execution_order
            report["workloads"][wname]["cool_before_c"] = cooled_c

    if baseline and "workloads" in baseline:
        comp = {}
        for wname, wdata in report["workloads"].items():
            bw = baseline["workloads"].get(wname)
            if not bw:
                continue
            comp[wname] = {}
            for lang, cur in wdata.items():
                if lang in ("telemetry", "execution_order", "cool_before_c"):
                    continue
                bl = bw.get(lang)
                if not bl or not bl.get("median_ms"):
                    continue
                old_ms = bl["median_ms"]
                new_ms = cur["median_ms"]
                delta_pct = round(((new_ms - old_ms) / old_ms) * 100.0, 2)
                speedup = round(old_ms / new_ms, 3) if new_ms > 0 else None
                comp[wname][lang] = {
                    "baseline_median_ms": old_ms,
                    "new_median_ms": new_ms,
                    "delta_pct": delta_pct,
                    "speedup_x": speedup,
                }
        report["baseline_comparison"] = comp

    with open(out_path, "w") as f:
        json.dump(report, f, indent=2)
    print(f"\nsaved {out_path}")


if __name__ == "__main__":
    main()
