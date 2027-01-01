#!/usr/bin/env python3
"""Quill vs Rattle benchmark runner (shared suite workloads)."""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "bench", "suite"))
import run as suite  # noqa: E402

QUILL = os.path.join(ROOT, "target", "release", "quill")
HERE = os.path.dirname(os.path.abspath(__file__))
QUILL_SRC = {
    "startup": os.path.join(ROOT, "bench", "suite", "startup.quill"),
    "scalar": os.path.join(ROOT, "bench", "bench.quill"),
    "mem_rc": os.path.join(ROOT, "bench", "mem.quill"),
    "containers": os.path.join(ROOT, "bench", "containers.quill"),
    "str_ops": os.path.join(ROOT, "bench", "suite", "str_ops.quill"),
    "json_rt": os.path.join(ROOT, "bench", "suite", "json_rt.quill"),
    "scalar_mod_var": os.path.join(ROOT, "bench", "suite", "scalar_mod_var.quill"),
    "scalar_mul_mod": os.path.join(ROOT, "bench", "suite", "scalar_mul_mod.quill"),
    "scalar_neg_div": os.path.join(ROOT, "bench", "suite", "scalar_neg_div.quill"),
    "scalar_branch": os.path.join(ROOT, "bench", "suite", "scalar_branch.quill"),
}
RATTLE_SRC = {name: os.path.join(HERE, name + ".rt") for name in QUILL_SRC}


