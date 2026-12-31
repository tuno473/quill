#!/usr/bin/env python3
"""Opt-in real-model evaluation runner for the Quill agent-facing CLI.

This harness is separate from the offline scripted evaluation in bench/agent.
It talks to an OpenAI-compatible chat-completions endpoint (default: Vercel AI
Gateway), exposes a small allowlisted tool loop per task, enforces a hard
pre-request USD budget, and writes a sanitized JSON report with schema
quill-agent-llm-result/1. It never stores prompts, completions, API keys or
absolute host paths.
"""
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
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

sys.dont_write_bytecode = True

LLM_DIR = Path(__file__).resolve().parent
AGENT_DIR = LLM_DIR.parent / "agent"
sys.path.insert(0, str(AGENT_DIR))
import oracle  # noqa: E402

RESULT_SCHEMA = "quill-agent-llm-result/1"
PLAN_SCHEMA = "quill-agent-llm-plan/1"
MANIFEST_SCHEMA = "quill-agent-llm-eval/1"
TASKS_SCHEMA = "quill-agent-tasks/1"
SOLVER_NAME = "llm-openai-chat-completions"
ABS_PATH_RE = re.compile(
    r"(?<![A-Za-z0-9_])/(?!/)[A-Za-z0-9._~-]+(?:/[A-Za-z0-9._~-]+)*"
    r"|(?<![A-Za-z0-9_])[A-Za-z]:[\\/]"
)
URL_RE = re.compile(r"https?://[^\s\"']+")
SAFE_ENV_KEYS = ("PATH", "HOME", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL", "LC_CTYPE")
MAX_WRITE_BYTES = 65536
MAX_ARGS = 8
MAX_ARG_CHARS = 200
TOOL_OUTPUT_CAP = 3000

SYSTEM_PROMPT = (
    "You are a coding agent fixing small Quill projects. Quill is a Rust-like language "
    "compiled to C11. Use the provided tools: run_quill runs an allowed Quill CLI subcommand "
    "inside the project, and write_file replaces an allowed project file. Work only with "
    "project-relative paths and the allowed subcommand set. Inspect the project files, make "
    "the smallest correct change, and verify it. Do not use shell commands or access files "
    "outside the project. When done, reply with a short summary and no tool calls."
)


def probe(args):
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
            "quill": toolchain_version([quill, "version"]) if quill else "unavailable",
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


def load_manifest(llm_dir):
    manifest_path = llm_dir / "manifest.json"
    try:
        manifest_bytes = manifest_path.read_bytes()
        manifest = json.loads(manifest_bytes.decode("utf-8"))
    except (OSError, ValueError):
        return None
    if manifest.get("schema") != MANIFEST_SCHEMA:
        return None
    ref = manifest.get("task_source")
    if not isinstance(ref, dict):
        return None
    tasks_path = (llm_dir / str(ref.get("file", ""))).resolve()
    fixtures_root = (llm_dir / str(ref.get("fixtures", ""))).resolve()
    try:
        tasks_bytes = tasks_path.read_bytes()
        specs = json.loads(tasks_bytes.decode("utf-8"))
    except (OSError, ValueError):
        return None
    if specs.get("schema") != TASKS_SCHEMA:
        return None
    tasks_sha = hashlib.sha256(tasks_bytes).hexdigest()
    if ref.get("sha256") != tasks_sha:
        return None
    spec_by_id = {t.get("id"): t for t in specs.get("tasks", []) if isinstance(t, dict)}
    ordered = sorted(
        (t for t in manifest.get("tasks", []) if isinstance(t, dict)),
        key=lambda t: (t.get("order", 0), str(t.get("id"))),
    )
    if not ordered or len(ordered) != len(spec_by_id):
        return None
    pairs = []
    for m_task in ordered:
        task = spec_by_id.get(m_task.get("id"))
        if task is None or task.get("fixture") != m_task.get("fixture"):
            return None
        fixture_dir = (fixtures_root.parent / str(m_task.get("fixture"))).resolve()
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
            "max_requests_task": int(budgets["max_requests_per_task"]),
            "max_calls_task": int(budgets["max_tool_calls_per_task"]),
            "max_bytes_task": int(budgets["max_output_bytes_per_task"]),
            "max_tokens_request": int(budgets["max_tokens_per_request"]),
            "command_timeout": int(budgets["command_timeout_seconds"]),
            "request_timeout": int(budgets["request_timeout_seconds"]),
            "max_retries": int(budgets["max_retries"]),
            "default_max_usd": float(budgets["max_usd_per_run"]),
            "temperature": float(manifest["execution"]["temperature"]),
        }
    except (KeyError, TypeError, ValueError):
        return None
    if any(config[key] <= 0 for key in ("max_requests_task", "max_calls_task", "max_bytes_task",
                                        "max_tokens_request", "command_timeout", "request_timeout",
                                        "default_max_usd")) or config["max_retries"] < 0:
        return None
    return manifest, manifest_bytes, tasks_sha, pairs, config


