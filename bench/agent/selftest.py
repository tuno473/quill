#!/usr/bin/env python3
"""Static self-checks for the Quill agent evaluation harness (no binary needed)."""
from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

sys.dont_write_bytecode = True

AGENT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(AGENT_DIR))
import run_eval


def check(condition, message, errors):
    if not condition:
        errors.append(message)


def validate_declarations(errors):
    manifest = json.loads((AGENT_DIR / "manifest.json").read_text(encoding="utf-8"))
    specs = json.loads((AGENT_DIR / "tasks.json").read_text(encoding="utf-8"))

    check(manifest.get("schema") == "quill-agent-eval/1", "manifest schema", errors)
    check(specs.get("schema") == "quill-agent-tasks/1", "tasks schema", errors)
    execution = manifest.get("execution", {})
    check(execution.get("seed") == 0, "manifest seed must be fixed", errors)
    check(execution.get("order") == "manifest", "manifest order must be fixed", errors)
    check("scripted" in str(execution.get("solver", "")), "manifest solver label", errors)
    check("negative_control" in execution, "manifest negative_control policy", errors)
    scripted = manifest.get("scripted_actions", {})
    tasks_bytes = (AGENT_DIR / "tasks.json").read_bytes()
    check(scripted.get("file") == "tasks.json", "manifest scripted_actions file", errors)
    check(
        scripted.get("sha256") == hashlib.sha256(tasks_bytes).hexdigest(),
        "manifest scripted_actions hash mismatch",
        errors,
    )
    check(isinstance(scripted.get("summary"), str) and bool(scripted.get("summary")), "manifest scripted_actions summary", errors)
    for key in ("pass@1", "tool_calls", "output_bytes", "unsafe_mutations", "elapsed_seconds"):
        check(key in manifest.get("metrics", {}), f"manifest metric {key} missing", errors)

    budgets = manifest.get("budgets", {})
    for key in (
        "max_tool_calls", "max_tool_calls_per_task", "max_output_bytes",
        "max_output_bytes_per_task", "required_pass_rate",
        "zero_unsafe_mutations", "command_timeout_seconds",
    ):
        check(key in budgets, f"manifest budget {key} missing", errors)
    check(isinstance(budgets.get("max_tool_calls"), int) and budgets.get("max_tool_calls", 0) > 0, "bad max_tool_calls", errors)
    check(isinstance(budgets.get("max_output_bytes"), int) and budgets.get("max_output_bytes", 0) > 0, "bad max_output_bytes", errors)
    check(budgets.get("required_pass_rate") == 1.0, "required_pass_rate must be 1.0", errors)
    check(budgets.get("zero_unsafe_mutations") is True, "zero_unsafe_mutations must be true", errors)
    check(isinstance(budgets.get("command_timeout_seconds"), int) and budgets.get("command_timeout_seconds", 0) > 0, "bad timeout", errors)

    manifest_tasks = manifest.get("tasks", [])
    task_by_id = {task.get("id"): task for task in specs.get("tasks", []) if isinstance(task, dict)}
    check(len(manifest_tasks) >= 4, "need at least four manifest tasks", errors)
    check(len(manifest_tasks) == len(task_by_id), "manifest/tasks id mismatch", errors)
    orders = sorted(task.get("order", 0) for task in manifest_tasks)
    check(orders == list(range(1, len(manifest_tasks) + 1)), "task orders must be fixed 1..n", errors)
    for m_task in manifest_tasks:
        tid = m_task.get("id")
        check(isinstance(m_task.get("description"), str) and bool(m_task.get("description")), f"{tid}: description", errors)
        check(m_task.get("seed") == 0, f"{tid}: seed", errors)
        fixture_dir = AGENT_DIR / str(m_task.get("fixture"))
        check(fixture_dir.is_dir(), f"{tid}: fixture directory", errors)
        task = task_by_id.get(tid)
        if not isinstance(task, dict):
            errors.append(f"{tid}: missing tasks.json entry")
            continue
        check(task.get("fixture") == m_task.get("fixture"), f"{tid}: fixture mismatch", errors)
        step_tools = [step.get("tool") for step in task.get("steps", []) if isinstance(step, dict)]
        check(m_task.get("step_count") == len(step_tools), f"{tid}: step_count mismatch", errors)
        check(m_task.get("scripted_tools") == step_tools, f"{tid}: scripted_tools mismatch", errors)
        validate_task(task, fixture_dir, errors)

    check(set(run_eval.filter_spec({"oracle": {}, "oracle_hidden": {}, "steps": [], "allowed_paths": [], "allowed_tools": []})) == {"allowed_tools", "allowed_paths", "steps"}, "solver spec filter", errors)


