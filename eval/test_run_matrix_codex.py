"""Tests for the Codex CLI runner in eval/run_matrix.py.

They run eval/testdata/fake_codex.py in place of `codex exec --json`, so no model, key or network
is used. Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import os
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
# run_matrix imports eval.run_eval, which imports its neighbours as top-level modules.
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval import run_matrix  # noqa: E402
from eval.tasks import TaskSpec  # noqa: E402

FAKE_CODEX = EVAL_DIR / "testdata" / "fake_codex.py"
TARGET_REL = "src/target.py"
ORIGINAL_TEXT = "def target():\n    return 1\n"
MUTATION_TEXT = "# changed by the runner"
TRIAL_TIMEOUT_S = 20
FAKE_WAIT_S = 3.0
KILL_GRACE_S = 6.0
SLEEPER_EXIT_WAIT_S = 3.0
# Long enough for the fake to start Python and its child on a cold CI runner.
SHORT_TIMEOUT_S = 3
TEST_EXIT_GRACE_S = 0.5
ESCAPED_CHILD_S = 20

THREAD_STARTED = {"kind": "emit", "event": {"type": "thread.started", "thread_id": "thread-test"}}
TURN_STARTED = {"kind": "emit", "event": {"type": "turn.started"}}
AGENT_MESSAGE = {
    "kind": "emit",
    "event": {"type": "item.completed", "item": {"id": "item_9", "type": "agent_message", "text": "Done."}},
}

CODEX_UNKNOWN_FIELDS = ("requests_used", "tool_calls", "edit_calls", "failed_edits", "truncated_outputs", "cap_hit")
TOKEN_FIELDS = ("input_tokens", "output_tokens", "cache_read_tokens", "cache_creation_tokens")


def usage(**overrides: int) -> dict:
    fields = {
        "input_tokens": 1000,
        "cached_input_tokens": 600,
        "cache_write_input_tokens": 100,
        "output_tokens": 250,
        "reasoning_output_tokens": 50,
    }
    fields.update(overrides)
    return fields


def turn_completed(usage_fields: dict) -> dict:
    return {"kind": "emit", "event": {"type": "turn.completed", "usage": usage_fields}}


def turn_failed(message: str) -> dict:
    return {"kind": "emit", "event": {"type": "turn.failed", "error": {"message": message}}}


def stream_error(message: str) -> dict:
    return {"kind": "emit", "event": {"type": "error", "message": message}}


def make_fake_codex(tmp: Path, steps: list[dict]) -> str:
    scenario = tmp / "scenario.json"
    scenario.write_text(json.dumps(steps), encoding="utf-8")
    wrapper = tmp / "codex"
    command = " ".join(shlex.quote(part) for part in (sys.executable, "-I", str(FAKE_CODEX), str(scenario)))
    wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding="utf-8")
    wrapper.chmod(0o755)
    return str(wrapper)


def mutate_target(workdir: Path) -> None:
    path = workdir / TARGET_REL
    path.write_text(path.read_text(encoding="utf-8") + MUTATION_TEXT + "\n", encoding="utf-8")


def verify_mutation_kept(workdir: Path) -> tuple[bool, str]:
    kept = MUTATION_TEXT in (workdir / TARGET_REL).read_text(encoding="utf-8")
    return kept, "mutation kept" if kept else "mutation missing"


def make_task() -> TaskSpec:
    return TaskSpec(
        id="fake_mid_task",
        category="mid_task_change",
        repo="tiny",
        prompt="Fix target.",
        setup=lambda workdir: None,
        verify=verify_mutation_kept,
        mid_task_mutation_path=TARGET_REL,
        mid_task_trigger_substring="def target",
        mid_task_mutation=mutate_target,
    )


def kill_if_started(pid_file: Path) -> None:
    if not pid_file.exists():
        return
    try:
        os.kill(int(pid_file.read_text(encoding="utf-8")), signal.SIGKILL)
    except ProcessLookupError:
        pass


def process_alive(pid: int) -> bool:
    """True while `pid` runs. A killed child waiting to be reaped (a zombie) counts as gone."""
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(state) and not state.startswith("Z")


class CodexRunnerTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.workdir = self.tmp / "tiny"
        (self.workdir / "src").mkdir(parents=True)
        (self.workdir / TARGET_REL).write_text(ORIGINAL_TEXT, encoding="utf-8")
        self.marker = self.tmp / "fake-codex-saw"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def config(self, steps: list[dict]) -> run_matrix.ConfigSpec:
        return run_matrix.ConfigSpec(name="codex_cli", kind="codex_cli", target=make_fake_codex(self.tmp, steps))

    def run_trial(self, steps: list[dict], timeout_s: int = TRIAL_TIMEOUT_S) -> dict:
        return run_matrix._run_codex_cli_trial(self.config(steps), "sonnet", make_task(), self.workdir, 60, timeout_s)

    def wait_for_change_step(self, timeout_s: float = FAKE_WAIT_S) -> dict:
        return {
            "kind": "wait_for_text",
            "path": TARGET_REL,
            "text": MUTATION_TEXT,
            "timeout_s": timeout_s,
            "marker": str(self.marker),
        }


class MidTaskMutationTests(CodexRunnerTestCase):
    def test_mutation_fires_while_codex_is_still_running(self) -> None:
        steps = [
            THREAD_STARTED,
            TURN_STARTED,
            {"kind": "command", "path": TARGET_REL},
            self.wait_for_change_step(),
            AGENT_MESSAGE,
            turn_completed(usage()),
        ]

        metrics = self.run_trial(steps)

        self.assertTrue(metrics["mutated_mid_task"])
        self.assertEqual(self.marker.read_text(encoding="utf-8"), "seen")
        self.assertEqual(metrics["runner_error"], "")

    def test_failed_command_does_not_fire_mutation(self) -> None:
        steps = [
            THREAD_STARTED,
            TURN_STARTED,
            {"kind": "command", "path": TARGET_REL, "exit_code": 1},
            self.wait_for_change_step(timeout_s=0.5),
            turn_completed(usage()),
        ]

        metrics = self.run_trial(steps)

        self.assertFalse(metrics["mutated_mid_task"])
        self.assertEqual(self.marker.read_text(encoding="utf-8"), "not seen")
        self.assertEqual((self.workdir / TARGET_REL).read_text(encoding="utf-8"), ORIGINAL_TEXT)


class TokenAndRequestCountTests(CodexRunnerTestCase):
    def test_tokens_come_from_turn_completed_usage(self) -> None:
        steps = [THREAD_STARTED, TURN_STARTED, AGENT_MESSAGE, turn_completed(usage())]

        metrics = self.run_trial(steps)

        # Codex input_tokens include cached reads and cache writes; the record keeps them apart.
        self.assertEqual(metrics["input_tokens"], 300)
        self.assertEqual(metrics["cache_read_tokens"], 600)
        self.assertEqual(metrics["cache_creation_tokens"], 100)
        self.assertEqual(metrics["output_tokens"], 250)

    def test_counts_codex_does_not_report_are_unknown(self) -> None:
        steps = [THREAD_STARTED, TURN_STARTED, AGENT_MESSAGE, turn_completed(usage())]

        metrics = self.run_trial(steps)

        for field in CODEX_UNKNOWN_FIELDS:
            with self.subTest(field=field):
                self.assertIsNone(metrics[field])

    def test_missing_cache_write_field_is_unknown(self) -> None:
        old_usage = usage()
        del old_usage["cache_write_input_tokens"]
        steps = [THREAD_STARTED, TURN_STARTED, turn_completed(old_usage)]

        metrics = self.run_trial(steps)

        self.assertEqual(metrics["input_tokens"], 400)
        self.assertEqual(metrics["cache_read_tokens"], 600)
        self.assertIsNone(metrics["cache_creation_tokens"])
        self.assertEqual(metrics["output_tokens"], 250)

    def test_tokens_are_unknown_when_the_turn_fails(self) -> None:
        steps = [THREAD_STARTED, TURN_STARTED, turn_failed("stream disconnected"), {"kind": "exit", "code": 1}]

        metrics = self.run_trial(steps)

        for field in TOKEN_FIELDS:
            with self.subTest(field=field):
                self.assertIsNone(metrics[field])
        self.assertEqual(metrics["runner_error"], "stream disconnected")

    def test_all_zero_usage_is_unknown(self) -> None:
        # Codex sends a zeroed usage block when no token report reached it.
        zeroed = usage(
            input_tokens=0, cached_input_tokens=0, cache_write_input_tokens=0, output_tokens=0, reasoning_output_tokens=0
        )
        steps = [THREAD_STARTED, TURN_STARTED, turn_completed(zeroed)]

        metrics = self.run_trial(steps)

        for field in TOKEN_FIELDS:
            with self.subTest(field=field):
                self.assertIsNone(metrics[field])


class ErrorAndProcessTests(CodexRunnerTestCase):
    def test_transient_stream_error_before_completion_is_not_a_runner_error(self) -> None:
        steps = [
            THREAD_STARTED,
            TURN_STARTED,
            stream_error("Reconnecting... 1/5 (429 Too Many Requests)"),
            AGENT_MESSAGE,
            turn_completed(usage()),
        ]

        metrics = self.run_trial(steps)

        self.assertEqual(metrics["runner_error"], "")

    def test_stream_error_without_completion_is_the_runner_error(self) -> None:
        steps = [THREAD_STARTED, TURN_STARTED, stream_error("model not available"), {"kind": "exit", "code": 1}]

        metrics = self.run_trial(steps)

        self.assertEqual(metrics["runner_error"], "model not available")

    def test_timeout_kills_codex_and_its_children(self) -> None:
        pid_file = self.tmp / "sleeper.pid"
        steps = [THREAD_STARTED, {"kind": "spawn_sleeper", "pid_file": str(pid_file)}, {"kind": "hang"}]

        started = time.monotonic()
        metrics = self.run_trial(steps, timeout_s=SHORT_TIMEOUT_S)
        elapsed = time.monotonic() - started

        self.assertEqual(metrics["runner_error"], "timeout")
        self.assertLess(elapsed, SHORT_TIMEOUT_S + KILL_GRACE_S)
        self.assertTrue(pid_file.exists(), f"fake codex did not start its child within {SHORT_TIMEOUT_S}s")
        sleeper_pid = int(pid_file.read_text(encoding="utf-8"))
        deadline = time.monotonic() + SLEEPER_EXIT_WAIT_S
        while process_alive(sleeper_pid) and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertFalse(process_alive(sleeper_pid), "child of the fake codex outlived the timeout")
        for field in TOKEN_FIELDS:
            with self.subTest(field=field):
                self.assertIsNone(metrics[field])

    def test_timeout_returns_while_an_escaped_child_holds_the_output(self) -> None:
        # A daemonised child outside Codex's process group survives the group kill and keeps
        # stdout open. The runner must still return soon after the timeout, as communicate() did.
        pid_file = self.tmp / "escaped.pid"
        self.addCleanup(kill_if_started, pid_file)
        steps = [
            THREAD_STARTED,
            {"kind": "spawn_sleeper", "pid_file": str(pid_file), "escape": True, "seconds": ESCAPED_CHILD_S},
            {"kind": "hang"},
        ]

        started = time.monotonic()
        with mock.patch.object(run_matrix, "PROC_EXIT_GRACE_S", TEST_EXIT_GRACE_S):
            metrics = self.run_trial(steps, timeout_s=SHORT_TIMEOUT_S)
        elapsed = time.monotonic() - started

        self.assertEqual(metrics["runner_error"], "timeout")
        self.assertLess(elapsed, SHORT_TIMEOUT_S + KILL_GRACE_S)

    def test_large_stderr_does_not_stall_the_event_reader(self) -> None:
        steps = [
            {"kind": "stderr", "bytes": 1_000_000},
            THREAD_STARTED,
            TURN_STARTED,
            turn_completed(usage()),
        ]

        metrics = self.run_trial(steps)

        self.assertEqual(metrics["runner_error"], "")
        self.assertEqual(metrics["output_tokens"], 250)
        self.assertLess(metrics["wall_time_s"], TRIAL_TIMEOUT_S / 2)


class TrialRecordTests(CodexRunnerTestCase):
    def run_record(self, steps: list[dict]) -> dict:
        repos = {"tiny": {"path": str(self.workdir)}}
        return run_matrix.execute_one_trial(
            self.config(steps), "fake-codex 0.0.0", "sonnet", make_task(), "floor", 0, repos, 60, TRIAL_TIMEOUT_S
        )

    def test_record_keeps_unknown_counts_as_null(self) -> None:
        steps = [THREAD_STARTED, TURN_STARTED, turn_failed("stream disconnected"), {"kind": "exit", "code": 1}]

        record = self.run_record(steps)

        for field in (
            "requests_used",
            "cap_hit",
            "tool_calls",
            "edit_calls",
            "failed_edits",
            "failed_edit_rate_pct",
            "truncated_outputs",
            "truncated_output_rate_pct",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_creation_tokens",
            "cached_tokens",
            "total_tokens",
        ):
            with self.subTest(field=field):
                self.assertIsNone(record[field])
        json.dumps(record)  # trials.jsonl stores it; null must serialise

    def test_record_sums_known_tokens(self) -> None:
        steps = [THREAD_STARTED, TURN_STARTED, AGENT_MESSAGE, turn_completed(usage())]

        record = self.run_record(steps)

        self.assertEqual(record["input_tokens"], 300)
        self.assertEqual(record["cached_tokens"], 700)
        self.assertEqual(record["output_tokens"], 250)
        self.assertEqual(record["total_tokens"], 1250)

    def test_record_shows_mutation_and_passes_the_grader(self) -> None:
        steps = [
            THREAD_STARTED,
            TURN_STARTED,
            {"kind": "command", "path": TARGET_REL},
            self.wait_for_change_step(),
            AGENT_MESSAGE,
            turn_completed(usage()),
        ]

        record = self.run_record(steps)

        self.assertTrue(record["mutated_mid_task"])
        self.assertTrue(record["passed"])
        self.assertEqual(record["error_taxonomy"], "ok")


if __name__ == "__main__":
    unittest.main()