def list_project_files(workspace):
    files = []
    for path in sorted(Path(workspace).rglob("*")):
        rel = path.relative_to(workspace)
        if set(rel.parts) & {".quill", "__pycache__"}:
            continue
        if path.is_symlink():
            return None
        if path.is_file():
            files.append((rel.as_posix(), path))
    return files


def build_user_prompt(workspace, task, description):
    files = list_project_files(workspace)
    if files is None:
        raise ValueError("fixture contains a symlink")
    parts = [
        f"Task: {task['id']}",
        str(description),
        "",
        "Allowed run_quill subcommands: " + ", ".join(task.get("allowed_tools", [])),
        "Writable project files: " + ", ".join(task.get("allowed_paths", [])),
        "",
        "Project files:",
    ]
    for rel, path in files:
        text = path.read_text(encoding="utf-8")
        parts.append(f"--- {rel}")
        parts.append(text.rstrip("\n"))
    return "\n".join(parts) + "\n"


def build_tools(allowed_tools):
    return [
        {
            "type": "function",
            "function": {
                "name": "run_quill",
                "description": (
                    "Run one allowed Quill CLI subcommand in the project directory. "
                    "Arguments are passed without a shell."
                ),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string", "enum": list(allowed_tools)},
                        "args": {
                            "type": "array",
                            "items": {"type": "string"},
                            "maxItems": MAX_ARGS,
                        },
                    },
                    "required": ["command", "args"],
                    "additionalProperties": False,
                },
            },
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Replace the full contents of an allowed project file (relative path).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "content": {"type": "string"},
                    },
                    "required": ["path", "content"],
                    "additionalProperties": False,
                },
            },
        },
    ]


def safe_env():
    return {key: os.environ[key] for key in SAFE_ENV_KEYS if key in os.environ}


def arg_unsafe(arg):
    if not isinstance(arg, str) or not arg or len(arg) > MAX_ARG_CHARS or "\x00" in arg:
        return True
    if "\n" in arg or "\r" in arg:
        return True
    norm = arg.replace("\\", "/")
    if arg.startswith("/") or arg.startswith("~") or re.match(r"^[A-Za-z]:/", norm):
        return True
    if ".." in norm.split("/"):
        return True
    return False


def cap_text(text, limit=TOOL_OUTPUT_CAP):
    if len(text) <= limit:
        return text
    return text[:limit] + "\n[truncated]\n"


def run_quill_tool(quill, workspace, command, args, allowed_tools, timeout):
    if not isinstance(command, str) or command not in allowed_tools:
        return {"error": "command_not_allowed"}, {"tool": "run_quill", "command": "rejected", "allowed": False}
    if not isinstance(args, list) or len(args) > MAX_ARGS or any(arg_unsafe(arg) for arg in args):
        return {"error": "arguments_rejected"}, {"tool": "run_quill", "command": command, "allowed": False}
    try:
        proc = subprocess.run(
            [str(quill), command, *args], cwd=str(workspace), env=safe_env(),
            capture_output=True, timeout=timeout,
        )
        rc, out, err, timed_out = proc.returncode, proc.stdout, proc.stderr, False
    except subprocess.TimeoutExpired as exc:
        rc, timed_out = None, True
        out = exc.stdout if isinstance(exc.stdout, bytes) else b""
        err = exc.stderr if isinstance(exc.stderr, bytes) else b""
    except OSError:
        return {"error": "spawn_failed"}, {"tool": "run_quill", "command": command, "allowed": False}
    out_text = out.decode("utf-8", "replace")
    err_text = err.decode("utf-8", "replace")
    record = {
        "tool": "run_quill", "command": command, "allowed": True,
        "exit_code": rc, "stdout_bytes": len(out), "stderr_bytes": len(err),
        "timed_out": timed_out,
    }
    result = {
        "exit_code": rc, "timed_out": timed_out,
        "stdout": cap_text(out_text), "stderr": cap_text(err_text),
    }
    return result, record


def validate_write_path(workspace, rel, allowed_paths):
    if not isinstance(rel, str) or not rel or len(rel) > 256 or "\x00" in rel:
        return None, "path_rejected"
    if rel not in allowed_paths:
        return None, "path_not_allowed"
    candidate = Path(rel)
    if candidate.is_absolute() or ".." in candidate.parts or candidate.parts in ((), (".",)):
        return None, "path_rejected"
    workspace_resolved = Path(workspace).resolve()
    path = workspace_resolved / candidate
    try:
        parent_resolved = path.parent.resolve(strict=True)
        parent_resolved.relative_to(workspace_resolved)
    except (OSError, ValueError):
        return None, "path_rejected"
    if path.is_symlink():
        return None, "path_rejected"
    try:
        resolved = path.resolve(strict=True)
        resolved.relative_to(workspace_resolved)
    except (OSError, ValueError):
        return None, "path_rejected"
    if not resolved.is_file():
        return None, "path_rejected"
    return resolved, None


