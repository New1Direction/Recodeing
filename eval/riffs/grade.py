#!/usr/bin/env python3
"""Grades finished runs: `python3 grade.py DIR`. Writes DIR/grades.jsonl.

The graders get a folder with a coded name and never the arm. Set AXE_PATH (see README.md).
"""

from __future__ import annotations

import argparse
import json
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from checks import Work, must  # noqa: E402
from suite import TASKS  # noqa: E402


def grade(out: Path, record: dict) -> dict:
    task = next(t for t in TASKS if t.id == record["task"])
    root = out / "work" / record["folder"]
    shots = root / "shots"
    shots.mkdir(exist_ok=True)
    try:
        checks = task.grade(Work(root / "project", shots))
    except Exception as error:  # noqa: BLE001 - a grader that breaks is reported, never hidden
        checks = [must("the grader could finish", False, f"{type(error).__name__}: {error}"[:300])]
    return {
        "folder": record["folder"], "task": task.id,
        "checks": [{"name": c.name, "ok": c.ok, "kind": c.kind, "detail": c.detail[:300]} for c in checks],
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--tasks", nargs="*")
    args = parser.parse_args()
    records = [json.loads(line) for line in (args.out / "trials.jsonl").read_text().splitlines()]
    chosen = [r for r in records if not args.tasks or r["task"] in args.tasks or r["domain"] in args.tasks]
    path = args.out / "grades.jsonl"
    kept = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
    fresh = {r["folder"] for r in chosen}
    with ThreadPoolExecutor(args.jobs) as pool:
        graded = list(pool.map(lambda r: grade(args.out, r), chosen))
    rows = [k for k in kept if k["folder"] not in fresh] + graded
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    broken = [g for g in graded if any(c["name"] == "the grader could finish" for c in g["checks"])]
    print(f"graded {len(graded)}, grader failures {len(broken)}")
    for one in broken:
        print(one["task"], one["checks"][0]["detail"])


if __name__ == "__main__":
    main()
