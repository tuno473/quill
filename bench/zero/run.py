#!/usr/bin/env python3
"""Zero 0.21.2 workflow probe.

Zero programs are authored x86-64 machine code with a fail-closed verifier and a
verified leaf catalog; they are not source-language programs with arrays, maps,
strings or loops, so the 10 algorithm workloads in bench/suite do not port to it.
This probe records what is comparable: project creation, test, verify, audit and
the read-only MCP tool surface, with medians over --rounds runs.
"""
import argparse
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))


def run(cmd, cwd=None, timeout=60):
    t0 = time.perf_counter()
    p = subprocess.run(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                       text=True, timeout=timeout)
    return p, round((time.perf_counter() - t0) * 1000.0, 3)


def summarize(samples):
    return {
        "median_ms": round(statistics.median(samples), 3),
        "min_ms": round(min(samples), 3),
        "max_ms": round(max(samples), 3),
        "samples_ms": samples,
    }


def main():
    ap = argparse.ArgumentParser(description="Zero 0.21.2 workflow probe")
    ap.add_argument("--zero", default=os.environ.get("ZERO") or shutil.which("zero"))
    ap.add_argument("--rounds", type=int, default=15)
    ap.add_argument("--output", default=os.path.join(HERE, "results", "latest.json"))
    args = ap.parse_args()
    if not args.zero:
        raise SystemExit("zero not found: pass --zero PATH or set ZERO")
    ver, _ = run([args.zero, "--version"])
    if ver.returncode != 0:
        raise SystemExit(f"zero --version failed: {ver.stderr}")
    with open(args.zero, "rb") as f:
        zsha = hashlib.sha256(f.read()).hexdigest()

    report = {
        "meta": {
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "zero_version": ver.stdout.strip(),
            "zero_binary_sha256": zsha,
            "platform": platform.platform(),
            "rounds": args.rounds,
            "note": "Zero programs are authored machine-code leaves; algorithm workloads do not port. "
                    "Timings cover the agent-facing verify/test/audit workflow only.",
        },
        "steps": {},
        "mcp": {},
    }
    with tempfile.TemporaryDirectory(prefix="quill_zero_probe_") as d:
        proj = os.path.join(d, "leaf")
        p, ms = run([args.zero, "new", proj])
        if p.returncode != 0:
            raise SystemExit(f"zero new failed: {p.stdout}\n{p.stderr}")
        report["steps"]["new"] = {"once_ms": ms}
        cmds = {
            "test": [args.zero, "test", "--project", proj],
            "verify": [args.zero, "verify", "--project", proj, "--json"],
            "audit": [args.zero, "audit", "--project", proj, "--json"],
        }
        for name, cmd in cmds.items():
            samples = []
            out = ""
            for _ in range(args.rounds):
                p, ms = run(cmd)
                if p.returncode != 0:
                    raise SystemExit(f"zero {name} failed: {p.stdout}\n{p.stderr}")
                samples.append(ms)
                out = p.stdout.strip()
            report["steps"][name] = {**summarize(samples), "stdout": out}

        mcp_in = (
            '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18",'
            '"capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}\n'
            '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}\n'
        )
        proc = subprocess.run([args.zero, "mcp"], input=mcp_in, capture_output=True,
                              text=True, timeout=30)
        tools = []
        for line in proc.stdout.splitlines():
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("id") == 2 and "result" in msg:
                tools = [t.get("name") for t in msg["result"].get("tools", [])]
        report["mcp"]["tools"] = tools
        report["mcp"]["tool_count"] = len(tools)
        app = os.path.join(proj, "app")
        report["steps"]["app_bytes"] = sum(
            os.path.getsize(os.path.join(app, f)) for f in os.listdir(app)
        ) if os.path.isdir(app) else (os.path.getsize(app) if os.path.exists(app) else None)
    os.makedirs(os.path.dirname(os.path.abspath(args.output)), exist_ok=True)
    with open(args.output, "w") as f:
        json.dump(report, f, indent=2)
    print(json.dumps({k: (v.get("median_ms") if isinstance(v, dict) else v) for k, v in report["steps"].items()}, indent=2))
    print(f"mcp tools: {report['mcp']['tool_count']}; saved {args.output}")


if __name__ == "__main__":
    main()
