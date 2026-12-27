"""Runs the repetitions of a probe: in a drawn order, engines beside each other, every sample kept."""

from __future__ import annotations

import subprocess
import sys
import time
import zlib
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field

import stats
from arms import ProbeFailed, Workshop
from quiet import IDLE_PERCENT_BETWEEN, Watch

Row = dict[str, float | None]
VERSUS = (("solo", "recode"),)


@dataclass(frozen=True)
class Scale:
    """How much of everything. `quick` proves that each probe works; only `full` can support a claim."""

    name: str
    repetitions: int
    starts: int
    sizes: tuple[int, ...]
    calls: int  # of each tool, in one run
    pieces: int
    big_pieces: int
    long_steps: int
    long_file: int  # bytes
    turns: tuple[int, ...]  # at which memory is read
    idle_seconds: float
    kills: int
    crowds: tuple[int, ...]
    sustained_seconds: float  # for each engine
    cool_seconds: float
    slow_repetitions: int  # for probes that take minutes
    rest_seconds: float  # after the last turn, before a session counts as waiting
    settle_crowds: bool  # let the files of a new project age first, as every other timed probe does


QUICK = Scale(
    name="quick", repetitions=2, starts=3, sizes=(3000,), calls=4, pieces=20_000, big_pieces=400, long_steps=24, long_file=30_000,
    turns=(10, 20), idle_seconds=1.0, kills=2, crowds=(1, 4), sustained_seconds=3.0, cool_seconds=0.0, slow_repetitions=1,
    rest_seconds=0.5, settle_crowds=False,
)  # fmt: skip
FULL = Scale(
    name="full", repetitions=20, starts=40, sizes=(100, 3000, 10_000), calls=20, pieces=50_000, big_pieces=2000, long_steps=170,
    long_file=30_000, turns=(10, 100, 1000), idle_seconds=20.0, kills=60, crowds=(1, 8, 32, 128, 512, 1024), sustained_seconds=600.0,
    cool_seconds=180.0, slow_repetitions=6, rest_seconds=3.0, settle_crowds=True,
)  # fmt: skip


@dataclass
class Result:
    """One probe: raw samples by metric and arm, in the order of the repetitions."""

    samples: dict[str, dict[str, list[float | None]]] = field(default_factory=dict)
    orders: list[list[str]] = field(default_factory=list)
    versus: tuple[tuple[str, str], ...] = VERSUS
    failures: list[dict[str, str | int]] = field(default_factory=list)
    unsupported: dict[str, str] = field(default_factory=dict)
    facts: dict = field(default_factory=dict)  # what is not a sample: counts, checks, sizes
    notes: list[str] = field(default_factory=list)

    def add(self, arm: str, repetition: int, row: Row) -> None:
        """Keep a row. An arm that did not measure something in a repetition has `None` there."""
        for metric, value in row.items():
            column = self.samples.setdefault(metric, {}).setdefault(arm, [])
            column += [None] * (repetition - len(column))
            column.append(value)

    def finish(self, repetitions: int) -> None:
        for by_arm in self.samples.values():
            for column in by_arm.values():
                column += [None] * (repetitions - len(column))


@dataclass
class Run:
    shop: Workshop
    scale: Scale
    seed: int
    watch: Watch

    def seed_for(self, name: str) -> int:
        """A seed of its own for each probe, so that `--only` draws the same as a whole run."""
        return self.seed ^ zlib.crc32(name.encode())

    def repeat(
        self,
        name: str,
        arms: Sequence[str],
        measure: Callable[[str, int], Row],
        repetitions: int | None = None,
        result: Result | None = None,
    ) -> Result:
        """`measure(arm, repetition)` for every arm, in a drawn order that changes with each repetition."""
        count = self.scale.repetitions if repetitions is None else repetitions
        result = result or Result()
        orders = stats.orders(arms, count, self.seed_for(name))
        result.orders += orders
        for repetition, order in enumerate(orders):
            for arm in order:
                try:
                    result.add(arm, repetition, measure(arm, repetition))
                except (ProbeFailed, subprocess.TimeoutExpired) as error:
                    # Said in the report. The pair is dropped; the other engine's sample is not used alone.
                    result.failures.append({"arm": arm, "repetition": repetition, "why": str(error)[:300]})
            self.watch.tick(name)
        result.finish(count)
        return result


Probe = Callable[[Run], Result]


def run_probe(run: Run, name: str, probe: Probe) -> dict:
    """One probe, with its time and a look at the machine after it."""
    started = time.monotonic()
    print(f"{name} ...", end=" ", file=sys.stderr, flush=True)
    error = None
    try:
        result = probe(run)
    except Exception as problem:  # noqa: BLE001 - one broken probe must not take the others' results with it
        error, result = f"{type(problem).__name__}: {str(problem)[-600:]}", Result()
    run.watch.full(f"after {name}", needed=IDLE_PERCENT_BETWEEN, seconds=0.5 if run.scale.name == "quick" else 2.0)
    took = time.monotonic() - started
    lost = f", {len(result.failures)} samples failed" if result.failures else ""
    print(f"{took:.0f} s{lost}" + (f", FAILED: {error}" if error else ""), file=sys.stderr)
    return {
        "error": error, "seconds": round(took, 1), "samples": result.samples, "orders": result.orders, "versus": result.versus,
        "failures": result.failures, "unsupported": result.unsupported, "facts": result.facts, "notes": result.notes,
    }  # fmt: skip
