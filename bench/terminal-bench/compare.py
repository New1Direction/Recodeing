"""Compare the two arms of a Terminal-Bench run and apply the rule fixed before it ran.

    python3 compare.py jobs/<stamp>-default jobs/<stamp>-unplugged

The rule (README.md, "Decision rule") was written down before any paid run: a gap of fewer than
GAP_TRIALS solved trials is no clear difference at this size, and cost differs when one arm
spends COST_RATIO more or less than the other.

A trial without a valid reward, or one that stopped for a reason that is not the model's
(outcomes.NOT_THE_MODEL), is an error, never a task the model failed. A cost that is only partly
known is used as a lower bound and nothing else.
"""

from __future__ import annotations

import json
import sys
from collections import Counter
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any

from outcomes import NOT_THE_MODEL

# About one standard error of the gap in solved trials for 20 trials an arm near a 50% solve
# rate is 3 trials, so a gap must be at least 4 to count at pilot size.
GAP_TRIALS = 4
COST_RATIO = 0.25
MAX_ERRORS = 2
SOLVED_REWARD = 1.0


@dataclass(frozen=True)
class Trial:
    task: str
    solved: bool
    errored: bool
    cost_usd: float | None
    # What the trial is known to have spent: its cost when known, else the last meter's total.
    cost_at_least: float | None
    seconds: float | None


@dataclass(frozen=True)
class Arm:
    name: str
    trials: tuple[Trial, ...]

    @property
    def solved(self) -> int:
        return sum(trial.solved for trial in self.trials)

    @property
    def errors(self) -> int:
        return sum(trial.errored for trial in self.trials)

    @property
    def unknown_costs(self) -> int:
        return sum(trial.cost_usd is None for trial in self.trials)

    @property
    def cost_usd(self) -> float | None:
        """Total cost, or None when any trial's cost is unknown: never counted as zero."""
        if not self.trials or self.unknown_costs:
            return None
        return sum(trial.cost_usd for trial in self.trials)

    @property
    def cost_at_least(self) -> float:
        """A lower bound on the total: a trial with nothing known adds nothing to it."""
        return sum(trial.cost_at_least or 0.0 for trial in self.trials)

    @property
    def nothing_spent_known(self) -> bool:
        return all(trial.cost_at_least is None for trial in self.trials)

    @property
    def seconds_per_trial(self) -> float | None:
        known = [trial.seconds for trial in self.trials if trial.seconds is not None]
        return sum(known) / len(known) if known else None


def load_arm(name: str, job_dir: Path) -> Arm:
    results = sorted(job_dir.glob("*/result.json"))
    trials = tuple(_trial(json.loads(path.read_text())) for path in results)
    return Arm(name=name, trials=tuple(trial for trial in trials if trial is not None))


def _trial(result: dict[str, Any]) -> Trial | None:
    if "trial_name" not in result:
        return None
    rewards = (result.get("verifier_result") or {}).get("rewards") or {}
    reward = rewards.get("reward", next(iter(rewards.values()), None))
    agent = result.get("agent_result") or {}
    metadata = agent.get("metadata") or {}
    valid = result.get("reward_valid", reward is not None)
    errored = reward is None or not valid or metadata.get("error_code") in NOT_THE_MODEL
    cost = agent.get("cost_usd")
    return Trial(
        task=result.get("task_name", "?"),
        solved=not errored and reward >= SOLVED_REWARD,
        errored=errored,
        cost_usd=cost,
        cost_at_least=cost if cost is not None else metadata.get("cost_usd_at_least"),
        seconds=_duration(result.get("agent_execution") or {}),
    )


def _duration(timing: dict[str, Any]) -> float | None:
    try:
        start = datetime.fromisoformat(timing["started_at"])
        end = datetime.fromisoformat(timing["finished_at"])
    except (KeyError, TypeError, ValueError):
        return None
    return (end - start).total_seconds()


def _cost_note(default: Arm, unplugged: Arm) -> tuple[str, str]:
    """Compare costs, using a partly known total only as the lower bound it is."""
    exact_default, exact_unplugged = default.cost_usd, unplugged.cost_usd
    if exact_default and exact_unplugged is not None:
        ratio = exact_unplugged / exact_default
        if ratio <= 1 - COST_RATIO:
            return "cheaper", f"unplugged is cheaper, {ratio:.0%} of the default's cost"
        if ratio >= 1 + COST_RATIO:
            return "dearer", f"unplugged is dearer, {ratio:.0%} of the default's cost"
        return "similar", f"about the same cost ({ratio:.0%})"
    if exact_default and unplugged.cost_at_least >= (1 + COST_RATIO) * exact_default:
        ratio = unplugged.cost_at_least / exact_default
        return "dearer", f"unplugged is dearer, at least {ratio:.0%} of the default's cost"
    low_default = default.cost_at_least
    if (
        exact_unplugged is not None
        and low_default
        and exact_unplugged <= (1 - COST_RATIO) * low_default
    ):
        ratio = exact_unplugged / low_default
        return "cheaper", f"unplugged is cheaper, at most {ratio:.0%} of the default's cost"
    return "unclear", (
        f"cost unclear: the cost of {default.unknown_costs} default and "
        f"{unplugged.unknown_costs} unplugged trials is only partly known"
    )


