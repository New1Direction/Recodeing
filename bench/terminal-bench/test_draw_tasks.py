"""Tests for the drawn task list, engines-tasks.json. Plain Python: python -m unittest test_draw_tasks

They need no network: whether the list is what the registry gives is asked by `draw_tasks.py --check`.
"""

import collections
import json
import re
import unittest

import draw_tasks


class DrawTests(unittest.TestCase):
    def test_a_draw_depends_on_the_seed_and_not_on_the_order_it_is_given(self):
        names = [f"org/task-{at}" for at in range(50)]
        drawn = draw_tasks.ranked(names, seed=1)
        self.assertEqual(drawn, draw_tasks.ranked(reversed(names), seed=1))
        self.assertNotEqual(drawn, draw_tasks.ranked(names, seed=2))
        self.assertEqual(sorted(drawn), sorted(names))


class ListTests(unittest.TestCase):
    def setUp(self):
        self.kept = json.loads(draw_tasks.TASKS_FILE.read_text())
        self.tasks = self.kept["tasks"]

    def test_there_are_enough_distinct_tasks_for_a_tenth_to_drop_out(self):
        self.assertEqual(len({task["name"] for task in self.tasks}), 220)
        self.assertEqual(len(self.tasks), 220)
        self.assertGreaterEqual(len(self.tasks) * 0.91, 200)

    def test_every_task_and_dataset_is_pinned_by_its_digest(self):
        for one in (*self.tasks, *self.kept["datasets"], self.kept["probe"], self.kept["smoke"]):
            self.assertRegex(one["ref"], r"^sha256:[0-9a-f]{64}$")

    def test_the_datasets_give_as_many_as_the_protocol_says(self):
        counts = collections.Counter(task["source"] for task in self.tasks)
        self.assertEqual(
            counts, {"terminal-bench/terminal-bench-2-1": 89, "swe-bench/swe-bench-verified": 131}
        )

    def test_the_list_is_the_one_its_seed_draws(self):
        """Among the names that were kept: the order is the rank order."""
        for name in {task["source"] for task in self.tasks}:
            names = [task["name"] for task in self.tasks if task["source"] == name]
            self.assertEqual(names, draw_tasks.ranked(names, self.kept["seed"]))

    def test_the_task_of_a_probe_is_not_in_the_comparison(self):
        names = {task["name"] for task in self.tasks}
        self.assertNotIn(self.kept["probe"]["name"], names)
        self.assertTrue(re.match("swe-bench/", self.kept["probe"]["name"]))


if __name__ == "__main__":
    unittest.main()
