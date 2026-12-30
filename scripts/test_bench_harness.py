#!/usr/bin/env python3
"""Self-check for the benchmark statistics, ordering and load-gate helpers."""
import importlib.util
import os
import random
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
SUITE = os.path.join(ROOT, "bench", "suite")
APPS_BENCH = os.path.join(ROOT, "apps", "bench", "run_bench.py")

spec = importlib.util.spec_from_file_location("suite_run", os.path.join(SUITE, "run.py"))
suite_run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(suite_run)

spec = importlib.util.spec_from_file_location("apps_bench", APPS_BENCH)
apps_bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(apps_bench)

# Exact distribution-free median interval: rank depends on n, and fewer than
# six samples cannot reach 95% without distribution assumptions.
expected = {
    5: None,
    6: (1, 6, 0.96875),
    10: (2, 9, 0.978516),
    15: (4, 12, 0.964844),
}
for n, want in expected.items():
    ci = suite_run.median_ci(list(range(1, n + 1)))
    if want is None:
        assert ci is None, (n, ci)
    else:
        lo, hi, cov = want
        assert (ci["rank_low"], ci["rank_high"]) == (lo, hi), (n, ci)
        assert (ci["lo"], ci["hi"]) == (lo, hi), (n, ci)
        assert round(ci["coverage"], 6) == cov, (n, ci)

st = suite_run.summarize_samples([1.0, 2, 3, 4, 5, 6, 7, 8, 9, 10])
assert st["median_ci95_ms"] == [2, 9], st
assert st["ci95_ms"] == st["median_ci95_ms"], st
assert st["ci95_method"].startswith("exact distribution-free"), st
assert st["mean_ci95_ms"] != st["median_ci95_ms"], st

# Paired-by-round bootstrap: a constant per-round difference or ratio must
# collapse to a zero-width interval (independent resampling would not do so),
# and the same seed must reproduce the exact result.
rounds = list(range(1, 16))
paired_diff = suite_run.paired_bootstrap(
    rounds, [x + 5 for x in rounds], resamples=2000, seed=11
)
assert paired_diff["difference_ms"] == 5.0, paired_diff
assert paired_diff["difference_ci95_ms"] == [5.0, 5.0], paired_diff
assert paired_diff["ratio"] == 1.625, paired_diff
assert paired_diff["ratio_ci95"][0] <= paired_diff["ratio"] <= paired_diff["ratio_ci95"][1], paired_diff

paired_ratio = suite_run.paired_bootstrap(
    rounds, [2 * x for x in rounds], resamples=2000, seed=11
)
assert paired_ratio["difference_ms"] == 8.0, paired_ratio
assert paired_ratio["ratio"] == 2.0, paired_ratio
assert paired_ratio["ratio_ci95"] == [2.0, 2.0], paired_ratio
assert paired_ratio["speedup"] == 0.5, paired_ratio
assert paired_ratio["speedup_ci95"] == [0.5, 0.5], paired_ratio

assert suite_run.paired_bootstrap(rounds, [2 * x for x in rounds], resamples=200, seed=7) == (
    suite_run.paired_bootstrap(rounds, [2 * x for x in rounds], resamples=200, seed=7)
)
for bad in (([1], [1, 2]), ([], [])):
    try:
        suite_run.paired_bootstrap(*bad)
    except ValueError:
        pass
    else:
        raise AssertionError(f"paired_bootstrap accepted invalid input {bad}")

# Only complete blocks of n rotations guarantee every position once per block;
# with 4 implementations and 12 rounds, each language must appear in each
# position of every 4-round block exactly once.
langs = ["quill", "c", "rust", "go"]
plan = suite_run.make_execution_order(langs, 2, 12, 20261230, "selfcheck")
assert len(plan["rounds"]) == 12
for block in range(0, 12, 4):
    positions = [set() for _ in langs]
    for order in plan["rounds"][block:block + 4]:
        assert sorted(order) == sorted(langs)
        for pos, lang in enumerate(order):
            positions[pos].add(lang)
    assert all(p == set(langs) for p in positions), positions

