"""A run of the comparison of the engines, read back from its folder.

    <run>/plan.json                          what was decided before the first task
    <run>/pairs/0001/try-1/started.json      which engines were started, written before they start
    <run>/pairs/0001/try-1/job/<trial>/result.json   Harbor's result of one engine on one task

The folder is the whole memory of the runner. What started and left no result was cut off, and nobody
knows what it spent, so it counts at its whole ceiling.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any

import outcomes

ENGINES = ("recode", "recode-solo")
IMPORT_PATHS = {"recode": "recodeing_agent:Recodeing", "recode-solo": "solo_agent:RecodeingSolo"}
SOLVED_REWARD = 1.0
MAX_TRIES = 2  # of one engine on one task, when what stopped it was not its own doing
TIME_LIMIT = "AgentTimeoutError"
CANCELLED = "CancelledError"
# The harness itself broke. Neither engine is to blame, so these are of kind OUTSIDE as well.
NOT_RUN = "not_run"
NO_GRADE = "no_grade"


@dataclass(frozen=True)
class Trial:
    engine: str
    task: str
    source: str | None
    checksum: str | None
    stop: str
    solved: bool | None  # None: it says nothing about the engine
    ran: bool
    seconds: float | None
    cost: float | None
    cost_at_least: float | None
    error: str | None
    kept: dict[str, Any]  # what the adapter wrote down, tally.metadata and more

    @property
    def kind(self) -> str:
        return outcomes.STOPS.get(self.stop, outcomes.OUTSIDE)

    @property
    def graded(self) -> bool:
        return self.solved is not None

    def charged(self, ceiling: float) -> float:
        """What it counts for against the ceiling of the run."""
        if not self.ran:
            return 0.0
        return self.cost if self.cost is not None else max(ceiling, self.cost_at_least or 0.0)


@dataclass(frozen=True)
class Try:
    pair: int
    started: tuple[str, ...]
    trials: dict[str, Trial]

    @property
    def cut_off(self) -> tuple[str, ...]:
        return tuple(engine for engine in self.started if engine not in self.trials)

    def charged(self, ceiling: float) -> float:
        known = sum(trial.charged(ceiling) for trial in self.trials.values())
        return known + ceiling * len(self.cut_off)


@dataclass(frozen=True)
class Run:
    plan: dict[str, Any]
    tries: tuple[Try, ...]

    @property
    def ceiling(self) -> float:
        return self.plan["settings"]["max_cost_usd"]

    @property
    def charged_usd(self) -> float:
        if self.plan["settings"]["scripted"]:
            return 0.0
        return sum(one.charged(self.ceiling) for one in self.tries)

    def of(self, pair: int, engine: str) -> tuple[Trial, ...]:
        found = (one.trials.get(engine) for one in self.tries if one.pair == pair)
        return tuple(trial for trial in found if trial is not None)

    def result(self, pair: int, engine: str) -> Trial | None:
        """The graded trial, or else the last one. A graded trial is never followed by another."""
        found = self.of(pair, engine)
        return next((trial for trial in found if trial.graded), found[-1] if found else None)

    def tries_left(self, pair: int, engine: str) -> int:
        found = self.of(pair, engine)
        return 0 if any(trial.graded for trial in found) else max(0, MAX_TRIES - len(found))

    def open_arms(self, pair: int) -> tuple[str, ...]:
        """The engines that still have to run on this task, in the order that was drawn for it."""
        order = self.plan["pairs"][pair]["order"]
        return tuple(engine for engine in order if self.tries_left(pair, engine))

    @property
    def finished(self) -> bool:
        return not any(self.open_arms(pair) for pair in range(len(self.plan["pairs"])))


def read_run(folder: Path) -> Run:
    plan = json.loads((folder / "plan.json").read_text())
    tries = [_read_try(started.parent) for started in folder.glob("pairs/*/try-*/started.json")]
    return Run(plan, tuple(one for _, one in sorted(tries, key=lambda found: found[0])))


def _read_try(folder: Path) -> tuple[tuple[int, int], Try]:
    pair, number = int(folder.parent.name), int(folder.name.removeprefix("try-"))
    started = json.loads((folder / "started.json").read_text())
    found = [
        read_trial(result) for result in map(_whole, folder.glob("job/*/result.json")) if result
    ]
    return (pair, number), Try(pair, tuple(started["engines"]), {t.engine: t for t in found})


def _whole(path: Path) -> dict[str, Any] | None:
    """The result of a trial. One that an interrupt ended has none, though Harbor writes the file."""
    try:
        result = json.loads(path.read_text())
    except json.JSONDecodeError:
        return None
    exception = (result.get("exception_info") or {}).get("exception_type")
    return result if "trial_name" in result and exception != CANCELLED else None


def read_trial(result: dict[str, Any]) -> Trial:
    kept = (result.get("agent_result") or {}).get("metadata") or {}
    path = ((result.get("config") or {}).get("agent") or {}).get("import_path")
    engine = next(name for name, known in IMPORT_PATHS.items() if known == path)
    rewards = (result.get("verifier_result") or {}).get("rewards") or {}
    reward = rewards.get("reward", next(iter(rewards.values()), None))
    timing = result.get("agent_execution")
    exception = result.get("exception_info") or {}
    stop = _stop(kept.get("stop"), exception.get("exception_type"))
    if outcomes.STOPS.get(stop, outcomes.OUTSIDE) != outcomes.OUTSIDE:
        if reward is None or not result.get("reward_valid"):
            stop = NO_GRADE
    outside = outcomes.STOPS.get(stop, outcomes.OUTSIDE) == outcomes.OUTSIDE
    said = f"{exception.get('exception_type')}: {exception.get('exception_message')}"
    return Trial(
        engine=engine,
        task=result["task_name"],
        source=result.get("source"),
        checksum=result.get("task_checksum"),
        stop=stop,
        solved=None if outside else reward >= SOLVED_REWARD,
        ran=bool(timing),
        seconds=_seconds(timing or {}),
        cost=kept.get("list_cost_usd"),
        cost_at_least=kept.get("list_cost_at_least_usd"),
        error=said if exception else None,
        kept=kept,
    )


def _stop(stop: str | None, exception: str | None) -> str:
    if exception == TIME_LIMIT:
        return "time_limit"
    return stop or NOT_RUN


def _seconds(timing: dict[str, Any]) -> float | None:
    started, finished = timing.get("started_at"), timing.get("finished_at")
    if not started or not finished:
        return None
    return (datetime.fromisoformat(finished) - datetime.fromisoformat(started)).total_seconds()
