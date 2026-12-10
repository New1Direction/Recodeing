"""Each trial's Claude Code temporary folder lives inside the trial's own temp root.

The `claude` CLI, which the Claude Code runner starts and Recodeing's claude-agent provider
starts in turn, keeps scratch files, background output and any build the model makes there in
/private/tmp/claude-UID/ unless CLAUDE_CODE_TMPDIR names another folder. The runner removes the
trial's temp root when the trial ends, so pointing it there removes those files too; before,
they piled up across trials and a 128-trial run filled the disk. These tests run
eval/testdata/fake_codex.py in place of `claude` and `recode`; no model, key or network is used.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval import run_matrix  # noqa: E402
from eval.test_run_matrix_tokens import (  # noqa: E402
    CLAUDE_INIT,
    MAX_REQUESTS,
    TRIAL_TIMEOUT_S,
    FakeCliTestCase,
    make_task,
    result,
    usage,
)

ENV_STEP = {"kind": "env", "name": "CLAUDE_CODE_TMPDIR"}


class TmpdirCase(FakeCliTestCase):
    def seen_tmpdir(self) -> str | None:
        log = self.tmp / "trial.jsonl"
        runner = run_matrix._run_claude_code_trial if self.kind == "claude_code" else run_matrix._run_recode_trial
        steps = [CLAUDE_INIT, ENV_STEP, result(usage())]
        runner(self.config(steps), "sonnet", make_task(), self.workdir, MAX_REQUESTS, TRIAL_TIMEOUT_S, stream_log=log)
        events = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]
        return next(e["value"] for e in events if e.get("type") == "env")

    def check_the_folder_is_inside_the_trial_temp_root(self) -> None:
        seen = self.seen_tmpdir()

        self.assertIsNotNone(seen)
        folder = Path(str(seen))
        self.assertEqual(folder.parent, self.workdir.parent)
        self.assertTrue(folder.is_dir())


class ClaudeCodeTmpdirTests(TmpdirCase):
    kind = "claude_code"

    def test_the_folder_is_inside_the_trial_temp_root(self) -> None:
        self.check_the_folder_is_inside_the_trial_temp_root()


class RecodeTmpdirTests(TmpdirCase):
    kind = "recode"

    def test_the_folder_is_inside_the_trial_temp_root(self) -> None:
        self.check_the_folder_is_inside_the_trial_temp_root()


if __name__ == "__main__":
    import unittest

    unittest.main()