def build_rattle(rattle_dir, work_dir, name):
    d = os.path.join(work_dir, "rattle", name)
    os.makedirs(d, exist_ok=True)
    src = os.path.join(d, name + ".rt")
    shutil.copy2(RATTLE_SRC[name], src)
    out = os.path.join(d, name)
    t0 = time.perf_counter()
    p = subprocess.run(
        [os.path.join(rattle_dir, "build.sh"), src, out, "-O3"],
        cwd=d,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    dt = (time.perf_counter() - t0) * 1000.0
    if p.returncode != 0:
        raise RuntimeError(f"rattle build failed for {name}:\n{p.stdout}\n{p.stderr}")
    return out, round(dt, 2), os.path.getsize(out)

def main():
    parser = argparse.ArgumentParser(description="Quill vs Rattle runtime/RSS benchmark")
    parser.add_argument("--rattle-dir", default=os.environ.get("RATTLE_DIR"))
    parser.add_argument("--rounds", type=int, default=15)
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--output", default=os.path.join(HERE, "results", "latest.json"))
    parser.add_argument("--taskset", default="", help="optional CPU list, passed to taskset -c")
    parser.add_argument("--cool-below", type=float, default=None, help="wait until package temp <= C between workloads")
    parser.add_argument("--cool-timeout", type=float, default=120.0, help="max seconds to wait for cooling")
    parser.add_argument(
        "--max-temp-c",
        type=float,
        default=float(os.environ.get("BENCH_MAX_TEMP_C", str(suite.THERMAL_GATE_C))),
        help=f"abort if CPU package temp > C (default {suite.THERMAL_GATE_C:g}; <=0 disables)",
    )
    parser.add_argument("--seed", type=int, default=20261230, help="seed for balanced execution-order randomization")
    parser.add_argument(
        "--cc",
        default=None,
        help="C compiler passed to Quill (--cc=...); default uses Quill's find_cc()",
    )
    args = parser.parse_args()
    max_temp_c = args.max_temp_c if args.max_temp_c is not None and args.max_temp_c > 0 else None
    suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, "startup")
    if not args.rattle_dir or not os.path.isfile(os.path.join(args.rattle_dir, "build.sh")):
        raise SystemExit("rattle not found: pass --rattle-dir DIR containing build.sh/rattle or set RATTLE_DIR")
    if not os.path.exists(QUILL):
        raise SystemExit(f"missing {QUILL}; run `cargo build --release`")

    source = suite.source_state()
    sysmeta = suite.system_meta(args.taskset)
    chosen = suite.selected_compilers(args.cc)
    report = {
        "meta": {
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
                    round(suite.median_ci(list(range(args.rounds)))["coverage"], 6)
                    if suite.median_ci(list(range(args.rounds))) is not None
                    else None
                ),
            },
            "taskset": args.taskset or None,
            "cool_below_c": args.cool_below,
            "cool_timeout_s": args.cool_timeout,
            "thermal_gate_c": max_temp_c,
            "cc_override": args.cc,
            "selected_compilers": chosen,
            "order": {
                "seed": args.seed,
                "algorithm": "ABBA/BAAB randomized pairs",
                "workload_order": list(QUILL_SRC),
            },
            "quill_flags": suite.compiler_flags(args.cc)["quill"] + "; no --native",
            "quill_target": "default portable x86-64 (no --native)",
            "quill_cc": chosen["quill"],
            "quill_cc_version": suite.get_version([chosen["quill"], "--version"]),
            "rattle_flags": "build.sh (rattle build --unproved) -O3 against prebuilt std; no proofs checked; scalar workloads use wrapping_*; #[dialect(Rust)] for drop semantics",
            "scalar_overflow_policy": (
                "64-bit signed two's-complement wrapping on scalar workloads: "
                "Quill explicit wrapping_*, Rattle wrapping_*, Blood @overflow(wrap), C/C++ -fwrapv, "
                "Rust -C overflow-checks=off, Go native; division checks stay per language"
            ),
            "rattle_target": "x86_64-linux (default)",
            "quill_version": suite.get_version([QUILL, "--version"]),
            "rattle_version": suite.get_version([os.path.join(args.rattle_dir, "rattle"), "--version"]),
            "compilers": {
                "quill": suite.get_version([QUILL, "--version"]),
                "rattle": suite.get_version([os.path.join(args.rattle_dir, "rattle"), "--version"]),
                "selected": {
                    "quill_cc": {
                        "command": chosen["quill"],
                        "version": suite.get_version([chosen["quill"], "--version"]),
                    },
                },
                "cc": suite.get_version(["cc", "--version"]),
                "gcc": suite.get_version(["gcc", "--version"]),
                "clang": suite.get_version(["clang", "--version"]),

            },
            "binaries": {
                "quill_compiler": {
                    "path": os.path.relpath(QUILL, suite.ROOT),
                    "sha256": suite.file_sha256(QUILL) if os.path.isfile(QUILL) else None,
                },
                "rattle_compiler": {
                    "path": os.path.join(args.rattle_dir, "rattle"),
                    "sha256": suite.file_sha256(os.path.join(args.rattle_dir, "rattle")) if os.path.isfile(os.path.join(args.rattle_dir, "rattle")) else None,
                },
            },
        },
        "workloads": {},
    }
    with tempfile.TemporaryDirectory(prefix="quill_rattle_bench_") as work_dir:
        helper = suite.build_rss_helper(work_dir)
        for name, qsrc in QUILL_SRC.items():
            suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, f"{name} start")
            cooled_c = suite.wait_for_cool(args.cool_below, args.cool_timeout) if args.cool_below is not None else None
            suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, f"{name} after cool wait")
            execution_order = suite.make_execution_order(
                ["quill", "rattle"], args.warmup, args.rounds, args.seed, name
            )
            print(f"\n== {name} order_seed={execution_order['seed']} order={execution_order['scheme']} cool_before={cooled_c} C")
            suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, f"{name}/quill before compile")
            qbin, _, qwarm, qsize = suite.compile_entry(
                "quill", qsrc, work_dir, cc_choice=args.cc
            )
            suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, f"{name}/quill after compile")
            suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, f"{name}/rattle before compile")
            bbin, bbuild, bsize = build_rattle(args.rattle_dir, work_dir, name)
            suite.check_thermal_gate(suite.read_package_temp_c(), max_temp_c, f"{name}/rattle after compile")
            bins = {"quill": qbin, "rattle": bbin}
            telemetry = suite.new_telemetry()

            def run_one(lang):
                suite.sample_telemetry(telemetry, args.taskset, max_temp_c, f"{name}/{lang} before")
                result = suite.run_with_rss(helper, bins[lang], args.taskset)
                suite.sample_telemetry(telemetry, args.taskset, max_temp_c, f"{name}/{lang} after")
                return result

            data = {
                lang: {
                    "compiler": chosen["quill"] if lang == "quill" else "rattle",
                    "binary_bytes": os.path.getsize(path),
                    "binary_sha256": suite.file_sha256(path),
                    "build_ms": qwarm if lang == "quill" else bbuild,
                    "samples_ms": [],
                    "rss_kib": [],
                }
                for lang, path in bins.items()
            }
            for order in execution_order["warmup"]:
                for lang in order:
                    run_one(lang)
            outs = {lang: [] for lang in bins}
            for order in execution_order["rounds"]:
                for lang in order:
                    ms, rss, out = run_one(lang)
                    data[lang]["samples_ms"].append(ms)
                    data[lang]["rss_kib"].append(rss)
                    outs[lang].append(out)
            if outs["quill"][0] != outs["rattle"][0] or len(set(outs["quill"] + outs["rattle"])) != 1:
                raise RuntimeError(f"stdout mismatch on {name}: quill={outs['quill']} rattle={outs['rattle']}")
            for lang, d in data.items():
                xs = d["samples_ms"]
                d.update(suite.summarize_samples(xs))
                d["peak_rss_kib"] = max(d["rss_kib"])
                d["stdout"] = outs[lang][0]
            q = data["quill"]["median_ms"]
            b = data["rattle"]["median_ms"]
            report["workloads"][name] = data
            report["workloads"][name]["telemetry"] = suite.finish_telemetry(telemetry)
            report["workloads"][name]["execution_order"] = execution_order
            report["workloads"][name]["cool_before_c"] = cooled_c
            print(
                f"{name:11s} quill={q:8.3f} ms rattle={b:8.3f} ms "
                f"speedup={b / q:5.2f}x rss_q={data['quill']['peak_rss_kib']} "
                f"rss_r={data['rattle']['peak_rss_kib']} "
                f"ci_q={data['quill']['median_ci95_ms']} "
                f"ci_r={data['rattle']['median_ci95_ms']} "
                f"out={data['quill']['stdout']!r}"
            )
    os.makedirs(os.path.dirname(os.path.abspath(args.output)), exist_ok=True)
    with open(args.output, "w") as f:
        json.dump(report, f, indent=2)
    print(f"saved {args.output}")


if __name__ == "__main__":
    try:
        main()
    except suite.ThermalThrottleError as exc:
        print(f"\nABORT: thermal gate: {exc}", file=sys.stderr)
        raise SystemExit(3)
