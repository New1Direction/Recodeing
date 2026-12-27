#!/usr/bin/env python3
"""What one short turn costs: start `recode`, answer once, leave.

The model is a script that answers at once, so what is left is Recodeing's own work. Nothing uses
the network. The binaries take turns, and each has a home and a project of its own.

    python3 short.py --program before=/path/recode --program after=/path/recode

It gives the CPU time (user and system) and the wall time of each run. On macOS it also gives the
number of instructions, which hardly depends on what else the machine does.
"""

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from loop import AGE, make_project

COUNTER = "/usr/bin/time"  # its -l prints the instructions, on macOS only
READS = 20


def make_scripts(home: Path) -> None:
    def read(index):
        return {"name": "read_file", "input": {"path": f"src/part{index:02d}/file{index:05d}.rs"}}

    done = {"text": "Done."}
    scripts = {"text": [done], "reads": [{"tool_calls": [read(index)]} for index in range(READS)] + [done]}
    for name, steps in scripts.items():
        (home / f"{name}.json").write_text(json.dumps({"format": "recode-mock@v1", "steps": steps}))


# What is run: which project, whether the home is a new one each time, and the arguments.
CASES = {
    "start and leave": ("small", False, None),
    "first turn ever": ("small", True, "text"),
    "one turn": ("small", False, "text"),
    "one turn, large project": ("large", False, "text"),
    f"{READS} file reads, large project": ("large", False, "reads"),
}


def run(program: str, home: Path, case: str, scripts: Path) -> tuple[float, float, float | None]:
    """CPU milliseconds, wall milliseconds and, on macOS, millions of instructions."""
    _, fresh, script = CASES[case]
    if fresh:
        shutil.rmtree(home / "recode-home", ignore_errors=True)
    asked = ["--mock", str(scripts / f"{script}.json"), "--max-requests", str(READS + 5), "-p", "Say done"]
    argv = [program, *(asked if script else ["--version"])]
    if sys.platform == "darwin":
        argv = [COUNTER, "-l", *argv]
    env = {"HOME": str(home), "RECODE_HOME": str(home / "recode-home"), "PATH": "/usr/local/bin:/usr/bin:/bin"}
    with open(home / "output", "w+") as output:
        started = time.perf_counter()
        child = subprocess.Popen(
            argv, cwd=home / "project", env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=output
        )
        _, status, usage = os.wait4(child.pid, 0)
        wall = time.perf_counter() - started
        child.returncode = os.waitstatus_to_exitcode(status)
        output.seek(0)
        text = output.read()
    if child.returncode != 0:
        raise SystemExit(f"{case}: exit {child.returncode}\n{text[-2000:]}")
    found = re.search(r"(\d+)\s+instructions retired", text)
    return (usage.ru_utime + usage.ru_stime) * 1e3, wall * 1e3, int(found[1]) / 1e6 if found else None


def show(values: list[float], unit: str) -> str:
    return f"{statistics.median(values):.1f} {unit} ({min(values):.1f} to {max(values):.1f})"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--files", type=int, default=3000, help="files in the large project")
    parser.add_argument("--repeats", type=int, default=20)
    parser.add_argument("--work", help="folder for the temporary projects")
    options = parser.parse_args()
    programs = dict(item.split("=", 1) for item in options.program)
    with tempfile.TemporaryDirectory(dir=options.work) as folder:
        work = Path(folder).resolve()
        templates = {"small": make_project(work / "small", 5), "large": make_project(work / "large", options.files)}
        make_scripts(work)
        print("median (least to most) of", options.repeats, "runs")
        for case, (size, _, _) in CASES.items():
            homes = {name: work / f"{size}-{name}" for name in programs}
            for home in homes.values():
                shutil.rmtree(home, ignore_errors=True)
                shutil.copytree(templates[size], home / "project", symlinks=True)
            time.sleep(AGE + 1)
            rows = {name: [] for name in programs}
            for repeat in range(options.repeats + 1):
                for name in programs:
                    measured = run(programs[name], homes[name], case, work)
                    if repeat:  # the first run makes the database and warms the file cache
                        rows[name].append(measured)
            for name, measured in rows.items():
                cpu, wall, instructions = zip(*measured)
                counted = show(list(instructions), "M instructions") + ", " if None not in instructions else ""
                print(f"{case}: {name}: {counted}CPU {show(list(cpu), 'ms')}, wall {show(list(wall), 'ms')}")


if __name__ == "__main__":
    main()
