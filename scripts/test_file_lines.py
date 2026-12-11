"""Tests for scripts/file_lines.py, the 800-line ratchet. No network; git runs in a temp folder."""

from __future__ import annotations

import io
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

import file_lines
from file_lines import LIMIT, check, count_lines, lowered, parse_baseline, render_baseline


class CountLinesTest(unittest.TestCase):
    def test_counts_a_last_line_without_a_newline(self) -> None:
        self.assertEqual(count_lines(b"a\nb\n"), 2)
        self.assertEqual(count_lines(b"a\nb"), 2)
        self.assertEqual(count_lines(b""), 0)


class CheckTest(unittest.TestCase):
    def test_a_new_file_over_the_limit_fails(self) -> None:
        problems = check({"big.rs": LIMIT + 1, "small.rs": LIMIT}, {})
        self.assertEqual(len(problems), 1)
        self.assertIn("`big.rs` has 801 lines", problems[0])

    def test_a_listed_file_may_not_grow(self) -> None:
        problems = check({"big.rs": 1201}, {"big.rs": 1200})
        self.assertEqual(len(problems), 1)
        self.assertIn("`big.rs` grew from 1200 to 1201 lines", problems[0])

    def test_a_listed_file_at_its_baseline_passes(self) -> None:
        self.assertEqual(check({"big.rs": 1200}, {"big.rs": 1200}), [])

    def test_a_listed_file_that_shrank_asks_for_the_baseline_to_be_lowered(self) -> None:
        for counts in ({"big.rs": 1100}, {"big.rs": 300}, {}):
            problems = check(counts, {"big.rs": 1200})
            self.assertEqual(len(problems), 1, counts)
            self.assertIn("--update", problems[0])


class LoweredTest(unittest.TestCase):
    def test_lowers_shrunk_files_and_drops_those_under_the_limit_or_gone(self) -> None:
        baseline = {"a.rs": 1200, "b.rs": 1000, "c.rs": 900, "d.rs": 950}
        counts = {"a.rs": 1100, "b.rs": 1000, "c.rs": 400}
        self.assertEqual(lowered(baseline, counts), {"a.rs": 1100, "b.rs": 1000})

    def test_never_raises_or_adds(self) -> None:
        baseline = {"a.rs": 1200}
        counts = {"a.rs": 1300, "new.rs": 2000}
        self.assertEqual(lowered(baseline, counts), {"a.rs": 1200})


class BaselineFormatTest(unittest.TestCase):
    def test_round_trips_and_skips_comments(self) -> None:
        text = render_baseline({"b.rs": 900, "a.rs": 1200})
        self.assertTrue(text.startswith("#"))
        self.assertEqual(parse_baseline(text), {"a.rs": 1200, "b.rs": 900})

    def test_a_malformed_line_is_an_error_not_skipped(self) -> None:
        with self.assertRaises(ValueError):
            parse_baseline("1200 a.rs\nnot-a-number b.rs\n")
        with self.assertRaises(ValueError):
            parse_baseline("1200 a.rs\n1300 a.rs\n")


class MainTest(unittest.TestCase):
    """The real path: tracked files from git in a temp repository."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        (self.root / "big.rs").write_text("x\n" * 900)
        (self.root / "small.py").write_text("x\n" * 10)
        (self.root / "notes.md").write_text("x\n" * 5000)
        (self.root / "untracked.rs").write_text("x\n" * 5000)
        subprocess.run(["git", "add", "big.rs", "small.py", "notes.md"], cwd=self.root, check=True)
        self.baseline = self.root / "baseline.txt"

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def run_main(self, *args: str) -> tuple[int, str]:
        out = io.StringIO()
        with redirect_stdout(out):
            code = file_lines.main([*args, "--root", str(self.root), "--baseline", str(self.baseline)])
        return code, out.getvalue()

    def test_fails_on_a_tracked_source_file_over_the_limit_and_ignores_other_files(self) -> None:
        self.baseline.write_text("")
        code, out = self.run_main()
        self.assertEqual(code, 1)
        self.assertIn("`big.rs` has 900 lines", out)
        self.assertNotIn("notes.md", out)
        self.assertNotIn("untracked.rs", out)

    def test_passes_with_the_file_listed_and_update_lowers_it_after_a_split(self) -> None:
        self.baseline.write_text("900 big.rs\n")
        self.assertEqual(self.run_main()[0], 0)

        (self.root / "big.rs").write_text("x\n" * 850)
        self.assertEqual(self.run_main()[0], 1)
        self.assertEqual(self.run_main("--update")[0], 0)
        self.assertEqual(parse_baseline(self.baseline.read_text()), {"big.rs": 850})
        self.assertEqual(self.run_main()[0], 0)

    def test_a_missing_baseline_file_is_an_error(self) -> None:
        code, out = self.run_main()
        self.assertEqual(code, 2)
        self.assertIn("baseline.txt", out)


if __name__ == "__main__":
    unittest.main()
