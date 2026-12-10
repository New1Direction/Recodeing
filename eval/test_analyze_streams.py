"""eval/analyze_streams.py: failed edits by cause and truncation, from trial event streams.

Each test builds a small event stream in the shape `recode --stream-json` and
`claude -p --output-format stream-json` print. No model, key or network is used.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval import analyze_streams as az  # noqa: E402


def call(call_id: str, name: str, args: dict) -> dict:
    return {"type": "assistant", "message": {"content": [{"type": "tool_use", "id": call_id, "name": name, "input": args}]}}


def answer(call_id: str, content: str, is_error: bool = False, **extra: object) -> dict:
    event = {
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": call_id, "content": content, "is_error": is_error}]},
    }
    event.update(extra)
    return event


READ_PAGE = "1: a\n2: b\n[Showing lines 1-2 of 9 total. Continue with offset=3.]"


class CallPairingTests(unittest.TestCase):
    def test_each_result_is_paired_with_the_call_that_asked_for_it(self) -> None:
        events = [call("t1", "read_file", {"path": "a.py"}), answer("t1", "1: a")]

        calls = list(az.tool_calls(events))

        self.assertEqual([(c.name, c.args, c.content, c.is_error) for c in calls], [("read_file", {"path": "a.py"}, "1: a", False)])

    def test_a_result_given_as_parts_is_joined(self) -> None:
        events = [call("t1", "Read", {}), answer("t1", [{"type": "text", "text": "x"}, {"type": "text", "text": "y"}])]

        self.assertEqual(next(az.tool_calls(events)).content, "x\ny")


class EditFailureTests(unittest.TestCase):
    def test_recode_edit_refusals_are_grouped_by_cause(self) -> None:
        cases = {
            "Read `a.py` with read_file before editing or overwriting an existing file.": "not_read_first",
            'old_text did not match "a.py" (closest match is line 3)': "text_not_found",
            'old_text matched more than one place (2 matches in "a.py")': "ambiguous_match",
            "old_text and new_text must differ": "no_op_replacement",
            "the reviewed target region changed before apply; current region text:": "stale_file",
            "the review_id is unknown or expired; run patch(dry_run=true) for a fresh preview": "stale_review_id",
            "path is outside the project": "path_outside_project",
            "parent traversal is not allowed": "path_outside_project",
            '"a.py" contains recognized credential-like text': "credential_refused",
            "unexpected patch input field(s): __unparsedToolInput": "malformed_input",
            "the `patch` call's input was not valid JSON (trailing characters at line 1 column 314), "
            "so nothing ran; send the call again with its input as one JSON object": "malformed_input",
            "the `write_file` call's input must be a JSON object, so nothing ran; "
            "send the call again with its input as one JSON object": "malformed_input",
            "replacement ranges overlap in \"a.py\"": "overlapping_edits",
        }
        for text, cause in cases.items():
            with self.subTest(text=text):
                self.assertEqual(az.edit_failure_cause("recode", text), cause)

    def test_claude_code_edit_refusals_are_grouped_by_the_same_causes(self) -> None:
        cases = {
            "<tool_use_error>File has not been read yet. Read it first before writing to it.</tool_use_error>": "not_read_first",
            "<tool_use_error>String to replace not found in file.\nString: foo</tool_use_error>": "text_not_found",
            "<tool_use_error>Found 3 matches of the string to replace, but replace_all is false.</tool_use_error>": "ambiguous_match",
            "<tool_use_error>No changes to make: old_string and new_string are exactly the same.</tool_use_error>": "no_op_replacement",
            "<tool_use_error>File has been modified since read, either by the user or by a linter.</tool_use_error>": "stale_file",
        }
        for text, cause in cases.items():
            with self.subTest(text=text):
                self.assertEqual(az.edit_failure_cause("claude_code", text), cause)

    def test_every_wording_of_a_stale_or_unread_file_has_its_cause(self) -> None:
        for text, cause in (
            ("a patch target changed externally since read_file; re-read the file", "stale_file"),
            ("direct patch apply requires prior read_file hash for each updated file", "not_read_first"),
            ("read a.rs with read_file before patching it directly, or run patch(dry_run=true)", "not_read_first"),
            ('read "a.rs", "c.rs" with read_file before patching, then send the same patch again; nothing was written', "not_read_first"),
            ("direct patch apply (without review_id) only supports up to 2 non-delete file edits", "direct_patch_file_cap"),
        ):
            with self.subTest(text=text):
                self.assertEqual(az.edit_failure_cause("recode", text), cause)

    def test_an_unknown_refusal_is_kept_as_other_not_dropped(self) -> None:
        self.assertEqual(az.edit_failure_cause("recode", "something new went wrong"), "other")

    def test_only_edit_tools_count_as_edits(self) -> None:
        self.assertTrue(az.is_edit("recode", "patch"))
        self.assertTrue(az.is_edit("claude_code", "MultiEdit"))
        self.assertFalse(az.is_edit("recode", "read_file"))
        self.assertFalse(az.is_edit("claude_code", "Bash"))


class RecodeTruncationTests(unittest.TestCase):
    def truncation(self, name: str, args: dict, content: str) -> tuple[bool, bool]:
        events = [call("t1", name, args), answer("t1", content)]
        c = next(az.tool_calls(events))
        return az.runner_truncated("recode", c), az.cut_by_harness("recode", c)

    def test_a_page_the_model_asked_for_is_not_a_cut(self) -> None:
        self.assertEqual(self.truncation("read_file", {"path": "a.py", "limit": 2}, READ_PAGE), (True, False))

    def test_a_read_cut_short_of_the_limit_asked_is_a_cut(self) -> None:
        self.assertEqual(self.truncation("read_file", {"path": "a.py", "limit": 400}, READ_PAGE), (True, True))

    def test_a_read_with_no_limit_that_stops_early_is_a_cut(self) -> None:
        self.assertEqual(self.truncation("read_file", {"path": "a.py"}, READ_PAGE), (True, True))

    def test_a_search_the_harness_stopped_is_a_cut(self) -> None:
        self.assertEqual(self.truncation("search_code", {"pattern": "x"}, "a.py:1: x\n[search stopped at 50 matches]"), (True, True))

    def test_a_search_stopped_at_the_max_results_the_model_set_is_not_a_cut(self) -> None:
        stopped = 'a.md:1: x\n[search stopped at the result limit; top matching files: "a.md" (30); results may be incomplete]'

        self.assertEqual(self.truncation("search_code", {"pattern": "x", "max_results": 30}, stopped), (True, False))
        self.assertEqual(self.truncation("search_code", {"pattern": "x"}, stopped), (True, True))

    def test_a_search_with_max_results_that_the_harness_also_cut_is_a_cut(self) -> None:
        stopped = "a.md:1: x\n[search stopped at the result limit]\n[truncated at 24 KiB]"

        self.assertEqual(self.truncation("search_code", {"pattern": "x", "max_results": 30}, stopped), (True, True))

    def test_a_whole_result_is_neither(self) -> None:
        self.assertEqual(self.truncation("read_file", {"path": "a.py"}, "1: a\n2: b"), (False, False))


class ClaudeCodeRunnerTruncationTests(unittest.TestCase):
    def test_the_runner_counts_the_word_truncated_anywhere(self) -> None:
        events = [call("t1", "Read", {"file_path": "/w/a.py"}), answer("t1", "     1\t# output is truncated by design")]

        self.assertTrue(az.runner_truncated("claude_code", next(az.tool_calls(events))))


def read_meta(num: int, start: int, total: int) -> dict:
    return {"type": "text", "file": {"filePath": "/w/a.py", "numLines": num, "startLine": start, "totalLines": total}}


class ClaudeCodeCutTests(unittest.TestCase):
    def cut(self, name: str, args: dict, content: str, is_error: bool = False, meta: dict | None = None) -> bool | None:
        events = [call("t1", name, args), answer("t1", content, is_error, **({"tool_use_result": meta} if meta else {}))]
        return az.cut_by_harness("claude_code", next(az.tool_calls(events)))

    def test_a_read_that_stops_short_with_no_limit_is_a_cut(self) -> None:
        self.assertIs(True, self.cut("Read", {"file_path": "/w/a.py"}, "1\tx", meta=read_meta(2000, 1, 5000)))

    def test_a_page_the_model_asked_for_is_not_a_cut(self) -> None:
        self.assertIs(False, self.cut("Read", {"file_path": "/w/a.py", "offset": 10, "limit": 50}, "10\tx", meta=read_meta(50, 10, 5000)))

    def test_a_whole_file_is_not_a_cut(self) -> None:
        self.assertIs(False, self.cut("Read", {"file_path": "/w/a.py"}, "1\tx", meta=read_meta(84, 1, 84)))

    def test_a_read_refused_for_size_is_a_cut(self) -> None:
        text = "File content (30123 tokens) exceeds maximum allowed tokens (25000). Use offset and limit."
        self.assertIs(True, self.cut("Read", {"file_path": "/w/a.py"}, text, is_error=True))

    def test_shell_output_cut_in_the_middle_is_a_cut(self) -> None:
        self.assertIs(True, self.cut("Bash", {"command": "make"}, "start\n\n... [14520 characters truncated] ...\n\nend"))

    def test_shell_output_saved_to_a_file_is_a_cut(self) -> None:
        self.assertIs(True, self.cut("Bash", {"command": "make"}, "<persisted-output>\nOutput too large (80KB). Full output saved to: /t/o.txt"))

    def test_a_cut_inside_a_json_result_is_a_cut(self) -> None:
        text = '{"message":"Stopped task: (python3 - <<EOF\\nstart\\n\\n... [14520 characters truncated] ...\\n\\nend)"}'
        self.assertIs(True, self.cut("TaskStop", {"task_id": "b1"}, text))

    def test_a_file_that_says_truncated_is_not_a_cut(self) -> None:
        self.assertIs(False, self.cut("Read", {"file_path": "/w/a.py"}, "     1\t# output is truncated by design", meta=read_meta(1, 1, 1)))


class SummaryTests(unittest.TestCase):
    STALE = "a patch target changed externally since read_file; re-read the file"

    def stale_then_ok(self) -> list[az.Call]:
        events = [
            call("t1", "patch", {"edits": []}),
            answer("t1", self.STALE, is_error=True),
            call("t2", "patch", {"edits": []}),
            answer("t2", "old_text and new_text must differ", is_error=True),
            call("t3", "patch", {"edits": []}),
            answer("t3", "ok"),
        ]
        return list(az.tool_calls(events))

    def test_a_task_that_changes_its_file_mid_run_leaves_its_stale_refusals_out(self) -> None:
        summary = az.summarize("recode", self.stale_then_ok(), changes_files_mid_run=True)

        self.assertEqual(summary["failed_edit_pct"], 66.67)
        self.assertEqual(summary["failed_edit_excl_outside_change_pct"], 50.0)

    def test_other_tasks_count_every_stale_refusal(self) -> None:
        summary = az.summarize("recode", self.stale_then_ok())

        self.assertEqual(summary["failed_edit_excl_outside_change_pct"], 66.67)

    def test_only_mid_run_tasks_are_known_to_change_files(self) -> None:
        self.assertIn("rb_click_parser_conflict", az.MID_RUN_CHANGE_TASKS)
        self.assertNotIn("ctrl_click_formatting_ansi_dl", az.MID_RUN_CHANGE_TASKS)
        self.assertNotIn("stale_unrelated_click", az.MID_RUN_CHANGE_TASKS)

    def test_rates_are_unknown_not_zero_when_nothing_was_attempted(self) -> None:
        summary = az.summarize("recode", [])

        self.assertIsNone(summary["failed_edit_pct"])
        self.assertIsNone(summary["runner_truncated_pct"])

    def test_counts_and_causes_add_up(self) -> None:
        events = [
            call("t1", "patch", {"edits": []}),
            answer("t1", "Read `a.py` with read_file before editing or overwriting an existing file.", is_error=True),
            call("t2", "patch", {"edits": []}),
            answer("t2", "ok"),
            call("t3", "read_file", {"path": "a.py", "limit": 2}),
            answer("t3", READ_PAGE),
        ]

        summary = az.summarize("recode", list(az.tool_calls(events)))

        self.assertEqual(summary["edit_calls"], 2)
        self.assertEqual(summary["failed_edits"], 1)
        self.assertEqual(summary["failed_edit_pct"], 50.0)
        self.assertEqual(summary["causes"], {"not_read_first": 1})
        self.assertEqual(summary["runner_truncated"], 1)
        self.assertEqual(summary["cut_by_harness"], 0)



def row(config: str, task: str, run: int, **values: float | None) -> dict:
    return {"config": config, "model_alias": "sonnet", "task_id": task, "run_idx": run, **values}


class PairingTests(unittest.TestCase):
    def test_trials_pair_on_task_and_run_where_both_observed_the_value(self) -> None:
        rows = [
            row("cand", "t1", 0, cut_pct=10.0),
            row("base", "t1", 0, cut_pct=4.0),
            row("cand", "t1", 1, cut_pct=None),
            row("base", "t1", 1, cut_pct=2.0),
            row("cand", "t2", 0, cut_pct=6.0),
        ]

        delta = az.paired_delta(rows, "cand", "base", "cut_pct")

        self.assertEqual(delta["n_pairs"], 1)
        self.assertEqual(delta["mean"], 6.0)

    def test_no_pairs_is_unknown_not_zero(self) -> None:
        self.assertIsNone(az.paired_delta([row("cand", "t1", 0, cut_pct=1.0)], "cand", "base", "cut_pct"))


if __name__ == "__main__":
    unittest.main()
