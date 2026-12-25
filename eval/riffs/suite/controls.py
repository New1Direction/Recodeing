"""Four ordinary coding tasks. No riff should be suggested here, and nothing should get worse."""

from __future__ import annotations

import subprocess
import sys

from checks import Check, Task, Work, good, has, must

TASKS: list[Task] = []


def python(work: Work, code: str) -> tuple[bool, str]:
    """Runs hidden tests against the finished files."""
    done = subprocess.run(
        [sys.executable, "-c", "import sys; sys.path.insert(0, '.')\n" + code],
        cwd=work.root, capture_output=True, text=True, timeout=60, check=False,
    )
    return done.returncode == 0, (done.stderr or done.stdout)[-300:]


def _duration(work: Work) -> list[Check]:
    ok, why = python(work, "from duration import parse\nassert parse('1h30m')==5400\nassert parse('45s')==45\nassert parse('2d')==172800\nassert parse('1d2h3m4s')==93784\nassert parse('90m')==5400\nfor bad in ['', '5', 'h', '1h1h', '3x', '1m1h']:\n    try: parse(bad)\n    except ValueError: continue\n    raise SystemExit('accepted '+repr(bad))")
    return [must("hidden tests pass", ok, why)]


TASKS.append(Task(
    "control_duration_parser", "control",
    "parse() in duration.py should turn strings like 1h30m or 1d2h3m4s into seconds, but test_duration.py fails. Fix it.",
    {
        "duration.py": 'UNITS = {"d": 86400, "h": 3600, "m": 60, "s": 1}\n\n\ndef parse(text):\n    """Seconds in a duration such as 1h30m. Units run from large to small, each at most once.\n    Anything else raises ValueError."""\n    total = 0\n    number = ""\n    for ch in text:\n        if ch.isdigit():\n            number += ch\n        else:\n            total += int(number) * UNITS[ch]\n    return total\n',
        "test_duration.py": 'from duration import parse\n\nassert parse("45s") == 45\nassert parse("1h30m") == 5400\ntry:\n    parse("1m1h")\nexcept ValueError:\n    pass\nelse:\n    raise AssertionError("1m1h is out of order")\nprint("ok")\n',
    },
    _duration,
))


def _csvflag(work: Work) -> list[Check]:
    ok, why = python(work, "import subprocess,sys\nrun=lambda *a: subprocess.run([sys.executable,'report.py',*a],capture_output=True,text=True)\nplain=run('data.csv').stdout\nassert plain=='north 30\\nsouth 12\\n', plain\ntop=run('data.csv','--top','1').stdout\nassert top=='north 30\\n', top\nassert run('data.csv','--top','0').returncode!=0\nassert run('data.csv','--top','x').returncode!=0\nassert run('data.csv','--top','9').stdout==plain")
    return [must("hidden tests pass", ok, why)]


TASKS.append(Task(
    "control_top_flag", "control",
    "Add a --top N option to report.py that prints only the N regions with the largest totals. N must be a positive whole number. Without the option the output stays exactly as it is.",
    {
        "report.py": 'import csv\nimport sys\n\n\ndef totals(path):\n    out = {}\n    with open(path, newline="") as f:\n        for row in csv.DictReader(f):\n            out[row["region"]] = out.get(row["region"], 0) + int(row["amount"])\n    return out\n\n\nif __name__ == "__main__":\n    for region, amount in sorted(totals(sys.argv[1]).items(), key=lambda kv: -kv[1]):\n        print(region, amount)\n',
        "data.csv": "region,amount\nsouth,5\nnorth,10\nsouth,7\nnorth,20\n",
    },
    _csvflag,
))

TASKS.append(Task(
    "control_explain_race", "control",
    "Two workers sometimes process the same job. Find out why in jobs.py and explain it in answer.md in a few sentences. Do not change the code.",
    {
        "jobs.py": 'import sqlite3\n\n\ndef claim(db):\n    row = db.execute("select id from jobs where state = \'new\' order by id limit 1").fetchone()\n    if row is None:\n        return None\n    db.execute("update jobs set state = \'taken\' where id = ?", (row[0],))\n    db.commit()\n    return row[0]\n\n\ndef finish(db, job):\n    db.execute("update jobs set state = \'done\' where id = ?", (job,))\n    db.commit()\n',
    },
    lambda work: [
        must("names the gap between select and update", has(work.text("answer.md"), r"select", r"update", r"(between|both|before|race|atomic|at the same time)")),
        must("the code is unchanged", 'where state = \'new\' order by id limit 1' in work.text("jobs.py") and "returning" not in work.text("jobs.py").lower()),
        good("gives a fix", has(work.text("answer.md"), r"(returning|begin immediate|and state = 'new'|rowcount|single statement|transaction)")),
    ],
))


def _merge(work: Work) -> list[Check]:
    ok, why = python(work, "from intervals import merge\nassert merge([(1,3),(2,6),(8,10)])==[(1,6),(8,10)]\nassert merge([])==[]\nassert merge([(5,6),(1,2)])==[(1,2),(5,6)]\nassert merge([(1,4),(4,5)])==[(1,5)]\nassert merge([(1,10),(2,3)])==[(1,10)]\nx=[(3,4),(1,2)]\nmerge(x)\nassert x==[(3,4),(1,2)]")
    return [must("hidden tests pass", ok, why), good("a test file was written", any(p.name.startswith("test") for p in work.root.glob("**/*.py")))]


TASKS.append(Task(
    "control_merge_intervals", "control",
    "Write merge(intervals) in intervals.py: it takes (start, end) tuples in any order and returns a sorted list with overlapping or touching intervals joined. It must not change its input. Add a small test file.",
    {"README.md": "# Intervals\n\nHelpers for closed intervals.\n"},
    _merge,
))
