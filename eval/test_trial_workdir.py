"""What eval/run_matrix.py puts in a trial's workdir.

An agent under evaluation must not see what grades it. A copy of the Recodeing repo would carry
eval/ (graders and reference solutions), RESULTS*.md and, through .git, the local repository the
eval suite lives in. These tests build small fake repos in temp dirs; the cargo cache path is
pointed at a temp dir, so nothing in the real home directory is read or written.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import os
import sys
import tempfile
import tomllib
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


def make_task(repo: str) -> TaskSpec:
    def setup(workdir: Path) -> None:
        (workdir / "SETUP_RAN").write_text("yes\n", encoding="utf-8")

    return TaskSpec(
        id=f"fake_{repo}",
        category="bug_fix",
        repo=repo,
        prompt="Fix it.",
        setup=setup,
        verify=lambda workdir: (False, "unused"),
    )


def make_source_repo(root: Path, name: str) -> Path:
    """A repo with source, a .git that borrows from another local repo, eval/ and RESULTS files."""
    src = root / "sources" / name
    (src / "crates" / "core").mkdir(parents=True)
    (src / "crates" / "core" / "lib.rs").write_text("pub fn f() {}\n", encoding="utf-8")
    (src / "eval").mkdir()
    (src / "eval" / "tasks.py").write_text("# graders\n", encoding="utf-8")
    (src / "RESULTS.md").write_text("# results\n", encoding="utf-8")
    (src / "RESULTS_V2.md").write_text("# results v2\n", encoding="utf-8")
    (src / "README.md").write_text("# readme\n", encoding="utf-8")
    info = src / ".git" / "objects" / "info"
    info.mkdir(parents=True)
    (info / "alternates").write_text("/elsewhere/Recodeing/.git/objects\n", encoding="utf-8")
    (src / ".git" / "config").write_text('[remote "origin"]\n\turl = /elsewhere/Recodeing\n', encoding="utf-8")
    return src


class TrialWorkdirTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.repos = {
            name: {"path": str(make_source_repo(self.root, name))} for name in ("recodeing", "click")
        }
        cache = self.root / "cargo-cache"
        (cache / "debug").mkdir(parents=True)
        patcher = mock.patch.object(run_matrix, "CARGO_CACHE_DIR", cache)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.addCleanup(self._tmp.cleanup)

    def prepare(self, repo: str, suite: str) -> Path:
        temp_root = self.root / f"trial-{repo}-{suite}"
        temp_root.mkdir()
        return run_matrix.prepare_trial_workdir(make_task(repo), suite, self.repos, temp_root)

    def test_a_recodeing_workdir_holds_no_grader_results_or_git(self) -> None:
        for suite in ("floor", "hard"):
            with self.subTest(suite=suite):
                workdir = self.prepare("recodeing", suite)
                self.assertTrue((workdir / "crates" / "core" / "lib.rs").is_file())
                self.assertTrue((workdir / "README.md").is_file())
                self.assertTrue((workdir / "SETUP_RAN").is_file(), "setup did not run")
                self.assertFalse((workdir / "eval").exists(), "eval/ holds the graders")
                self.assertEqual(sorted(p.name for p in workdir.glob("RESULTS*.md")), [])
                # The .git borrowed objects from, and pointed at, the repo eval/ lives in.
                self.assertFalse((workdir / ".git").exists())

    def test_a_recodeing_workdir_gets_its_own_copy_of_the_cargo_cache(self) -> None:
        workdir = self.prepare("recodeing", "floor")
        self.assertTrue((workdir.parent / "cargo-target" / "debug").is_dir())

    def test_every_cargo_build_under_a_recodeing_workdir_is_light(self) -> None:
        # Cargo reads .cargo/config.toml in the working folder's parents, whatever environment a
        # harness passes to the commands it runs, so this reaches the agent's and the grader's builds.
        workdir = self.prepare("recodeing", "hard")

        config = tomllib.loads((workdir.parent / ".cargo" / "config.toml").read_text(encoding="utf-8"))

        self.assertIs(config["build"]["incremental"], False)
        self.assertEqual(config["profile"]["dev"]["debug"], 0)
        self.assertEqual(config["profile"]["test"]["debug"], 0)
        self.assertFalse((workdir / ".cargo").exists(), "the project itself is not changed")

    def test_a_recodeing_workdir_is_newer_than_any_cached_build(self) -> None:
        # The copy keeps modification times. A source file older than a build in the cargo cache
        # lets cargo reuse that build, which may come from another trial's edited code.
        old = 1_000_000_000
        lib = Path(self.repos["recodeing"]["path"]) / "crates" / "core" / "lib.rs"
        os.utime(lib, (old, old))
        workdir = self.prepare("recodeing", "floor")
        copied = workdir / "crates" / "core" / "lib.rs"
        self.assertGreater(copied.stat().st_mtime, old + 1)

    def test_a_codex_trial_builds_into_its_own_cargo_target(self) -> None:
        workdir = self.prepare("recodeing", "floor")
        seen: dict = {}

        class Launched(Exception):
            pass

        def fake_popen(*args, **kwargs):
            seen.update(kwargs.get("env") or {})
            raise Launched

        cfg = run_matrix.ConfigSpec(name="codex", kind="codex_cli", target="codex")
        model = next(iter(run_matrix.MODEL_MAP))
        with mock.patch.object(run_matrix.subprocess, "Popen", fake_popen):
            with self.assertRaises(Launched):
                run_matrix._run_codex_cli_trial(cfg, model, make_task("recodeing"), workdir, 1, 1)
        self.assertEqual(seen.get("CARGO_TARGET_DIR"), str(workdir.parent / "cargo-target"))

    def test_other_repos_keep_git_in_the_floor_suite_only(self) -> None:
        floor = self.prepare("click", "floor")
        self.assertTrue((floor / ".git").is_dir())
        self.assertTrue((floor / "SETUP_RAN").is_file())
        self.assertFalse((floor.parent / "cargo-target").exists())
        hard = self.prepare("click", "hard")
        self.assertFalse((hard / ".git").exists())


if __name__ == "__main__":
    unittest.main()
