"""Draws the tasks of the comparison of the engines out of Harbor's registry: engines-tasks.json.

    <harbor's python> draw_tasks.py --check   # does the registry still give the list that is kept here?
    <harbor's python> draw_tasks.py --write   # draw it again, which makes it another comparison

It needs Harbor installed and the network. A run needs neither: it reads the kept list.

Every task of a dataset gets a rank, the SHA-256 of the seed and its name. The lowest ranks are taken.
So the draw needs no random generator, and anybody can repeat it with `shasum`.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import sys
from collections.abc import Iterable
from pathlib import Path
from typing import Any

TASKS_FILE = Path(__file__).resolve().with_name("engines-tasks.json")
SEED = 20261226
# The version of each dataset, and how many of its tasks are taken. None: all of them.
DATASETS = (
    (
        "terminal-bench/terminal-bench-2-1",
        "sha256:7d7bdc1cbedad549fc1140404bd4dc45e5fd0ea7c4186773687d177ad3a0699a",
        None,
    ),
    (
        "swe-bench/swe-bench-verified",
        "sha256:b934b0cc3dc800fe945eaf9f1623329db97ee3133c706d20644524c7759fb341",
        131,
    ),
)
SMOKE = (
    "harbor/hello-world",
    "sha256:99936747b9525820d9ea583cc70b3c05d02fb8048def98dc6c62352763a5fdc1",
)


def ranked(names: Iterable[str], seed: int) -> list[str]:
    return sorted(names, key=lambda name: hashlib.sha256(f"{seed}:{name}".encode()).hexdigest())


async def _tasks_of(name: str, ref: str | None) -> dict[str, dict[str, str]]:
    from harbor.models.job.config import DatasetConfig

    found = await DatasetConfig(name=name, ref=ref).get_task_configs()
    return {task.name: {"name": task.name, "ref": task.ref, "source": name} for task in found}


async def draw() -> dict[str, Any]:
    datasets, tasks, probe = [], [], None
    for name, ref, wanted in DATASETS:
        found = await _tasks_of(name, ref)
        order = ranked(found, SEED)
        taken = order[:wanted]
        tasks += [found[task] for task in taken]
        datasets.append({"name": name, "ref": ref, "tasks": len(found), "taken": len(taken)})
        if wanted is not None:
            probe = found[order[wanted]]  # the first one that was not taken
    smoke = next(iter((await _tasks_of(*SMOKE)).values()))
    return {"seed": SEED, "datasets": datasets, "probe": probe, "smoke": smoke, "tasks": tasks}


async def newer() -> list[str]:
    """The pinned datasets for which the registry has a newer version. It lists them by digest."""
    pinned = [(name, ref) for name, ref, _ in DATASETS] + [SMOKE]
    return [
        name for name, ref in pinned if await _tasks_of(name, None) != await _tasks_of(name, ref)
    ]


def main(argv: list[str]) -> int:
    if argv not in (["--check"], ["--write"]):
        print(__doc__, file=sys.stderr)
        return 2
    drawn = asyncio.run(draw())
    if argv == ["--write"]:
        TASKS_FILE.write_text(json.dumps(drawn, indent=1) + "\n")
        return 0
    same = json.loads(TASKS_FILE.read_text()) == drawn
    print("the registry gives the same tasks" if same else "the registry gives OTHER tasks")
    for name in asyncio.run(newer()):
        print(f"{name} has a newer version than the pinned one")
    return 0 if same else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
