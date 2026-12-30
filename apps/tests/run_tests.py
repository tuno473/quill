#!/usr/bin/env python3
"""Shared functional tests for the Quill/C/Rust/Go applications.

Each test runs the same input against all implementations and compares
observable behavior (exit codes, stdout, JSON semantics, HTTP responses).
Usage: python3 apps/tests/run_tests.py [impl ...]   (impl: quill, c, rust, go)
"""
import concurrent.futures
import json
import os
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BINS = {
    "quill": {
        "cli": ROOT / "notes_cli/.quill/cli",
        "processor": ROOT / "json_processor/.quill/processor",
        "server": ROOT / "http_server/.quill/server",
    },
    "c": {
        "cli": ROOT / "notes_cli/tasks",
        "processor": ROOT / "json_processor/processor",
        "server": ROOT / "http_server/server",
    },
    "rust": {
        "cli": ROOT / "notes_cli/tasks_rs",
        "processor": ROOT / "json_processor/processor_rs",
        "server": ROOT / "http_server/server_rs",
    },
    "go": {
        "cli": ROOT / "notes_cli/tasks_go",
        "processor": ROOT / "json_processor/processor_go",
        "server": ROOT / "http_server/server_go",
    },
}


class Report:
    def __init__(self):
        self.total = 0
        self.failures = []

    def check(self, impl, name, cond, detail=""):
        self.total += 1
        if not cond:
            self.failures.append((impl, name, detail))
            print(f"  FAIL [{impl}] {name}: {detail}")
            return False
        return True


def clean_env(extra=None):
    e = {k: v for k, v in os.environ.items() if k != "TASKS_CONFIG"}
    e["LC_ALL"] = "C.UTF-8"
    if extra:
        e.update(extra)
    return e


def run_args(binp, args, cwd=None, env_extra=None, timeout=25):
    return subprocess.run(
        [str(binp)] + list(args),
        cwd=str(cwd) if cwd is not None else None,
        env=clean_env(env_extra),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        stdin=subprocess.DEVNULL,
    )


def task(tid, title="t", priority=2, done=False, tag=""):
    return {"id": tid, "title": title, "priority": priority, "done": done, "tag": tag}


# ---------------------------------------------------------------------------
# CLI tests
# ---------------------------------------------------------------------------

