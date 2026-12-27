"""The statistics of the comparison of the engines on tasks. Pure functions of their arguments.

Both engines try the same tasks, so a task is a pair. Tasks that both solve, or that both fail, say
nothing about which engine is better. Only the tasks that one of them solves do. The difference in
solved tasks and its interval come from their two counts, with the score interval for paired
proportions (Tango, Statistics in Medicine 17, 1998). At no difference it is McNemar's test.

Medians, 95th percentiles and the bootstrap are those of the speed comparison (bench/engines/stats.py).

# Limits

- The interval treats the tasks as a sample of tasks like them. Another collection can give another
  answer. It also treats one try per engine as the engine's result, so the luck of a try is inside it.
- `power` is the usual normal approximation. For 200 tasks it is within a few points of drawing it out.
"""

from __future__ import annotations

import math
import sys
from collections.abc import Sequence
from pathlib import Path
from statistics import NormalDist

# After this folder, so that no module there stands in for one of ours.
sys.path.append(str(Path(__file__).resolve().parents[1] / "engines"))

import stats  # noqa: E402

LEVEL = stats.LEVEL
MIN_SOLVED_FOR_INTERVAL = 10

Paid = tuple[float, bool]  # what one try took, and whether it solved the task


def _z(level: float) -> float:
    return NormalDist().inv_cdf(1 - (1 - level) / 2)


def only_baseline_rate(b: int, c: int, n: int, difference: float) -> float:
    """The most likely rate of tasks that only the baseline solves, if `difference` is the true one."""
    twice = 2 * n
    linear = -b - c + (twice - b + c) * difference
    constant = -c * difference * (1 - difference)
    root = math.sqrt(max(0.0, linear * linear - 4 * twice * constant))
    return (root - linear) / (2 * twice)


def score(b: int, c: int, n: int, difference: float) -> float:
    """How many standard errors the counts are away from a true `difference`.

    `b` tasks were solved by the candidate only and `c` by the baseline only, of `n` in all.
    """
    rate = only_baseline_rate(b, c, n, difference)
    spread = n * (2 * rate + difference * (1 - difference))
    away = b - c - n * difference
    if spread <= 0:
        return 0.0 if away == 0 else math.copysign(math.inf, away)
    return away / math.sqrt(spread)


def score_interval(b: int, c: int, n: int, level: float = LEVEL) -> tuple[float, float]:
    """The differences (candidate minus baseline) that the counts do not contradict."""
    if n < 1 or b < 0 or c < 0 or b + c > n:
        raise ValueError(f"{b} and {c} tasks of {n}")
    z, estimate = _z(level), (b - c) / n

    def edge(inside: float, outside: float) -> float:
        for _ in range(60):
            middle = (inside + outside) / 2
            if abs(score(b, c, n, middle)) <= z:
                inside = middle
            else:
                outside = middle
        return inside

    return edge(estimate, -1.0), edge(estimate, 1.0)


def verdict(low: float, high: float, margin: float) -> str:
    """What the interval on solved(candidate) - solved(baseline) says. `margin` was fixed before."""
    if low > 0:
        return "better"
    if high < -margin:
        return "worse"
    word = "not worse" if low > -margin else "unclear"
    return f"{word}, but lower" if high < 0 else word


def power(
    n: int, discordance: float, difference: float, margin: float, level: float = LEVEL
) -> float:
    """How often the verdict is "not worse" or "better" when `difference` is the true one.

    `discordance` is the share of tasks that exactly one of the engines solves.
    """
    error = math.sqrt((discordance - difference**2) / n)
    return NormalDist().cdf((difference + margin) / error - _z(level))


def tasks_needed(discordance: float, difference: float, margin: float, wanted: float = 0.80) -> int:
    """How many tasks give a power of `wanted`."""
    distance = (_z(LEVEL) + NormalDist().inv_cdf(wanted)) / (difference + margin)
    return math.ceil((discordance - difference**2) * distance**2)


def _per_solved(tries: Sequence[Paid]) -> float | None:
    solved = sum(done for _, done in tries)
    return sum(paid for paid, _ in tries) / solved if solved else None


def _ratio(pairs: Sequence[tuple[Paid, Paid]]) -> float:
    ours, theirs = (_per_solved([pair[side] for pair in pairs]) for side in (0, 1))
    if not theirs:
        return 0.0
    return math.inf if ours is None else ours / theirs


def per_solved(pairs: Sequence[tuple[Paid, Paid]], seed: int) -> dict[str, float | None]:
    """What all tries took, for each solved task: the candidate, the baseline and their ratio.

    Failed tries are paid for as well, so they are in the sum. Pairs are resampled whole.
    """
    sides = [[pair[side] for pair in pairs] for side in (0, 1)]
    ours, theirs = _per_solved(sides[0]), _per_solved(sides[1])
    ratio = ours / theirs if ours is not None and theirs else None
    found = {"candidate": ours, "baseline": theirs, "ratio": ratio}
    enough = all(sum(done for _, done in side) >= MIN_SOLVED_FOR_INTERVAL for side in sides)
    interval = stats.bootstrap_interval(pairs, seed, statistic=_ratio) if ratio and enough else None
    found["ratio_low"], found["ratio_high"] = interval or (None, None)
    return found
