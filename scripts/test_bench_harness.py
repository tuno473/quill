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
print("PASS benchmark harness self-check")
