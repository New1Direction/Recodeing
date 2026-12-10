"""What the runner tells the agent's process about cargo: only where to build.

The light build settings every cargo run in a trial uses come from a config file in the trial's
temp root (see test_trial_workdir.py), not from the environment: Recodeing's command tool passes
commands only CARGO_TARGET_DIR of cargo's variables, so settings given as variables reached
Claude Code's builds and not Recodeing's. These tests run eval/testdata/fake_codex.py in place of
`claude` and `recode`; no model, key or network is used.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import os
import sys
import unittest
from pathlib import Path
from unittest import mock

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

    def check_the_agent_gets_only_the_trial_target_folder(self) -> None:
        (self.workdir.parent / "cargo-target").mkdir()
        # The caller's own cargo settings pass through untouched; the runner adds none. CI sets some.
        outside = {name: value for name, value in os.environ.items() if name not in SETTINGS}

        with mock.patch.dict(os.environ, outside, clear=True):
            seen = self.seen()

        expected = {name: None for name in SETTINGS} | {"CARGO_TARGET_DIR": str(self.workdir.parent / "cargo-target")}
        self.assertEqual(seen, expected)


class ClaudeCodeCargoTests(CargoEnvCase):
    kind = "claude_code"

    def test_the_agent_gets_only_the_trial_target_folder(self) -> None:
        self.check_the_agent_gets_only_the_trial_target_folder()


class RecodeCargoTests(CargoEnvCase):
    kind = "recode"

    def test_the_agent_gets_only_the_trial_target_folder(self) -> None:
        self.check_the_agent_gets_only_the_trial_target_folder()


class TrialCargoEnvTests(unittest.TestCase):
    def test_the_target_folder_is_added_to_a_copy(self) -> None:
        base = {"PATH": "/bin"}

        env = tasks.trial_cargo_env(base, Path("/runs/t/recodeing"))

        self.assertEqual(base, {"PATH": "/bin"})
        self.assertEqual(env["PATH"], "/bin")
        self.assertIn("CARGO_TARGET_DIR", env)

if __name__ == "__main__":
    unittest.main()
