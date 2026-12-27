"""Applies the protocol of ENGINES.md to a run of engines.py. `recode` is the baseline.

    python3 compare_engines.py runs/<name> [--json]

A trial that stopped for a reason outside both engines says nothing about either. Its pair is dropped
and listed. A cost that is not known is never read as zero: its pair is left out of the cost figures.
Until every planned trial is finished, nobody is told who solved what.
"""

from __future__ import annotations

import json
import statistics
import sys
from collections import Counter
from collections.abc import Callable
from math import comb
from pathlib import Path
from typing import Any

import outcomes
import paired
import trials
from paired import stats
from trials import Run, Trial

BASELINE, CANDIDATE = trials.ENGINES

# Decided before the first paid run. ENGINES.md says why.
MARGIN = 0.10
MIN_PAIRS = 200
MAX_DROPPED = 0.10
MAX_AT_CEILING = 0.05
MAX_UNKNOWN_COST = 0.05
UNEVEN = 0.05  # errors this unlikely to be spread so by chance hit one engine more

Pair = tuple[Trial, Trial]  # the baseline and the candidate on one task


def _tokens(*names: str) -> Callable[[Trial], float | None]:
    def read(trial: Trial) -> float | None:
        found = [trial.kept["tokens"][name] for name in names]
        return None if None in found else sum(found)

    return read


def _kept(name: str) -> Callable[[Trial], float | None]:
    return lambda trial: trial.kept.get(name)


def _at_least(trial: Trial) -> float | None:
    return trial.cost if trial.cost is not None else trial.cost_at_least


MEASURES: tuple[tuple[str, Callable[[Trial], float | None]], ...] = (
    ("list cost, $", lambda trial: trial.cost),
    ("wall time, s", lambda trial: trial.seconds),
    ("input tokens, cached too", _tokens("input", "cache_read", "cache_write")),
    ("output tokens", _tokens("output")),
    ("model requests", _kept("requests")),
    ("requests sent again", _kept("resent")),
    ("tool calls", _kept("calls")),
    ("failed calls", _kept("failed_calls")),
    ("repeated calls", _kept("repeated_calls")),
    ("edits", _kept("edits")),
    ("failed edits", _kept("failed_edits")),
    ("refused calls", _kept("refused_calls")),
)


# --- the analysis -----------------------------------------------------------------------------------


def analyse(run: Run) -> dict[str, Any]:
    planned = range(len(run.plan["pairs"]))
    results = {engine: [run.result(at, engine) for at in planned] for engine in trials.ENGINES}
    both = list(zip(results[BASELINE], results[CANDIDATE]))
    whole = [(a, b) for a, b in both if a and b and a.graded and b.graded]
    found: dict[str, Any] = {
        "mode": run.plan["mode"],
        "model": run.plan["settings"]["model"],
        "planned": len(planned),
        "finished": run.finished,
        "charged_usd": run.charged_usd,
        "dropped": {engine: _dropped(results[engine]) for engine in trials.ENGINES},
        "verdict": None,
        "primary": None,
    }
    if not run.finished:
        done = sum(not run.open_arms(at) for at in planned)
        return {
            **found,
            "no_verdict": [f"the run is not finished: {done} of {len(planned)} tasks are"],
        }
    found["no_verdict"] = _no_verdict(run, both, whole)
    if not whole:
        return found
    found["primary"] = _primary([(a.solved, b.solved) for a, b in whole])
    found["worst_case"] = _primary([(_solved(a, True), _solved(b, False)) for a, b in both])
    found["stops"] = {
        engine: dict(Counter(trial.stop for trial in results[engine] if trial and trial.graded))
        for engine in trials.ENGINES
    }
    found["datasets"] = _datasets(whole)
    found["per_solved"] = {
        "cost": _per_solved(whole, lambda trial: trial.cost, run.plan["seed"]),
        "cost_at_least": _per_solved(whole, _at_least, run.plan["seed"]),
        "seconds": _per_solved(whole, lambda trial: trial.seconds, run.plan["seed"]),
    }
    found["measures"] = [_measure(name, read, whole, run.plan["seed"]) for name, read in MEASURES]
    if not found["no_verdict"]:
        primary = found["primary"]
        found["verdict"] = paired.verdict(primary["low"], primary["high"], MARGIN)
    return found


def _solved(trial: Trial | None, otherwise: bool) -> bool:
    return trial.solved if trial and trial.solved is not None else otherwise


def _dropped(found: list[Trial | None]) -> dict[str, int]:
    return dict(Counter(trial.stop for trial in found if trial and not trial.graded))


def _primary(solved: list[tuple[bool, bool]]) -> dict[str, Any]:
    n = len(solved)
    only_recode = sum(a and not b for a, b in solved)
    only_solo = sum(b and not a for a, b in solved)
    low, high = paired.score_interval(only_solo, only_recode, n)
    return {
        "tasks": n,
        "both": sum(a and b for a, b in solved),
        "only_solo": only_solo,
        "only_recode": only_recode,
        "solved_recode": sum(a for a, _ in solved),
        "solved_solo": sum(b for _, b in solved),
        "difference": (only_solo - only_recode) / n,
        "low": low,
        "high": high,
    }


