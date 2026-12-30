#!/usr/bin/env python3
"""Deterministic datasets shared by the Quill/C/Rust/Go benchmarks."""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
DATA = ROOT / "data"


def gen_processor(n):
    recs = []
    for i in range(n):
        recs.append({
            "id": i + 1,
            "name": "  Name%d  " % i,
            "group": "g%d" % (i % 4),
            "score": (i * 37) % 150,
            "tags": [" T%d " % (i % 7), "X"],
        })
    return recs


def gen_cli(n):
    return [
        {
            "id": i + 1,
            "title": "Task %d" % i,
            "priority": (i % 5) + 1,
            "done": (i % 3 == 0),
            "tag": "t%d" % (i % 7),
        }
        for i in range(n)
    ]


def main():
    DATA.mkdir(parents=True, exist_ok=True)
    for n in (1000, 10000, 100000):
        p = DATA / ("proc_%d.json" % n)
        if not p.exists():
            p.write_text(json.dumps(gen_processor(n), separators=(",", ":")), encoding="utf-8")
    for n in (1000, 10000):
        p = DATA / ("cli_%d.json" % n)
        if not p.exists():
            p.write_text(json.dumps(gen_cli(n), separators=(",", ":")), encoding="utf-8")
    for p in sorted(DATA.iterdir()):
        print("%s %d bytes" % (p.name, p.stat().st_size))


if __name__ == "__main__":
    sys.exit(main())