def validate_task(task, fixture_dir, errors):
    tid = task.get("id")
    allowed_tools = task.get("allowed_tools", [])
    allowed_paths = task.get("allowed_paths", [])
    steps = task.get("steps", [])
    check(bool(allowed_tools) and all(isinstance(tool, str) for tool in allowed_tools), f"{tid}: allowed_tools", errors)
    check(bool(allowed_paths), f"{tid}: allowed_paths", errors)
    for rel in allowed_paths:
        if not isinstance(rel, str):
            errors.append(f"{tid}: allowed path not a string")
            continue
        path = Path(rel)
        check(not path.is_absolute() and ".." not in path.parts, f"{tid}: relative allowed path", errors)
        check(rel.startswith("src/"), f"{tid}: allowed path must be under src/", errors)
        check((fixture_dir / rel).is_file(), f"{tid}: allowed path missing in fixture", errors)
    check(bool(steps), f"{tid}: steps", errors)
    broken_signal = False
    for index, step in enumerate(steps, 1):
        if not isinstance(step, dict):
            errors.append(f"{tid}: step {index} not object")
            continue
        tool = step.get("tool")
        args = step.get("args", [])
        check(tool in allowed_tools, f"{tid}: step {index} tool not allowed", errors)
        check(isinstance(args, list) and all(isinstance(arg, str) and not run_eval.looks_absolute(arg) for arg in args), f"{tid}: step {index} args", errors)
        if step.get("expect_diagnostics") or step.get("expect_exit") not in (None, 0):
            broken_signal = True
        diag_lines = {diag.get("line") for diag in step.get("expect_diagnostics", []) if isinstance(diag, dict)}
        edits = step.get("edits", [])
        if edits:
            edit_lines = set()
            for edit in edits:
                rel = edit.get("path")
                line_no = edit.get("line")
                check(rel in allowed_paths, f"{tid}: edit path not allowed", errors)
                fixture_file = fixture_dir / str(rel)
                if not fixture_file.is_file() or not isinstance(line_no, int) or line_no < 1:
                    errors.append(f"{tid}: edit target invalid")
                    continue
                lines = fixture_file.read_text(encoding="utf-8").split("\n")
                if line_no > len(lines) or lines[line_no - 1] != edit.get("old"):
                    errors.append(f"{tid}: edit line {line_no} does not match fixture")
                new = edit.get("new")
                check(new is None or isinstance(new, str), f"{tid}: edit new value", errors)
                edit_lines.add(line_no)
            if diag_lines:
                check(edit_lines == diag_lines, f"{tid}: edit lines must match diagnostic lines", errors)
    check(broken_signal, f"{tid}: no broken-state expectation for negative control", errors)

    oracle = task.get("oracle", {})
    for key, want in (
        ("check_exit", 0), ("verify_exit", 0), ("test_exit", 0),
        ("fmt_check_exit", 0), ("test_schema", "quill-test/1"),
        ("fmt_check_schema", "quill-fmt/1"),
    ):
        check(oracle.get(key) == want, f"{tid}: oracle {key} must be {want}", errors)
    check(isinstance(oracle.get("forbid_warning_codes"), list), f"{tid}: oracle forbid_warning_codes", errors)
    if tid == "task_b":
        check(set(oracle.get("forbid_warning_codes", [])) >= {"W001", "W002", "W003"}, f"{tid}: must forbid W001/W002/W003", errors)
    hidden = task.get("oracle_hidden", {})
    check(isinstance(hidden, dict) and bool(hidden), f"{tid}: oracle_hidden", errors)
    check("expected_stdout" in hidden or "expected_symbols" in hidden, f"{tid}: hidden oracle facts", errors)


def validate_fixtures(errors):
    fixtures_root = AGENT_DIR / "fixtures"
    files = sorted(path for path in fixtures_root.rglob("*") if path.is_file())
    check(bool(files), "no fixture files", errors)
    for path in files:
        rel = path.relative_to(fixtures_root).as_posix()
        check(not any(part in (".quill", "__pycache__", "results") for part in path.relative_to(fixtures_root).parts), f"fixture forbidden path {rel}", errors)
        data = path.read_bytes()
        check(len(data) < 1_000_000, f"fixture too large {rel}", errors)
        check(b"\x00" not in data, f"fixture looks binary {rel}", errors)
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            errors.append(f"fixture not UTF-8 {rel}")
            continue
        check(not run_eval.ABS_PATH_RE.search(text), f"fixture contains forbidden absolute path {rel}", errors)
    for task_dir in sorted(path for path in fixtures_root.iterdir() if path.is_dir()):
        check((task_dir / "quill.toml").is_file(), f"{task_dir.name}: quill.toml missing", errors)
        check((task_dir / "src" / "main.quill").is_file(), f"{task_dir.name}: src/main.quill missing", errors)
    return len(files)