def _no_verdict(
    run: Run, both: list[tuple[Trial | None, Trial | None]], whole: list[Pair]
) -> list[str]:
    """Every reason why this run cannot answer the question. Empty when it can."""
    if run.plan["mode"] != "full":
        return [f"a {run.plan['mode']} run is too small to say anything about the engines"]
    why = _unequal(run, whole)
    if len(whole) < MIN_PAIRS:
        why.append(f"{len(whole)} tasks have a result for both engines, and {MIN_PAIRS} are needed")
    dropped = len(both) - len(whole)
    if dropped > MAX_DROPPED * len(both):
        why.append(
            f"{dropped} of {len(both)} pairs were dropped, more than {MAX_DROPPED:.0%}".replace(
                "%", " %"
            )
        )
    lost = [tuple(trial is None or not trial.graded for trial in pair) for pair in both]
    only = sum(a and not b for a, b in lost), sum(b and not a for a, b in lost)
    if _by_chance(*only) < UNEVEN:
        why.append(
            f"errors hit one engine more: {only[0]} times only recode, {only[1]} times only solo"
        )
    for at, engine in enumerate(trials.ENGINES):
        stopped = sum(pair[at].stop == "spend_limit" for pair in whole)
        if stopped > MAX_AT_CEILING * len(whole):
            why.append(f"the spend ceiling stopped {stopped} of {len(whole)} trials of {engine}")
    return why


def _unequal(run: Run, whole: list[Pair]) -> list[str]:
    why = []
    if any(trial.kept.get("settings") != run.plan["settings"] for pair in whole for trial in pair):
        why.append("a trial ran with other settings than the plan's")
    planned = {engine: known["sha256"] for engine, known in run.plan["binaries"].items()}
    if any(
        trial.kept.get("binary_sha256") != planned[trial.engine] for pair in whole for trial in pair
    ):
        why.append("a trial ran another program than the plan's")
    if any(a.checksum != b.checksum for a, b in whole):
        why.append("the engines got different versions of a task")
    served = [
        {model for pair in whole for model in pair[at].kept.get("models", ())} for at in (0, 1)
    ]
    if served[0] != served[1]:
        why.append(
            f"the provider served different models: {sorted(served[0])} and {sorted(served[1])}"
        )
    return why


def _by_chance(one: int, other: int) -> float:
    """How likely a split at least this uneven is when either side is as likely (two-sided, exact)."""
    n = one + other
    fewer = sum(comb(n, k) for k in range(min(one, other) + 1)) / 2**n
    return min(1.0, 2 * fewer)


def _datasets(whole: list[Pair]) -> dict[str, dict[str, int]]:
    found: dict[str, list[Pair]] = {}
    for pair in whole:
        found.setdefault(pair[0].source or "?", []).append(pair)
    return {
        name: {
            "tasks": len(pairs),
            BASELINE: sum(bool(a.solved) for a, _ in pairs),
            CANDIDATE: sum(bool(b.solved) for _, b in pairs),
        }
        for name, pairs in sorted(found.items())
    }


def _per_solved(
    whole: list[Pair], read: Callable[[Trial], float | None], seed: int
) -> dict[str, Any]:
    known = [
        ((read(b), bool(b.solved)), (read(a), bool(a.solved)))
        for a, b in whole
        if read(a) is not None and read(b) is not None
    ]
    unknown = len(whole) - len(known)
    found = paired.per_solved(known, seed) if known else {}
    low, high = found.get("ratio_low"), found.get("ratio_high")
    if unknown > MAX_UNKNOWN_COST * len(whole):
        word = "no verdict"
    else:
        word = _side(low, high, 1.0)
    return {**found, "tasks": len(known), "unknown": unknown, "word": word}


def _side(low: float | None, high: float | None, middle: float) -> str:
    if low is None or high is None:
        return "not tested"
    if high < middle:
        return "lower"
    return "higher" if low > middle else "no clear difference"


def _measure(
    name: str, read: Callable[[Trial], float | None], whole: list[Pair], seed: int
) -> dict[str, Any]:
    values = [[read(pair[at]) for pair in whole] for at in (0, 1)]
    pairs, _ = stats.pair(values[1], values[0])
    gaps = [solo - recode for solo, recode in pairs]
    interval = stats.bootstrap_interval(gaps, seed, statistic=statistics.fmean)
    low, high = interval or (None, None)
    return {
        "name": name,
        **{
            engine: {
                **stats.describe(found),
                "total": sum(v for v in found if v is not None),
                "whole": None not in found,
            }
            for engine, found in zip(trials.ENGINES, values)
        },
        "difference": statistics.fmean(gaps) if gaps else None,
        "low": low,
        "high": high,
        "word": _side(low, high, 0.0),
    }


