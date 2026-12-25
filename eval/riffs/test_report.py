"""Tests of the arithmetic and of the blind comparison: `python3 -m unittest test_report`."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import judge  # noqa: E402
import report  # noqa: E402
import run  # noqa: E402


def write(out: Path, arms: dict[str, list[tuple[str, bool, float]]]) -> None:
    trials, grades = [], []
    for arm, rows in arms.items():
        for i, (task, ok, seconds) in enumerate(rows):
            folder = f"{arm}{i}"
            usage = {"input_tokens": 1000, "output_tokens": 2000 if arm == "riffs" else 1000, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}
            trials.append({"task": task, "domain": "design", "arm": arm, "repeat": i, "model": "claude-opus-5-6", "folder": folder, "timed_out": False,
                           "finished": True, "tools": {}, "riffs": {"matched": [], "loaded": ["design"] if arm == "riffs" else [], "bytes": 9, "helper_usage": []},
                           "requests": 1, "wall_s": seconds, "usage": usage})
            grades.append({"folder": folder, "task": task, "checks": [{"name": "a", "ok": ok, "kind": "must"}, {"name": "b", "ok": arm == "riffs", "kind": "good"}]})
    (out / "trials.jsonl").write_text("".join(json.dumps(t) + "\n" for t in trials))
    (out / "grades.jsonl").write_text("".join(json.dumps(g) + "\n" for g in grades))


class Report(unittest.TestCase):
    def test_repeats_are_averaged_before_tasks_are_compared(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            write(out, {"baseline": [("x", False, 10), ("x", True, 30), ("y", True, 10)], "riffs": [("x", True, 40), ("x", True, 40), ("y", True, 20)]})
            made = report.build(out)["claude-opus-5-6"]
        correct = made["measures"]["design"]["correct"]
        self.assertEqual((correct["tasks"], correct["baseline"], correct["riffs"]), (2, 0.75, 1.0))
        self.assertEqual((correct["better"], correct["worse"], correct["equal"]), (1, 0, 1))
        self.assertAlmostEqual(made["measures"]["design"]["seconds"]["ratio"], 2.0)
        # 1,000 in and 1,000 out at 4 and 20 dollars a million.
        self.assertAlmostEqual(made["measures"]["design"]["cost"]["baseline"], 0.024)
        self.assertEqual(made["discovery"]["right"], 3)
        # Seconds, tokens in, tokens out and dollars of the mean task, not only their ratios.
        self.assertIn("| design | 15, 30 | 1,000, 1,000 | 1,000, 2,000 | 0.024, 0.044 |", report.markdown({"claude-opus-5-6": made}))

    def test_an_unknown_token_count_is_not_a_cost_of_zero(self):
        self.assertIsNone(report.cost("claude-opus-5-6", None))

    def test_a_page_that_does_not_open_scores_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            write(out, {"baseline": [("x", True, 10)], "riffs": [("x", True, 10)]})
            lines = [json.loads(line) for line in (out / "grades.jsonl").read_text().splitlines()]
            lines[1]["checks"] = [{"name": "a", "ok": False, "kind": "must"}]
            (out / "grades.jsonl").write_text("".join(json.dumps(g) + "\n" for g in lines))
            quality = report.build(out)["claude-opus-5-6"]["measures"]["design"]["quality"]
        self.assertEqual((quality["tasks"], quality["riffs"]), (1, 0.0))

    def test_the_sign_test(self):
        self.assertAlmostEqual(report.sign_test(5, 0), 0.0625)
        self.assertEqual(report.sign_test(3, 3), 1.0)


class Judge(unittest.TestCase):
    def compare(self, choose, missing=()):
        task = next(t for t in judge.TASKS if t.look == "drawing")
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for arm in ("baseline", "riffs"):
                shots = out / "work" / arm / "shots"
                shots.mkdir(parents=True)
                if arm not in missing:
                    (shots / "drawing.png").write_text(arm)
            pair = {"task": task.id, "repeat": 0, "model": "m", "baseline": "baseline", "riffs": "riffs"}
            with mock.patch.object(judge, "picture", lambda path: {"type": "image", "of": path.read_text()}), \
                 mock.patch.object(judge, "ask", lambda model, content: choose([c["of"] for c in content if c["type"] == "image"], content)):
                return judge.compare(out, "j", pair)

    def test_a_liking_for_the_first_place_is_a_tie(self):
        scores = {a: 5 for a in judge.ASPECTS}
        said = lambda better, order: {"better": better, "first": scores, "second": scores, "usage": None}
        self.assertEqual(self.compare(lambda order, _: said("first", order))["winner"], "tie")
        self.assertEqual(self.compare(lambda order, _: said("first" if order[0] == "riffs" else "second", order))["winner"], "riffs")
        self.assertEqual(self.compare(lambda order, _: said("first" if order[0] == "baseline" else "second", order))["winner"], "baseline")

    def test_the_judge_is_not_told_which_arm_is_which(self):
        def look(order, content):
            words = " ".join(c["text"] for c in content if c["type"] == "text").lower()
            self.assertNotIn("riff", words)
            self.assertNotIn("baseline", words)
            return {"better": "tie", "first": {a: 5 for a in judge.ASPECTS}, "second": {a: 5 for a in judge.ASPECTS}, "usage": None}

        self.compare(look)

    def test_nothing_loses_to_something(self):
        self.assertEqual(self.compare(None, missing=("riffs",))["winner"], "baseline")
        self.assertEqual(self.compare(None, missing=("baseline", "riffs"))["winner"], "tie")


class Run(unittest.TestCase):
    def test_a_folder_name_is_stable_and_does_not_show_the_arm(self):
        names = {run.folder(Path("o"), arm, "t", 0, "m").name for arm in run.ARMS}
        self.assertEqual(len(names), 2)
        self.assertFalse(any(arm in name for arm in run.ARMS for name in names))
        self.assertEqual(run.folder(Path("o"), "riffs", "t", 0, "m"), run.folder(Path("o"), "riffs", "t", 0, "m"))


if __name__ == "__main__":
    unittest.main()
