"""Tests for compare.py. Plain Python: python -m unittest test_compare"""

import json
import shutil
import tempfile
import unittest
from pathlib import Path

import compare


def write_job(root: Path, name: str, trials: list[dict]) -> Path:
    job = root / name
    job.mkdir(parents=True)
    (job / "result.json").write_text(json.dumps({"id": "job", "stats": {}}))
    for index, trial in enumerate(trials):
        trial_dir = job / f"{trial['task']}__{index}"
        trial_dir.mkdir()
        result = {
            "task_name": trial["task"],
            "trial_name": trial_dir.name,
            "verifier_result": None
            if trial.get("error")
            else {"rewards": {"reward": trial["reward"]}},
            "reward_valid": trial.get("valid", not trial.get("error")),
            "agent_result": {
                "cost_usd": trial.get("cost"),
                "metadata": {
                    "error_code": trial.get("code"),
                    "cost_usd_at_least": trial.get("at_least", trial.get("cost")),
                },
            },
            "exception_info": {"exception_type": "RuntimeError"} if trial.get("error") else None,
            "agent_execution": {
                "started_at": "2026-12-09T10:00:00Z",
                "finished_at": "2026-12-09T10:01:40Z",
            },
        }
        (trial_dir / "result.json").write_text(json.dumps(result))
    return job


def trials(solved: int, total: int = 20, cost: float | None = 0.5) -> list[dict]:
    return [
        {"task": f"task-{i % 10}", "reward": 1.0 if i < solved else 0.0, "cost": cost}
        for i in range(total)
    ]


class CompareTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="compare-test-"))

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def arms(self, default_trials, unplugged_trials):
        run = Path(tempfile.mkdtemp(dir=self.root))
        return (
            compare.load_arm("default", write_job(run, "d", default_trials)),
            compare.load_arm("unplugged", write_job(run, "u", unplugged_trials)),
        )

    def test_counts_solved_trials_and_ignores_the_job_summary(self):
        default, _ = self.arms(trials(7), trials(7))
        self.assertEqual(len(default.trials), 20)
        self.assertEqual(default.solved, 7)
        self.assertEqual(default.seconds_per_trial, 100.0)

    def test_a_gap_of_four_or_more_is_a_difference(self):
        default, unplugged = self.arms(trials(8), trials(12))
        self.assertTrue(compare.verdict(default, unplugged).startswith("Unplugged is ahead"))
        default, unplugged = self.arms(trials(12), trials(8))
        self.assertTrue(compare.verdict(default, unplugged).startswith("Unplugged is behind"))

    def test_a_smaller_gap_is_no_clear_difference(self):
        default, unplugged = self.arms(trials(8), trials(11))
        self.assertTrue(compare.verdict(default, unplugged).startswith("No clear difference"))

    def test_a_much_cheaper_tie_is_worth_a_full_run(self):
        default, unplugged = self.arms(trials(8, cost=1.0), trials(9, cost=0.6))
        self.assertIn("cheaper", compare.verdict(default, unplugged))
        self.assertIn("full Terminal-Bench 2.0", compare.verdict(default, unplugged))

    def test_an_unknown_cost_is_never_counted_as_zero(self):
        default, unplugged = self.arms(trials(8), trials(8, cost=None))
        self.assertIsNone(unplugged.cost_usd)
        self.assertEqual(unplugged.unknown_costs, 20)
        self.assertIn("unknown", compare.render(default, unplugged))
        self.assertIn("cost unclear", compare.verdict(default, unplugged))

    def test_a_trial_without_a_valid_reward_is_an_error(self):
        flagged = trials(8)[:19] + [{"task": "task-9", "reward": 0.0, "valid": False, "cost": 0.5}]
        default, unplugged = self.arms(trials(8), flagged)
        self.assertEqual(unplugged.errors, 1)

    def test_an_infrastructure_stop_is_an_error_even_when_graded(self):
        limited = trials(8)[:19] + [
            {"task": "task-9", "reward": 0.0, "code": "rate_limited", "cost": 0.1}
        ]
        default, unplugged = self.arms(trials(8), limited)
        self.assertEqual(unplugged.errors, 1)

    def test_running_out_of_budget_is_not_an_error(self):
        spent = trials(8)[:19] + [
            {"task": "task-9", "reward": 0.0, "code": "spend_limit", "cost": 3}
        ]
        default, unplugged = self.arms(trials(8), spent)
        self.assertEqual(unplugged.errors, 0)

    def test_a_cut_trial_makes_the_cost_a_lower_bound_that_cannot_show_cheaper(self):
        cut = trials(8, cost=0.5)[:19] + [{"task": "task-9", "reward": 0.0, "at_least": 0.1}]
        default, unplugged = self.arms(trials(8, cost=1.0), cut)
        self.assertIsNone(unplugged.cost_usd)
        self.assertAlmostEqual(unplugged.cost_at_least, 9.6)
        self.assertIn("at least 9.60", compare.render(default, unplugged))
        self.assertIn("cost unclear", compare.verdict(default, unplugged))

    def test_a_lower_bound_can_still_show_dearer(self):
        cut = trials(8, cost=1.0)[:19] + [{"task": "task-9", "reward": 0.0, "at_least": 0.5}]
        default, unplugged = self.arms(trials(8, cost=0.5), cut)
        self.assertIn("dearer", compare.verdict(default, unplugged))

    def test_different_task_sets_are_not_compared(self):
        other = trials(8)[:19] + [{"task": "task-other", "reward": 0.0, "cost": 0.5}]
        default, unplugged = self.arms(trials(8), other)
        self.assertTrue(compare.verdict(default, unplugged).startswith("Not comparable"))

    def test_errored_trials_count_as_unsolved_and_are_reported(self):
        broken = trials(8)[:18] + [
            {"task": "task-8", "error": True},
            {"task": "task-9", "error": True},
        ]
        default, unplugged = self.arms(trials(8), broken)
        self.assertEqual(unplugged.errors, 2)
        self.assertEqual(len(unplugged.trials), 20)

    def test_many_errors_come_before_any_verdict(self):
        broken = trials(8)[:17] + [{"task": f"task-{i}", "error": True} for i in (7, 8, 9)]
        default, unplugged = self.arms(trials(8), broken)
        self.assertTrue(compare.verdict(default, unplugged).startswith("Check the errors first"))

    def test_arms_of_different_sizes_are_not_compared(self):
        default, unplugged = self.arms(trials(8), trials(8, total=18))
        self.assertTrue(compare.verdict(default, unplugged).startswith("Not comparable"))


if __name__ == "__main__":
    unittest.main()
