"""Each trial's raw event stream, kept by eval/run_matrix.py when --streams-dir is given.

The streams are what failed edits and truncations are counted from after a run, for every
harness the same way. A trial killed at its timeout must keep what it printed before the kill.
These tests run eval/testdata/fake_codex.py in place of `claude` and `recode`; no model, key or
network is used.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval import run_matrix  # noqa: E402
from eval.test_run_matrix_tokens import (  # noqa: E402
    CLAUDE_INIT,
    HANG,
    MAX_REQUESTS,
    SHORT_TIMEOUT_S,
    TRIAL_TIMEOUT_S,
    FakeCliTestCase,
    assistant,
    make_task,
    result,
    usage,
)


class StreamLogCase(FakeCliTestCase):
    def run_logged(self, steps: list[dict], timeout_s: int = TRIAL_TIMEOUT_S) -> tuple[dict, Path]:
        log = self.tmp / "streams" / "trial.jsonl"
        runner = run_matrix._run_claude_code_trial if self.kind == "claude_code" else run_matrix._run_recode_trial
        metrics = runner(
            self.config(steps), "sonnet", make_task(), self.workdir, MAX_REQUESTS, timeout_s, stream_log=log
        )
        return metrics, log

    def events_in(self, log: Path) -> list[dict]:
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]

    def check_every_event_of_a_finished_trial_is_kept(self) -> None:
        steps = [CLAUDE_INIT, assistant("msg_1"), result(usage())]

        _, log = self.run_logged(steps)

        self.assertEqual(self.events_in(log), [step["event"] for step in steps])

    def check_a_trial_killed_at_its_timeout_keeps_what_it_printed(self) -> None:
        steps = [CLAUDE_INIT, assistant("msg_1"), HANG]

        metrics, log = self.run_logged(steps, timeout_s=SHORT_TIMEOUT_S)

        self.assertEqual(metrics["runner_error"], "timeout")
        self.assertEqual(self.events_in(log), [steps[0]["event"], steps[1]["event"]])


class ClaudeCodeStreamTests(StreamLogCase):
    kind = "claude_code"

    def test_every_event_of_a_finished_trial_is_kept(self) -> None:
        self.check_every_event_of_a_finished_trial_is_kept()

    def test_a_trial_killed_at_its_timeout_keeps_what_it_printed(self) -> None:
        self.check_a_trial_killed_at_its_timeout_keeps_what_it_printed()


class RecodeStreamTests(StreamLogCase):
    kind = "recode"

    def test_every_event_of_a_finished_trial_is_kept(self) -> None:
        self.check_every_event_of_a_finished_trial_is_kept()

    def test_a_trial_killed_at_its_timeout_keeps_what_it_printed(self) -> None:
        self.check_a_trial_killed_at_its_timeout_keeps_what_it_printed()


class StreamPathTests(unittest.TestCase):
    def test_each_trial_has_its_own_stream_file(self) -> None:
        cfg = run_matrix.ConfigSpec(name="head", kind="recode", target="recode")

        path = run_matrix.stream_log_path(Path("/runs/streams"), cfg, "sonnet", make_task(), 1)

        self.assertEqual(path, Path("/runs/streams/head__sonnet__fake_task__r1.jsonl"))

    def test_no_directory_keeps_no_stream(self) -> None:
        cfg = run_matrix.ConfigSpec(name="head", kind="recode", target="recode")

        self.assertIsNone(run_matrix.stream_log_path(None, cfg, "sonnet", make_task(), 0))


if __name__ == "__main__":
    unittest.main()
