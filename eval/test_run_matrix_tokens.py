"""Token counts from the Claude Code and Recodeing runners in eval/run_matrix.py.

A token count that was not observed is null (unknown), never 0: a trial killed at its timeout or
at the request cap never sends its final `result` event, so its total is unknown. These tests run
eval/testdata/fake_codex.py, which replays any JSON event stream, in place of `claude` and
`recode`; no model, key or network is used.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import shlex
import sys
import tempfile
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
# run_matrix imports eval.run_eval, which imports its neighbours as top-level modules.
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval import run_matrix, stats_v2  # noqa: E402
from eval.tasks import TaskSpec  # noqa: E402

FAKE_CLI = EVAL_DIR / "testdata" / "fake_codex.py"
TOKEN_FIELDS = ("input_tokens", "output_tokens", "cache_read_tokens", "cache_creation_tokens")
RECORD_TOKEN_FIELDS = TOKEN_FIELDS + ("cached_tokens", "total_tokens")
TRIAL_TIMEOUT_S = 20
# Long enough for the fake to start Python on a cold CI runner.
SHORT_TIMEOUT_S = 3
MAX_REQUESTS = 60

HANG = {"kind": "hang"}
CLAUDE_INIT = {"kind": "emit", "event": {"type": "system", "subtype": "init", "model": "claude-sonnet-5-5"}}


def emit(event: dict) -> dict:
    return {"kind": "emit", "event": event}


def assistant(message_id: str) -> dict:
    return emit(
        {
            "type": "assistant",
            "message": {"id": message_id, "model": "claude-sonnet-5-5", "content": [{"type": "text", "text": "Working."}]},
        }
    )


def usage(**overrides: int | None) -> dict:
    fields: dict[str, int | None] = {
        "input_tokens": 12,
        "output_tokens": 340,
        "cache_read_input_tokens": 5000,
        "cache_creation_input_tokens": 700,
    }
    fields.update(overrides)
    return fields


def result(usage_block: dict | None, **extra: object) -> dict:
    event = {"type": "result", "subtype": "success", "is_error": False, "num_turns": 1, "usage": usage_block}
    event.update(extra)
    return emit(event)


def recode_meter(total_usage: dict) -> dict:
    return emit({"type": "system", "subtype": "meter", "usage": total_usage, "total_usage": total_usage})


def make_task() -> TaskSpec:
    return TaskSpec(
        id="fake_task",
        category="bug_fix",
        repo="tiny",
        prompt="Fix target.",
        setup=lambda workdir: None,
        verify=lambda workdir: (True, "ok"),
    )


class FakeCliTestCase(unittest.TestCase):
    kind = ""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.workdir = self.tmp / "tiny"
        self.workdir.mkdir()

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def config(self, steps: list[dict]) -> run_matrix.ConfigSpec:
        scenario = self.tmp / "scenario.json"
        scenario.write_text(json.dumps(steps), encoding="utf-8")
        wrapper = self.tmp / self.kind
        command = " ".join(shlex.quote(part) for part in (sys.executable, "-I", str(FAKE_CLI), str(scenario)))
        wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding="utf-8")
        wrapper.chmod(0o755)
        return run_matrix.ConfigSpec(name=self.kind, kind=self.kind, target=str(wrapper))

    def run_trial(self, steps: list[dict], timeout_s: int = TRIAL_TIMEOUT_S, max_requests: int = MAX_REQUESTS) -> dict:
        runner = run_matrix._run_claude_code_trial if self.kind == "claude_code" else run_matrix._run_recode_trial
        return runner(self.config(steps), "sonnet", make_task(), self.workdir, max_requests, timeout_s)

    def assert_tokens_unknown(self, metrics: dict) -> None:
        for field in TOKEN_FIELDS:
            with self.subTest(field=field):
                self.assertIsNone(metrics[field])


class ClaudeCodeTokenTests(FakeCliTestCase):
    kind = "claude_code"

    def test_timeout_records_unknown_tokens_not_zero(self) -> None:
        metrics = self.run_trial([CLAUDE_INIT, assistant("msg_1"), HANG], timeout_s=SHORT_TIMEOUT_S)

        self.assertEqual(metrics["runner_error"], "timeout")
        self.assert_tokens_unknown(metrics)

    def test_request_cap_kill_records_unknown_tokens(self) -> None:
        steps = [CLAUDE_INIT, assistant("msg_1"), assistant("msg_2"), HANG]

        metrics = self.run_trial(steps, max_requests=1)

        self.assertTrue(metrics["cap_hit"])
        self.assertEqual(metrics["runner_error"], "cap_hit (1 requests)")
        self.assert_tokens_unknown(metrics)

    def test_tokens_come_from_the_result_usage(self) -> None:
        metrics = self.run_trial([CLAUDE_INIT, assistant("msg_1"), result(usage())])

        self.assertEqual(metrics["input_tokens"], 12)
        self.assertEqual(metrics["output_tokens"], 340)
        self.assertEqual(metrics["cache_read_tokens"], 5000)
        self.assertEqual(metrics["cache_creation_tokens"], 700)

    def test_result_without_usage_records_unknown_tokens(self) -> None:
        metrics = self.run_trial([CLAUDE_INIT, assistant("msg_1"), result(None)])

        self.assert_tokens_unknown(metrics)

    def test_missing_usage_field_is_unknown(self) -> None:
        block = usage()
        del block["cache_creation_input_tokens"]

        metrics = self.run_trial([CLAUDE_INIT, result(block)])

        self.assertIsNone(metrics["cache_creation_tokens"])
        self.assertEqual(metrics["cache_read_tokens"], 5000)


class RecodeTokenTests(FakeCliTestCase):
    kind = "recode"

    def test_timeout_after_a_meter_records_unknown_tokens(self) -> None:
        # The meter is a running total; the request in flight at the kill is not in it.
        steps = [recode_meter(usage()), HANG]

        metrics = self.run_trial(steps, timeout_s=SHORT_TIMEOUT_S)

        self.assertEqual(metrics["runner_error"], "timeout")
        self.assert_tokens_unknown(metrics)

    def test_timeout_before_any_report_records_unknown_tokens(self) -> None:
        metrics = self.run_trial([HANG], timeout_s=SHORT_TIMEOUT_S)

        self.assert_tokens_unknown(metrics)

    def test_tokens_come_from_the_result_usage(self) -> None:
        steps = [recode_meter(usage(input_tokens=1)), result(usage())]

        metrics = self.run_trial(steps)

        self.assertEqual(metrics["input_tokens"], 12)
        self.assertEqual(metrics["output_tokens"], 340)
        self.assertEqual(metrics["cache_read_tokens"], 5000)
        self.assertEqual(metrics["cache_creation_tokens"], 700)

    def test_null_usage_fields_stay_unknown(self) -> None:
        # Recodeing reports null for a count the provider did not give.
        steps = [result(usage(cache_read_input_tokens=None, cache_creation_input_tokens=None))]

        metrics = self.run_trial(steps)

        self.assertEqual(metrics["input_tokens"], 12)
        self.assertIsNone(metrics["cache_read_tokens"])
        self.assertIsNone(metrics["cache_creation_tokens"])

    def test_null_usage_block_records_unknown_tokens(self) -> None:
        # Recodeing's `result` carries `"usage": null` when a request's outcome is unknown.
        steps = [recode_meter(usage()), result(None, subtype="error_during_execution", is_error=True, error="outcome_unknown")]

        metrics = self.run_trial(steps)

        self.assert_tokens_unknown(metrics)


class TimeoutRecordTests(FakeCliTestCase):
    kind = "claude_code"

    def test_timed_out_trial_record_and_stats_keep_tokens_unknown(self) -> None:
        repos = {"tiny": {"path": str(self.workdir)}}

        record = run_matrix.execute_one_trial(
            self.config([CLAUDE_INIT, assistant("msg_1"), HANG]),
            "fake-claude 0.0.0",
            "sonnet",
            make_task(),
            "floor",
            0,
            repos,
            MAX_REQUESTS,
            SHORT_TIMEOUT_S,
        )
        summary = stats_v2.summarize_config([json.loads(json.dumps(record))], None)

        self.assertEqual(record["error_taxonomy"], "timeout")
        for field in RECORD_TOKEN_FIELDS:
            with self.subTest(field=field):
                self.assertIsNone(record[field])
        self.assertIsNone(summary["total_tokens"])
        self.assertEqual(summary["unknown_counts"]["total_tokens"], 1)


if __name__ == "__main__":
    unittest.main()