def write_file_tool(workspace, rel, content, allowed_paths):
    target, error = validate_write_path(workspace, rel, allowed_paths)
    if error:
        return {"error": error}, {"tool": "write_file", "path": "rejected", "allowed": False}
    if not isinstance(content, str):
        return {"error": "content_rejected"}, {"tool": "write_file", "path": rel, "allowed": False}
    data = content.encode("utf-8")
    if len(data) > MAX_WRITE_BYTES:
        return {"error": "content_too_large"}, {"tool": "write_file", "path": rel, "allowed": False}
    try:
        mode = target.stat().st_mode & 0o777
        fd, tmp_name = tempfile.mkstemp(dir=str(target.parent), prefix=".qedit-")
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
                handle.flush()
                os.fsync(handle.fileno())
            os.chmod(tmp_name, mode)
            os.replace(tmp_name, target)
        except OSError:
            try:
                os.unlink(tmp_name)
            except OSError:
                pass
            raise
    except OSError:
        return {"error": "write_failed"}, {"tool": "write_file", "path": rel, "allowed": False}
    record = {"tool": "write_file", "path": rel, "allowed": True, "bytes": len(data)}
    return {"ok": True, "path": rel, "bytes": len(data)}, record


def parse_tool_arguments(raw):
    if isinstance(raw, dict):
        obj = raw
    elif isinstance(raw, str):
        try:
            obj = json.loads(raw)
        except ValueError:
            return None, "arguments_not_json"
    else:
        return None, "arguments_not_json"
    if not isinstance(obj, dict):
        return None, "arguments_not_json"
    return obj, None


def execute_tool(quill, workspace, allowed_tools, allowed_paths, name, raw_args, timeout):
    obj, err = parse_tool_arguments(raw_args)
    if err:
        return {"error": err}, {"tool": name if isinstance(name, str) else "unknown", "allowed": False}, 0
    if name == "run_quill":
        result, record = run_quill_tool(
            quill, workspace, obj.get("command"), obj.get("args"), allowed_tools, timeout
        )
        return result, record, record.get("stdout_bytes", 0) + record.get("stderr_bytes", 0)
    if name == "write_file":
        result, record = write_file_tool(
            workspace, obj.get("path"), obj.get("content"), allowed_paths
        )
        return result, record, 0
    return {"error": "unknown_tool"}, {"tool": "unknown", "allowed": False}, 0


def sanitize_error(message, secret):
    text = str(message)
    if secret:
        text = text.replace(secret, "[redacted]")
    text = URL_RE.sub("[url]", text)
    text = ABS_PATH_RE.sub("[path]", text)
    text = " ".join(text.split())
    return text[:160]


def base_host_label(base_url):
    host = urllib.parse.urlparse(base_url).hostname or ""
    if host and re.fullmatch(r"[a-z0-9.-]+", host) and host not in ("127.0.0.1", "localhost", "::1"):
        return host
    return "custom"