# --- the report -------------------------------------------------------------------------------------


def _number(value: float | None) -> str:
    if value is None:
        return "unknown"
    return f"{value:,.0f}" if abs(value) >= 100 or value == int(value) else f"{value:.3g}"


def _points(value: float) -> str:
    return f"{100 * value:+.1f}"


def render(found: dict[str, Any]) -> str:
    lines = [f"{found['mode']} run, {found['model']}, {found['planned']} task(s) planned"]
    lines.append(f"Counted against the ceiling: ${found['charged_usd']:.2f}")
    for engine, stops in found["dropped"].items():
        if stops:
            lines.append(f"No result for {engine}, not its doing: {_counts(stops)}")
    if found["primary"]:
        lines += _primary_lines(found) + _measure_lines(found)
    lines.append("")
    if found["verdict"]:
        lines.append(f"VERDICT on solo against recode at solving tasks: {found['verdict'].upper()}")
        lines.append(f"(margin {100 * MARGIN:.0f} points, fixed before the run)")
    else:
        lines.append("NO VERDICT:")
        lines += [f"  - {why}" for why in found["no_verdict"]]
    return "\n".join(lines) + "\n"


def _counts(stops: dict[str, int]) -> str:
    return ", ".join(f"{word} {count}" for word, count in sorted(stops.items()))


def _primary_lines(found: dict[str, Any]) -> list[str]:
    primary, worst = found["primary"], found["worst_case"]
    n = primary["tasks"]
    lines = [
        "",
        f"Tasks with a result for both: {n}",
        f"  solved by recode {primary['solved_recode']}, by recode-solo {primary['solved_solo']}",
        f"  by both {primary['both']}, only recode {primary['only_recode']}, only solo {primary['only_solo']}",
        f"  difference {_points(primary['difference'])} points, 95 % interval "
        f"{_points(primary['low'])} to {_points(primary['high'])}",
        f"  if every dropped pair had gone against solo: {_points(worst['low'])} to {_points(worst['high'])}",
    ]
    for name, row in found["datasets"].items():
        lines.append(f"  {name}: recode {row[BASELINE]}, solo {row[CANDIDATE]} of {row['tasks']}")
    for engine, stops in found["stops"].items():
        lines.append(f"Why {engine} stopped: {_counts(stops)}")
        broke = {
            word: count for word, count in stops.items() if outcomes.STOPS[word] == outcomes.ENGINE
        }
        if broke:
            lines.append(f"  the engine's own failures, graded as they are: {_counts(broke)}")
    return lines


def _measure_lines(found: dict[str, Any]) -> list[str]:
    lines = ["", "For each solved task, failed tries paid for too:"]
    shown = [("cost", "list cost, $"), ("seconds", "wall time, s")]
    if found["per_solved"]["cost"]["unknown"]:
        shown.insert(1, ("cost_at_least", "with the known part of unknown costs, $"))
    for name, label in shown:
        row = found["per_solved"][name]
        line = f"  {label}: recode {_number(row.get('baseline'))}, solo {_number(row.get('candidate'))}"
        line += f"; ratio {_number(row.get('ratio'))}"
        line += (
            f" ({_number(row.get('ratio_low'))} to {_number(row.get('ratio_high'))}): {row['word']}"
        )
        if row["unknown"]:
            line += f"; unknown for {row['unknown']} tasks, which are left out"
        lines.append(line)
    head = (
        f"{'for each trial':26}{'recode: median, p95, total':>32}{'solo: median, p95, total':>32}"
    )
    lines += ["", head + "   mean difference, 95 %"]
    for row in found["measures"]:
        sides = "".join(f"{_side_text(row[engine]):>32}" for engine in trials.ENGINES)
        gap = "unknown"
        if row["difference"] is not None:
            gap = f"{_number(row['difference'])} ({_number(row['low'])} to {_number(row['high'])})"
        lines.append(f"{row['name']:26}{sides}   {gap}")
    lines.append(
        "These are described and not judged: with a dozen measures, one can differ by chance alone."
    )
    return lines


def _side_text(side: dict[str, Any]) -> str:
    if not side["n"]:
        return "unknown"
    total = _number(side["total"])
    whole = total if side["whole"] else f"at least {total}"
    return f"{_number(side['median'])}, {_number(side['p95'])}, {whole}"


def show(folder: Path) -> None:
    print(render(analyse(trials.read_run(folder))))


def main(argv: list[str]) -> int:
    folders = [Path(word) for word in argv if word != "--json"]
    if len(folders) != 1 or not (folders[0] / "plan.json").is_file():
        print(__doc__, file=sys.stderr)
        return 2
    if "--json" in argv:
        print(json.dumps(analyse(trials.read_run(folders[0])), indent=1))
    else:
        show(folders[0])
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