def test_cli(impl, binp, rep):
    def ck(name, cond, detail=""):
        return rep.check(impl, "cli:" + name, cond, detail)

    def run(cwd, args, env_extra=None):
        return run_args(binp, args, cwd=cwd, env_extra=env_extra)

    def expect(r, rc, out=None, name="", cwd_label=""):
        ok = r.returncode == rc
        if rc == 0:
            ok = ok and r.stderr == ""
            if out is not None:
                ok = ok and r.stdout == out
        else:
            ok = ok and r.stderr.startswith("error:")
        ck(
            name or f"case {cwd_label}",
            ok,
            f"expected rc={rc} out={out!r}; got rc={r.returncode} out={r.stdout!r} err={r.stderr!r}",
        )
        return r

    with tempfile.TemporaryDirectory(prefix="quill_cli_") as td:
        T = Path(td)

        # --- empty state ---
        d = T / "empty"
        d.mkdir()
        expect(run(d, ["list"]), 0, "", "empty list")
        expect(run(d, ["list", "--json"]), 0, "[]\n", "empty list --json")
        expect(run(d, ["list", "--pending"]), 0, "", "empty list --pending")
        expect(run(d, ["stats"]), 0, "total=0 pending=0 done=0 p1=0 p2=0 p3=0 p4=0 p5=0\n", "empty stats")
        expect(run(d, ["validate"]), 2, name="validate missing file rc2")
        expect(run(d, ["export", "out.json"]), 2, name="export missing file rc2")
        expect(run(d, ["done", "1"]), 4, name="done on missing file rc4")
        expect(run(d, ["remove", "1"]), 4, name="remove on missing file rc4")
        ck("empty commands do not create data file", not (d / "tasks.json").exists())
        ck("failed export does not create output", not (d / "out.json").exists())

        # --- add flow ---
        d = T / "addflow"
        d.mkdir()
        expect(run(d, ["add", "write docs", "--priority", "3", "--tag", "work"]), 0, "added 1\n", "add 1")
        expect(run(d, ["add", "buy milk"]), 0, "added 2\n", "add 2 default")
        expect(run(d, ["add", "--priority", "1", "--tag", "dev", "fix bug"]), 0, "added 3\n", "add options before title")
        expect(run(d, ["add", "unicode ñandú 😀"]), 0, "added 4\n", "add unicode")
        expect(
            run(d, ["list"]),
            0,
            "#1 [ ] p3 work write docs\n"
            "#2 [ ] p2 - buy milk\n"
            "#3 [ ] p1 dev fix bug\n"
            "#4 [ ] p2 - unicode ñandú 😀\n",
            "list format",
        )
        expect(
            run(d, ["list", "--pending"]),
            0,
            "#1 [ ] p3 work write docs\n"
            "#2 [ ] p2 - buy milk\n"
            "#3 [ ] p1 dev fix bug\n"
            "#4 [ ] p2 - unicode ñandú 😀\n",
            "list pending",
        )
        r = run(d, ["list", "--json"])
        ck("list --json rc/out", r.returncode == 0 and r.stderr == "", f"rc={r.returncode} err={r.stderr!r}")
        try:
            lj = json.loads(r.stdout)
        except Exception as e:
            lj = f"parse-error {e}"
        ck(
            "list --json semantic",
            lj == [
                task(1, "write docs", 3, False, "work"),
                task(2, "buy milk"),
                task(3, "fix bug", 1, False, "dev"),
                task(4, "unicode ñandú 😀"),
            ],
            f"got {lj!r}",
        )
        ck("list --json single line", r.stdout.endswith("\n") and r.stdout.count("\n") == 1, f"out={r.stdout!r}")
        try:
            data = json.loads((d / "tasks.json").read_text(encoding="utf-8"))
        except Exception as e:
            data = f"parse-error {e}"
        ck(
            "saved compact data semantic",
            data
            == [
                task(1, "write docs", 3, False, "work"),
                task(2, "buy milk"),
                task(3, "fix bug", 1, False, "dev"),
                task(4, "unicode ñandú 😀"),
            ],
            f"got {data!r}",
        )
        expect(
            run(d, ["stats"]),
            0,
            "total=4 pending=4 done=0 p1=1 p2=2 p3=1 p4=0 p5=0\n",
            "stats after adds",
        )

        # --- add validation ---
        d = T / "addval"
        d.mkdir()
        for args, nm in [
            (["add"], "add missing title"),
            (["add", ""], "add empty title"),
            (["add", "x", "--priority", "0"], "add priority 0"),
            (["add", "x", "--priority", "6"], "add priority 6"),
            (["add", "x", "--priority", "abc"], "add priority nonnumeric"),
            (["add", "x", "--priority"], "add priority missing value"),
            (["add", "x", "--priority", "2.5"], "add priority float"),
            (["add", "x", "--tag"], "add tag missing value"),
            (["add", "x", "--bogus"], "add unknown option"),
            (["add", "x", "y"], "add extra title"),
        ]:
            expect(run(d, args), 1, name=nm)
        ck("failed adds leave no data file", not (d / "tasks.json").exists())
        expect(run(d, ["add", "a" * 80]), 0, "added 1\n", "title 80 bytes accepted")
        expect(run(d, ["add", "a" * 81]), 1, name="title 81 bytes rejected")
        # UTF-8 title length is in bytes: 40 x 'é' = 80 bytes, 41 x 'é' = 82 bytes.
        expect(run(d, ["add", "é" * 40]), 0, "added 2\n", "title 80 UTF-8 bytes accepted")
        expect(run(d, ["add", "é" * 41]), 1, name="title 82 UTF-8 bytes rejected")
        expect(run(d, ["add", "t", "--tag", "a", "--tag", "b"]), 0, "added 3\n", "add repeated tag")
        r = run(d, ["list", "--json"])
        try:
            lj = json.loads(r.stdout)
        except Exception:
            lj = []
        ck("repeated tag last wins", len(lj) == 3 and lj[2]["tag"] == "b", f"got {lj!r}")
        expect(run(d, ["add", "x", "--priority", "5"]), 0, "added 4\n", "priority 5 accepted")

        # --- done / remove / pending ---
        d = T / "doneremove"
        d.mkdir()
        for t in [("a", "2", "x"), ("b", "1", ""), ("c", "1", "y")]:
            expect(run(d, ["add", t[0], "--priority", t[1], "--tag", t[2]]), 0, name=f"setup add {t[0]}")
        expect(run(d, ["done", "1"]), 0, "done 1\n", "done 1")
        expect(run(d, ["done", "1"]), 0, "already done 1\n", "done 1 again")
        expect(run(d, ["list", "--pending"]), 0, "#2 [ ] p1 - b\n#3 [ ] p1 y c\n", "list pending after done")
        expect(run(d, ["list"]), 0, "#1 [x] p2 x a\n#2 [ ] p1 - b\n#3 [ ] p1 y c\n", "list after done")
        expect(run(d, ["stats"]), 0, "total=3 pending=2 done=1 p1=2 p2=1 p3=0 p4=0 p5=0\n", "stats after done")
        expect(run(d, ["done", "99"]), 4, name="done missing id rc4")
        expect(run(d, ["done", "abc"]), 1, name="done nonnumeric id rc1")
        expect(run(d, ["done", "0"]), 1, name="done id 0 rc1")
        expect(run(d, ["done", "-1"]), 1, name="done negative id rc1")
        expect(run(d, ["done"]), 1, name="done no id rc1")
        expect(run(d, ["done", "1", "2"]), 1, name="done extra arg rc1")
        expect(run(d, ["remove", "2"]), 0, "removed 2\n", "remove 2")
        expect(run(d, ["remove", "2"]), 4, name="remove missing rc4")
        expect(run(d, ["remove", "abc"]), 1, name="remove nonnumeric rc1")
        expect(run(d, ["remove", "0"]), 1, name="remove id 0 rc1")
        expect(run(d, ["remove"]), 1, name="remove no id rc1")
        expect(run(d, ["remove", "1", "3"]), 1, name="remove extra arg rc1")
        expect(run(d, ["list"]), 0, "#1 [x] p2 x a\n#3 [ ] p1 y c\n", "list after remove")
        expect(run(d, ["validate"]), 0, "ok\n", "validate after modifications")
        r = run(d, ["list", "--json"])
        try:
            lj = json.loads(r.stdout)
        except Exception:
            lj = []
        ck("list --json after done/remove", lj == [task(1, "a", 2, True, "x"), task(3, "c", 1, False, "y")], f"got {lj!r}")

        # --- validate: good inputs and every invalid shape ---
        d = T / "validate"
        d.mkdir()
        good = [task(1, "a", 1, False, ""), task(2, "b", 5, True, "tag")]
        cases_good = {
            "compact": json.dumps(good, separators=(",", ":")),
            "pretty": json.dumps(good, indent=2),
            "whitespace": "\n\t  " + json.dumps(good) + "  \n",
            "unicode": json.dumps([task(7, "ñandú 😀", 3, False, "é")], ensure_ascii=False),
            "extra fields": json.dumps([{**task(1, "a"), "extra": 123, "other": [1, 2]}]),
        }
        for nm, text in cases_good.items():
            p = d / f"good_{nm.replace(' ', '_')}.json"
            p.write_text(text, encoding="utf-8")
            expect(run(d, ["--file", p.name, "validate"]), 0, "ok\n", f"validate good {nm}")

        def full():
            return task(1, "a", 2, False, "t")

        bad_cases = {
            "empty file": "",
            "bad json": "{bad",
            "trailing junk": json.dumps([full()]) + " x",
            "root object": "{}",
            "root null": "null",
            "root string": '"x"',
            "root number": "5",
            "task not object": "[1]",
            "task null": "[null]",
            "missing id": json.dumps([{k: v for k, v in full().items() if k != "id"}]),
            "missing title": json.dumps([{k: v for k, v in full().items() if k != "title"}]),
            "missing priority": json.dumps([{k: v for k, v in full().items() if k != "priority"}]),
            "missing done": json.dumps([{k: v for k, v in full().items() if k != "done"}]),
            "missing tag": json.dumps([{k: v for k, v in full().items() if k != "tag"}]),
            "id string": json.dumps([{**full(), "id": "1"}]),
            "id float": json.dumps([{**full(), "id": 1.0}]),
            "id zero": json.dumps([{**full(), "id": 0}]),
            "id negative": json.dumps([{**full(), "id": -2}]),
            "title empty": json.dumps([{**full(), "title": ""}]),
            "title int": json.dumps([{**full(), "title": 5}]),
            "priority zero": json.dumps([{**full(), "priority": 0}]),
            "priority six": json.dumps([{**full(), "priority": 6}]),
            "priority float": json.dumps([{**full(), "priority": 2.5}]),
            "priority string": json.dumps([{**full(), "priority": "2"}]),
            "done int": json.dumps([{**full(), "done": 0}]),
            "done string": json.dumps([{**full(), "done": "true"}]),
            "done null": json.dumps([{**full(), "done": None}]),
            "tag int": json.dumps([{**full(), "tag": 5}]),
            "tag null": json.dumps([{**full(), "tag": None}]),
            "duplicate ids": json.dumps([full(), full()]),
            "second task invalid": json.dumps([full(), {**full(), "id": 2, "priority": 9}]),
        }
        for nm, text in bad_cases.items():
            p = d / "bad.json"
            p.write_text(text, encoding="utf-8")
            expect(run(d, ["--file", p.name, "validate"]), 3, name=f"validate invalid: {nm}")
            expect(run(d, ["--file", p.name, "list"]), 3, name=f"list invalid: {nm}")
        p = d / "bad.json"
        expect(run(d, ["--file", str(d), "list"]), 2, name="data path is directory rc2")
        expect(run(d, ["--file", str(d), "validate"]), 2, name="validate data path is directory rc2")
        expect(run(d, ["--file", "nope.json", "add", "x"]), 0, "added 1\n", "add with missing --file creates file")

        # --- sorting on unsorted input ---
        d = T / "unsorted"
        d.mkdir()
        (d / "data.json").write_text(
            json.dumps([task(3, "c", 1, False, "z"), task(1, "a", 2, True, ""), task(2, "b", 5, False, "y")]),
            encoding="utf-8",
        )
        expect(run(d, ["--file", "data.json", "list"]), 0, "#1 [x] p2 - a\n#2 [ ] p5 y b\n#3 [ ] p1 z c\n", "list sorts by id")
        r = run(d, ["--file", "data.json", "list", "--json"])
        try:
            lj = json.loads(r.stdout)
        except Exception:
            lj = []
        ck("list --json sorted by id", [x["id"] for x in lj] == [1, 2, 3], f"got {lj!r}")
        expect(run(d, ["--file", "data.json", "export", "exp.json"]), 0, "exported exp.json\n", "export unsorted")
        try:
            exp = json.loads((d / "exp.json").read_text(encoding="utf-8"))
        except Exception as e:
            exp = f"parse-error {e}"
        ck("export sorted semantic", [x["id"] for x in exp] == [1, 2, 3], f"got {exp!r}")
        expect(run(d, ["--file", "data.json", "add", "d", "--priority", "4"]), 0, "added 4\n", "add unsorted gets max+1")
        r = run(d, ["--file", "data.json", "list", "--json"])
        try:
            lj = json.loads(r.stdout)
        except Exception:
            lj = []
        ck("add unsorted result ids", [x["id"] for x in lj] == [1, 2, 3, 4], f"got {lj!r}")
        expect(
            run(d, ["--file", "data.json", "stats"]),
            0,
            "total=4 pending=3 done=1 p1=1 p2=1 p3=0 p4=1 p5=1\n",
            "stats unsorted",
        )

        # --- id overflow: adding after INT64_MAX must fail cleanly ---
        d = T / "idmax"
        d.mkdir()
        (d / "tasks.json").write_text(json.dumps([task(9223372036854775807, "max")]), encoding="utf-8")
        expect(run(d, ["add", "next"]), 1, name="add after INT64_MAX id rc1")

        # --- export errors and prettiness ---
        d = T / "export"
        d.mkdir()
        (d / "tasks.json").write_text(json.dumps([task(2, "b"), task(1, "a")]), encoding="utf-8")
        expect(run(d, ["export"]), 1, name="export missing arg rc1")
        expect(run(d, ["export", "a", "b"]), 1, name="export extra arg rc1")
        expect(run(d, ["export", "out.json"]), 0, "exported out.json\n", "export ok")
        text = (d / "out.json").read_text(encoding="utf-8")
        ck("export pretty contains newlines/indent", "\n" in text and "  " in text, f"got {text!r}")
        try:
            exp = json.loads(text)
        except Exception as e:
            exp = f"parse-error {e}"
        ck("export semantic", exp == [task(1, "a"), task(2, "b")], f"got {exp!r}")
        expect(run(d, ["export", "/nonexistent_dir_quill_test/out.json"]), 2, name="export to missing dir rc2")
        expect(run(d, ["export", str(d)]), 2, name="export to directory rc2")
        expect(run(d, ["validate", "extra"]), 1, name="validate extra arg rc1")
        expect(run(d, ["stats", "extra"]), 1, name="stats extra arg rc1")

        # --- atomic persistence: replace via temp file, preserve mode, no orphans ---
        d = T / "atomic"
        d.mkdir()
        expect(run(d, ["add", "one"]), 0, "added 1\n", "atomic add 1")
        dataf = d / "tasks.json"
        st1 = dataf.stat()
        os.chmod(dataf, 0o640)
        expect(run(d, ["add", "two"]), 0, "added 2\n", "atomic add 2")
        st2 = dataf.stat()
        ck("save replaces file atomically (inode changes)", st2.st_ino != st1.st_ino, f"ino {st1.st_ino} -> {st2.st_ino}")
        ck("save preserves file mode", stat.S_IMODE(st2.st_mode) == 0o640, f"mode={oct(stat.S_IMODE(st2.st_mode))}")
        expect(run(d, ["export", "out.json"]), 0, "exported out.json\n", "atomic export 1")
        outf = d / "out.json"
        so1 = outf.stat()
        os.chmod(outf, 0o640)
        expect(run(d, ["export", "out.json"]), 0, "exported out.json\n", "atomic export 2")
        so2 = outf.stat()
        ck("export replaces file atomically (inode changes)", so2.st_ino != so1.st_ino, f"ino {so1.st_ino} -> {so2.st_ino}")
        ck("export preserves file mode", stat.S_IMODE(so2.st_mode) == 0o640, f"mode={oct(stat.S_IMODE(so2.st_mode))}")
        outdir = d / "outdir"
        outdir.mkdir()
        expect(run(d, ["export", str(outdir)]), 2, name="export to directory inside tree rc2")
        ck("export to directory leaves directory intact", outdir.is_dir() and not any(outdir.iterdir()), "directory modified")
        left = [x.name for x in d.iterdir() if ".tmp." in x.name]
        ck("no temp files left after export failures", not left, f"left={left!r}")

        # --- global options / usage errors ---
        d = T / "usage"
        d.mkdir()
        for args, nm in [
            ([], "no args"),
            (["bogus"], "unknown command"),
            (["--bogus"], "unknown global option"),
            (["--bogus", "list"], "unknown global option before command"),
            (["--file"], "missing value for --file"),
            (["--config"], "missing value for --config"),
            (["--file", "x.json"], "only global option no command"),
            (["list", "--file", "x.json"], "global option after command"),
            (["list", "--nope"], "list unknown modifier"),
            (["add", "x", "extra"], "add extra positional"),
        ]:
            expect(run(d, args), 1, name=f"usage: {nm}")

        # --- config precedence and validation ---
        d = T / "config1"
        d.mkdir()
        (d / "cfg.json").write_text(json.dumps({"file": "alt.json", "default_priority": 5, "max_title": 10}), encoding="utf-8")
        expect(run(d, ["--config", "cfg.json", "add", "short"]), 0, "added 1\n", "config add short")
        ck("config file alt.json created", (d / "alt.json").exists() and not (d / "tasks.json").exists())
        try:
            alt = json.loads((d / "alt.json").read_text(encoding="utf-8"))
        except Exception as e:
            alt = f"parse-error {e}"
        ck("config default_priority applied", alt == [task(1, "short", 5)], f"got {alt!r}")
        expect(run(d, ["--config", "cfg.json", "add", "this-is-long"]), 1, name="config max_title applied")
        expect(run(d, ["--config", "cfg.json", "--file", "override.json", "add", "x"]), 0, "added 1\n", "--file overrides config file")
        ck("override file created", (d / "override.json").exists())
        expect(run(d, ["--config", "cfg.json", "list"]), 0, "#1 [ ] p5 - short\n", "config list via alt file")
        expect(run(d, ["--config", "cfg.json", "--file", "override.json", "list"]), 0, "#1 [ ] p5 - x\n", "--file list")

        # env TASKS_CONFIG
        d = T / "config2"
        d.mkdir()
        (d / "envcfg.json").write_text(json.dumps({"file": "envfile.json", "default_priority": 4}), encoding="utf-8")
        expect(run(d, ["add", "a"], env_extra={"TASKS_CONFIG": "envcfg.json"}), 0, "added 1\n", "env config add")
        ck("env config file created", (d / "envfile.json").exists() and not (d / "tasks.json").exists())
        try:
            ef = json.loads((d / "envfile.json").read_text(encoding="utf-8"))
        except Exception:
            ef = None
        ck("env config priority applied", ef == [task(1, "a", 4)], f"got {ef!r}")
        expect(run(d, ["list"], env_extra={"TASKS_CONFIG": "envcfg.json"}), 0, "#1 [ ] p4 - a\n", "env config list")
        expect(run(d, ["add", "b"], env_extra={"TASKS_CONFIG": "missing.json"}), 3, name="env config missing rc3")
        expect(run(d, ["add", "b"]), 0, "added 1\n", "no env uses defaults")
        ck("default file created without env", (d / "tasks.json").exists())

        # default ./tasks.config.json, precedence over default, env over default, --config over env
        d = T / "config3"
        d.mkdir()
        (d / "tasks.config.json").write_text(json.dumps({"file": "deffile.json", "default_priority": 1}), encoding="utf-8")
        expect(run(d, ["add", "d"]), 0, "added 1\n", "default config file auto-applied")
        ck("default config file path used", (d / "deffile.json").exists())
        try:
            df = json.loads((d / "deffile.json").read_text(encoding="utf-8"))
        except Exception:
            df = None
        ck("default config priority applied", df == [task(1, "d", 1)], f"got {df!r}")
        expect(run(d, ["add", "e"], env_extra={"TASKS_CONFIG": ""}), 0, "added 2\n", "empty env falls back to default config file")
        try:
            df = json.loads((d / "deffile.json").read_text(encoding="utf-8"))
        except Exception:
            df = None
        ck("empty env uses default config file", df is not None and len(df) == 2 and df[1]["priority"] == 1, f"got {df!r}")
        (d / "env2.json").write_text(json.dumps({"file": "envfile2.json", "default_priority": 6 if False else 3}), encoding="utf-8")
        expect(run(d, ["add", "f"], env_extra={"TASKS_CONFIG": "env2.json"}), 0, "added 1\n", "env overrides default config file")
        ck("env config file wins", (d / "envfile2.json").exists())
        (d / "explicit.json").write_text(json.dumps({"file": "explfile.json", "default_priority": 5}), encoding="utf-8")
        expect(run(d, ["--config", "explicit.json", "add", "g"], env_extra={"TASKS_CONFIG": "env2.json"}), 0, "added 1\n", "--config overrides env")
        ck("--config file wins over env", (d / "explfile.json").exists())

        # config errors
        d = T / "configbad"
        d.mkdir()
        (d / "cfgdir").mkdir()
        bad_configs = {
            "missing": None,
            "bad json": "{bad",
            "root array": "[]",
            "root string": '"x"',
            "file int": json.dumps({"file": 5}),
            "file empty": json.dumps({"file": ""}),
            "priority zero": json.dumps({"default_priority": 0}),
            "priority six": json.dumps({"default_priority": 6}),
            "priority string": json.dumps({"default_priority": "2"}),
            "priority float": json.dumps({"default_priority": 2.5}),
            "max_title zero": json.dumps({"max_title": 0}),
            "max_title 501": json.dumps({"max_title": 501}),
            "max_title string": json.dumps({"max_title": "80"}),
            "max_title float": json.dumps({"max_title": 80.5}),
        }
        for nm, text in bad_configs.items():
            p = d / "badcfg.json"
            if text is None:
                if p.exists():
                    p.unlink()
            else:
                p.write_text(text, encoding="utf-8")
            expect(run(d, ["--config", "badcfg.json", "list"]), 3, name=f"config invalid: {nm}")
        expect(run(d, ["--config", str(d / "cfgdir"), "list"]), 3, name="config path is directory rc3")
        expect(run(d, ["--config", "missing.json", "--file", "x.json", "list"]), 3, name="missing config with --file rc3")
        expect(run(d, ["--config", "missing.json", "bogus"], env_extra=None), 3, name="missing config before unknown command rc3")
        (d / "okcfg.json").write_text(json.dumps({"file": "okfile.json", "unknown_key": True}), encoding="utf-8")
        expect(run(d, ["--config", "okcfg.json", "list"]), 0, "", "config unknown keys ignored")
        ck("config okfile absent on list", not (d / "okfile.json").exists())