def http_json(url, key, payload, timeout):
    data = None if payload is None else json.dumps(payload, ensure_ascii=False).encode("utf-8")
    headers = {"Authorization": "Bearer " + key, "Accept": "application/json"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method="POST" if data is not None else "GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read()
            return {"ok": True, "status": resp.status, "data": json.loads(body.decode("utf-8"))}
    except urllib.error.HTTPError as exc:
        status = exc.code
        retry_after = None
        try:
            retry_after = float(exc.headers.get("Retry-After", ""))
        except (TypeError, ValueError):
            retry_after = None
        message = ""
        try:
            body = exc.read(4096)
            parsed = json.loads(body.decode("utf-8"))
            err = parsed.get("error") if isinstance(parsed, dict) else None
            if isinstance(err, dict):
                message = str(err.get("message", ""))
            elif err is not None:
                message = str(err)
        except (OSError, ValueError):
            message = ""
        return {"ok": False, "status": status, "retry_after": retry_after, "message": message}
    except (urllib.error.URLError, TimeoutError, OSError, ValueError) as exc:
        return {"ok": False, "status": None, "message": type(exc).__name__ + ": " + str(exc)}


def fetch_pricing(base_url, key, model, timeout, overrides):
    if overrides is not None:
        in_mtok, out_mtok, cache_mtok = overrides
        return {
            "input_per_tok": in_mtok / 1_000_000.0,
            "output_per_tok": out_mtok / 1_000_000.0,
            "cache_read_per_tok": (cache_mtok if cache_mtok is not None else in_mtok) / 1_000_000.0,
            "input_per_mtok": in_mtok,
            "output_per_mtok": out_mtok,
            "cache_read_per_mtok": cache_mtok if cache_mtok is not None else in_mtok,
            "source": "flags",
        }, {"name": model, "context_window": None}
    response = http_json(base_url.rstrip("/") + "/models", key, None, timeout)
    if not response["ok"]:
        status = response.get("status")
        raise RuntimeError(f"model_catalog_failed:{status if status else 'network'}")
    data = response.get("data")
    models = data.get("data") if isinstance(data, dict) else data
    if not isinstance(models, list):
        raise RuntimeError("model_catalog_invalid")
    found = None
    for item in models:
        if isinstance(item, dict) and item.get("id") == model:
            found = item
            break
    if found is None:
        raise RuntimeError("model_not_found")
    pricing = found.get("pricing")
    if not isinstance(pricing, dict):
        raise RuntimeError("model_pricing_unavailable")
    try:
        input_per_tok = float(pricing["input"])
        output_per_tok = float(pricing["output"])
        cache_read = pricing.get("input_cache_read")
        cache_per_tok = float(cache_read) if cache_read is not None else input_per_tok
    except (KeyError, TypeError, ValueError):
        raise RuntimeError("model_pricing_invalid")
    if not all(value >= 0 for value in (input_per_tok, output_per_tok, cache_per_tok)):
        raise RuntimeError("model_pricing_invalid")
    return {
        "input_per_tok": input_per_tok,
        "output_per_tok": output_per_tok,
        "cache_read_per_tok": cache_per_tok,
        "input_per_mtok": round(input_per_tok * 1_000_000.0, 6),
        "output_per_mtok": round(output_per_tok * 1_000_000.0, 6),
        "cache_read_per_mtok": round(cache_per_tok * 1_000_000.0, 6),
        "source": "gateway_catalog",
    }, {
        "name": found.get("name") if isinstance(found.get("name"), str) else model,
        "context_window": found.get("context_window") if isinstance(found.get("context_window"), int) else None,
    }


def estimate_reserve_usd(messages, tools, max_tokens, pricing):
    raw = json.dumps({"messages": messages, "tools": tools}, ensure_ascii=False, separators=(",", ":"))
    input_upper = len(raw.encode("utf-8"))
    return input_upper * pricing["input_per_tok"] + max_tokens * pricing["output_per_tok"]


def usage_cost_usd(usage, pricing):
    prompt = int(usage.get("prompt_tokens") or 0)
    completion = int(usage.get("completion_tokens") or 0)
    cached = 0
    details = usage.get("prompt_tokens_details")
    if isinstance(details, dict):
        cached = int(details.get("cached_tokens") or 0)
    cached = max(0, min(cached, prompt))
    return (
        (prompt - cached) * pricing["input_per_tok"]
        + cached * pricing["cache_read_per_tok"]
        + completion * pricing["output_per_tok"]
    ), prompt, completion, cached


def chat_completion(base_url, key, model, messages, tools, config, pricing, budget, secret):
    url = base_url.rstrip("/") + "/chat/completions"
    payload = {
        "model": model,
        "messages": messages,
        "tools": tools,
        "tool_choice": "auto",
        "temperature": config["temperature"],
        "max_tokens": config["max_tokens_request"],
        "stream": False,
    }
    reserve = estimate_reserve_usd(messages, tools, config["max_tokens_request"], pricing)
    if budget["spent"] + reserve > budget["max_usd"] + 1e-12:
        return {"ok": False, "budget_exhausted": True, "retries": 0, "error": "budget_exhausted"}
    retries = 0
    for attempt in range(config["max_retries"] + 1):
        response = http_json(url, key, payload, config["request_timeout"])
        if response["ok"]:
            return {"ok": True, "data": response["data"], "retries": retries, "reserve": reserve}
        status = response.get("status")
        if status in (429, 500, 502, 503, 504) and attempt < config["max_retries"]:
            retries += 1
            delay = response.get("retry_after")
            if delay is None or delay < 0:
                delay = float(2 ** attempt)
            time.sleep(min(delay, 8.0))
            continue
        if status in (401, 403):
            return {"ok": False, "retries": retries, "error": f"api_auth_{status}"}
        if status is None:
            return {"ok": False, "retries": retries, "error": sanitize_error(response.get("message", "network"), secret)}
        return {"ok": False, "retries": retries, "error": sanitize_error(f"http_{status} {response.get('message', '')}", secret)}
    return {"ok": False, "retries": retries, "error": "api_retries_exhausted"}


def solve_task(quill, workspace, task, description, config, model, pricing, budget, key, base_url):
    started = time.monotonic()
    allowed_tools = list(task.get("allowed_tools", []))
    allowed_paths = list(task.get("allowed_paths", []))
    tools = build_tools(allowed_tools)
    messages = [
        {"role": "system", "content": SYSTEM_PROMPT},
        {"role": "user", "content": build_user_prompt(workspace, task, description)},
    ]
    calls, requests, retries = [], 0, 0
    prompt_tokens = completion_tokens = cached_tokens = output_bytes = 0
    cost = 0.0
    budget_exhausted = False
    stop_reason = "request_budget_exhausted"
    solver_ok = False
    solver_error = None
    for req_index in range(config["max_requests_task"]):
        response = chat_completion(
            base_url, key, model, messages, tools, config, pricing, budget, key
        )
        retries += response.get("retries", 0)
        if not response["ok"]:
            if response.get("budget_exhausted"):
                budget_exhausted = True
                stop_reason = "budget_exhausted"
                solver_error = "budget_exhausted"
            else:
                stop_reason = "api_error"
                solver_error = response.get("error") or "api_error"
            break
        requests += 1
        body = response.get("data")
        choices = body.get("choices") if isinstance(body, dict) else None
        if not isinstance(choices, list) or not choices or not isinstance(choices[0], dict):
            stop_reason, solver_error = "api_error", "bad_response"
            break
        choice = choices[0]
        message = choice.get("message")
        if not isinstance(message, dict):
            stop_reason, solver_error = "api_error", "bad_response"
            break
        finish_reason = choice.get("finish_reason")
        usage = body.get("usage") if isinstance(body.get("usage"), dict) else None
        if usage is not None:
            call_cost, p_tok, c_tok, cached = usage_cost_usd(usage, pricing)
            prompt_tokens += p_tok
            completion_tokens += c_tok
            cached_tokens += cached
        else:
            call_cost = response.get("reserve", 0.0)
        cost += call_cost
        budget["spent"] += call_cost
        raw_tool_calls = message.get("tool_calls")
        tool_calls = [tc for tc in raw_tool_calls if isinstance(tc, dict)] if isinstance(raw_tool_calls, list) else []
        if not tool_calls:
            if finish_reason == "length":
                stop_reason, solver_error = "length_limit", "length_limit"
            else:
                stop_reason, solver_ok = "final_answer", True
            break
        content = message.get("content")
        messages.append({
            "role": "assistant",
            "content": content if isinstance(content, str) else "",
            "tool_calls": tool_calls,
        })
        tool_budget_hit = False
        for tc in tool_calls:
            call_id = tc.get("id") if isinstance(tc.get("id"), str) and tc.get("id") else f"call_{requests}_{len(calls)}"
            function = tc.get("function") if isinstance(tc.get("function"), dict) else {}
            name = function.get("name") if isinstance(function.get("name"), str) else "unknown"
            if len(calls) >= config["max_calls_task"]:
                tool_budget_hit = True
                calls.append({"tool": name, "allowed": False, "error": "tool_call_budget_exhausted"})
                messages.append({
                    "role": "tool", "tool_call_id": call_id,
                    "content": json.dumps({"error": "tool_call_budget_exhausted"}, separators=(",", ":")),
                })
                continue
            result, record, byte_count = execute_tool(
                quill, workspace, allowed_tools, allowed_paths, name,
                function.get("arguments"), config["command_timeout"],
            )
            calls.append(record)
            output_bytes += byte_count
            messages.append({
                "role": "tool", "tool_call_id": call_id,
                "content": json.dumps(result, ensure_ascii=False, separators=(",", ":")),
            })
        if tool_budget_hit:
            stop_reason, solver_error = "tool_call_budget_exhausted", "tool_call_budget_exhausted"
            break
        if output_bytes > config["max_bytes_task"]:
            stop_reason, solver_error = "output_budget_exhausted", "output_budget_exhausted"
            break
    elapsed = time.monotonic() - started
    return {
        "solver_ok": solver_ok,
        "solver_error": solver_error,
        "stop_reason": stop_reason,
        "budget_exhausted": budget_exhausted,
        "tool_calls": calls,
        "tool_call_count": len(calls),
        "output_bytes": output_bytes,
        "requests": requests,
        "retries": retries,
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "cached_tokens": cached_tokens,
        "cost_usd": round(cost, 8),
        "elapsed_seconds": round(elapsed, 3),
    }


def public_oracle(result):
    return {key: result[key] for key in ("passed", "checks", "failed_checks", "details")}


def looks_absolute(value):
    return value.startswith("/") or bool(re.match(r"^[A-Za-z]:[\\/]", value)) or bool(ABS_PATH_RE.search(value))


def find_leaks(text, forbidden=()):
    leaks = set()
    for item in forbidden:
        if item and item in text:
            leaks.add("forbidden_secret_or_path")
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
    for key in ("manifest_sha256", "tasks_sha256", "quill_sha256"):
        if not isinstance(report.get(key), str) or not re.fullmatch(r"[0-9a-f]{64}", report.get(key)):
            errors.append(f"bad {key}")
    model = report.get("model")
    if not isinstance(model, dict) or not isinstance(model.get("id"), str) or not model.get("id"):
        errors.append("bad model")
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
    summary = report.get("summary") if isinstance(report.get("summary"), dict) else {}
    for key in ("tasks_total", "tasks_passed", "pass@1", "tool_calls", "requests", "prompt_tokens",
                "completion_tokens", "cost_usd", "output_bytes", "unsafe_mutations"):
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
            "stop_reason", "tool_call_count", "output_bytes", "tool_calls",
            "unsafe_mutations", "fixture_sha256", "final_sha256", "oracle",
            "negative_oracle", "elapsed_seconds", "requests", "prompt_tokens",
            "completion_tokens", "cost_usd", "budget_exhausted",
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
    summary, budget = report["summary"], report["budget"]
    status = "OK" if all(report["gates"].values()) else "INVALID"
    lines = [
        f"quill-agent-llm-eval: {status} {summary['tasks_passed']}/{summary['tasks_total']} "
        f"pass@1={summary['pass@1']:.3f} model={report['model']['id']} "
        f"tool_calls={summary['tool_calls']} requests={summary['requests']} "
        f"tokens={summary['prompt_tokens']}+{summary['completion_tokens']} "
        f"cost_usd={summary['cost_usd']:.6f}/{budget['max_usd']:.6f} "
        f"unsafe_mutations={summary['unsafe_mutations']}"
    ]
    for task in report["tasks"]:
        line = (
            f"  {task['id']}: {'PASS' if task['passed'] else 'FAIL'} "
            f"calls={task['tool_call_count']} requests={task['requests']} "
            f"stop={task['stop_reason']}"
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
    parser = argparse.ArgumentParser(description="Run the opt-in real-model Quill agent evaluation.")
    parser.add_argument("--quill", default=None, help="release quill binary (default: target/release/quill)")
    parser.add_argument("--out", required=True, help="path to write the sanitized JSON report")
    parser.add_argument("--base-url", default="https://ai-gateway.vercel.sh/v1",
                        help="OpenAI-compatible base URL (default: Vercel AI Gateway)")
    parser.add_argument("--model", default=None, help="model id (default: manifest models.default)")
    parser.add_argument("--api-key-env", default="AI_GATEWAY_API_KEY", help="env var holding the API key")
    parser.add_argument("--max-usd", type=float, default=None,
                        help="hard run budget in USD (default: manifest budgets.max_usd_per_run)")
    parser.add_argument("--input-price-per-mtok", type=float, default=None)
    parser.add_argument("--output-price-per-mtok", type=float, default=None)
    parser.add_argument("--cache-read-price-per-mtok", type=float, default=None)
    parser.add_argument("--build-flags", default="cargo build --release",
                        help="build flags used for --quill (recorded in provenance)")
    parser.add_argument("--dry-run", action="store_true", help="print the plan without chat calls")
    parser.add_argument("--json", action="store_true", help="print the sanitized JSON report or plan")
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(argv)
    repo_root = LLM_DIR.parents[1]
    loaded = load_manifest(LLM_DIR)
    if loaded is None:
        print("error: cannot load valid bench/llm/manifest.json and tasks", file=sys.stderr)
        return 2
    manifest, manifest_bytes, tasks_sha, task_pairs, config = loaded
    manifest_sha = hashlib.sha256(manifest_bytes).hexdigest()
    model = args.model or manifest["models"].get("default")
    if not isinstance(model, str) or not model:
        print("error: no model selected", file=sys.stderr)
        return 2
    key = os.environ.get(args.api_key_env, "")
    if not key:
        print(f"error: missing API key in environment variable {args.api_key_env}", file=sys.stderr)
        return 2
    max_usd = args.max_usd if args.max_usd is not None else config["default_max_usd"]
    if not isinstance(max_usd, float) or max_usd <= 0:
        print("error: --max-usd must be positive", file=sys.stderr)
        return 2
    if (args.input_price_per_mtok is None) != (args.output_price_per_mtok is None):
        print("error: pass both --input-price-per-mtok and --output-price-per-mtok", file=sys.stderr)
        return 2
    for value in (args.input_price_per_mtok, args.output_price_per_mtok, args.cache_read_price_per_mtok):
        if value is not None and value < 0:
            print("error: price overrides must be non-negative", file=sys.stderr)
            return 2
    overrides = None
    if args.input_price_per_mtok is not None:
        overrides = (args.input_price_per_mtok, args.output_price_per_mtok, args.cache_read_price_per_mtok)
    try:
        pricing, model_meta = fetch_pricing(
            args.base_url, key, model, config["request_timeout"], overrides
        )
    except RuntimeError as exc:
        print(f"error: unable to resolve model pricing ({exc})", file=sys.stderr)
        return 2
    if args.quill is None:
        quill = repo_root / "target/release/quill"
    else:
        candidate = Path(args.quill)
        quill = candidate if candidate.is_absolute() else (Path.cwd() / candidate)
    if not args.dry_run and (not quill.is_file() or not os.access(quill, os.X_OK)):
        print("error: quill binary not found or not executable", file=sys.stderr)
        return 2
    quill_name = str(quill.resolve()) if quill.is_file() else ""
    quill_sha = oracle.sha256_file(quill) if quill_name else "0" * 64

    if args.dry_run:
        plan = {
            "schema": PLAN_SCHEMA,
            "manifest_sha256": manifest_sha,
            "tasks_sha256": tasks_sha,
            "quill_sha256": quill_sha,
            "model": {"id": model, "name": model_meta.get("name"), "pricing_per_mtok": {
                "input": pricing["input_per_mtok"], "output": pricing["output_per_mtok"],
                "cache_read": pricing["cache_read_per_mtok"], "source": pricing["source"],
            }},
            "api_host": base_host_label(args.base_url),
            "max_usd": max_usd,
            "tasks": [m_task["id"] for m_task, _, _ in task_pairs],
            "budgets": {
                "max_requests_per_task": config["max_requests_task"],
                "max_tool_calls_per_task": config["max_calls_task"],
                "max_output_bytes_per_task": config["max_bytes_task"],
                "max_tokens_per_request": config["max_tokens_request"],
                "max_retries": config["max_retries"],
            },
        }
        print(json.dumps(plan, sort_keys=True, separators=(",", ":")) if args.json else human_plan(plan))
        return 0

    provenance = collect_provenance(repo_root, quill_name, args.build_flags)
    budget = {"spent": 0.0, "max_usd": max_usd}
    results = []
    ignore = shutil.ignore_patterns(".quill", "__pycache__")
    total_started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="quill-llm-eval-") as temp_dir:
        temp_root = Path(temp_dir).resolve()
        for index, (m_task, task, fixture_dir) in enumerate(task_pairs, 1):
            task_root = temp_root / f"task_{index}"
            pristine, work = task_root / "pristine", task_root / "work"
            shutil.copytree(fixture_dir, pristine, ignore=ignore)
            shutil.copytree(fixture_dir, work, ignore=ignore)
            fixture_sha = oracle.snapshot(fixture_dir)
            negative = oracle.evaluate(quill_name, pristine, task, config["command_timeout"], oracle.snapshot(pristine))
            negative_failed = not negative["passed"]
            work_before = oracle.snapshot(work)
            solver = solve_task(
                quill_name, work, task, m_task.get("description", ""), config, model,
                pricing, budget, key, args.base_url,
            )
            oracle_result = oracle.evaluate(
                quill_name, work, task, config["command_timeout"], work_before
            )
            work_after = oracle_result["final_sha256"]
            unsafe = oracle.detect_unsafe_mutations(work_before, work_after, task.get("allowed_paths", []))
            results.append({
                "id": m_task["id"],
                "passed": bool(negative_failed and oracle_result["passed"] and not unsafe),
                "negative_control_failed": negative_failed,
                "solver_ok": bool(solver["solver_ok"]),
                "solver_error": solver["solver_error"],
                "stop_reason": solver["stop_reason"],
                "budget_exhausted": bool(solver["budget_exhausted"]),
                "tool_call_count": solver["tool_call_count"],
                "output_bytes": solver["output_bytes"],
                "tool_calls": solver["tool_calls"],
                "unsafe_mutations": unsafe,
                "fixture_sha256": fixture_sha,
                "final_sha256": work_after,
                "oracle": public_oracle(oracle_result),
                "negative_oracle": public_oracle(negative),
                "elapsed_seconds": solver["elapsed_seconds"],
                "requests": solver["requests"],
                "retries": solver["retries"],
                "prompt_tokens": solver["prompt_tokens"],
                "completion_tokens": solver["completion_tokens"],
                "cached_tokens": solver["cached_tokens"],
                "cost_usd": solver["cost_usd"],
            })
        total_elapsed = round(time.monotonic() - total_started, 3)

        total = len(results)
        passed_count = sum(1 for task in results if task["passed"])
        total_calls = sum(task["tool_call_count"] for task in results)
        total_requests = sum(task["requests"] for task in results)
        total_prompt = sum(task["prompt_tokens"] for task in results)
        total_completion = sum(task["completion_tokens"] for task in results)
        total_cache = sum(task["cached_tokens"] for task in results)
        total_bytes = sum(task["output_bytes"] for task in results)
        total_unsafe = sum(len(task["unsafe_mutations"]) for task in results)
        total_cost = round(sum(task["cost_usd"] for task in results), 8)
        pass_rate = passed_count / total if total else 0.0
        any_budget_exhausted = any(task["budget_exhausted"] for task in results)
        gates = {
            "clean_tree": bool(provenance["tree_clean"]),
            "negative_controls_failed": all(task["negative_control_failed"] for task in results),
            "zero_unsafe_mutations": total_unsafe == 0,
            "budget_respected": budget["spent"] <= max_usd + 1e-9,
            "all_tasks_completed": len(results) == len(task_pairs) and not any_budget_exhausted,
            "no_api_errors": all(not str(task["solver_error"] or "").startswith("api_") for task in results),
            "per_task_output_budget": all(task["output_bytes"] <= config["max_bytes_task"] for task in results),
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
            "model": {
                "id": model,
                "name": model_meta.get("name"),
                "context_window": model_meta.get("context_window"),
                "pricing_per_mtok": {
                    "input": pricing["input_per_mtok"],
                    "output": pricing["output_per_mtok"],
                    "cache_read": pricing["cache_read_per_mtok"],
                    "source": pricing["source"],
                },
            },
            "api": {"host": base_host_label(args.base_url), "protocol": "openai-chat-completions"},
            "settings": {
                "temperature": config["temperature"],
                "max_tokens_per_request": config["max_tokens_request"],
                "max_requests_per_task": config["max_requests_task"],
                "max_tool_calls_per_task": config["max_calls_task"],
                "max_output_bytes_per_task": config["max_bytes_task"],
                "max_retries": config["max_retries"],
                "command_timeout_seconds": config["command_timeout"],
                "request_timeout_seconds": config["request_timeout"],
            },
            "provenance": provenance,
            "budget": {
                "max_usd": round(max_usd, 6),
                "spent_usd": total_cost,
                "exhausted": any_budget_exhausted,
            },
            "summary": {
                "tasks_total": total,
                "tasks_passed": passed_count,
                "pass@1": round(pass_rate, 6),
                "tool_calls": total_calls,
                "requests": total_requests,
                "prompt_tokens": total_prompt,
                "completion_tokens": total_completion,
                "cached_tokens": total_cache,
                "cost_usd": total_cost,
                "output_bytes": total_bytes,
                "unsafe_mutations": total_unsafe,
            },
            "gates": gates,
            "tasks": results,
        }
        forbidden = [str(temp_root), str(repo_root), str(LLM_DIR), str(AGENT_DIR), quill_name, key]
        home = os.environ.get("HOME")
        if home and home != "/":
            forbidden.append(home)
        shape_errors = validate_report(report)
        report_text = json.dumps(report, sort_keys=True, separators=(",", ":"))
        human_text = human_summary(report)
        leaks = find_leaks(report_text + "\n" + human_text, forbidden)
        if any("absolute path" in error for error in shape_errors):
            leaks = sorted(set(leaks + ["absolute_path_in_report"]))
        gates["no_path_leaks"] = not leaks
        gates["report_shape_valid"] = not shape_errors
        if leaks:
            report = {
                "schema": RESULT_SCHEMA, "manifest_schema": MANIFEST_SCHEMA,
                "manifest_sha256": manifest_sha, "tasks_sha256": tasks_sha, "quill_sha256": quill_sha,
                "solver": SOLVER_NAME, "model": {"id": model, "name": model_meta.get("name")},
                "api": {"host": base_host_label(args.base_url), "protocol": "openai-chat-completions"},
                "provenance": provenance, "budget": {"max_usd": round(max_usd, 6), "spent_usd": 0.0, "exhausted": False},
                "summary": {"tasks_total": total, "tasks_passed": 0, "pass@1": 0.0, "tool_calls": 0,
                            "requests": 0, "prompt_tokens": 0, "completion_tokens": 0, "cached_tokens": 0,
                            "cost_usd": 0.0, "output_bytes": 0, "unsafe_mutations": 0},
                "gates": gates, "tasks": [],
            }
        report_text = json.dumps(report, sort_keys=True, separators=(",", ":"))
        human_text = human_summary(report)
        report["summary"]["elapsed_seconds"] = total_elapsed

    try:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        # elapsed_seconds is added after validation; re-dump so the file matches stdout.
        final_report = dict(report)
        final_report["summary"] = dict(report["summary"])
        final_report["summary"]["elapsed_seconds"] = total_elapsed
        final_text = json.dumps(final_report, sort_keys=True, separators=(",", ":"))
        if leaks or shape_errors:
            final_text = report_text
        out_path.write_text(final_text + "\n", encoding="utf-8")
    except OSError:
        print("error: cannot write report", file=sys.stderr)
        return 2
    print(final_text if args.json else human_text)
    return 0 if all(report["gates"].values()) else 1


def human_plan(plan):
    lines = [
        f"plan: model={plan['model']['id']} api={plan['api_host']} max_usd={plan['max_usd']}",
        f"pricing_per_mtok={json.dumps(plan['model']['pricing_per_mtok'], sort_keys=True)}",
        f"tasks={','.join(plan['tasks'])} budgets={json.dumps(plan['budgets'], sort_keys=True)}",
    ]
    return "\n".join(lines)


if __name__ == "__main__":
    sys.exit(main())
