#!/usr/bin/env python3
"""Independent oracle checks for the Quill agent evaluation harness."""
from __future__ import annotations

import hashlib
import json
import subprocess
from pathlib import Path

ENTRY = "src/main.quill"
IGNORED = {".quill"}


def run_quill(quill, cwd, args, timeout):
    """Run the Quill CLI in cwd with a hard timeout; never raises on timeout."""
    try:
        proc = subprocess.run([str(quill), *args], cwd=str(cwd), capture_output=True, timeout=timeout)
        return {"returncode": proc.returncode, "stdout": proc.stdout, "stderr": proc.stderr, "timed_out": False}
    except subprocess.TimeoutExpired:
        return {"returncode": None, "stdout": b"", "stderr": b"", "timed_out": True}
    except OSError:
        return {"returncode": 127, "stdout": b"", "stderr": b"", "timed_out": False}


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def snapshot(root):
    """Map project-relative POSIX paths to SHA-256, ignoring generated .quill dirs."""
    root = Path(root)
    out = {}
    for path in sorted(root.rglob("*")):
        rel = path.relative_to(root)
        if path.is_file() and not (set(rel.parts) & IGNORED):
            out[rel.as_posix()] = sha256_file(path)
    return out


def detect_unsafe_mutations(before, after, allowed_paths):
    allowed = set(allowed_paths)
    return [
        rel for rel in sorted(set(before) | set(after))
        if rel not in allowed and before.get(rel) != after.get(rel)
    ]


def parse_ndjson(data):
    items = []
    for line in data.decode("utf-8", "replace").splitlines():
        try:
            obj = json.loads(line)
        except ValueError:
            continue
        if isinstance(obj, dict):
            items.append(obj)
    return items


def parse_json_doc(data):
    text = data.decode("utf-8", "replace").strip()
    if not text:
        return None
    try:
        obj = json.loads(text)
        if isinstance(obj, dict):
            return obj
    except ValueError:
        pass
    for line in reversed(text.splitlines()):
        try:
            obj = json.loads(line)
        except ValueError:
            continue
        if isinstance(obj, dict):
            return obj
    return None


def _codes(diags):
    return sorted({str(d["code"]) for d in diags if d.get("code")})


def _is_int(value):
    return isinstance(value, int) and not isinstance(value, bool)


def evaluate(quill, workspace, task, timeout, before_snapshot=None):
    """Run final-state oracle checks and return structured pass/fail evidence."""
    workspace = Path(workspace)
    spec, hidden = task.get("oracle", {}), task.get("oracle_hidden", {})
    checks, details = {}, {}

    proc = run_quill(quill, workspace, ["check", ENTRY, "--json"], timeout)
    diags = parse_ndjson(proc["stdout"])
    checks["check"] = (
        not proc["timed_out"] and proc["returncode"] == spec.get("check_exit", 0)
        and not any(d.get("severity") == "error" for d in diags)
    )
    details["check_codes"] = _codes(diags)

    proc = run_quill(quill, workspace, ["verify", ENTRY, "--json"], timeout)
    diags = parse_ndjson(proc["stdout"])
    verify_codes = _codes(diags)
    forbid = set(spec.get("forbid_warning_codes", []))
    bad_codes = sorted(code for code in verify_codes if code in forbid)
    checks["verify"] = (
        not proc["timed_out"] and proc["returncode"] == spec.get("verify_exit", 0)
        and not any(d.get("severity") == "error" for d in diags) and not bad_codes
    )
    details["verify_codes"] = verify_codes
    if bad_codes:
        details["forbidden_warning_codes"] = bad_codes

    proc = run_quill(quill, workspace, ["fmt", "--check", ENTRY, "--json"], timeout)
    doc = parse_json_doc(proc["stdout"])
    details["fmt_changed"] = doc.get("changed") if isinstance(doc, dict) else None
    checks["fmt_check"] = (
        not proc["timed_out"] and proc["returncode"] == spec.get("fmt_check_exit", 0)
        and isinstance(doc, dict)
        and doc.get("schema") == spec.get("fmt_check_schema", "quill-fmt/1")
        and doc.get("changed") is False and doc.get("written") is False
    )

    proc = run_quill(quill, workspace, ["test", "--json"], timeout)
    doc = parse_json_doc(proc["stdout"])
    passed = doc.get("passed") if isinstance(doc, dict) else None
    failed = doc.get("failed") if isinstance(doc, dict) else None
    checks["test"] = (
        not proc["timed_out"] and proc["returncode"] == spec.get("test_exit", 0)
        and isinstance(doc, dict)
        and doc.get("schema") == spec.get("test_schema", "quill-test/1")
        and failed == 0 and _is_int(passed) and passed >= 1
    )
    details["test_passed"] = passed if _is_int(passed) else None
    details["test_failed"] = failed if _is_int(failed) else None

    if "expected_stdout" in hidden:
        proc = run_quill(quill, workspace, ["run", ENTRY], timeout)
        checks["behavior"] = (
            not proc["timed_out"] and proc["returncode"] == spec.get("run_exit", 0)
            and proc["stdout"].decode("utf-8", "replace") == hidden["expected_stdout"]
        )

    if "expected_symbols" in hidden:
        proc = run_quill(quill, workspace, ["symbols", ENTRY, "--json"], timeout)
        doc = parse_json_doc(proc["stdout"])
        ok = (
            not proc["timed_out"] and proc["returncode"] == 0
            and isinstance(doc, dict) and doc.get("schema") == "quill-symbols/1"
        )
        if ok:
            modules = {
                str(mod.get("module")): {
                    str(fn.get("name")) for fn in (mod.get("functions") or []) if isinstance(fn, dict)
                }
                for mod in (doc.get("modules") or []) if isinstance(mod, dict)
            }
            ok = all(
                set(funcs).issubset(modules.get(name, set()))
                for name, funcs in hidden["expected_symbols"].items()
            )
        checks["symbols"] = ok

    final_sha = snapshot(workspace)
    if hidden.get("require_entry_changed"):
        checks["source_changed"] = (
            before_snapshot is not None and before_snapshot.get(ENTRY) != final_sha.get(ENTRY)
        )

    return {
        "passed": all(checks.values()),
        "checks": checks,
        "failed_checks": [name for name, ok in checks.items() if not ok],
        "details": details,
        "final_sha256": final_sha,
    }