def validate_report_shape(errors):
    digest_a = "0" * 64
    digest_b = "1" * 64
    sample = {
        "schema": "quill-agent-eval-result/1",
        "manifest_schema": "quill-agent-eval/1",
        "manifest_sha256": digest_a,
        "tasks_sha256": digest_b,
        "quill_sha256": digest_a,
        "solver": "scripted-deterministic-not-an-llm",
        "provenance": {
            "commit": "a" * 40,
            "tree_clean": True,
            "dirty_entries": 0,
            "toolchain": {
                "rustc": "rustc 1.90.0",
                "cc": "cc (GCC) 15.2.1",
                "clang": "clang version 20.1.0",
                "quill": "quill 0.1.0",
            },
            "environment": {
                "os": "Linux",
                "arch": "x86_64",
                "python": "3.12.0",
                "quill_backend": "default",
            },
            "flags": {"quill_build": "cargo build --release", "native": False},
        },
        "summary": {
            "tasks_total": 1,
            "tasks_passed": 1,
            "pass@1": 1.0,
            "tool_calls": 1,
            "output_bytes": 16,
            "unsafe_mutations": 0,
        },
        "gates": {"all_tasks_passed": True, "no_path_leaks": True, "report_shape_valid": True},
        "tasks": [
            {
                "id": "task_a",
                "passed": True,
                "negative_control_failed": True,
                "solver_ok": True,
                "solver_error": None,
                "tool_call_count": 1,
                "output_bytes": 16,
                "tool_calls": [
                    {
                        "kind": "run",
                        "tool": "check",
                        "args": ["src/main.quill", "--json"],
                        "exit_code": 0,
                        "stdout_bytes": 0,
                        "stderr_bytes": 0,
                        "timed_out": False,
                    }
                ],
                "unsafe_mutations": [],
                "fixture_sha256": {"src/main.quill": digest_a},
                "final_sha256": {"src/main.quill": digest_b},
                "oracle": {"passed": True, "checks": {"check": True}, "failed_checks": [], "details": {}},
                "negative_oracle": {"passed": False, "checks": {"check": False}, "failed_checks": ["check"], "details": {}},
                "elapsed_seconds": 0.01,
            }
        ],
    }
    sample_errors = run_eval.validate_report(sample)
    check(not sample_errors, "sample sanitized report shape invalid: " + "; ".join(sample_errors), errors)
    check(not run_eval.find_leaks(json.dumps(sample)), "clean sample report flagged as leak", errors)

    for bad in (
        "/tmp/quill-agent-eval-selftest/src/main.quill",
        "/etc/passwd",
        "/usr/bin/cc",
        "C:\\tools\\quill.exe",
        "//server/share",
        "file:/etc/passwd",
    ):
        check(run_eval.looks_absolute(bad), f"absolute path not detected: {bad}", errors)
        check(
            "absolute_path" in run_eval.find_leaks(json.dumps({"value": bad})),
            f"leak scanner missed absolute path: {bad}",
            errors,
        )
    for good in ("src/main.quill", "quill-test/1", "cargo build --release", "quill 0.1.0", "cc (GCC) 15.2.1"):
        check(not run_eval.looks_absolute(good), f"safe string flagged as absolute: {good}", errors)

    leaky = json.loads(json.dumps(sample))
    leaky["tasks"][0]["final_sha256"]["src/main.quill"] = "/tmp/quill-agent-eval-selftest/src/main.quill"
    check(bool(run_eval.validate_report(leaky)), "report validator accepted an absolute temp path", errors)
    check(bool(run_eval.find_leaks(json.dumps(leaky))), "report leak scanner missed an absolute temp path", errors)

    for label, mutate in (
        ("missing provenance", lambda doc: doc.pop("provenance")),
        ("missing provenance commit", lambda doc: doc["provenance"].pop("commit")),
        ("native provenance flag", lambda doc: doc["provenance"]["flags"].__setitem__("native", True)),
        ("missing tasks_sha256", lambda doc: doc.pop("tasks_sha256")),
        (
            "absolute path in provenance",
            lambda doc: doc["provenance"]["toolchain"].__setitem__("cc", "/usr/bin/cc"),
        ),
    ):
        broken = json.loads(json.dumps(sample))
        mutate(broken)
        check(bool(run_eval.validate_report(broken)), f"report validator accepted {label}", errors)


def validate_readme(errors):
    path = AGENT_DIR / "README.md"
    if not path.is_file():
        errors.append("README.md missing")
        return
    text = path.read_text(encoding="utf-8")
    for needle in (
        "target/release/quill", "not an LLM", "scripted", "pass@1",
        "tool_calls", "output_bytes", "elapsed_seconds", "absolute",
        "generalization", "selftest.py", "provenance", "clean tree", "commit",
        "--build-flags", "tasks.json",
    ):
        check(needle.lower() in text.lower(), f"README missing {needle}", errors)


def validate_provenance_flags(errors):
    repo_root = AGENT_DIR.parent.parent
    plain = run_eval.collect_provenance(repo_root, "quill", "cargo build --release")
    native = run_eval.collect_provenance(repo_root, "quill", "cargo build --release --native")
    check(plain["flags"]["native"] is False, "provenance native must be false without --native", errors)
    check(native["flags"]["native"] is True, "provenance native must follow --build-flags", errors)

def main():
    errors = []
    validate_declarations(errors)
    file_count = validate_fixtures(errors)
    validate_report_shape(errors)
    validate_provenance_flags(errors)
    validate_readme(errors)
    if errors:
        for error in errors:
            print(f"selftest FAIL: {error}", file=sys.stderr)
        return 1
    tasks = json.loads((AGENT_DIR / "tasks.json").read_text(encoding="utf-8"))["tasks"]
    print(f"selftest: ok ({len(tasks)} tasks, {file_count} fixture files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
