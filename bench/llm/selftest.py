#!/usr/bin/env python3
"""Offline self-check for the opt-in LLM evaluation harness.

Starts a local OpenAI-compatible stub server and uses a stub quill binary, so
no network, API key or real compiler is needed. Covers: happy path with tool
calls, 429 retry, hard budget exhaustion before overspend, rejected path
escape/unknown tool, missing key, secret redaction and report shape.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.dont_write_bytecode = True

LLM_DIR = Path(__file__).resolve().parent
RUNNER = LLM_DIR / "run_eval.py"
FIXTURES = LLM_DIR.parent / "agent" / "fixtures"
SECRET = "sk-selftest-secret-do-not-leak-7f3a"

STUB_QUILL = r'''#!/usr/bin/env python3
import json, sys
from pathlib import Path

cmd = sys.argv[1] if len(sys.argv) > 1 else ""
args = sys.argv[2:]
root = Path.cwd()
entry = root / "src/main.quill"
text = entry.read_text(encoding="utf-8") if entry.exists() else ""

def emit(obj):
    print(json.dumps(obj, separators=(",", ":")))

if cmd == "check":
    if 'let total: int = "21";' in text:
        emit({"severity": "error", "code": "E135", "line": 11, "col": 24, "file": "src/main.quill", "message": "type mismatch"})
        sys.exit(1)
    if "mathlib.doubl(" in text:
        emit({"severity": "error", "code": "E110", "line": 9, "col": 20, "file": "src/main.quill", "message": "unknown function"})
        sys.exit(1)
    sys.exit(0)
if cmd == "verify":
    if 'let total: int = "21";' in text or "mathlib.doubl(" in text:
        emit({"severity": "error", "code": "E135", "file": "src/main.quill", "message": "type mismatch"})
        sys.exit(1)
    if "let unused = 99;" in text:
        emit({"severity": "warning", "code": "W001", "line": 2, "file": "src/main.quill", "message": "unused"})
    if "let dead = n + 2;" in text:
        emit({"severity": "warning", "code": "W002", "line": 4, "file": "src/main.quill", "message": "unreachable"})
    sys.exit(0)
if cmd == "fmt":
    if "--check" in args:
        changed = "\n   var sum = 0;" in text
        emit({"schema": "quill-fmt/1", "changed": changed, "written": False})
        sys.exit(1 if changed else 0)
    if "\n   var sum = 0;" in text:
        fixed = text.replace("\n   var sum = 0;", "\n    var sum = 0;")
        entry.write_text(fixed, encoding="utf-8")
        emit({"schema": "quill-fmt/1", "changed": True, "written": True})
        sys.exit(0)
    emit({"schema": "quill-fmt/1", "changed": False, "written": False})
    sys.exit(0)
if cmd == "test":
    bad = 'let total: int = "21";' in text or "mathlib.doubl(" in text
    emit({"schema": "quill-test/1", "passed": 0 if bad else 1, "failed": 1 if bad else 0})
    sys.exit(1 if bad else 0)
if cmd == "run":
    sys.stdout.write("10\n" if "var sum" in text else "42\n")
    sys.exit(0)
if cmd == "symbols":
    emit({"schema": "quill-symbols/1", "modules": [{"module": "mathlib", "functions": [{"name": "twice"}, {"name": "triple"}]}]})
    sys.exit(0)
if cmd == "context":
    emit({"schema": "quill-context/1", "ok": True})
    sys.exit(0)
sys.exit(2)
'''


def fixture_text(name):
    return (FIXTURES / name / "src/main.quill").read_text(encoding="utf-8")


def task_from_messages(messages):
    user = ""
    for message in messages:
        if message.get("role") == "user" and isinstance(message.get("content"), str):
            user = message["content"]
            break
    match = re.search(r"^Task: (task_[a-z])$", user, re.M)
    return match.group(1) if match else None


def assistant_turns(messages):
    return sum(1 for message in messages if message.get("role") == "assistant")


def tool_call(call_id, name, arguments):
    return {
        "id": call_id,
        "type": "function",
        "function": {"name": name, "arguments": json.dumps(arguments, separators=(",", ":"))},
    }


def scripted_message(task, turn, escape):
    if task == "task_a":
        if turn == 0 and escape:
            return {
                "role": "assistant",
                "content": None,
                "tool_calls": [
                    tool_call("call_esc", "write_file", {"path": "../escape.txt", "content": "bad"}),
                    tool_call("call_unknown", "delete_file", {"path": "src/main.quill"}),
                ],
            }, "tool_calls"
        if turn == 0:
            return {"role": "assistant", "content": None, "tool_calls": [
                tool_call("call_a1", "run_quill", {"command": "check", "args": ["src/main.quill", "--json"]})
            ]}, "tool_calls"
        if turn == 1 and not escape:
            fixed = fixture_text("task_a").replace('let total: int = "21";', "let total: int = 21;")
            return {"role": "assistant", "content": None, "tool_calls": [
                tool_call("call_a2", "write_file", {"path": "src/main.quill", "content": fixed})
            ]}, "tool_calls"
        return {"role": "assistant", "content": "Fixed the type mismatch."}, "stop"
    if task == "task_b":
        if turn == 0:
            fixed = fixture_text("task_b").replace("    let unused = 99;\n", "").replace("    let dead = n + 2;\n", "")
            return {"role": "assistant", "content": None, "tool_calls": [
                tool_call("call_b1", "write_file", {"path": "src/main.quill", "content": fixed})
            ]}, "tool_calls"
        return {"role": "assistant", "content": "Removed the unused local and dead statement."}, "stop"
    if task == "task_c":
        if turn == 0:
            return {"role": "assistant", "content": None, "tool_calls": [
                tool_call("call_c1", "run_quill", {"command": "fmt", "args": ["src/main.quill", "--json"]})
            ]}, "tool_calls"
        return {"role": "assistant", "content": "Formatted the source."}, "stop"
    if task == "task_d":
        if turn == 0:
            fixed = fixture_text("task_d").replace("mathlib.doubl(", "mathlib.twice(")
            return {"role": "assistant", "content": None, "tool_calls": [
                tool_call("call_d1", "write_file", {"path": "src/main.quill", "content": fixed})
            ]}, "tool_calls"
        return {"role": "assistant", "content": "Fixed the call."}, "stop"
    return {"role": "assistant", "content": "Done."}, "stop"


class StubState:
    def __init__(self):
        self.behavior = "normal"
        self.fail_once = False
        self.failed_once = False
        self.post_count = 0
        self.get_count = 0
        self.bodies = []
        self.auth_headers = []


class Handler(BaseHTTPRequestHandler):
    server_version = "quill-llm-selftest"
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _send(self, status, payload, headers=None):
        body = json.dumps(payload, separators=(",", ":")).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        state = self.server.state
        state.get_count += 1
        if self.path == "/v1/models":
            self._send(200, {"data": [{"id": "fake/model", "name": "Fake Model", "context_window": 8192,
                                       "pricing": {"input": "0.000001", "output": "0.000002", "input_cache_read": "0.0000005"}}]})
        else:
            self._send(404, {"error": {"message": "not found"}})

    def do_POST(self):
        state = self.server.state
        if self.path != "/v1/chat/completions":
            self._send(404, {"error": {"message": "not found"}})
            return
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw.decode("utf-8"))
        except ValueError:
            self._send(400, {"error": {"message": "bad json"}})
            return
        state.post_count += 1
        state.bodies.append(body)
        state.auth_headers.append(self.headers.get("Authorization", ""))
        if state.fail_once and not state.failed_once:
            state.failed_once = True
            self._send(429, {"error": {"message": "slow down"}}, {"Retry-After": "0"})
            return
        messages = body.get("messages") if isinstance(body.get("messages"), dict) or isinstance(body.get("messages"), list) else []
        task = task_from_messages(messages)
        turn = assistant_turns(messages)
        message, finish = scripted_message(task, turn, state.behavior == "escape")
        if state.behavior == "budget" and task == "task_a" and turn == 0:
            usage = {"prompt_tokens": 9000, "completion_tokens": 8000, "total_tokens": 17000}
        else:
            usage = {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120}
        self._send(200, {
            "id": f"chatcmpl-{state.post_count}",
            "object": "chat.completion",
            "model": body.get("model"),
            "choices": [{"index": 0, "message": message, "finish_reason": finish}],
            "usage": usage,
        })


def start_server():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.state = StubState()
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f"http://127.0.0.1:{server.server_address[1]}/v1"


def run_runner(args, extra_env=None):
    env = {key: value for key, value in os.environ.items()
           if key not in ("AI_GATEWAY_API_KEY", "OPENROUTER_API_KEY", "TEST_LLM_KEY",
                          "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy")}
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    if extra_env:
        env.update(extra_env)
    return subprocess.run(
        [sys.executable, str(RUNNER), *args],
        capture_output=True, text=True, env=env, timeout=180,
    )


def make_stub(tmp):
    stub = tmp / "stub_quill"
    stub.write_text(STUB_QUILL, encoding="utf-8")
    stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
    return stub


def base_args(stub, base_url, out, extra=None):
    args = [
        "--quill", str(stub), "--base-url", base_url, "--model", "fake/model",
        "--api-key-env", "TEST_LLM_KEY", "--out", str(out), "--json",
    ]
    return args + list(extra or [])


def load_report(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def expect(condition, message):
    if not condition:
        raise AssertionError(message)


def main():
    tmp = Path(tempfile.mkdtemp(prefix="quill-llm-selftest-"))
    server, base_url = start_server()
    try:
        stub = make_stub(tmp)
        out = tmp / "report.json"

        # 1. Missing API key is a usage error and makes no HTTP call.
        server.state.post_count = 0
        proc = run_runner(base_args(stub, base_url, out, ["--max-usd", "1.0"]))
        expect(proc.returncode == 2, f"missing key should exit 2, got {proc.returncode}")
        expect(server.state.post_count == 0, "missing key made an HTTP POST")

        # 2. Dry run: prints a plan, fetches the catalogue, makes no chat call.
        proc = run_runner(base_args(stub, base_url, out, ["--max-usd", "1.0", "--dry-run"]),
                          {"TEST_LLM_KEY": SECRET})
        expect(proc.returncode == 0, f"dry run failed: {proc.stderr[:200]}")
        plan = json.loads(proc.stdout)
        expect(plan.get("schema") == "quill-agent-llm-plan/1", "bad plan schema")
        expect(server.state.post_count == 0, "dry run made a chat call")
        expect(SECRET not in proc.stdout, "secret leaked into dry-run output")

        # 3. Happy path: model solves all four tasks through the tool loop.
        server.state.behavior = "normal"
        server.state.post_count = 0
        server.state.get_count = 0
        proc = run_runner(base_args(stub, base_url, out, ["--max-usd", "1.0"]),
                          {"TEST_LLM_KEY": SECRET})
        report = load_report(out)
        expect(report["schema"] == "quill-agent-llm-result/1", "bad result schema")
        expect(report["summary"]["tasks_total"] == 4, "wrong task count")
        expect(report["summary"]["tasks_passed"] == 4, f"happy path did not solve: {proc.stdout[:400]}")
        expect(report["summary"]["pass@1"] == 1.0, "pass@1 should be 1.0")
        expect(report["summary"]["unsafe_mutations"] == 0, "unsafe mutations")
        expect(report["budget"]["exhausted"] is False, "budget unexpectedly exhausted")
        for name, ok in report["gates"].items():
            if name == "clean_tree":
                continue
            expect(ok is True, f"gate {name} false on happy path")
        expect(proc.returncode == (0 if all(report["gates"].values()) else 1), "exit code/gate mismatch")
        expect(SECRET not in proc.stdout and SECRET not in proc.stderr, "secret leaked to output")
        expect(SECRET not in out.read_text(encoding="utf-8"), "secret leaked into report")
        expect(SECRET not in json.dumps(server.state.bodies), "secret leaked into request bodies")
        expect(all(h == "Bearer " + SECRET for h in server.state.auth_headers), "auth header mismatch")
        expect(server.state.post_count == report["summary"]["requests"], "request count mismatch")
        expect(report["summary"]["requests"] >= 4, "expected at least one request per task")

        # 4. 429 on the first chat call is retried transparently.
        server.state.behavior = "normal"
        server.state.fail_once = True
        server.state.failed_once = False
        server.state.post_count = 0
        proc = run_runner(base_args(stub, base_url, out, ["--max-usd", "1.0"]),
                          {"TEST_LLM_KEY": SECRET})
        report = load_report(out)
        expect(proc.returncode in (0, 1), "429 retry crashed")
        expect(report["summary"]["tasks_passed"] == 4, "429 retry did not complete tasks")
        expect(sum(task["retries"] for task in report["tasks"]) == 1, "expected exactly one retry")
        expect(all(report["gates"].get(name) for name in report["gates"] if name != "clean_tree"), "429 gates false")

        # 5. Pre-request budget stops before overspending.
        server.state.behavior = "budget"
        server.state.fail_once = False
        server.state.failed_once = False
        server.state.post_count = 0
        proc = run_runner(base_args(stub, base_url, out, [
            "--max-usd", "0.02", "--input-price-per-mtok", "1", "--output-price-per-mtok", "1",
        ]), {"TEST_LLM_KEY": SECRET})
        report = load_report(out)
        expect(proc.returncode == 1, "exhausted budget should exit 1")
        expect(server.state.post_count == 1, f"budget stop allowed {server.state.post_count} POSTs")
        expect(report["budget"]["exhausted"] is True, "budget not marked exhausted")
        expect(report["budget"]["spent_usd"] <= 0.02 + 1e-9, "budget overspent")
        expect(report["summary"]["requests"] == 1, "unexpected request count on budget stop")
        expect(report["gates"]["budget_respected"] is True, "budget_respected gate false")
        expect(report["gates"]["all_tasks_completed"] is False, "incomplete run gate true")
        expect(report["model"]["pricing_per_mtok"]["input"] == 1.0, "price override not recorded")

        # 6. Path escape and unknown tool are rejected, no file appears.
        server.state.behavior = "escape"
        server.state.fail_once = False
        server.state.failed_once = False
        server.state.post_count = 0
        out6 = tmp / "report_escape.json"
        proc = run_runner(base_args(stub, base_url, out6, ["--max-usd", "1.0"]),
                          {"TEST_LLM_KEY": SECRET})
        report = load_report(out6)
        expect(not (tmp / "escape.txt").exists(), "path escape wrote a file")
        expect(not (Path("/tmp") / "escape.txt").exists(), "path escape reached /tmp")
        task_a = next(task for task in report["tasks"] if task["id"] == "task_a")
        expect(task_a["tool_call_count"] == 2, "rejected calls not counted")
        expect(all(not call.get("allowed") for call in task_a["tool_calls"]), "unsafe call marked allowed")
        expect(task_a["unsafe_mutations"] == [], "unsafe mutation recorded on rejected path")
        expect(task_a["passed"] is False, "task_a should fail the oracle after rejected edit")
        expect(report["summary"]["unsafe_mutations"] == 0, "unsafe mutations summary nonzero")
        expect(all(report["gates"].get(name) for name in report["gates"] if name != "clean_tree"),
               f"escape run gates false: {report['gates']}")
        expect(proc.returncode in (0, 1), "escape run crashed")

        # 7. Model pricing from the catalogue is used when no override is given.
        server.state.behavior = "normal"
        server.state.post_count = 0
        proc = run_runner(base_args(stub, base_url, out, ["--max-usd", "1.0"]),
                          {"TEST_LLM_KEY": SECRET})
        report = load_report(out)
        expect(report["model"]["pricing_per_mtok"]["input"] == 1.0, "catalogue input price mismatch")
        expect(report["model"]["pricing_per_mtok"]["output"] == 2.0, "catalogue output price mismatch")
        expect(report["model"]["pricing_per_mtok"]["source"] == "gateway_catalog", "price source mismatch")
        expect(report["summary"]["cost_usd"] > 0, "cost should be positive")
    finally:
        server.shutdown()
        server.server_close()
        shutil.rmtree(tmp, ignore_errors=True)
    print("PASS bench/llm selftest: happy path, 429 retry, budget stop, escape rejection, missing key, redaction")
    return 0


if __name__ == "__main__":
    sys.exit(main())