# ---------------------------------------------------------------------------
# JSON processor tests
# ---------------------------------------------------------------------------

def test_processor(impl, binp, rep):
    def ck(name, cond, detail=""):
        return rep.check(impl, "json:" + name, cond, detail)

    sample = [
        {"id": 1, "name": "  Alpha  ", "group": " core ", "score": 50, "tags": [" UI ", "Backend"]},
        {"id": 2, "name": " beta", "group": "core", "score": 80, "tags": []},
        {"id": 3, "name": "Gamma", "group": "ui", "score": 49, "tags": [" x "]},
        {"id": 4, "name": "Delta", "group": "UI", "score": 100, "tags": ["  q", " R "]},
    ]
    expected_default = {
        "total": 4,
        "kept": 3,
        "sum_score": 460,
        "groups": {
            "CORE": {"count": 2, "sum_score": 260, "max_score": 160},
            "UI": {"count": 1, "sum_score": 200, "max_score": 200},
        },
        "items": [
            {"id": 1, "name": "alpha", "group": "CORE", "score": 100, "tags": ["ui", "backend"], "tag_count": 2},
            {"id": 2, "name": "beta", "group": "CORE", "score": 160, "tags": [], "tag_count": 0},
            {"id": 4, "name": "delta", "group": "UI", "score": 200, "tags": ["q", "r"], "tag_count": 2},
        ],
    }
    expected_all = {
        "total": 4,
        "kept": 4,
        "sum_score": 558,
        "groups": {
            "CORE": {"count": 2, "sum_score": 260, "max_score": 160},
            "UI": {"count": 2, "sum_score": 298, "max_score": 200},
        },
        "items": [
            {"id": 1, "name": "alpha", "group": "CORE", "score": 100, "tags": ["ui", "backend"], "tag_count": 2},
            {"id": 2, "name": "beta", "group": "CORE", "score": 160, "tags": [], "tag_count": 0},
            {"id": 3, "name": "gamma", "group": "UI", "score": 98, "tags": ["x"], "tag_count": 1},
            {"id": 4, "name": "delta", "group": "UI", "score": 200, "tags": ["q", "r"], "tag_count": 2},
        ],
    }
    expected_none = {"total": 4, "kept": 0, "sum_score": 0, "groups": {}, "items": []}

    with tempfile.TemporaryDirectory(prefix="quill_json_") as td:
        T = Path(td)
        (T / "in.json").write_text(json.dumps(sample), encoding="utf-8")

        def run_case(args, name):
            out = T / f"out_{name}.json"
            r = run_args(binp, args)
            return r, out

        r = run_args(binp, [T / "in.json", T / "out_default.json"])
        ck("default rc0/stderr", r.returncode == 0 and r.stderr == "", f"rc={r.returncode} err={r.stderr!r}")
        ck("default stdout", r.stdout == "total=4 kept=3 sum=460\n", f"got {r.stdout!r}")
        try:
            out = json.loads((T / "out_default.json").read_text(encoding="utf-8"))
        except Exception as e:
            out = f"parse-error {e}"
        ck("default output semantic", out == expected_default, f"got {out!r}")

        r = run_args(binp, [T / "in.json", T / "out_all.json", "-100"])
        ck("min -100 rc/stdout", r.returncode == 0 and r.stdout == "total=4 kept=4 sum=558\n", f"rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")
        try:
            out = json.loads((T / "out_all.json").read_text(encoding="utf-8"))
        except Exception as e:
            out = f"parse-error {e}"
        ck("min -100 output semantic", out == expected_all, f"got {out!r}")

        r = run_args(binp, [T / "in.json", T / "out_none.json", "1000"])
        ck("min 1000 rc/stdout", r.returncode == 0 and r.stdout == "total=4 kept=0 sum=0\n", f"rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")
        try:
            out = json.loads((T / "out_none.json").read_text(encoding="utf-8"))
        except Exception as e:
            out = f"parse-error {e}"
        ck("min 1000 output semantic", out == expected_none, f"got {out!r}")

        # Empty input array.
        (T / "empty.json").write_text("[]", encoding="utf-8")
        r = run_args(binp, [T / "empty.json", T / "out_empty.json"])
        ck("empty array rc/stdout", r.returncode == 0 and r.stdout == "total=0 kept=0 sum=0\n", f"rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")
        try:
            out = json.loads((T / "out_empty.json").read_text(encoding="utf-8"))
        except Exception as e:
            out = f"parse-error {e}"
        ck("empty array output", out == {"total": 0, "kept": 0, "sum_score": 0, "groups": {}, "items": []}, f"got {out!r}")

        # Input UTF-8 / escapes.
        (T / "unicode.json").write_text(json.dumps([{"id": 9, "name": "  ÑANDÚ  ", "group": "g", "score": 60, "tags": ["Á"]}], ensure_ascii=False), encoding="utf-8")
        r = run_args(binp, [T / "unicode.json", T / "out_unicode.json"])
        ck("unicode rc0", r.returncode == 0, f"rc={r.returncode} err={r.stderr!r}")
        try:
            out = json.loads((T / "out_unicode.json").read_text(encoding="utf-8"))
        except Exception as e:
            out = f"parse-error {e}"
        # Shared normalization policy: trim only ASCII space/tab/CR/LF and fold
        # only ASCII A-Z/a-z; non-ASCII characters are preserved unchanged.
        ck(
            "unicode case handling (ASCII-only fold)",
            isinstance(out, dict) and len(out.get("items", [])) == 1 and out["items"][0]["name"] == "ÑandÚ" and out["items"][0]["group"] == "G" and out["items"][0]["tags"] == ["Á"],
            f"got {out!r}",
        )

        # Usage errors.
        for args, nm in [
            ([], "no args"),
            ([T / "in.json"], "one arg"),
            ([T / "in.json", T / "o.json", "50", "extra"], "too many args"),
            ([T / "in.json", T / "o.json", "abc"], "nonnumeric min_score"),
            ([T / "in.json", T / "o.json", "12x"], "trailing junk min_score"),
            ([T / "in.json", T / "o.json", ""], "empty min_score"),
        ]:
            r = run_args(binp, args)
            ck(f"usage {nm}", r.returncode == 1 and r.stderr.startswith("error:"), f"rc={r.returncode} err={r.stderr!r}")

        # I/O errors.
        for args, nm in [
            ([T / "missing.json", T / "o_missing.json"], "missing input"),
            ([str(T), T / "o_dir.json"], "input is directory"),
            ([T / "in.json", str(T)], "output is directory"),
            ([T / "in.json", "/nonexistent_dir_quill_test/o.json"], "output dir missing"),
        ]:
            r = run_args(binp, args)
            ck(f"io {nm}", r.returncode == 2 and r.stderr.startswith("error:"), f"rc={r.returncode} err={r.stderr!r}")

        # Atomic output replacement: new inode, preserved mode, no temp orphans.
        out_atomic = T / "out_atomic.json"
        r = run_args(binp, [T / "in.json", out_atomic])
        so1 = out_atomic.stat()
        os.chmod(out_atomic, 0o640)
        r = run_args(binp, [T / "in.json", out_atomic])
        so2 = out_atomic.stat()
        ck("output replaced atomically (inode changes)", r.returncode == 0 and so2.st_ino != so1.st_ino, f"rc={r.returncode} ino {so1.st_ino} -> {so2.st_ino}")
        ck("output preserves file mode", stat.S_IMODE(so2.st_mode) == 0o640, f"mode={oct(stat.S_IMODE(so2.st_mode))}")
        outdir = T / "outdir"
        outdir.mkdir()
        r = run_args(binp, [T / "in.json", outdir])
        ck("output directory failure leaves directory intact", r.returncode == 2 and outdir.is_dir() and not any(outdir.iterdir()), f"rc={r.returncode} err={r.stderr!r}")
        left = [x.name for x in T.iterdir() if ".tmp." in x.name]
        ck("no temp files left in output dir", not left, f"left={left!r}")

        # Invalid JSON / schema errors.
        bad_inputs = {
            "empty file": "",
            "bad json": "{bad",
            "trailing junk": "[] x",
            "truncated array": "[1,]",
            "root object": "{}",
            "root string": '"x"',
            "root number": "5",
            "root null": "null",
            "record number": "[1]",
            "record null": "[null]",
            "missing id": json.dumps([{"name": "a", "group": "g", "score": 60, "tags": []}]),
            "missing name": json.dumps([{"id": 1, "group": "g", "score": 60, "tags": []}]),
            "missing group": json.dumps([{"id": 1, "name": "a", "score": 60, "tags": []}]),
            "missing score": json.dumps([{"id": 1, "name": "a", "group": "g", "tags": []}]),
            "missing tags": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60}]),
            "id string": json.dumps([{"id": "1", "name": "a", "group": "g", "score": 60, "tags": []}]),
            "id float": json.dumps([{"id": 1.0, "name": "a", "group": "g", "score": 60, "tags": []}]),
            "name int": json.dumps([{"id": 1, "name": 2, "group": "g", "score": 60, "tags": []}]),
            "name null": json.dumps([{"id": 1, "name": None, "group": "g", "score": 60, "tags": []}]),
            "group int": json.dumps([{"id": 1, "name": "a", "group": 2, "score": 60, "tags": []}]),
            "score string": json.dumps([{"id": 1, "name": "a", "group": "g", "score": "60", "tags": []}]),
            "score float": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60.0, "tags": []}]),
            "score null": json.dumps([{"id": 1, "name": "a", "group": "g", "score": None, "tags": []}]),
            "tags string": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60, "tags": "x"}]),
            "tags null": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60, "tags": None}]),
            "tags element int": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60, "tags": [1]}]),
            "tags element null": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60, "tags": [None]}]),
            "second record invalid": json.dumps([{"id": 1, "name": "a", "group": "g", "score": 60, "tags": []}, {"id": 2, "name": "b", "group": "g", "score": 60}]),
            "deep nesting 450": "[" * 450 + "]" * 450,
        }
        for nm, text in bad_inputs.items():
            p = T / "bad_in.json"
            p.write_text(text, encoding="utf-8")
            r = run_args(binp, [p, T / "bad_out.json"])
            ck(f"invalid {nm}", r.returncode == 3 and r.stderr.startswith("error:"), f"rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")

        # Integer overflow is rejected cleanly with rc 3 and no output file.
        overflow_cases = {
            "score doubling": [{"id": 1, "name": "a", "group": "g", "score": 9223372036854775807, "tags": []}],
            "sum accumulator": [
                {"id": 1, "name": "a", "group": "g1", "score": 4000000000000000000, "tags": []},
                {"id": 2, "name": "b", "group": "g2", "score": 4000000000000000000, "tags": []},
            ],
        }
        for nm, ovf_recs in overflow_cases.items():
            p = T / "ovf_in.json"
            p.write_text(json.dumps(ovf_recs), encoding="utf-8")
            outp = T / ("ovf_" + nm.replace(" ", "_") + ".json")
            r = run_args(binp, [p, outp])
            ck(
                f"overflow {nm}",
                r.returncode == 3 and r.stderr.startswith("error:") and not outp.exists(),
                f"rc={r.returncode} err={r.stderr!r} out_exists={outp.exists()}",
            )

        # Larger generated input to exercise aggregation (same formula, checked independently).
        recs = []
        exp_kept = 0
        exp_sum = 0
        exp_groups = {}
        for i in range(600):
            score = i % 150
            rec = {"id": i + 1, "name": f"  N{i} ", "group": f"g{i % 4}", "score": score, "tags": [f" T{i} "]}
            recs.append(rec)
            if score >= 50:
                d = score * 2
                exp_kept += 1
                exp_sum += d
                g = f"G{i % 4}"
                agg = exp_groups.setdefault(g, {"count": 0, "sum_score": 0, "max_score": 0})
                agg["count"] += 1
                agg["sum_score"] += d
                agg["max_score"] = max(agg["max_score"], d)
        (T / "many.json").write_text(json.dumps(recs), encoding="utf-8")
        r = run_args(binp, [T / "many.json", T / "out_many.json"])
        ck(
            "600 records rc/stdout",
            r.returncode == 0 and r.stdout == f"total=600 kept={exp_kept} sum={exp_sum}\n",
            f"rc={r.returncode} out={r.stdout!r} err={r.stderr!r}",
        )
        try:
            out = json.loads((T / "out_many.json").read_text(encoding="utf-8"))
        except Exception as e:
            out = f"parse-error {e}"
        ck(
            "600 records output aggregate",
            isinstance(out, dict) and out.get("total") == 600 and out.get("kept") == exp_kept and out.get("sum_score") == exp_sum and out.get("groups") == exp_groups and len(out.get("items", [])) == exp_kept,
            f"got summary { {k: out.get(k) for k in ('total','kept','sum_score')} if isinstance(out, dict) else out }",
        )
        if isinstance(out, dict) and len(out.get("items", [])) == exp_kept:
            # verify first, last, and item order
            expected_ids = [r0["id"] for r0 in recs if r0["score"] >= 50]
            got_ids = [x["id"] for x in out["items"]]
            ck("600 records item order", got_ids == expected_ids, f"len got={len(got_ids)} exp={len(expected_ids)}")


