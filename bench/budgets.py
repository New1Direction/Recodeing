#!/usr/bin/env python3
"""Fails when a build got bigger, hungrier, chattier or much slower to start than bench/budgets.json allows.

    bench/budgets.py BUILD PROGRAM [--update]

BUILD is a name in bench/budgets.json: `recode`, `recode-standard`, `recode-minimal`, `recode-solo`. PROGRAM is
its release build. The figures of each system are kept apart. `--update` writes what was measured. Do that in
the commit that changes a figure, and say there why.

| Figure | What it is | Room |
| --- | --- | --- |
| `size_bytes` | The program on disk, as built | 2% |
| `first_request_bytes` | The first request to the model in an empty conversation: every task pays for it | 2% |
| `requests` | Requests for one message that needs no tool | none |
| `turn_peak_kib` | Peak resident memory of the program in that turn, the middle of five | 15% |
| `start_ms` | The fastest of twenty `--version` | three times as long |

# Limits

- The model is a script on this machine (`solo/tests/mock_model.py`). Nothing here says how well or how fast a
  real task is done; `bench/engines` compares speed, on a quiet machine.
- Times on a shared machine jump about, so `start_ms` only catches a start that became several times as slow.
- One short turn. Memory in a long conversation is measured by `bench/engines`.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LIMITS = ROOT / "bench" / "budgets.json"
sys.path.insert(0, str(ROOT / "bench" / "engines"))
sys.dont_write_bytecode = True
from wire import Script, TimedModel  # noqa: E402  it puts solo/bench on the path

import bench  # noqa: E402  solo/bench/bench.py

# How much more than the figure in the file is still fine, as a share of it.
ROOM = {"size_bytes": 0.02, "first_request_bytes": 0.02, "requests": 0.0, "turn_peak_kib": 0.15, "start_ms": 2.0}
TURNS, STARTS = 5, 20
SETTINGS = {"bounce": {"enabled": False}, "ui": {"check_updates": False}}


def system() -> str:
    names = {"Darwin": "macos", "Linux": "linux"}
    return f"{names.get(platform.system(), platform.system().lower())}-{platform.machine().replace('aarch64', 'arm64')}"


def program(build: str, path: str) -> bench.Program:
    chosen = bench.Solo() if build == "recode-solo" else bench.Recode()
    chosen.path = path
    return chosen


def instructions_above(folder: Path) -> Path | None:
    """A file with instructions for agents in a folder above. It would be part of the first request."""
    names = ("AGENTS.md", "CLAUDE.md", "DESIGN.md")
    return next((above / name for above in folder.parents for name in names if (above / name).exists()), None)


def checked(argv: list[str], env: dict[str, str], folder: str) -> dict:
    found = bench.cost(argv, env, folder)
    if found["exit"] != 0:
        said = subprocess.run(argv, env=env, cwd=folder, capture_output=True, text=True, timeout=120, check=False)
        raise SystemExit(f"budgets: {argv[0]} ended with {found['exit']}: {said.stderr.strip()[-400:]}")
    return found


def measure(build: str, path: str) -> dict[str, float]:
    """The figures of one program, in a home and a project made for it."""
    engine = program(build, path)
    with tempfile.TemporaryDirectory() as tools:
        bench.RUN = str(Path(tools) / "run")
        subprocess.run([os.environ.get("CC", "cc"), "-O2", "-o", bench.RUN, str(ROOT / "solo/bench/run.c")], check=True)
        with bench.Place(engine) as place, TimedModel(Script()) as model:
            if found := instructions_above(Path(place.project).resolve()):
                raise SystemExit(f"budgets: {found} would be part of the first request; set BENCH_DIR to a folder that is not below one")
            config = Path(place.home) / "recode" / "config"
            config.mkdir(parents=True, exist_ok=True)
            (config / "settings.json").write_text(json.dumps(SETTINGS))
            env = {**engine.env(place.home, model.port), "RECODE_PRESS_AUTOSTART": "0"}
            starts = [checked([path, "--version"], env, place.project)["ms"] for _ in range(STARTS)]
            checked(engine.once("warm up"), env, place.project)
            model.restart()
            turns = [checked(engine.once("Say done."), env, place.project) for _ in range(TURNS)]
            requests = len(model.exchanges)
            if requests % TURNS:
                raise SystemExit(f"budgets: {requests} requests in {TURNS} equal turns")
            return {
                "size_bytes": Path(path).stat().st_size,
                "first_request_bytes": model.exchanges[0].bytes,
                "requests": requests // TURNS,
                "turn_peak_kib": statistics.median(turn["peak_kib"] for turn in turns),
                "start_ms": round(min(starts), 1),
            }


def judged(found: dict[str, float], allowed: dict[str, float]) -> tuple[list[str], list[str]]:
    """What is over its budget, and what is so far under it that the budget no longer guards anything."""
    over, under = [], []
    for name, room in ROOM.items():
        if name not in allowed:
            over.append(f"{name}: {found[name]}, and no budget is written down")
        elif found[name] > allowed[name] * (1 + room):
            over.append(f"{name}: {found[name]}, and the budget is {allowed[name]} with {room:.0%} of room")
        elif found[name] < allowed[name] * (1 - room) and name != "start_ms":
            under.append(f"{name}: {found[name]}, well below its budget of {allowed[name]}")
    return over, under


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Compare a release build with bench/budgets.json.")
    parser.add_argument("build", choices=("recode", "recode-standard", "recode-minimal", "recode-solo"))
    parser.add_argument("program")
    parser.add_argument("--update", action="store_true", help="write the measured figures into the file")
    chosen = parser.parse_args(argv)
    limits = json.loads(LIMITS.read_text(encoding="utf-8")) if LIMITS.exists() else {}
    found = measure(chosen.build, str(Path(chosen.program).resolve()))
    here = system()
    print(f"{chosen.build} on {here}: {json.dumps(found)}")
    if chosen.update:
        changed = {**limits, here: {**limits.get(here, {}), chosen.build: found}}
        LIMITS.write_text(json.dumps(changed, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        return 0
    over, under = judged(found, limits.get(here, {}).get(chosen.build, {}))
    for line in under:
        print(f"budgets: {line}. Lower it with --update.")
    for line in over:
        print(f"budgets: {line}")
    return 1 if over else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