def verdict(default: Arm, unplugged: Arm) -> str:
    if not default.trials or _tasks(default) != _tasks(unplugged):
        return (
            f"Not comparable: the arms ran different tasks or samples ({len(default.trials)} "
            f"default trials, {len(unplugged.trials)} unplugged)."
        )
    if max(default.errors, unplugged.errors) > MAX_ERRORS:
        return (
            f"Check the errors first: {default.errors} default and {unplugged.errors} unplugged "
            "trials have no valid reward or stopped for a reason that is not the model's."
        )
    gap = unplugged.solved - default.solved
    kind, cost = _cost_note(default, unplugged)
    if gap >= GAP_TRIALS:
        return (
            f"Unplugged is ahead by {gap} solved trials ({cost}). Next: confirm on the full "
            "Terminal-Bench 2.0 before changing any default."
        )
    if gap <= -GAP_TRIALS:
        return (
            f"Unplugged is behind by {-gap} solved trials ({cost}). Next: read the failed "
            "unplugged trials' streams for the check it was missing."
        )
    if kind == "cheaper":
        return (
            f"No clear difference in solved trials (gap {gap:+d}), and {cost}. Next: a full "
            "Terminal-Bench 2.0 run to see whether the saving holds."
        )
    return (
        f"No clear difference in solved trials (gap {gap:+d}; {cost}). Next: keep unplugged "
        "opt-in; a bigger run is worth it only for a cost reason."
    )


def _tasks(arm: Arm) -> Counter[str]:
    return Counter(trial.task for trial in arm.trials)


def _money(arm: Arm) -> str:
    if arm.cost_usd is not None:
        return f"{arm.cost_usd:.2f}"
    if arm.nothing_spent_known:
        return f"unknown ({arm.unknown_costs} trials)"
    return f"at least {arm.cost_at_least:.2f} ({arm.unknown_costs} not fully known)"


def _rate(arm: Arm) -> str:
    share = arm.solved / len(arm.trials) if arm.trials else 0
    return f"{arm.solved} ({share:.0%})"


def _seconds(arm: Arm) -> str:
    value = arm.seconds_per_trial
    return "unknown" if value is None else f"{value:.0f} s"


def render(default: Arm, unplugged: Arm) -> str:
    rows = [
        ("", default.name, unplugged.name),
        ("trials", str(len(default.trials)), str(len(unplugged.trials))),
        ("solved", _rate(default), _rate(unplugged)),
        ("errors", str(default.errors), str(unplugged.errors)),
        ("cost (USD)", _money(default), _money(unplugged)),
        ("time per trial", _seconds(default), _seconds(unplugged)),
    ]
    lines = [f"{label:<16}{left:>24}{right:>24}" for label, left, right in rows]
    lines += ["", "Solved per task (default, unplugged):"]
    lines += _per_task(default, unplugged)
    lines += ["", verdict(default, unplugged)]
    return "\n".join(lines)


def _per_task(default: Arm, unplugged: Arm) -> list[str]:
    tasks = sorted({trial.task for trial in default.trials + unplugged.trials})
    totals = {arm.name: Counter(trial.task for trial in arm.trials) for arm in (default, unplugged)}
    solved = {
        arm.name: Counter(trial.task for trial in arm.trials if trial.solved)
        for arm in (default, unplugged)
    }
    return [
        f"  {task:<36}"
        + "".join(
            f"{solved[arm][task]}/{totals[arm][task]:<6}" for arm in (default.name, unplugged.name)
        )
        for task in tasks
    ]


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print("usage: compare.py JOB_DIR_DEFAULT JOB_DIR_UNPLUGGED", file=sys.stderr)
        return 2
    paths = [Path(arg) for arg in argv[1:]]
    missing = [str(path) for path in paths if not path.is_dir()]
    if missing:
        print(f"not a job folder: {', '.join(missing)}", file=sys.stderr)
        return 2
    print(render(load_arm("default", paths[0]), load_arm("unplugged", paths[1])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