# ---------------------------------------------------------------------------
# HTTP server tests
# ---------------------------------------------------------------------------

def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def start_server(binp, port):
    proc = subprocess.Popen(
        [str(binp), str(port)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
    )
    deadline = time.time() + 5.0
    while time.time() < deadline:
        if proc.poll() is not None:
            err = proc.stderr.read().decode("utf-8", "replace") if proc.stderr else ""
            raise RuntimeError(f"server exited early rc={proc.returncode}: {err!r}")
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=0.2)
            s.close()
            return proc
        except OSError:
            time.sleep(0.02)
    proc.terminate()
    raise RuntimeError("server did not start listening")


def raw_request(port, data, timeout=3.0, shutdown_write=False):
    s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
    s.settimeout(timeout)
    if shutdown_write:
        s.sendall(data)
        try:
            s.shutdown(socket.SHUT_WR)
        except OSError:
            pass
    else:
        s.sendall(data)
    chunks = []
    reset = False
    while True:
        try:
            b = s.recv(65536)
        except socket.timeout:
            break
        except ConnectionResetError:
            reset = True
            break
        if not b:
            break
        chunks.append(b)
    s.close()
    return b"".join(chunks), reset


def parse_http(resp):
    if b"\r\n\r\n" not in resp:
        return None, {}, resp
    head, _, body = resp.partition(b"\r\n\r\n")
    lines = head.split(b"\r\n")
    status = lines[0].decode("latin1")
    headers = {}
    for ln in lines[1:]:
        if b":" in ln:
            k, v = ln.split(b":", 1)
            headers[k.decode("latin1").strip().lower()] = v.decode("latin1").strip()
    return status, headers, body


