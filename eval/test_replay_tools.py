"""Replaying a saved trial's tool calls through a Recodeing build, with no model.

Run with: python3 -B -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval.replay_script import mock_script_from_stream, tool_results  # noqa: E402
from eval.analyze_streams import MID_RUN_CHANGE_TASKS  # noqa: E402
from eval.replay_tools import compare_results, stream_counts, summarize  # noqa: E402
from eval.run_matrix import ConfigSpec, recode_command  # noqa: E402

OLD_ROOT = "/private/var/folders/x1/T/v2-recode_a-task-r0-abc"
OLD = f"{OLD_ROOT}/repo"
NEW = Path("/tmp/new-root/repo")


def line(obj: dict) -> str:
    return json.dumps(obj)


def assistant(blocks: list[dict], parent: str | None = None, stop: str = "tool_use") -> str:
    message = {"content": blocks, "stop_reason": stop}
    return line({"type": "assistant", "message": message, "parent_tool_use_id": parent})


def result(call_id: str, text: str, is_error: bool = False) -> str:
    block = {"type": "tool_result", "tool_use_id": call_id, "content": text, "is_error": is_error}
    return line({"type": "user", "message": {"content": [block]}, "parent_tool_use_id": None})


def use(call_id: str, name: str, tool_input: object) -> dict:
    return {"type": "tool_use", "id": call_id, "name": name, "input": tool_input}


INIT = line({"type": "system", "subtype": "init", "cwd": OLD})
STREAM = [
    INIT,
    assistant(
        [
            {"type": "text", "text": "Looking."},
            use("c1", "read_file", {"path": f"{OLD}/src/a.py"}),
            use("c2", "execute_command", {"command": f"cd {OLD.removeprefix('/private')} && ls {OLD_ROOT}/claude-tmp"}),
        ]
    ),
    result("c2", "a.py"),
    result("c1", "1: x = 1"),
    assistant([use("c3", "write_file", {"path": "t.py", "content": "x"})]),
    result("c3", "path is outside the project", is_error=True),
    assistant([{"type": "text", "text": "Done."}], stop="end_turn"),
    "not json",
]


def patch_stream(previous_is_dry_run: bool) -> list[str]:
    first = {"dry_run": previous_is_dry_run, "edits": [{"path": "a.py", "old_text": "1", "new_text": "2"}]}
    applied = {"dry_run": False, "review_id": "f" * 64, "edits": first["edits"]}
    return [
        INIT,
        assistant([use("p1", "patch", first)]),
        result("p1", "Review ID: " + "a" * 64),
        assistant([use("p2", "patch", applied)]),
        result("p2", "applied"),
    ]


class MockScriptTest(unittest.TestCase):
    def test_each_reply_becomes_one_step(self) -> None:
        script, info = mock_script_from_stream(STREAM, NEW)
        self.assertEqual(script["format"], "recode-mock@v1")
        steps = script["steps"]
        self.assertEqual(len(steps), 3)
        self.assertEqual(steps[0]["text"], "Looking.")
        self.assertEqual([c["name"] for c in steps[0]["tool_calls"]], ["read_file", "execute_command"])
        self.assertEqual(steps[1], {"tool_calls": [{"id": "c3", "name": "write_file", "input": {"path": "t.py", "content": "x"}}]})
        self.assertEqual(steps[2], {"text": "Done."})
        self.assertEqual(info["replies"], 3)

    def test_old_trial_paths_point_into_the_new_trial(self) -> None:
        script, _ = mock_script_from_stream(STREAM, NEW)
        calls = script["steps"][0]["tool_calls"]
        self.assertEqual(calls[0]["input"]["path"], "/tmp/new-root/repo/src/a.py")
        self.assertEqual(calls[1]["input"]["command"], "cd /tmp/new-root/repo && ls /tmp/new-root/claude-tmp")

    def test_a_reply_cut_short_keeps_its_stop_reason(self) -> None:
        stream = [INIT, assistant([{"type": "text", "text": "half"}], stop="max_tokens")]
        script, _ = mock_script_from_stream(stream, NEW)
        self.assertEqual(script["steps"][0], {"text": "half", "stop": "max_tokens"})

    def test_an_applied_patch_uses_the_new_review_id_of_the_dry_run_just_before(self) -> None:
        script, info = mock_script_from_stream(patch_stream(previous_is_dry_run=True), NEW)
        self.assertEqual(script["steps"][1]["tool_calls"][0]["input"]["review_id"], "$review_id")
        self.assertEqual((info["review_ids_relinked"], info["review_ids_stale"]), (1, 0))

    def test_a_review_id_with_no_dry_run_just_before_is_kept_and_counted(self) -> None:
        script, info = mock_script_from_stream(patch_stream(previous_is_dry_run=False), NEW)
        self.assertEqual(script["steps"][1]["tool_calls"][0]["input"]["review_id"], "f" * 64)
        self.assertEqual((info["review_ids_relinked"], info["review_ids_stale"]), (0, 1))

    def test_the_old_scratchpad_moves_into_the_new_trial_and_is_listed_for_creation(self) -> None:
        old_pad = "/private/var/folders/x1/T/recode-scratch-AbC12/claude-501/-enc/u-1/scratchpad"
        stream = [
            INIT,
            assistant([use("s1", "execute_command", {"command": f"S='{old_pad}'\ncat > \"$S/e.py\" <<'EOF'\nx\nEOF"})]),
            assistant([use("s2", "write_file", {"path": f"{old_pad}/v.py", "content": "x"})]),
        ]
        script, info = mock_script_from_stream(stream, NEW)
        new_pad = "/tmp/new-root/replay-scratch/claude-501/-enc/u-1/scratchpad"
        self.assertTrue(script["steps"][0]["tool_calls"][0]["input"]["command"].startswith(f"S='{new_pad}'\n"))
        self.assertEqual(script["steps"][1]["tool_calls"][0]["input"]["path"], f"{new_pad}/v.py")
        self.assertEqual(info["scratch_dirs"], [new_pad])
        self.assertEqual(info["scratch_file_calls"], 1)

    def test_a_scratchpad_that_climbs_out_of_the_trial_is_not_listed(self) -> None:
        old_pad = "/private/var/folders/x1/T/recode-scratch-AbC12/../../../../etc/scratchpad"
        stream = [INIT, assistant([use("s1", "execute_command", {"command": f"ls {old_pad}"})])]
        _, info = mock_script_from_stream(stream, NEW)
        self.assertEqual(info["scratch_dirs"], [])

    def test_a_stream_without_an_init_line_is_refused(self) -> None:
        with self.assertRaisesRegex(ValueError, "init"):
            mock_script_from_stream(STREAM[1:], NEW)

    def test_a_stream_for_another_repo_is_refused(self) -> None:
        with self.assertRaisesRegex(ValueError, "repo"):
            mock_script_from_stream(STREAM, Path("/tmp/new-root/other"))

    def test_a_stream_with_helper_replies_is_refused(self) -> None:
        helper = assistant([use("h1", "read_file", {"path": "a.py"})], parent="c9")
        with self.assertRaisesRegex(ValueError, "helper"):
            mock_script_from_stream([*STREAM, helper], NEW)


class CompareTest(unittest.TestCase):
    def test_results_follow_call_order_not_finish_order(self) -> None:
        self.assertEqual(
            tool_results(STREAM),
            [("read_file", False, 8), ("execute_command", False, 4), ("write_file", True, 27)],
        )

    def test_a_call_with_no_result_has_an_unknown_outcome(self) -> None:
        self.assertEqual(tool_results(STREAM[:2]), [("read_file", None, 0), ("execute_command", None, 0)])

    def test_a_result_that_changed_is_found(self) -> None:
        before = [("read_file", False, 8), ("patch", True, 30), ("execute_command", False, 4)]
        after = [("read_file", False, 8), ("patch", False, 12), ("execute_command", True, 4)]
        diff = compare_results(before, after)
        self.assertEqual(diff["error_to_ok"], 1)
        self.assertEqual(diff["ok_to_error"], 1)
        self.assertEqual(diff["first_change"], 1)
        self.assertIsNone(diff["misaligned_at"])
        self.assertEqual((diff["chars_before"], diff["chars_after"]), (42, 24))

    def test_a_different_call_sequence_is_misaligned(self) -> None:
        before = [("read_file", False, 8), ("patch", True, 30)]
        after = [("read_file", False, 8)]
        self.assertEqual(compare_results(before, after)["misaligned_at"], 1)
        renamed = [("read_file", False, 8), ("write_file", True, 30)]
        self.assertEqual(compare_results(before, renamed)["misaligned_at"], 1)

    def test_identical_results_have_no_change(self) -> None:
        same = [("read_file", False, 8)]
        diff = compare_results(same, same)
        self.assertIsNone(diff["first_change"])
        self.assertIsNone(diff["misaligned_at"])


class SummaryTest(unittest.TestCase):
    def test_right_refusals_are_left_out_and_cuts_are_the_harness_own(self) -> None:
        rows = [{"passed": True, "edit_calls": 10, "failed_edits": 3, "expected_stale": 2, "tool_calls": 20, "cuts": 1}]
        s = summarize(rows)
        self.assertEqual((s["trials"], s["passed"], s["failed_edits"]), (1, 1, 1))
        self.assertEqual(s["failed_edit_pct"], 12.5)
        self.assertEqual(s["cut_pct"], 5.0)

    def test_unknown_counts_stay_unknown(self) -> None:
        rows = [
            {"passed": True, "edit_calls": 4, "failed_edits": 1, "expected_stale": 0, "tool_calls": 10, "cuts": 0},
            {"passed": False, "edit_calls": None, "failed_edits": None, "expected_stale": None, "tool_calls": None, "cuts": None},
        ]
        s = summarize(rows)
        self.assertEqual((s["trials"], s["passed"], s["failed_edits"], s["unknown"]), (2, 1, 1, 1))
        self.assertEqual(s["failed_edit_pct"], 25.0)
        self.assertEqual(s["cut_pct"], 0.0)

    def test_no_known_edits_gives_no_rate(self) -> None:
        unknown = {"passed": True, "edit_calls": None, "failed_edits": None, "expected_stale": None, "tool_calls": None, "cuts": None}
        s = summarize([unknown])
        self.assertIsNone(s["failed_edit_pct"])
        self.assertIsNone(s["cut_pct"])


class StreamCountsTest(unittest.TestCase):
    """Counts come from eval/analyze_streams.py's rules, the ones its paired CIs use."""

    def counts(self, task_id: str) -> dict:
        stale = "the reviewed target region changed before apply; current region text:\nx"
        stream = [
            INIT,
            assistant(
                [
                    use("r1", "read_file", {"path": "a.py", "limit": 70}),
                    use("s1", "search_code", {"pattern": "x"}),
                    use("p1", "patch", {"dry_run": False, "edits": []}),
                ]
            ),
            result("r1", "1: x\n[Showing lines 1-70 of 300 total. Continue with offset=71.]"),
            result("s1", "a.py:1: x\n[search stopped after 200 results]"),
            result("p1", stale, is_error=True),
        ]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "s.jsonl"
            path.write_text("\n".join(stream), encoding="utf-8")
            return stream_counts(path, task_id)

    def test_a_page_the_model_asked_for_is_not_a_cut_and_a_default_search_cap_is(self) -> None:
        self.assertEqual(self.counts("any_task")["cuts"], 1)

    def test_a_stale_refusal_is_right_only_where_the_task_changes_the_file(self) -> None:
        changing = sorted(MID_RUN_CHANGE_TASKS)[0]
        self.assertEqual(self.counts(changing)["expected_stale"], 1)
        self.assertEqual(self.counts("any_task")["expected_stale"], 0)
        self.assertEqual(self.counts("any_task")["failed_edits"], 1)


class ReplayCommandTest(unittest.TestCase):
    def test_a_replay_runs_the_script_instead_of_a_model(self) -> None:
        cfg = ConfigSpec(name="replay", kind="recode", target="/opt/recode", extra_args=("--x",))
        cmd = recode_command(cfg, "model-x", 60, "do it", mock_script=Path("/tmp/s.json"))
        self.assertNotIn("--provider", cmd)
        self.assertNotIn("--model", cmd)
        self.assertEqual(cmd[1:3], ["--mock", "/tmp/s.json"])
        self.assertIn("--x", cmd)
        self.assertEqual(cmd[-2:], ["-x", "do it"])

    def test_a_normal_arm_still_names_its_model(self) -> None:
        cmd = recode_command(ConfigSpec(name="a", kind="recode", target="/opt/recode"), "model-x", 60, "do it")
        self.assertEqual(cmd[1:5], ["--provider", "claude-agent", "--model", "model-x"])


if __name__ == "__main__":
    unittest.main()
