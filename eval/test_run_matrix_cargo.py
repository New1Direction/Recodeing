"""Every cargo build in a trial uses the same light settings: the agent's and the grader's.

A trial on the Recodeing repo builds the workspace in its own copy of the eval cargo cache. With
debug info and incremental caches one such build reached 7.9 GB and filled the disk. The runner
gives the agent's process eval.tasks.TRIAL_CARGO_SETTINGS, which the graders use too (see
test_graders.py). These tests run eval/testdata/fake_codex.py in place of `claude` and `recode`;
no model, key or network is used.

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

from eval import run_matrix, tasks  # noqa: E402
from eval.test_run_matrix_tokens import (  # noqa: E402
    CLAUDE_INIT,
    MAX_REQUESTS,
    TRIAL_TIMEOUT_S,
    FakeCliTestCase,
    make_task,
    result,
    usage,
)

SETTINGS = ("CARGO_INCREMENTAL", "CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG", "CARGO_TARGET_DIR")


class CargoEnvCase(FakeCliTestCase):
    def seen(self) -> dict[str, str | None]:
        log = self.tmp / "trial.jsonl"
        runner = run_matrix._run_claude_code_trial if self.kind == "claude_code" else run_matrix._run_recode_trial
        steps = [CLAUDE_INIT, *({"kind": "env", "name": name} for name in SETTINGS), result(usage())]
        runner(self.config(steps), "sonnet", make_task(), self.workdir, MAX_REQUESTS, TRIAL_TIMEOUT_S, stream_log=log)
        events = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]
        return {e["name"]: e["value"] for e in events if e.get("type") == "env"}

    def check_the_agent_builds_with_the_trial_settings(self) -> None:
        (self.workdir.parent / "cargo-target").mkdir()

        seen = self.seen()

        expected = dict(tasks.TRIAL_CARGO_SETTINGS, CARGO_TARGET_DIR=str(self.workdir.parent / "cargo-target"))
        self.assertEqual(seen, expected)


class ClaudeCodeCargoTests(CargoEnvCase):
    kind = "claude_code"

    def test_the_agent_builds_with_the_trial_settings(self) -> None:
        self.check_the_agent_builds_with_the_trial_settings()


class RecodeCargoTests(CargoEnvCase):
    kind = "recode"

    def test_the_agent_builds_with_the_trial_settings(self) -> None:
        self.check_the_agent_builds_with_the_trial_settings()


class TrialCargoEnvTests(unittest.TestCase):
    def test_the_settings_are_added_to_a_copy(self) -> None:
        base = {"PATH": "/bin", "CARGO_INCREMENTAL": "1"}

        env = tasks.trial_cargo_env(base, Path("/runs/t/recodeing"))

        self.assertEqual(base, {"PATH": "/bin", "CARGO_INCREMENTAL": "1"})
        self.assertEqual(env["PATH"], "/bin")
        for name, value in tasks.TRIAL_CARGO_SETTINGS.items():
            self.assertEqual(env[name], value)


if __name__ == "__main__":
    unittest.main()
