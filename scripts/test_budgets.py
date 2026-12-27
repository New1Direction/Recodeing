#!/usr/bin/env python3
"""bench/budgets.py refuses a build that grew, and says when a budget no longer guards anything."""
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "bench"))
import budgets  # noqa: E402

BUDGET = {"size_bytes": 1000, "first_request_bytes": 1000, "requests": 1, "turn_peak_kib": 1000, "start_ms": 5.0}


class Budgets(unittest.TestCase):
    def test_the_same_figures_pass(self):
        self.assertEqual(budgets.judged(BUDGET, BUDGET), ([], []))

    def test_growth_beyond_the_room_is_refused(self):
        for name, value in (("size_bytes", 1021), ("first_request_bytes", 1021), ("requests", 2), ("turn_peak_kib", 1151), ("start_ms", 15.1)):
            over, _ = budgets.judged({**BUDGET, name: value}, BUDGET)
            self.assertEqual(len(over), 1, name)
            self.assertIn(name, over[0])

    def test_noise_within_the_room_passes(self):
        noisy = {**BUDGET, "turn_peak_kib": 1140, "start_ms": 14.0, "size_bytes": 1019}
        self.assertEqual(budgets.judged(noisy, BUDGET), ([], []))

    def test_a_build_without_a_budget_is_refused(self):
        over, _ = budgets.judged(BUDGET, {})
        self.assertEqual(len(over), len(budgets.ROOM))

    def test_a_large_gain_asks_for_a_lower_budget(self):
        over, under = budgets.judged({**BUDGET, "size_bytes": 500, "start_ms": 1.0}, BUDGET)
        self.assertEqual(over, [])
        self.assertEqual(len(under), 1)

    def test_a_folder_below_instructions_for_agents_is_refused(self):
        with tempfile.TemporaryDirectory() as top:
            project = Path(top).resolve() / "places/project"
            project.mkdir(parents=True)
            self.assertIsNone(budgets.instructions_above(project))
            rules = project.parent.parent / "AGENTS.md"
            rules.write_text("Be brief.")
            self.assertEqual(budgets.instructions_above(project), rules)

    def test_every_build_that_ci_measures_has_a_budget(self):
        limits = json.loads(budgets.LIMITS.read_text())
        workflows = "".join(path.read_text() for path in (ROOT / ".github/workflows").glob("*.yml"))
        measured = set(re.findall(r"budgets\.py (recode[\w-]*)|budget: (recode[\w-]*)", workflows))
        measured = {name for names in measured for name in names if name}
        # A budget that nothing compares guards nothing.
        self.assertEqual(measured, set(limits.get("linux-x86_64", {})))


if __name__ == "__main__":
    unittest.main()