pair = suite_run.make_execution_order(["quill", "blood"], 0, 8, 1, "selfcheck")
for i in range(0, 8, 2):
    assert pair["rounds"][i] == list(reversed(pair["rounds"][i + 1]))

gate = apps_bench.wait_for_load(0, 1.0)
assert gate["enabled"] is False and gate["waited_s"] == 0.0, gate
a = suite_run.make_execution_order(langs, 0, 15, 1, "apps:probe")
b = suite_run.make_execution_order(langs, 0, 15, 1, "apps:probe")
assert a == b, "execution order must be deterministic for a fixed seed"
mon = apps_bench.EnvMonitor(interval=0.05)
mon.start()
mon.stop()
assert mon.samples and mon.samples[0]["t_s"] >= 0, mon.samples
assert mon.violation is None, mon.violation
hot = apps_bench.EnvMonitor(interval=0.05, max_temp_c=95.0)
original_temp = apps_bench.suite_run.read_package_temp_c
apps_bench.suite_run.read_package_temp_c = lambda: 96.0
try:
    hot.start()
    hot.stop()
finally:
    apps_bench.suite_run.read_package_temp_c = original_temp
assert hot.violation and "96.0" in hot.violation and "95.0" in hot.violation, hot.violation

# Compiler selection: a single --cc applies the same C compiler to Quill and
# the C port (and its matching C++ driver), and is recorded in metadata.
assert suite_run.cpp_driver("gcc") == "g++", suite_run.cpp_driver("gcc")
assert suite_run.cpp_driver("clang") == "clang++", suite_run.cpp_driver("clang")
assert suite_run.cpp_driver("/usr/bin/clang-23") == "/usr/bin/clang++-23"
chosen = suite_run.selected_compilers("clang")
assert chosen == {"quill": "clang", "c": "clang", "cpp": "clang++"}, chosen
flags = suite_run.compiler_flags("clang")
assert flags["quill"].startswith("--release (clang ") and "clang++" in flags["cpp"], flags

# Thermal gate: at the threshold is allowed, above it aborts, disabled accepts
# any reading, and telemetry sampling enforces the default gate.
assert suite_run.check_thermal_gate(95.0, 95.0) == 95.0
assert suite_run.check_thermal_gate(120.0, None) == 120.0
assert suite_run.check_thermal_gate(120.0, 0) == 120.0
try:
    suite_run.check_thermal_gate(95.1, 95.0, "selfcheck")
except suite_run.ThermalThrottleError as exc:
    assert "95.1" in str(exc) and "selfcheck" in str(exc), str(exc)
else:
    raise AssertionError("thermal gate accepted 95.1 C > 95.0 C")

original_temp = suite_run.read_package_temp_c
suite_run.read_package_temp_c = lambda: 96.0
try:
    for call_args in (("", 95.0, "selfcheck"), ("",)):
        telemetry = suite_run.new_telemetry()
        try:
            suite_run.sample_telemetry(telemetry, *call_args)
        except suite_run.ThermalThrottleError:
            assert telemetry["package_temp_c"] == [96.0], telemetry
        else:
            raise AssertionError(f"sample_telemetry{call_args!r} did not enforce the thermal gate")
    telemetry = suite_run.new_telemetry()
    suite_run.sample_telemetry(telemetry, "", None, "selfcheck-disabled")
    assert telemetry["package_temp_c"] == [96.0], telemetry
    assert telemetry["loadavg_1m"], telemetry
finally:
    suite_run.read_package_temp_c = original_temp

# Published reports must not carry local host identifiers or absolute repo
# paths; in-tree binaries are recorded relative to the repository root.
assert apps_bench.public_path(apps_bench.QUILL) == "target/release/quill"
assert apps_bench.public_path("/") == "/"
env = apps_bench.env_info(["quill"])
for local_key in ("hostname", "boot_id", "uptime_s"):
    assert local_key not in env, local_key
assert env["toolchains"]["quill"]["path"] == "target/release/quill", env["toolchains"]["quill"]
assert not any(
    str(apps_bench.ROOT) in str(e.get("path", ""))
    for e in env["toolchains"].values()
), env["toolchains"]

print("PASS benchmark harness self-check")
