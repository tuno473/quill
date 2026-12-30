#!/usr/bin/env python3
"""Reproducible cross-language benchmark runner for Quill (Phase 9)."""
import argparse
import glob
import json
import os
import platform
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
    "c": "gcc -std=c11 -D_POSIX_C_SOURCE=200809L -O3 -lm",
    "cpp": "g++ -std=c++20 -O3",
    "rust": "rustc -O",
    "go": "go build",
}


def get_version(cmd):
    try:
        out = subprocess.check_output(cmd, stderr=subprocess.STDOUT, text=True)
        return out.splitlines()[0].strip()
    except Exception as e:
        return f"unavailable ({e})"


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
    ]


def compile_entry(lang, src, out_dir):
    stem = os.path.splitext(os.path.basename(src))[0]
    d = os.path.join(out_dir, lang, stem)
    os.makedirs(d, exist_ok=True)
    if lang == "quill":
        dst = os.path.join(d, f"{stem}.quill")
        shutil.copy2(src, dst)
        cold_ms = build_and_time([QUILL, "build", dst, "--release"], d)
        warm_ms = build_and_time([QUILL, "build", dst, "--release"], d)
        bin_path = os.path.join(d, ".quill", stem)
    elif lang == "c":
        bin_path = os.path.join(d, stem)
        cold_ms = build_and_time(["gcc", "-std=c11", "-D_POSIX_C_SOURCE=200809L", "-O3", src, "-o", bin_path, "-lm"], d)
        warm_ms = build_and_time(["gcc", "-std=c11", "-D_POSIX_C_SOURCE=200809L", "-O3", src, "-o", bin_path, "-lm"], d)
    elif lang == "cpp":
        bin_path = os.path.join(d, stem)
        cold_ms = build_and_time(["g++", "-std=c++20", "-O3", src, "-o", bin_path], d)
        warm_ms = build_and_time(["g++", "-std=c++20", "-O3", src, "-o", bin_path], d)
    elif lang == "rust":
        bin_path = os.path.join(d, stem)
        cold_ms = build_and_time(["rustc", "-O", src, "-o", bin_path], d)
        warm_ms = build_and_time(["rustc", "-O", src, "-o", bin_path], d)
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
    parser.add_argument("--rounds", type=int, default=int(os.environ.get("BENCH_ROUNDS", "7")))
    parser.add_argument("--warmup", type=int, default=int(os.environ.get("BENCH_WARMUP", "2")))
    parser.add_argument("--taskset", default="", help="optional CPU list, passed to taskset -c")
    parser.add_argument("--cool-below", type=float, default=None, help="wait until package temp <= C between workloads")
    parser.add_argument("--cool-timeout", type=float, default=120.0, help="max seconds to wait for cooling")
    args = parser.parse_args()

    out_path = os.path.abspath(args.output)
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    baseline_path = os.path.join(RESULTS_DIR, "baseline.json")
    baseline = None
    if os.path.exists(baseline_path):
        with open(baseline_path) as f:
            baseline = json.load(f)

    git_commit = get_version(["git", "-C", ROOT, "rev-parse", "--short", "HEAD"])
    meta = {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "git_commit": git_commit,
        "platform": platform.platform(),
        "hardware": get_hardware(),
        "rounds": args.rounds,
        "warmup": args.warmup,
        "taskset": args.taskset or None,
        "cool_below_c": args.cool_below,
        "cpu_control": {
            "governor": read_cpu_text(args.taskset, "scaling_governor"),
            "energy_performance_preference": read_cpu_text(args.taskset, "energy_performance_preference"),
        },
        "compiler_flags": COMPILER_FLAGS,
        "compilers": {
            "quill": get_version([QUILL, "--version"]),
            "gcc": get_version(["gcc", "--version"]),
            "g++": get_version(["g++", "--version"]),
            "rustc": get_version(["rustc", "--version"]),
            "go": get_version(["go", "version"]),
        },
    }
    report = {"meta": meta, "workloads": {}}

    with tempfile.TemporaryDirectory(prefix="quill_bench_") as work_dir:
        helper = build_rss_helper(work_dir)
        for wname, entries in make_workloads():
            cooled_c = wait_for_cool(args.cool_below, args.cool_timeout) if args.cool_below is not None else None
            print(f"\n== {wname}")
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
                    "samples_ms": [],
                    "rss_kib": [],
                    "stdout": None,
                }
            for _ in range(args.warmup):
                for lang, bin_path in bins.items():
                    run_with_rss(helper, bin_path, args.taskset)
            langs = list(bins.keys())
            for _ in range(args.rounds):
                for lang in langs:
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
                wdata[lang]["mean_ms"] = round(statistics.mean(xs), 3)
                wdata[lang]["median_ms"] = round(statistics.median(xs), 3)
                wdata[lang]["min_ms"] = round(min(xs), 3)
                wdata[lang]["max_ms"] = round(max(xs), 3)
                wdata[lang]["iqr_ms"] = iqr(xs)
                wdata[lang]["stdev_ms"] = round(statistics.stdev(xs), 3) if len(xs) >= 2 else 0.0
                wdata[lang]["peak_rss_kib"] = max(rss)
                print(
                    f"  {lang:<6} median={wdata[lang]['median_ms']:>8.3f} ms  "
                    f"mean={wdata[lang]['mean_ms']:>8.3f}  "
                    f"iqr={wdata[lang]['iqr_ms']:>6.3f}  "
                    f"rss={wdata[lang]['peak_rss_kib']:>6} KiB  "
                    f"bin={wdata[lang]['binary_bytes']:>8} B  "
                    f"build={wdata[lang]['compile_warm_ms']:>7.1f} ms"
                )
            report["workloads"][wname] = wdata
            report["workloads"][wname]["telemetry"] = finish_telemetry(telemetry)

    if baseline and "workloads" in baseline:
        comp = {}
        for wname, wdata in report["workloads"].items():
            bw = baseline["workloads"].get(wname)
            if not bw:
                continue
            comp[wname] = {}
            for lang, cur in wdata.items():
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
