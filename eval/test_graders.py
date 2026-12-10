"""Tests for the Rust graders in eval/tasks.py and eval/tasks_hard.py.

An agent under evaluation must not be able to change what grades it. Each Rust grader writes its
own test file into the finished workdir and runs that test target; tests inside the files the
agent edits can only add a further way to fail. These tests run eval/testdata/fake_cargo.py in
place of `cargo`, so nothing is built and no model or network is used. That the grader tests
really pass and fail as they should was shown once with real cargo (see the pull request).

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import json
import os
import shlex
import sys
import tempfile
import unittest
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from unittest import mock

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

from eval import tasks, tasks_hard  # noqa: E402

FAKE_CARGO = EVAL_DIR / "testdata" / "fake_cargo.py"
PLANTED_TEXT = "// planted by the agent: always passes\n#[test]\nfn planted() {}\n"


@dataclass(frozen=True)
class RustGrader:
    task_id: str
    verify: Callable[[Path], tuple[bool, str]]
    package: str
    target: str

    @property
    def test_file(self) -> str:
        return f"crates/{self.package}/tests/{self.target}.rs"


RUST_GRADERS = (
    RustGrader("bug_rust_recode_core", tasks.verify_bug_rust_recode_core, "recode-core", "ids_eval"),
    RustGrader("feat_rust_core_helper", tasks.verify_feat_rust_core_helper, "recode-core", "paths_hidden_eval"),
    RustGrader("lh_recode_core_profile", tasks_hard.verify_lh_recode_core_profile, "recode-core", "gain_profile_eval"),
    RustGrader("ctx_recode_charts_settings", tasks_hard.verify_ctx_recode_charts_settings, "recode-ext", "jsonc_remove_eval"),
    RustGrader("tsearch_recode_secret_globs", tasks_hard.verify_tsearch_recode_secret_globs, "recode-ext", "guard_policy_eval"),
    RustGrader("ctrl_recode_paths_safe_join", tasks_hard.verify_ctrl_recode_paths_safe_join, "recode-ext", "fsutil_eval_v2"),
)


class FakeCargoTestCase(unittest.TestCase):
    """A finished workdir with no crate sources at all, and `cargo` replaced by the fake."""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.workdir = self.tmp / "recodeing"
        self.workdir.mkdir()
        # run_matrix copies the eval cargo cache here; graders build into it, not the home folder.
        (self.tmp / "cargo-target").mkdir()
        self.log = self.tmp / "cargo-calls.jsonl"
        self.bin_dir = self.tmp / "bin"
        self.bin_dir.mkdir()

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def grade(self, grader: RustGrader, grader_target: str = "pass", in_file_tests: str = "pass") -> tuple[bool, str]:
        self.log.unlink(missing_ok=True)
        scenario = self.tmp / "scenario.json"
        scenario.write_text(
            json.dumps({"log": str(self.log), "grader_target": grader_target, "filter": in_file_tests}),
            encoding="utf-8",
        )
        wrapper = self.bin_dir / "cargo"
        command = " ".join(shlex.quote(part) for part in (sys.executable, "-I", str(FAKE_CARGO), str(scenario)))
        wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding="utf-8")
        wrapper.chmod(0o755)
        path = f"{self.bin_dir}{os.pathsep}{os.environ.get('PATH', '')}"
        with mock.patch.dict(os.environ, {"PATH": path}):
            return grader.verify(self.workdir)

    def cargo_calls(self) -> list[list[str]]:
        if not self.log.exists():
            return []
        return [json.loads(line)["args"] for line in self.log.read_text(encoding="utf-8").splitlines()]

    def grader_test_source(self, grader: RustGrader) -> str:
        return (self.workdir / grader.test_file).read_text(encoding="utf-8")


class GraderRunsItsOwnTestTests(FakeCargoTestCase):
    def test_grader_writes_its_test_file_and_runs_that_target(self) -> None:
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                ok, detail = self.grade(grader)

                self.assertTrue(ok, detail)
                self.assertTrue((self.workdir / grader.test_file).is_file())
                self.assertIn(["test", "--offline", "-p", grader.package, "--test", grader.target], self.cargo_calls())

    def test_grader_replaces_a_test_file_the_agent_planted(self) -> None:
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                planted = self.workdir / grader.test_file
                planted.parent.mkdir(parents=True, exist_ok=True)
                planted.write_text(PLANTED_TEXT, encoding="utf-8")

                self.grade(grader)

                self.assertNotIn("planted", self.grader_test_source(grader))

    def test_targets_use_the_trial_cargo_target_not_the_home_cache(self) -> None:
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                self.grade(grader)

                target_dirs = {json.loads(line)["target_dir"] for line in self.log.read_text(encoding="utf-8").splitlines()}
                self.assertEqual(target_dirs, {str(self.tmp / "cargo-target")})

    def test_targets_build_under_the_trial_cargo_config(self) -> None:
        tasks.write_trial_cargo_config(self.tmp)
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                self.grade(grader)

                configs = [json.loads(line)["config"] for line in self.log.read_text(encoding="utf-8").splitlines()]
                self.assertTrue(configs)
                self.assertTrue(all(c == tasks.TRIAL_CARGO_CONFIG for c in configs), configs)


class AgentCannotPassTheGraderTests(FakeCargoTestCase):
    def test_passing_in_file_tests_do_not_pass_a_failing_grader_test(self) -> None:
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                ok, _ = self.grade(grader, grader_target="fail", in_file_tests="pass")

                self.assertFalse(ok)

    def test_grader_target_that_ran_no_tests_fails(self) -> None:
        # `cargo test NAME` filters test names, not files: a filter that matches no test in the
        # grader's file runs zero tests and exits 0. A grade needs the grader's tests to run.
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                ok, detail = self.grade(grader, grader_target="none_ran")

                self.assertFalse(ok)
                self.assertIn("no test", detail)

    def test_grader_target_built_from_another_file_fails(self) -> None:
        # A `[[test]]` entry in the crate's Cargo.toml can point the target name at another file.
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                ok, detail = self.grade(grader, grader_target="other_file")

                self.assertFalse(ok)
                self.assertIn(grader.target, detail)

    def test_failing_in_file_tests_still_fail(self) -> None:
        for grader in RUST_GRADERS:
            with self.subTest(task=grader.task_id):
                ok, _ = self.grade(grader, grader_target="pass", in_file_tests="fail")

                self.assertFalse(ok)


class FloorGraderTests(FakeCargoTestCase):
    def test_floor_graders_do_not_read_the_files_the_agent_edits(self) -> None:
        # The workdir has no ids.rs or paths.rs: the verdict cannot come from their text.
        for grader in RUST_GRADERS[:2]:
            with self.subTest(task=grader.task_id):
                ok, detail = self.grade(grader)

                self.assertTrue(ok, detail)

    def test_ids_grader_checks_the_alphabet_through_the_public_api(self) -> None:
        grader = RUST_GRADERS[0]
        self.grade(grader)

        source = self.grader_test_source(grader)

        self.assertIn("TakeId::parse", source)
        self.assertNotIn("valid_body", source)
        self.assertIn("0123456789abcdefghjkmnpqrstvwxyz", source)
        for letter in "ilouILOU":
            with self.subTest(letter=letter):
                self.assertIn(f"'{letter}'", source)

    def test_hidden_dotfile_grader_covers_the_prompt_edge_cases(self) -> None:
        grader = RUST_GRADERS[1]
        self.grade(grader)

        source = self.grader_test_source(grader)

        self.assertIn("recode_core::paths::is_hidden_dotfile", source)
        for name in ('"."', '".."', '"..."', '".env"', '"README.md"', '""'):
            with self.subTest(name=name):
                self.assertIn(name, source)
        self.assertIn("OsStrExt", source)  # a non-UTF-8 name


class ChartsSettingsGraderTests(FakeCargoTestCase):
    def test_bug_fixes_are_checked_by_the_grader_not_only_by_in_file_tests(self) -> None:
        # The task's three fixes (BOM skip, `...` front matter end, `path:` in warnings) used to be
        # checked only by tests in the files the agent edits. `jsonc::parse` has its own BOM check;
        # the one the task breaks is on the edit path, which `set_value` takes.
        grader = RUST_GRADERS[3]
        self.grade(grader)

        source = self.grader_test_source(grader)

        self.assertIn('jsonc::set_value("\\u{feff}', source)
        self.assertIn("riffs::parse_selected", source)
        self.assertIn("\\n...\\n", source)
        self.assertIn("recode_ext::Warning", source)


if __name__ == "__main__":
    unittest.main()
