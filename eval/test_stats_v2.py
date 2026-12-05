"""Tests for eval/stats_v2.py: a value that was not observed (null) is left out, never read as 0.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

from eval import stats_v2  # noqa: E402

UNKNOWN_CODEX_COUNTS = {
    "requests_used": None,
    "cap_hit": None,
    "failed_edit_rate_pct": None,
    "truncated_output_rate_pct": None,
}


def row(task_id: str, config: str = "codex_cli", **overrides: object) -> dict:
    fields = {
        "status": "completed",
        "error_taxonomy": "ok",
        "config": config,
        "model_alias": "sonnet",
        "suite": "hard",
        "task_id": task_id,
        "run_idx": 0,
        "passed": True,
        "grader_consistent": True,
        "requests_used": 5,
        "cap_hit": False,
        "input_tokens": 10,
        "cached_tokens": 90,
        "output_tokens": 20,
        "total_tokens": 120,
        "wall_time_s": 30.0,
        "failed_edit_rate_pct": 0.0,
        "truncated_output_rate_pct": 0.0,
    }
    fields.update(overrides)
    return fields


class UnknownValueTests(unittest.TestCase):
    def test_unknown_values_are_left_out_of_means(self) -> None:
        rows = [
            row("a", total_tokens=100, **UNKNOWN_CODEX_COUNTS),
            row("b", input_tokens=None, cached_tokens=None, output_tokens=None, total_tokens=None, **UNKNOWN_CODEX_COUNTS),
        ]

        summary = stats_v2.summarize_config(rows, None)

        self.assertEqual(summary["total_tokens"][0], 100.0)
        self.assertEqual(summary["unknown_counts"]["total_tokens"], 1)

    def test_metric_with_no_known_value_is_null_not_zero(self) -> None:
        rows = [row("a", **UNKNOWN_CODEX_COUNTS), row("b", **UNKNOWN_CODEX_COUNTS)]

        summary = stats_v2.summarize_config(rows, None)

        for metric in ("requests_used", "cap_hit_pct", "failed_edit_rate_pct", "truncated_output_rate_pct"):
            with self.subTest(metric=metric):
                self.assertIsNone(summary[metric])
        self.assertEqual(summary["unknown_counts"]["requests_used"], 2)
        self.assertEqual(summary["pass_rate_pct"][0], 100.0)

    def test_paired_token_delta_uses_only_pairs_known_on_both_sides(self) -> None:
        base = [row("a", config="baseline", total_tokens=100), row("b", config="baseline", total_tokens=300)]
        cand = [row("a", total_tokens=150), row("b", total_tokens=None)]

        summary = stats_v2.summarize_config(cand, base)

        self.assertEqual(summary["delta_total_tokens"][0], 50.0)
        self.assertIsNotNone(summary["delta_pass_pct"])

    def test_paired_token_delta_is_null_when_no_pair_is_known(self) -> None:
        base = [row("a", config="baseline"), row("b", config="baseline")]
        cand = [row("a", total_tokens=None), row("b", total_tokens=None)]

        summary = stats_v2.summarize_config(cand, base)

        self.assertIsNone(summary["delta_total_tokens"])
        self.assertIsNotNone(summary["delta_pass_pct"])

    def test_fully_known_rows_summarise_as_before(self) -> None:
        rows = [row("a"), row("b", requests_used=7, cap_hit=True)]

        summary = stats_v2.summarize_config(rows, None)

        self.assertEqual(summary["requests_used"][0], 6.0)
        self.assertEqual(summary["cap_hit_pct"][0], 50.0)
        self.assertEqual(summary["total_tokens"][0], 120.0)
        self.assertEqual(set(summary["unknown_counts"].values()), {0})


if __name__ == "__main__":
    unittest.main()
