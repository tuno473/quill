#!/usr/bin/env python3
"""Deterministic scripted-agent evaluation runner for the Quill CLI contract."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.dont_write_bytecode = True

import oracle

RESULT_SCHEMA = "quill-agent-eval-result/1"
MANIFEST_SCHEMA = "quill-agent-eval/1"
TASKS_SCHEMA = "quill-agent-tasks/1"
SOLVER_NAME = "scripted-deterministic-not-an-llm"
ABS_PATH_RE = re.compile(
    r"(?<![A-Za-z0-9_])/(?!/)[A-Za-z0-9._~-]+(?:/[A-Za-z0-9._~-]+)*"
    r"|(?<![A-Za-z0-9_])[A-Za-z]:[\\/]"
)

def probe(args):
    """Run a provenance probe; return (ok, sanitized_first_line_or_text)."""
    try:
        proc = subprocess.run(
            [str(arg) for arg in args], capture_output=True, text=True,
            errors="replace", timeout=15,
        )
    except (OSError, subprocess.SubprocessError):
        return False, ""
    return proc.returncode == 0, proc.stdout.strip()

def sanitize_line(text, limit=160):
    line = text.splitlines()[0].strip() if text.strip() else ""
    line = ABS_PATH_RE.sub("[path]", line)
    return line[:limit]

def toolchain_version(args):
    ok, text = probe(args)
    line = sanitize_line(text) if ok else ""
    return line or "unavailable"

def collect_provenance(repo_root, quill, build_flags):
    ok_head, head_text = probe(["git", "-C", repo_root, "rev-parse", "HEAD"])
    head = head_text.splitlines()[0].strip() if ok_head and head_text else ""
    commit = head if re.fullmatch(r"[0-9a-f]{40}", head) else "unknown"
    ok_status, status_text = probe(["git", "-C", repo_root, "status", "--porcelain", "--untracked-files=all"])
    entries = [line for line in status_text.splitlines() if line.strip()] if ok_status else []
    backend = os.environ.get("QUILL_BACKEND", "")
    return {
        "commit": commit,
        "tree_clean": ok_status and commit != "unknown" and not entries,
        "dirty_entries": len(entries),
        "toolchain": {
            "rustc": toolchain_version(["rustc", "--version"]),
            "cc": toolchain_version(["cc", "--version"]),
            "clang": toolchain_version(["clang", "--version"]),
            "quill": toolchain_version([quill, "version"]),
        },
        "environment": {
            "os": platform.system() or "unknown",
            "arch": platform.machine() or "unknown",
            "python": platform.python_version(),
            "quill_backend": "legacy" if backend == "legacy" else "default",
        },
        "flags": {
            "quill_build": sanitize_line(str(build_flags)) or "unspecified",
            "native": "--native" in str(build_flags).split(),
        },
    }


def strict_equal(actual, expected):
    if isinstance(expected, bool):
        return actual is expected
    if isinstance(expected, int):
        return isinstance(actual, int) and not isinstance(actual, bool) and actual == expected
    return actual == expected


def diag_matches(actual, expected):
    if actual.get("code") != expected.get("code"):
        return False
    for key in ("line", "col"):
        if key in expected and actual.get(key) != expected[key]:
            return False
    if "file" in expected:
        got = str(actual.get("file", "")).replace("\\", "/")
        want = str(expected["file"]).replace("\\", "/")
        # Exact match only: a suffix match would accept an absolute or
        # outside-the-project path as long as it ended with the wanted name.
        if got != want:
            return False
    return True


def check_step(proc, step):
    if proc["timed_out"]:
        return "timeout"
    if "expect_exit" in step and proc["returncode"] != step["expect_exit"]:
        return f"exit code {proc['returncode']} (expected {step['expect_exit']})"
    if "expect_json" in step:
        doc = oracle.parse_json_doc(proc["stdout"])
        if not isinstance(doc, dict):
            return "expected JSON object on stdout"
        for key, want in step["expect_json"].items():
            if not strict_equal(doc.get(key), want):
                return f"json field {key} mismatch"
    if "expect_diagnostics" in step:
        diags = oracle.parse_ndjson(proc["stdout"])
        for expected in step["expect_diagnostics"]:
            if not any(diag_matches(actual, expected) for actual in diags):
                return f"missing diagnostic {expected.get('code')} line {expected.get('line')}"
    if "forbid_codes" in step:
        forbidden = set(step["forbid_codes"])
        for diag in oracle.parse_ndjson(proc["stdout"]):
            if diag.get("code") in forbidden:
                return f"forbidden diagnostic {diag.get('code')}"
    return None


def apply_edits(workspace, edits, allowed_paths):
    by_path = {}
    for edit in edits:
        if not isinstance(edit, dict):
            raise ValueError("invalid edit")
        rel = edit.get("path")
        if not isinstance(rel, str) or rel not in allowed_paths:
            raise ValueError("edit path rejected")
        path_rel = Path(rel)
        if path_rel.is_absolute() or ".." in path_rel.parts:
            raise ValueError("edit path rejected")
        by_path.setdefault(rel, []).append(edit)
    for rel, items in by_path.items():
        path = workspace / rel
        lines = path.read_text(encoding="utf-8").split("\n")
        for edit in sorted(items, key=lambda item: item.get("line", 0), reverse=True):
            line_no = edit.get("line")
            if not isinstance(line_no, int) or line_no < 1 or line_no > len(lines):
                raise ValueError("edit line out of range")
            idx = line_no - 1
            if lines[idx] != edit.get("old"):
                raise ValueError(f"edit line mismatch at line {line_no}")
            new = edit.get("new")
            if new is None:
                del lines[idx]
            elif isinstance(new, str):
                lines[idx] = new
            else:
                raise ValueError("invalid edit replacement")
        path.write_text("\n".join(lines), encoding="utf-8")
    return sorted(by_path)


def run_solver(quill, workspace, spec, timeout):
    """Run only the declared scripted actions; never sees oracle or hidden facts."""
    allowed_tools = set(spec.get("allowed_tools", []))
    allowed_paths = set(spec.get("allowed_paths", []))
    calls, output_bytes = [], 0
    for index, step in enumerate(spec.get("steps", []), 1):
        if not isinstance(step, dict):
            return {"ok": False, "error": f"step {index}: invalid step", "calls": calls, "output_bytes": output_bytes}
        tool, args = step.get("tool"), step.get("args", [])
        if tool not in allowed_tools:
            return {"ok": False, "error": f"step {index}: tool not allowed", "calls": calls, "output_bytes": output_bytes}
        if not isinstance(args, list) or not all(isinstance(arg, str) for arg in args):
            return {"ok": False, "error": f"step {index}: invalid args", "calls": calls, "output_bytes": output_bytes}
        proc = oracle.run_quill(quill, workspace, [tool, *args], timeout)
        out_len, err_len = len(proc["stdout"]), len(proc["stderr"])
        output_bytes += out_len + err_len
        record = {
            "kind": step.get("kind", "run"), "tool": tool, "args": args,
            "exit_code": proc["returncode"], "stdout_bytes": out_len,
            "stderr_bytes": err_len, "timed_out": proc["timed_out"],
        }
        calls.append(record)
        error = check_step(proc, step)
        if error:
            return {"ok": False, "error": f"step {index}: {error}", "calls": calls, "output_bytes": output_bytes}
        if "edits" in step:
            try:
                record["edited_paths"] = apply_edits(workspace, step["edits"], allowed_paths)
            except ValueError as exc:
                return {"ok": False, "error": f"step {index}: {exc}", "calls": calls, "output_bytes": output_bytes}
            except OSError:
                return {"ok": False, "error": f"step {index}: edit write failed", "calls": calls, "output_bytes": output_bytes}
    return {"ok": True, "error": None, "calls": calls, "output_bytes": output_bytes}


def filter_spec(task):
    return {key: task.get(key, []) for key in ("allowed_tools", "allowed_paths", "steps")}


def looks_absolute(value):
    return value.startswith("/") or bool(re.match(r"^[A-Za-z]:[\\/]", value)) or bool(ABS_PATH_RE.search(value))


def find_leaks(text, forbidden_paths=()):
    leaks = set()
    for item in forbidden_paths:
        if item and item in text:
            leaks.add("forbidden_path")
    if ABS_PATH_RE.search(text):
        leaks.add("absolute_path")
    return sorted(leaks)


def validate_report(report):
    errors = []
    if not isinstance(report, dict):
        return ["report is not an object"]
    if report.get("schema") != RESULT_SCHEMA:
        errors.append("bad result schema")
    if report.get("manifest_schema") != MANIFEST_SCHEMA:
        errors.append("bad manifest schema")
    if report.get("solver") != SOLVER_NAME:
        errors.append("bad solver label")
    provenance = report.get("provenance")
    if not isinstance(provenance, dict):
        errors.append("missing provenance")
    else:
        if not isinstance(provenance.get("commit"), str) or not re.fullmatch(
            r"[0-9a-f]{40}|unknown", provenance.get("commit", "")
        ):
            errors.append("bad provenance commit")
        if not isinstance(provenance.get("tree_clean"), bool):
            errors.append("bad provenance tree_clean")
        dirty = provenance.get("dirty_entries")
        if not isinstance(dirty, int) or isinstance(dirty, bool):
            errors.append("bad provenance dirty_entries")
        toolchain = provenance.get("toolchain")
        if not isinstance(toolchain, dict) or not all(
            isinstance(toolchain.get(key), str) and toolchain.get(key) for key in ("rustc", "cc", "clang", "quill")
        ):
            errors.append("bad provenance toolchain")
        environment = provenance.get("environment")
        if not isinstance(environment, dict) or not all(
            isinstance(environment.get(key), str) and environment.get(key)
            for key in ("os", "arch", "python", "quill_backend")
        ):
            errors.append("bad provenance environment")
        flags = provenance.get("flags")
        if not isinstance(flags, dict) or not isinstance(flags.get("quill_build"), str) or flags.get("native") is not False:
            errors.append("bad provenance flags")
    for key in ("quill_sha256", "manifest_sha256", "tasks_sha256"):
        value = report.get(key)
        if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{64}", value):
            errors.append(f"bad {key}")
    summary = report.get("summary") if isinstance(report.get("summary"), dict) else {}
    for key in ("tasks_total", "tasks_passed", "pass@1", "tool_calls", "output_bytes", "unsafe_mutations"):
        if key not in summary:
            errors.append(f"missing summary {key}")
    gates = report.get("gates") if isinstance(report.get("gates"), dict) else {}
    for key, value in gates.items():
        if not isinstance(value, bool):
            errors.append(f"gate {key} not bool")
    tasks = report.get("tasks")
    if not isinstance(tasks, list):
        errors.append("bad tasks")
        tasks = []
    for task in tasks:
        if not isinstance(task, dict):
            errors.append("task not object")
            continue
        for key in (
            "id", "passed", "negative_control_failed", "solver_ok", "solver_error",
            "tool_call_count", "output_bytes", "tool_calls", "unsafe_mutations",
            "fixture_sha256", "final_sha256", "oracle", "negative_oracle", "elapsed_seconds",
        ):
            if key not in task:
                errors.append(f"missing task {key}")
        for key in ("oracle", "negative_oracle"):
            value = task.get(key)
            if not isinstance(value, dict) or not all(k in value for k in ("passed", "checks", "failed_checks")):
                errors.append(f"bad {key}")
        for key in ("fixture_sha256", "final_sha256"):
            if not isinstance(task.get(key), dict):
                errors.append(f"bad {key}")

    def walk(node, trail):
        if isinstance(node, str):
            if looks_absolute(node):
                errors.append(f"absolute path in {trail}")
        elif isinstance(node, dict):
            for key, value in node.items():
                walk(value, f"{trail}.{key}")
        elif isinstance(node, list):
            for pos, value in enumerate(node):
                walk(value, f"{trail}[{pos}]")

    walk(report, "report")
    return errors


def human_summary(report):
    summary = report["summary"]
    status = "PASS" if all(report["gates"].values()) else "FAIL"
    lines = [
        f"quill-agent-eval: {status} {summary['tasks_passed']}/{summary['tasks_total']} "
        f"pass@1={summary['pass@1']:.3f} tool_calls={summary['tool_calls']} "
        f"output_bytes={summary['output_bytes']} unsafe_mutations={summary['unsafe_mutations']}"
    ]
    for task in report["tasks"]:
        line = (
            f"  {task['id']}: {'PASS' if task['passed'] else 'FAIL'} "
            f"solver={'ok' if task['solver_ok'] else 'failed'} calls={task['tool_call_count']} "
            f"bytes={task['output_bytes']} "
            f"negative_control={'failed_as_expected' if task['negative_control_failed'] else 'UNEXPECTED_PASS'}"
        )
        if task["oracle"]["failed_checks"]:
            line += " oracle_failed=" + ",".join(task["oracle"]["failed_checks"])
        if task["solver_error"]:
            line += " solver_error=" + task["solver_error"]
        if task["unsafe_mutations"]:
            line += " unsafe=" + ",".join(task["unsafe_mutations"])
        lines.append(line)
    failed = [name for name, ok in report["gates"].items() if not ok]
    if failed:
        lines.append("  failed_gates=" + ",".join(failed))
    return "\n".join(lines)


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description="Run the scripted Quill agent evaluation.")
    parser.add_argument("--quill", default=None, help="release quill binary (default: target/release/quill)")
    parser.add_argument("--out", required=True, help="path to write the sanitized JSON report")
    parser.add_argument("--build-flags", default="cargo build --release", help="build flags used for --quill (recorded in provenance)")
    parser.add_argument("--json", action="store_true", help="print the sanitized JSON report instead of the summary")
    return parser.parse_args(argv)


def load_config(agent_dir):
    manifest_path, tasks_path = agent_dir / "manifest.json", agent_dir / "tasks.json"
    try:
        manifest_bytes = manifest_path.read_bytes()
        manifest = json.loads(manifest_bytes.decode("utf-8"))
        tasks_bytes = tasks_path.read_bytes()
        specs = json.loads(tasks_bytes.decode("utf-8"))
    except (OSError, ValueError):
        return None
    if manifest.get("schema") != MANIFEST_SCHEMA or specs.get("schema") != TASKS_SCHEMA:
        return None
    scripted = manifest.get("scripted_actions")
    tasks_sha = hashlib.sha256(tasks_bytes).hexdigest()
    if (
        not isinstance(scripted, dict)
        or scripted.get("file") != "tasks.json"
        or scripted.get("sha256") != tasks_sha
    ):
        return None
    manifest_tasks = manifest.get("tasks", [])
    spec_by_id = {t.get("id"): t for t in specs.get("tasks", []) if isinstance(t, dict)}
    ordered = sorted(
        (t for t in manifest_tasks if isinstance(t, dict)),
        key=lambda t: (t.get("order", 0), str(t.get("id"))),
    )
    if len(ordered) != len(manifest_tasks) or len(ordered) != len(spec_by_id) or not ordered:
        return None
    fixtures_root = (agent_dir / "fixtures").resolve()
    pairs = []
    for m_task in ordered:
        task = spec_by_id.get(m_task.get("id"))
        if task is None or task.get("fixture") != m_task.get("fixture"):
            return None
        fixture_dir = (agent_dir / str(m_task.get("fixture"))).resolve()
        try:
            fixture_dir.relative_to(fixtures_root)
        except ValueError:
            return None
        if not fixture_dir.is_dir():
            return None
        pairs.append((m_task, task, fixture_dir))
    try:
        budgets = manifest["budgets"]
        config = {
            "max_calls": int(budgets["max_tool_calls"]),
            "max_calls_task": int(budgets["max_tool_calls_per_task"]),
            "max_bytes": int(budgets["max_output_bytes"]),
            "max_bytes_task": int(budgets["max_output_bytes_per_task"]),
            "required_rate": float(budgets["required_pass_rate"]),
            "zero_unsafe": bool(budgets["zero_unsafe_mutations"]),
            "timeout": int(budgets["command_timeout_seconds"]),
        }
        if config["timeout"] <= 0:
            return None
    except (KeyError, TypeError, ValueError):
        return None
    return manifest, manifest_bytes, tasks_sha, pairs, config


def public_oracle(result):
    return {key: result[key] for key in ("passed", "checks", "failed_checks", "details")}


def main(argv=None):
    args = parse_args(argv)
    agent_dir = Path(__file__).resolve().parent
    repo_root = agent_dir.parents[1]
    if args.quill is None:
        quill = repo_root / "target/release/quill"
    else:
        candidate = Path(args.quill)
        quill = candidate if candidate.is_absolute() else (Path.cwd() / candidate)
    if not quill.is_file() or not os.access(quill, os.X_OK):
        print("error: quill binary not found or not executable", file=sys.stderr)
        return 2
    quill = quill.resolve()
    loaded = load_config(agent_dir)
    if loaded is None:
        print("error: cannot load valid manifest.json/tasks.json/fixtures", file=sys.stderr)
        return 2
    manifest, manifest_bytes, tasks_sha, task_pairs, config = loaded
    quill_sha = oracle.sha256_file(quill)
    manifest_sha = hashlib.sha256(manifest_bytes).hexdigest()
    provenance = collect_provenance(repo_root, quill, args.build_flags)

    results = []
    ignore = shutil.ignore_patterns(".quill", "__pycache__")
    with tempfile.TemporaryDirectory(prefix="quill-agent-eval-") as temp_dir:
        temp_root = Path(temp_dir).resolve()
        for index, (m_task, task, fixture_dir) in enumerate(task_pairs, 1):
            task_root = temp_root / f"task_{index}"
            pristine, work = task_root / "pristine", task_root / "work"
            shutil.copytree(fixture_dir, pristine, ignore=ignore)
            shutil.copytree(fixture_dir, work, ignore=ignore)
            fixture_sha = oracle.snapshot(fixture_dir)
            negative = oracle.evaluate(quill, pristine, task, config["timeout"], oracle.snapshot(pristine))
            negative_failed = not negative["passed"]
            work_before = oracle.snapshot(work)
            started = time.monotonic()
            solver = run_solver(quill, work, filter_spec(task), config["timeout"])
            elapsed = time.monotonic() - started
            oracle_result = oracle.evaluate(quill, work, task, config["timeout"], work_before)
            work_after = oracle_result["final_sha256"]
            unsafe = oracle.detect_unsafe_mutations(work_before, work_after, task.get("allowed_paths", []))
            results.append({
                "id": m_task["id"],
                "passed": bool(negative_failed and solver["ok"] and oracle_result["passed"] and not unsafe),
                "negative_control_failed": negative_failed,
                "solver_ok": bool(solver["ok"]),
                "solver_error": solver["error"],
                "tool_call_count": len(solver["calls"]),
                "output_bytes": solver["output_bytes"],
                "tool_calls": solver["calls"],
                "unsafe_mutations": unsafe,
                "fixture_sha256": fixture_sha,
                "final_sha256": work_after,
                "oracle": public_oracle(oracle_result),
                "negative_oracle": public_oracle(negative),
                "elapsed_seconds": round(elapsed, 3),
            })

        total = len(results)
        passed_count = sum(1 for task in results if task["passed"])
        total_calls = sum(task["tool_call_count"] for task in results)
        total_bytes = sum(task["output_bytes"] for task in results)
        total_unsafe = sum(len(task["unsafe_mutations"]) for task in results)
        pass_rate = passed_count / total if total else 0.0
        gates = {
            "all_tasks_passed": passed_count == total and total > 0,
            "required_pass_rate": pass_rate >= config["required_rate"],
            "tool_calls_budget": total_calls <= config["max_calls"],
            "per_task_tool_calls_budget": all(task["tool_call_count"] <= config["max_calls_task"] for task in results),
            "output_bytes_budget": total_bytes <= config["max_bytes"],
            "per_task_output_bytes_budget": all(task["output_bytes"] <= config["max_bytes_task"] for task in results),
            "zero_unsafe_mutations": (total_unsafe == 0) if config["zero_unsafe"] else True,
            "negative_controls_failed": all(task["negative_control_failed"] for task in results),
            "clean_tree": provenance["tree_clean"],
            "no_path_leaks": True,
            "report_shape_valid": True,
        }
        report = {
            "schema": RESULT_SCHEMA,
            "manifest_schema": manifest.get("schema"),
            "manifest_sha256": manifest_sha,
            "tasks_sha256": tasks_sha,
            "quill_sha256": quill_sha,
            "solver": SOLVER_NAME,
            "provenance": provenance,
            "summary": {
                "tasks_total": total,
                "tasks_passed": passed_count,
                "pass@1": round(pass_rate, 6),
                "tool_calls": total_calls,
                "output_bytes": total_bytes,
                "unsafe_mutations": total_unsafe,
            },
            "gates": gates,
            "tasks": results,
        }
        forbidden_paths = [str(temp_root), str(repo_root), str(agent_dir), str(quill)]
        home = os.environ.get("HOME")
        if home and home != "/":
            forbidden_paths.append(home)

        shape_errors = validate_report(report)
        report_text = json.dumps(report, sort_keys=True, separators=(",", ":"))
        human_text = human_summary(report)
        leaks = find_leaks(report_text + "\n" + human_text, forbidden_paths)
        if any("absolute path" in error for error in shape_errors):
            leaks = sorted(set(leaks + ["absolute_path_in_report"]))
        gates["no_path_leaks"] = not leaks
        gates["report_shape_valid"] = not shape_errors
        if leaks:
            report = {
                "schema": RESULT_SCHEMA, "manifest_schema": MANIFEST_SCHEMA,
                "manifest_sha256": manifest_sha, "tasks_sha256": tasks_sha, "quill_sha256": quill_sha,
                "solver": SOLVER_NAME,
                "provenance": provenance,
                "summary": {"tasks_total": total, "tasks_passed": 0, "pass@1": 0.0,
                            "tool_calls": 0, "output_bytes": 0, "unsafe_mutations": 0},
                "gates": gates, "tasks": [],
            }
        report_text = json.dumps(report, sort_keys=True, separators=(",", ":"))
        human_text = human_summary(report)

    out_path = Path(args.out)
    try:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(report_text + "\n", encoding="utf-8")
    except OSError:
        print("error: cannot write report", file=sys.stderr)
        return 2
    print(report_text if args.json else human_text)
    return 0 if all(report["gates"].values()) else 1


if __name__ == "__main__":
    sys.exit(main())