def make_req(method, path, body=None, headers=None, version="HTTP/1.1"):
    h = [f"{method} {path} {version}", "Host: localhost"]
    if body is not None:
        h.append(f"Content-Length: {len(body)}")
    if headers:
        h.extend(headers)
    return ("\r\n".join(h) + "\r\n\r\n").encode("latin1") + (body or b"")


def test_http(impl, binp, rep):
    def ck(name, cond, detail=""):
        return rep.check(impl, "http:" + name, cond, detail)

    port = free_port()
    proc = None
    try:
        proc = start_server(binp, port)
    except Exception as e:
        ck("server startup", False, str(e))
        return

    def req(method, path, body=None, headers=None, version="HTTP/1.1", timeout=3.0):
        resp, reset = raw_request(port, make_req(method, path, body, headers, version), timeout=timeout)
        return parse_http(resp), reset, resp

    def check_json_error(name, parsed, reset, raw, code, reason, message, allow_reset=False):
        status, headers, body = parsed
        ok = status == f"HTTP/1.1 {code} {reason}"
        ok = ok and headers.get("content-type") == "application/json"
        ok = ok and headers.get("connection") == "close"
        ok = ok and headers.get("content-length") == str(len(body))
        if not allow_reset:
            ok = ok and not reset
        try:
            j = json.loads(body.decode("utf-8"))
        except Exception:
            j = None
        ok = ok and j == {"error": message}
        ck(name, ok, f"status={status!r} headers={headers!r} body={body!r} reset={reset}")

    # --- normal routes ---
    p, reset, raw = req("GET", "/health")
    status, headers, body = p
    ck(
        "GET /health",
        status == "HTTP/1.1 200 OK"
        and headers.get("content-type") == "application/json"
        and headers.get("content-length") == str(len(body))
        and headers.get("connection") == "close"
        and body == b'{"status":"ok"}\n'
        and not reset,
        f"status={status!r} headers={headers!r} body={body!r} reset={reset}",
    )
    p, reset, raw = req("GET", "/json")
    status, headers, body = p
    ck(
        "GET /json",
        status == "HTTP/1.1 200 OK"
        and headers.get("content-type") == "application/json"
        and body == b'{"ok":true,"service":"http-server"}\n'
        and not reset,
        f"status={status!r} headers={headers!r} body={body!r} reset={reset}",
    )
    p, reset, raw = req("GET", "/hello")
    status, headers, body = p
    ck(
        "GET /hello",
        status == "HTTP/1.1 200 OK"
        and headers.get("content-type") == "text/plain"
        and body == b"hello\n"
        and not reset,
        f"status={status!r} headers={headers!r} body={body!r} reset={reset}",
    )

    # --- echo ---
    echo_body = b'{"a": [1,2],\n "s":"x", "n": -1.5, "b": true, "z": null}'
    p, reset, raw = req("POST", "/echo", echo_body)
    status, headers, body = p
    ck(
        "POST /echo valid exact",
        status == "HTTP/1.1 200 OK"
        and headers.get("content-type") == "application/json"
        and headers.get("content-length") == str(len(echo_body))
        and body == echo_body
        and not reset,
        f"status={status!r} headers={headers!r} body={body!r} reset={reset}",
    )
    for body_in, nm in [
        (b"", "empty body"),
        (b"{bad", "bad object"),
        (b'{"a":}', "missing value"),
        (b"[1,]", "trailing comma"),
        (b'"unterminated', "unterminated string"),
        (b"tru", "bad literal"),
        (b"01", "leading zero"),
        (b'{"a":1} trailing', "trailing junk"),
        (b"   ", "only whitespace"),
    ]:
        p, reset, raw = req("POST", "/echo", body_in)
        check_json_error(f"POST /echo invalid ({nm})", p, reset, raw, 400, "Bad Request", "invalid json")

    # --- 404 / 405 ---
    for method, path, nm in [
        ("GET", "/nope", "GET unknown path"),
        ("POST", "/nope", "POST unknown path"),
        ("GET", "/health?x=1", "query string is part of path"),
        ("GET", "/health/", "trailing slash path"),
    ]:
        p, reset, raw = req(method, path)
        check_json_error(nm, p, reset, raw, 404, "Not Found", "not found")
    for method, path, nm in [
        ("POST", "/health", "POST health"),
        ("PUT", "/json", "PUT json"),
        ("GET", "/echo", "GET echo"),
        ("POST", "/hello", "POST hello"),
        ("DELETE", "/nope2", "DELETE unknown path still 404"),
    ]:
        if path == "/nope2":
            p, reset, raw = req(method, path)
            check_json_error(nm, p, reset, raw, 404, "Not Found", "not found")
        else:
            p, reset, raw = req(method, path)
            check_json_error(nm, p, reset, raw, 405, "Method Not Allowed", "method not allowed")

    # --- HTTP/1.0 accepted, invalid versions rejected ---
    p, reset, raw = req("GET", "/health", version="HTTP/1.0")
    ck("HTTP/1.0 accepted", p[0] == "HTTP/1.1 200 OK" and p[2] == b'{"status":"ok"}\n', f"got {p!r}")
    for ver in ["HTTP/2.0", "HTTP/1.9", "HTTP/1.", "http/1.1"]:
        p, reset, raw = req("GET", "/health", version=ver)
        check_json_error(f"bad version {ver}", p, reset, raw, 400, "Bad Request", "bad request")

    # --- malformed requests ---
    malformed = {
        "garbage": b"GARBAGE\r\n\r\n",
        "missing version": b"GET /health\r\n\r\n",
        "missing path": b"GET  HTTP/1.1\r\n\r\n",
        "no colon header": b"GET /health HTTP/1.1\r\nBadHeader\r\n\r\n",
        "LF-only head": b"GET /health HTTP/1.1\nHost: x\n\n",
        "NUL in request": b"GET /he\x00alth HTTP/1.1\r\n\r\n",
        "method with space": b"GE T /health HTTP/1.1\r\nHost: x\r\n\r\n",
        "method control char": b"GE\x01T /health HTTP/1.1\r\nHost: x\r\n\r\n",
        "target without slash": b"GET health HTTP/1.1\r\nHost: x\r\n\r\n",
        "target non-ascii": b"GET /caf\xc3\xa9 HTTP/1.1\r\nHost: x\r\n\r\n",
        "target DEL": b"GET /a\x7fb HTTP/1.1\r\nHost: x\r\n\r\n",
        "header name with space": b"GET /health HTTP/1.1\r\nBad Name: x\r\n\r\n",
        "header name control": b"GET /health HTTP/1.1\r\nX\x01T: v\r\n\r\n",
        "header value control": b"GET /health HTTP/1.1\r\nX-Test: a\x01b\r\n\r\n",
        "header value DEL": b"GET /health HTTP/1.1\r\nX-Test: a\x7fb\r\n\r\n",
    }
    for nm, data in malformed.items():
        resp, reset = raw_request(port, data, timeout=2.0)
        check_json_error(f"malformed ({nm})", parse_http(resp), reset, resp, 400, "Bad Request", "bad request")

    # --- header limits ---
    big = b"GET /health HTTP/1.1\r\nX-Fill: " + b"a" * 9000 + b"\r\n\r\n"
    resp, reset = raw_request(port, big, timeout=3.0)
    check_json_error("header > 8192 terminated -> 413", parse_http(resp), reset, resp, 413, "Payload Too Large", "payload too large")
    unterm = b"GET /health HTTP/1.1\r\nX-Fill: " + b"a" * 9000
    resp, reset = raw_request(port, unterm, timeout=3.0, shutdown_write=True)
    check_json_error("header > 8192 unterminated -> 413", parse_http(resp), reset, resp, 413, "Payload Too Large", "payload too large")
    mid = b"GET /health HTTP/1.1\r\nX-Fill: " + b"a" * 7000 + b"\r\n\r\n"
    resp, reset = raw_request(port, mid, timeout=3.0)
    p = parse_http(resp)
    ck("header 7000 accepted", p[0] == "HTTP/1.1 200 OK" and p[2] == b'{"status":"ok"}\n', f"got {p!r} reset={reset}")

    # --- body limits ---
    body_ok = b'{"x":"' + b"a" * (8192 - 8) + b'"}'
    assert len(body_ok) == 8192
    p, reset, raw = req("POST", "/echo", body_ok)
    ck(
        "body exactly 8192 accepted",
        p[0] == "HTTP/1.1 200 OK" and p[2] == body_ok and not reset,
        f"status={p[0]!r} len={len(p[2])} reset={reset}",
    )
    body_big = b'{"x":"' + b"a" * (8193 - 8) + b'"}'
    assert len(body_big) == 8193
    p, reset, raw = req("POST", "/echo", body_big)
    check_json_error("body 8193 -> 413", p, reset, raw, 413, "Payload Too Large", "payload too large")
    # Declared body over the limit: reject from the header alone, before reading any body.
    resp, reset = raw_request(port, b"POST /echo HTTP/1.1\r\nContent-Length: 9000\r\n\r\n", timeout=3.0, shutdown_write=True)
    check_json_error("Content-Length 9000 header only -> 413", parse_http(resp), reset, resp, 413, "Payload Too Large", "payload too large")

    # Content-Length validation.
    for hdrs, nm in [
        (["Content-Length: abc"], "nonnumeric"),
        (["Content-Length: -1"], "negative"),
        (["Content-Length: +5"], "leading plus"),
        (["Content-Length: 2", "Content-Length: 2"], "duplicate"),
        (["Content-Length: "], "empty value"),
    ]:
        data = ("POST /echo HTTP/1.1\r\nHost: x\r\n" + "\r\n".join(hdrs) + "\r\n\r\n{}").encode("latin1")
        resp, reset = raw_request(port, data, timeout=2.0, shutdown_write=True)
        check_json_error(f"bad Content-Length ({nm})", parse_http(resp), reset, resp, 400, "Bad Request", "bad request")

    # Transfer-Encoding: only a single "identity" is accepted, and never
    # together with Content-Length (request-smuggling guard).
    for hdrs, nm in [
        (["Transfer-Encoding: "], "empty"),
        (["Transfer-Encoding: identity", "Transfer-Encoding: identity"], "duplicate"),
        (["Transfer-Encoding: identity", "Content-Length: 0"], "with Content-Length"),
    ]:
        data = ("GET /health HTTP/1.1\r\nHost: x\r\n" + "\r\n".join(hdrs) + "\r\n\r\n").encode("latin1")
        resp, reset = raw_request(port, data, timeout=2.0, shutdown_write=True)
        check_json_error(f"bad Transfer-Encoding ({nm})", parse_http(resp), reset, resp, 400, "Bad Request", "bad request")
    for hdrs, nm in [
        (["Transfer-Encoding: chunked"], "chunked"),
        (["Transfer-Encoding: gzip"], "gzip"),
        (["Transfer-Encoding: identity, chunked"], "list"),
    ]:
        data = ("GET /health HTTP/1.1\r\nHost: x\r\n" + "\r\n".join(hdrs) + "\r\n\r\n").encode("latin1")
        resp, reset = raw_request(port, data, timeout=2.0, shutdown_write=True)
        check_json_error(f"unsupported Transfer-Encoding ({nm}) -> 501", parse_http(resp), reset, resp, 501, "Not Implemented", "transfer encoding not supported")
    resp, reset = raw_request(port, b"GET /health HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: identity\r\n\r\n", timeout=2.0)
    p = parse_http(resp)
    ck("Transfer-Encoding identity accepted", p[0] == "HTTP/1.1 200 OK" and p[2] == b'{"status":"ok"}\n' and not reset, f"got {p!r} reset={reset}")
    resp, reset = raw_request(port, b"GET /health HTTP/1.1\r\nHost: x\r\nX-Test: a\tb\r\n\r\n", timeout=2.0)
    p = parse_http(resp)
    ck("HTAB in header value accepted", p[0] == "HTTP/1.1 200 OK" and p[2] == b'{"status":"ok"}\n' and not reset, f"got {p!r} reset={reset}")
    # obs-text (RFC 9110 field-vchar 0x80-0xff) is valid in header values.
    resp, reset = raw_request(port, b"GET /health HTTP/1.1\r\nHost: x\r\nX-Test: a\x80b\r\n\r\n", timeout=2.0)
    p = parse_http(resp)
    ck("obs-text in header value accepted", p[0] == "HTTP/1.1 200 OK" and p[2] == b'{"status":"ok"}\n' and not reset, f"got {p!r} reset={reset}")

    # --- fragmented request ---
    s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
    s.settimeout(3.0)
    frag_body = b'{"k":"fragmented body"}'
    head = f"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: {len(frag_body)}\r\n\r\n".encode()
    s.sendall(head[:10])
    time.sleep(0.03)
    s.sendall(head[10:])
    time.sleep(0.03)
    s.sendall(frag_body[:5])
    time.sleep(0.03)
    s.sendall(frag_body[5:])
    out = b""
    try:
        while True:
            b = s.recv(65536)
            if not b:
                break
            out += b
    except Exception:
        pass
    s.close()
    p = parse_http(out)
    ck("fragmented request echoed", p[0] == "HTTP/1.1 200 OK" and p[2] == frag_body, f"got {p!r}")

    # --- concurrency ---
    def client_job(i):
        kind = i % 4
        if kind == 0:
            data = make_req("GET", "/health")
            exp = b'{"status":"ok"}\n'
        elif kind == 1:
            data = make_req("GET", "/json")
            exp = b'{"ok":true,"service":"http-server"}\n'
        elif kind == 2:
            data = make_req("GET", "/hello")
            exp = b"hello\n"
        else:
            b = ('{"i":%d}' % i).encode()
            data = make_req("POST", "/echo", b)
            exp = b
        resp, reset = raw_request(port, data, timeout=5.0)
        st, hd, body = parse_http(resp)
        return st == "HTTP/1.1 200 OK" and body == exp and not reset

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as ex:
            results = list(ex.map(client_job, range(160)))
        ck("concurrent 160 mixed requests", all(results), f"ok={sum(results)}/160")
    except Exception as e:
        ck("concurrent 160 mixed requests", False, repr(e))

    # --- slow clients must not block fast requests ---
    slow_socks = []
    slow_ready = threading.Event()

    def slow_client():
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n")
            slow_socks.append(s)
            slow_ready.set()
            time.sleep(1.0)
            s.close()
        except Exception:
            slow_ready.set()

    slow_threads = [threading.Thread(target=slow_client) for _ in range(2)]
    for t in slow_threads:
        t.start()
    time.sleep(0.15)
    t0 = time.time()
    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as ex:
            res = list(ex.map(lambda i: client_job(i), range(80)))
        elapsed = time.time() - t0
        ck("fast requests during 2 slow clients", all(res) and elapsed < 2.0, f"ok={sum(res)}/80 elapsed={elapsed:.3f}s")
    except Exception as e:
        ck("fast requests during 2 slow clients", False, repr(e))
    for t in slow_threads:
        t.join(timeout=3.0)

    # --- four stalled connections must not starve the Quill server ---
    # One stalled connection per worker: the per-connection inactivity timeout
    # must release the worker before the total request deadline, otherwise a
    # fast request waits behind all four. C and Rust intentionally keep the
    # total-deadline-only behavior and are not checked here.
    if impl == "quill":
        stalled = []
        try:
            for _ in range(4):
                s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
                s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n")
                stalled.append(s)
            time.sleep(0.1)
            t0 = time.time()
            resp, reset = raw_request(port, make_req("GET", "/health"), timeout=2.0)
            elapsed = time.time() - t0
            st, hd, body = parse_http(resp)
            ck(
                "fast request not starved by four stalled clients",
                st == "HTTP/1.1 200 OK" and body == b'{"status":"ok"}\n' and elapsed < 1.2,
                f"status={st!r} elapsed={elapsed:.3f}s",
            )
        except Exception as e:
            ck("fast request not starved by four stalled clients", False, repr(e))
        finally:
            for s in stalled:
                try:
                    s.close()
                except OSError:
                    pass

    # --- total request deadline ---
    # A client that sends part of a request then stalls must get 408 within
    # the server's deadline instead of holding a worker forever.
    s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
    s.settimeout(4.5)
    s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: ")
    t0 = time.time()
    out = b""
    reset = False
    try:
        while True:
            b = s.recv(65536)
            if not b:
                break
            out += b
    except socket.timeout:
        pass
    except ConnectionResetError:
        reset = True
    elapsed = time.time() - t0
    s.close()
    check_json_error("stalled request -> 408", parse_http(out), reset, out, 408, "Request Timeout", "request timeout")
    ck("stalled request timed out promptly", elapsed < 4.0, f"elapsed={elapsed:.3f}s")

    # A peer that trickles bytes within the per-recv timeout must not hold a
    # worker indefinitely: all servers bound total request time.
    stop = threading.Event()

    def trickler():
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=2.0)
            s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: ")
            while not stop.is_set():
                time.sleep(0.2)
                s.sendall(b"a")
        except Exception:
            pass
        finally:
            try:
                s.close()
            except Exception:
                pass

    ts = [threading.Thread(target=trickler, daemon=True) for _ in range(4)]
    for t in ts:
        t.start()
    time.sleep(0.3)
    t0 = time.time()
    try:
        resp, reset = raw_request(port, make_req("GET", "/health"), timeout=4.0)
        elapsed = time.time() - t0
        st, hd, body = parse_http(resp)
        ck(
            "four trickling slow clients do not starve workers",
            st == "HTTP/1.1 200 OK" and body == b'{"status":"ok"}\n' and elapsed < 3.5,
            f"status={st!r} reset={reset} elapsed={elapsed:.3f}s",
        )
    except Exception as e:
        ck("four trickling slow clients do not starve workers", False, repr(e))
    stop.set()
    for t in ts:
        t.join(timeout=3.0)

    # server still alive and responsive
    p, reset, raw = req("GET", "/health")
    ck("server alive after all tests", p[0] == "HTTP/1.1 200 OK" and p[2] == b'{"status":"ok"}\n', f"got {p!r}")
    ck("server process still running", proc.poll() is None, f"poll={proc.poll()}")

    try:
        proc.terminate()
        proc.wait(timeout=3.0)
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass
    finally:
        if proc.stderr:
            try:
                proc.stderr.close()
            except Exception:
                pass


def main():
    selected = sys.argv[1:] or list(BINS.keys())
    for s in selected:
        if s not in BINS:
            print(f"unknown impl {s!r}; choose from {list(BINS.keys())}")
            return 2
    rep = Report()
    for impl in selected:
        bins = BINS[impl]
        missing = [k for k, v in bins.items() if not v.exists()]
        if missing:
            print(f"[{impl}] missing binaries: {missing}")
            rep.check(impl, "binaries", False, f"missing {missing}")
            continue
        before = len(rep.failures)
        n = rep.total
        # run each app; isolate exceptions per app
        for fn, key in [(test_cli, "cli"), (test_processor, "processor"), (test_http, "server")]:
            try:
                fn(impl, bins[key], rep)
            except Exception as e:
                rep.check(impl, f"{key}:exception", False, repr(e))
        print(f"[{impl}] {rep.total - n - (len(rep.failures) - before)} passed, {len(rep.failures) - before} failed")
    print(f"TOTAL checks={rep.total} passed={rep.total - len(rep.failures)} failed={len(rep.failures)}")
    if rep.failures:
        print("FAILURES:")
        for impl, name, detail in rep.failures:
            print(f"  [{impl}] {name}: {detail}")
        return 1
    print("ALL SHARED TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
