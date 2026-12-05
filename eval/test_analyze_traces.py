"""Tests for eval/analyze_traces.py on run_matrix trials: a null count is unknown, not a crash or 0.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

from eval import analyze_traces  # noqa: E402


def trial(task_id: str, tool_calls: int | None, passed: bool = True) -> dict:
    return {"task_id": task_id, "passed": passed, "tool_calls": tool_calls}


class TrialsMatrixTests(unittest.TestCase):
    def analyze(self, rows: list[dict]) -> tuple[dict, str]:
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            (run_dir / "trials.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
            result = analyze_traces.analyze_trials_matrix(run_dir)
            report = (run_dir / "failure_analysis.md").read_text(encoding="utf-8")
        return result, report

    def test_unknown_tool_calls_are_left_out_of_the_average(self) -> None:
        result, report = self.analyze([trial("a", 4), trial("b", None), trial("c", 8)])

        self.assertEqual(result["avg_tool_calls"], 6.0)
        self.assertEqual(result["unknown_tool_calls"], 1)
        self.assertIn("1 trial(s) unknown", report)

    def test_average_is_unknown_when_no_trial_reports_tool_calls(self) -> None:
        result, report = self.analyze([trial("a", None), trial("b", None, passed=False)])

        self.assertIsNone(result["avg_tool_calls"])
        self.assertIn("**Avg tool calls/trial**: unknown", report)
        self.assertEqual(result["passed"], 1)


if __name__ == "__main__":
    unittest.main()
