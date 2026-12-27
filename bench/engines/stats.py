"""The statistics of the engine comparison. Everything here is a pure function of its arguments.

One repetition runs every engine once, close together in time. Whatever slowed the machine then
slowed all of them, so the engines are compared within a repetition: one ratio for each, and then
the median of the ratios with a bootstrap interval around it. Samples taken inside one run are not
independent of each other. They are reduced to one figure for the run before anything here sees them.

# Limits

- The percentile bootstrap of a median is approximate. Below `MIN_PAIRS` pairs there is no interval
  at all, because even the full range of so few values covers the true median less than 95 % of the
  time. A 95th percentile needs `MIN_FOR_P95` samples.
- An interval says how far chance could have moved this result on this machine in this session. It
  knows nothing of other machines, other days or a bias that all repetitions share.
"""

from __future__ import annotations

import math
import random
import statistics
from collections.abc import Callable, Sequence
from typing import Any

LEVEL = 0.95
RESAMPLES = 10_000
MIN_PAIRS = 6
MIN_FOR_P95 = 20

Value = float | None


def quantile(values: Sequence[float], q: float) -> float:
    """Linear between the two nearest values, as `statistics.quantiles(method="inclusive")` does it."""
    if not values:
        raise ValueError("a quantile of nothing")
    ordered = sorted(values)
    at = q * (len(ordered) - 1)
    below = math.floor(at)
    above = min(below + 1, len(ordered) - 1)
    return ordered[below] + (ordered[above] - ordered[below]) * (at - below)


def describe(values: Sequence[Value]) -> dict[str, float | int | None]:
    """Median, 95th percentile and range. What was not measured is `None`, never 0."""
    known = [value for value in values if value is not None]
    if not known:
        return {"n": 0, "median": None, "p95": None, "min": None, "max": None}
    return {
        "n": len(known),
        "median": statistics.median(known),
        "p95": quantile(known, 0.95) if len(known) >= MIN_FOR_P95 else None,
        "min": min(known),
        "max": max(known),
    }


def pair(candidate: Sequence[Value], baseline: Sequence[Value]) -> tuple[list[tuple[float, float]], int]:
    """The repetitions in which both were measured, and how many were dropped."""
    if len(candidate) != len(baseline):
        raise ValueError(f"{len(candidate)} and {len(baseline)} repetitions cannot be paired")
    pairs = [(a, b) for a, b in zip(candidate, baseline) if a is not None and b is not None]
    return pairs, len(candidate) - len(pairs)


def bootstrap_interval(
    values: Sequence[Any],
    seed: int,
    resamples: int = RESAMPLES,
    level: float = LEVEL,
    statistic: Callable[[Sequence[Any]], float] = statistics.median,
) -> tuple[float, float] | None:
    """Percentile bootstrap of the median, or of another statistic. `None` when there are too few values for one."""
    if len(values) < MIN_PAIRS:
        return None
    chance = random.Random(seed)
    size = len(values)
    found = [statistic(chance.choices(values, k=size)) for _ in range(resamples)]
    tail = (1 - level) / 2
    return quantile(found, tail), quantile(found, 1 - tail)


def compare(candidate: Sequence[Value], baseline: Sequence[Value], seed: int) -> dict[str, float | int | None]:
    """The candidate against the baseline: the median paired ratio and the median paired difference.

    Ratios are averaged and resampled as logarithms, so that swapping the two sides gives exactly the
    inverse. The ratio is unknown if any value is not above 0; the difference is still given.
    """
    pairs, dropped = pair(candidate, baseline)
    found: dict[str, float | int | None] = {
        "pairs": len(pairs), "dropped": dropped, "ratio": None, "ratio_low": None, "ratio_high": None,
        "difference": None, "difference_low": None, "difference_high": None,
    }  # fmt: skip
    if not pairs:
        return found
    differences = [a - b for a, b in pairs]
    found["difference"] = statistics.median(differences)
    if interval := bootstrap_interval(differences, seed):
        found["difference_low"], found["difference_high"] = interval
    if all(a > 0 and b > 0 for a, b in pairs):
        logs = [math.log(a / b) for a, b in pairs]
        found["ratio"] = math.exp(statistics.median(logs))
        if interval := bootstrap_interval(logs, seed):
            found["ratio_low"], found["ratio_high"] = (math.exp(bound) for bound in interval)
    return found


def verdict(low: float | None, high: float | None, margin: float) -> str:
    """What an interval on candidate / baseline says, where lower is better and `margin` was fixed before."""
    if low is None or high is None:
        return "not tested"
    if high < 1:
        return "better"
    if high < margin:
        return "not worse"
    if low > margin:
        return "worse"
    return "unclear"


def failure_bound(failures: int, rounds: int, level: float = LEVEL) -> float:
    """The highest failure rate that `failures` in `rounds` is still consistent with (Clopper-Pearson, one-sided)."""
    if rounds < 1 or not 0 <= failures <= rounds:
        raise ValueError(f"{failures} failures in {rounds} rounds")
    if failures == rounds:
        return 1.0
    low, high = failures / rounds, 1.0
    for _ in range(60):
        rate = (low + high) / 2
        as_few = sum(math.comb(rounds, k) * rate**k * (1 - rate) ** (rounds - k) for k in range(failures + 1))
        low, high = (rate, high) if as_few > 1 - level else (low, rate)
    return high


def orders(arms: Sequence[str], repetitions: int, seed: int) -> list[list[str]]:
    """A random order of the arms for each repetition.

    Repetitions come in twos, one the mirror of the other, so that each arm runs early as often as late
    and a steady drift of the machine cancels out. Which of the two comes first is drawn as well.
    """
    chance = random.Random(seed)
    out: list[list[str]] = []
    while len(out) < repetitions:
        order = list(arms)
        chance.shuffle(order)
        out += [order, order[::-1]]
    return out[:repetitions]


def spread(medians: Sequence[Value]) -> float | None:
    """How far whole runs are apart: (highest - lowest) / middle. Unknown unless every run has the figure."""
    if len(medians) < 2 or any(value is None for value in medians):
        return None
    middle = statistics.median(medians)
    return (max(medians) - min(medians)) / middle if middle else None
