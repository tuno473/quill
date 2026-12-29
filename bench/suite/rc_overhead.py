#!/usr/bin/env python3
"""Interleaved baseline-vs-current refcount overhead benchmark runner.

Compiles each workload with a baseline Quill compiler and a current Quill
compiler (plus available native C/C++/Rust/Go references), then runs every
(binary) once per round in a rotating order so slow host-load drift affects
all variants equally. Reports wall time, child CPU time, and peak RSS.

Example:
  bench/suite/rc_overhead.py \
      --base /tmp/quill/rc_perf/base/target/release/quill \
      --current ./target/release/quill \
      --reps 5 --output /tmp/quill/rc_perf/rc_overhead.json
"""
import argparse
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

# workload -> Quill source; native references live in bench/suite (see NATIVE_SRC).
WORKLOADS = {
    "startup": os.path.join(SUITE, "startup.quill"),
    "scalar": os.path.join(BENCH, "bench.quill"),
    "mem_rc": os.path.join(BENCH, "mem.quill"),
    "containers": os.path.join(BENCH, "containers.quill"),
    "str_ops": os.path.join(SUITE, "str_ops.quill"),
    "json_rt": os.path.join(SUITE, "json_rt.quill"),
}

# Native reference sources (run.py splits startup/scalar/mem across bench/ and suite/).
NATIVE_SRC = {
    "startup": {"c": "startup.c", "cpp": "startup.cpp", "rust": "startup.rs", "go": "startup.go"},
    "scalar": {"c": "../bench.c", "cpp": "scalar.cpp", "rust": "../bench.rs", "go": "scalar.go"},
    "mem_rc": {"c": "../mem.c", "cpp": "mem_rc.cpp", "rust": "../mem.rs", "go": "mem_rc.go"},
    "containers": {"c": "../containers.c", "cpp": "containers.cpp", "rust": "../containers.rs", "go": "containers.go"},
    "str_ops": {"c": "str_ops.c", "cpp": "str_ops.cpp", "rust": "str_ops.rs", "go": "str_ops.go"},
    "json_rt": {"c": "json_rt.c", "cpp": "json_rt.cpp", "rust": "json_rt.rs", "go": "json_rt.go"},
}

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
    double cpu_ms = (ru.ru_utime.tv_sec + ru.ru_stime.tv_sec) * 1000.0
                  + (ru.ru_utime.tv_usec + ru.ru_stime.tv_usec) / 1000.0;
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) return 1;
    fprintf(stderr, "MEASURE %.3f %ld %.3f\n", ms, ru.ru_maxrss, cpu_ms);
    return 0;
}
"""


def first_line(cmd):
    try:
        return subprocess.check_output(cmd, stderr=subprocess.STDOUT, text=True, timeout=20).splitlines()[0].strip()
    except Exception as e:  # noqa: BLE001 - version strings are best-effort metadata
        return f"unavailable ({e})"


def cpu_model():
    try:
        with open("/proc/cpuinfo") as f:
            for line in f:
                if line.startswith("model name"):
                    return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


def build(cmd, cwd):
    t0 = time.perf_counter()
    p = subprocess.run(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"build failed ({' '.join(cmd)}):\n{p.stderr[-2000:]}")
    return (time.perf_counter() - t0) * 1000.0


def run_measured(helper, binary):
    p = subprocess.run([helper, binary], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=300)
    if p.returncode != 0:
        raise RuntimeError(f"run failed ({binary}): rc={p.returncode} stderr={p.stderr[-1000:]}")
    for line in p.stderr.splitlines():
        if line.startswith("MEASURE "):
            _, ms_s, rss_s, cpu_s = line.split()
            return float(ms_s), int(rss_s), float(cpu_s), p.stdout.strip()
    raise RuntimeError(f"no MEASURE line from helper for {binary}: {p.stderr[-500:]}")


def quantile(xs, q):
    s = sorted(xs)
    if len(s) == 1:
        return s[0]
    pos = (len(s) - 1) * q
    lo = int(pos)
    hi = min(lo + 1, len(s) - 1)
    return s[lo] + (s[hi] - s[lo]) * (pos - lo)


def summarize(wall, cpu, rss, stdouts):
    return {
        "median_ms": round(statistics.median(wall), 3),
        "iqr_ms": round(quantile(wall, 0.75) - quantile(wall, 0.25), 3),
        "min_ms": round(min(wall), 3),
        "max_ms": round(max(wall), 3),
        "median_cpu_ms": round(statistics.median(cpu), 3),
        "min_cpu_ms": round(min(cpu), 3),
        "max_cpu_ms": round(max(cpu), 3),
        "samples_ms": [round(x, 3) for x in wall],
        "samples_cpu_ms": [round(x, 3) for x in cpu],
        "rss_kib": rss,
        "peak_rss_kib": max(rss),
        "stdout": stdouts[0] if stdouts else None,
        "stdout_stable": len(set(stdouts)) <= 1,
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", required=True, help="path to baseline Quill compiler binary")
    ap.add_argument("--current", default=os.path.join(ROOT, "target", "release", "quill"),
                    help="path to current Quill compiler binary (default: target/release/quill)")
    ap.add_argument("--workloads", default=",".join(WORKLOADS),
                    help="comma-separated workloads (default: all: %s)" % ",".join(WORKLOADS))
    ap.add_argument("--langs", default="quill,c,cpp,rust,go",
                    help="comma-separated languages (default: quill,c,cpp,rust,go)")
    ap.add_argument("--reps", type=int, default=5, help="timed interleaved repetitions per binary (default: 5)")
    ap.add_argument("--warmup", type=int, default=1, help="untimed warmup rounds per binary (default: 1)")
    ap.add_argument("--output", default=None, help="JSON output path (optional)")
    args = ap.parse_args()

    base = os.path.abspath(args.base)
    current = os.path.abspath(args.current)
    for name, path in (("base", base), ("current", current)):
        if not (os.path.isfile(path) and os.access(path, os.X_OK)):
            ap.error(f"{name} compiler not executable: {path}")
    workloads = [w.strip() for w in args.workloads.split(",") if w.strip()]
    for w in workloads:
        if w not in WORKLOADS:
            ap.error(f"unknown workload {w!r}; choose from {','.join(WORKLOADS)}")
    want_langs = [l.strip() for l in args.langs.split(",") if l.strip()]
    cc = "gcc" if shutil.which("gcc") else ("cc" if shutil.which("cc") else None)
    if cc is None:
        ap.error("no C compiler (gcc/cc) for the measurement helper")

    skipped = {}
    langs = []
    native_cmd = {
        "c": ("gcc", lambda src: ["-std=c11", "-D_POSIX_C_SOURCE=200809L", "-O3", src, "-o", "{out}", "-lm"]),
        "cpp": ("g++", lambda src: ["-std=c++20", "-O3", src, "-o", "{out}"]),
        "rust": ("rustc", lambda src: ["-O", src, "-o", "{out}"]),
        "go": ("go", lambda src: ["build", "-o", "{out}", src]),
    }
    for lang in want_langs:
        if lang == "quill":
            langs.append(lang)
        elif lang in native_cmd:
            exe = shutil.which(native_cmd[lang][0])
            if exe is None:
                skipped[lang] = f"toolchain not found: {native_cmd[lang][0]}"
            else:
                langs.append(lang)
        else:
            skipped[lang] = "unknown language"

    meta = {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "host": platform.node(),
        "platform": platform.platform(),
        "cpu_model": cpu_model(),
        "cpu_count": os.cpu_count(),
        "reps": args.reps,
        "warmup": args.warmup,
        "workloads": workloads,
        "langs": langs,
        "skipped_languages": skipped,
        "compilers": {
            "base_quill": {"path": base, "version": first_line([base, "--version"])},
            "current_quill": {"path": current, "version": first_line([current, "--version"])},
            "gcc": first_line(["gcc", "--version"]) if shutil.which("gcc") else "unavailable",
            "g++": first_line(["g++", "--version"]) if shutil.which("g++") else "unavailable",
            "rustc": first_line(["rustc", "--version"]) if shutil.which("rustc") else "unavailable",
            "go": first_line(["go", "version"]) if shutil.which("go") else "unavailable",
        },
    }
    report = {"meta": meta, "results": {}}
    tmp_parent = "/tmp/quill" if os.path.isdir("/tmp/quill") else None

    with tempfile.TemporaryDirectory(prefix="quill_rc_", dir=tmp_parent) as work:
        helper_src = os.path.join(work, "measure.c")
        helper = os.path.join(work, "measure")
        with open(helper_src, "w") as f:
            f.write(RSS_HELPER_C)
        build([cc, "-O2", helper_src, "-o", helper], work)

        # entries: (workload, variant, lang, binary, build_ms, binary_bytes)
        entries = []
        build_errors = {}
        for wname in workloads:
            qsrc = WORKLOADS[wname]
            for variant, compiler in (("base", base), ("current", current)):
                if "quill" in langs:
                    d = os.path.join(work, variant, "quill", wname)
                    os.makedirs(d, exist_ok=True)
                    dst = os.path.join(d, wname + ".quill")
                    shutil.copy2(qsrc, dst)
                    try:
                        ms = build([compiler, "build", dst, "--release"], d)
                        b = os.path.join(d, ".quill", wname)
                        entries.append((wname, variant + "-quill", "quill", b, round(ms, 1), os.path.getsize(b)))
                    except Exception as e:  # noqa: BLE001
                        build_errors[f"{wname}/{variant}/quill"] = str(e)[-1000:]
            for lang in langs:
                if lang == "quill":
                    continue
                d = os.path.join(work, "native", lang, wname)
                os.makedirs(d, exist_ok=True)
                src = os.path.join(SUITE, NATIVE_SRC[wname][lang])
                out = os.path.join(d, wname)
                exe, mkargs = native_cmd[lang]
                cmd = [exe] + [a.replace("{src}", src).replace("{out}", out) for a in mkargs(src)]
                try:
                    ms = build(cmd, d)
                    entries.append((wname, lang, lang, out, round(ms, 1), os.path.getsize(out)))
                except Exception as e:  # noqa: BLE001
                    build_errors[f"{wname}/native/{lang}"] = str(e)[-1000:]
        if build_errors:
            meta["build_errors"] = build_errors

        samples = {}  # (wname, variant) -> {"wall": [], "cpu": [], "rss": [], "stdout": []}
        for wname, variant, lang, b, build_ms, size_b in entries:
            samples[(wname, variant)] = {"wall": [], "cpu": [], "rss": [], "stdout": [],
                                         "lang": lang, "build_ms": build_ms, "binary_bytes": size_b}
        # Interleave: one run of every binary per round, rotating the order each round.
        n = len(entries)
        for r in range(args.warmup + args.reps):
            order = entries[r % n:] + entries[:r % n] if n else []
            for i, (wname, variant, lang, b, build_ms, size_b) in enumerate(order):
                if r < args.warmup:
                    run_measured(helper, b)
                    continue
                try:
                    wall, rss, cpu, out = run_measured(helper, b)
                except Exception as e:  # noqa: BLE001
                    meta.setdefault("run_errors", []).append(f"{wname}/{variant}: {str(e)[-500:]}")
                    continue
                s = samples[(wname, variant)]
                s["wall"].append(wall)
                s["cpu"].append(cpu)
                s["rss"].append(rss)
                s["stdout"].append(out)

        for wname in workloads:
            wres = {}
            ref_out = None
            for (wn, variant), s in samples.items():
                if wn != wname:
                    continue
                if not s["wall"]:
                    continue
                summary = summarize(s["wall"], s["cpu"], s["rss"], s["stdout"])
                summary.update({"lang": s["lang"], "build_ms": s["build_ms"], "binary_bytes": s["binary_bytes"]})
                if ref_out is None:
                    ref_out = summary["stdout"]
                summary["stdout_matches_reference"] = (summary["stdout"] == ref_out)
                wres[variant] = summary
            report["results"][wname] = wres

    for wname in workloads:
        print(f"\n== {wname}")
        wres = report["results"].get(wname, {})
        for variant, s in wres.items():
            print(f"  {variant:<16} median={s['median_ms']:>9.3f} ms  iqr={s['iqr_ms']:>7.3f}  "
                  f"min={s['min_ms']:>9.3f}  max={s['max_ms']:>9.3f}  "
                  f"cpu_med={s['median_cpu_ms']:>9.3f}  rss={s['peak_rss_kib']:>6} KiB")
        b = wres.get("base-quill")
        c = wres.get("current-quill")
        if b and c and b["median_ms"] > 0 and c["median_ms"] > 0:
            ratio = f"wall={c['median_ms'] / b['median_ms']:.2f}x"
            if b["median_cpu_ms"] > 0:
                ratio += f"  cpu={c['median_cpu_ms'] / b['median_cpu_ms']:.2f}x"
            print("  current/base ratio: " + ratio)
    if skipped:
        print("\nskipped languages: " + ", ".join(f"{k} ({v})" for k, v in skipped.items()))

    if args.output:
        out_path = os.path.abspath(args.output)
        os.makedirs(os.path.dirname(out_path), exist_ok=True)
        with open(out_path, "w") as f:
            json.dump(report, f, indent=2)
        print(f"\nsaved {out_path}")


if __name__ == "__main__":
    main()
