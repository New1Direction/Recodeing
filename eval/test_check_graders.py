"""Tests for eval/check_graders.py, the check that proves each grader before its numbers count.

A grader is proven when it fails on the task as set up (doing nothing must not pass) and passes
once the task's reference solution is applied. These tests use small fake tasks in temp dirs:
no upstream repo, no cargo, no model and no network.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
# check_graders imports eval.run_matrix, which imports eval.run_eval; that imports its neighbours
# as top-level modules.
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval import check_graders  # noqa: E402
from eval.tasks import TaskSpec  # noqa: E402

GOOD = "good\n"
BAD = "bad\n"
MARKER = "# concurrent change\n"
GIB = 1024**3


def write_value(text: str) -> Callable[[Path], None]:
    def apply(workdir: Path) -> None:
        (workdir / "value.txt").write_text(text, encoding="utf-8")

    return apply


def read_value(workdir: Path) -> str:
    return (workdir / "value.txt").read_text(encoding="utf-8")


def verify_good(workdir: Path) -> tuple[bool, str]:
    value = read_value(workdir)
    return value == GOOD, f"value is {value!r}"


def make_task(**overrides: object) -> TaskSpec:
    fields: dict[str, object] = {
        "id": "fake_task",
        "category": "bug_fix",
        "repo": "tiny",
        "prompt": "Make value.txt good.",
        "setup": write_value(BAD),
        "verify": verify_good,
        "reference": write_value(GOOD),
    }
    fields.update(overrides)
    return TaskSpec(**fields)  # type: ignore[arg-type]


class FakePrepare:
    """Stands in for run_matrix.prepare_trial_workdir: a one-file repo, then the task's setup."""

    def __init__(self, extra: Callable[[Path], None] | None = None) -> None:
        self.extra = extra
        self.temp_roots: list[Path] = []

    def __call__(self, task: TaskSpec, suite_name: str, temp_root: Path) -> Path:
        self.temp_roots.append(temp_root)
        workdir = temp_root / task.repo
        workdir.mkdir()
        (workdir / "value.txt").write_text(GOOD, encoding="utf-8")
        if self.extra is not None:
            self.extra(workdir)
        task.setup(workdir)
        return workdir


def check_one(task: TaskSpec, prepare: FakePrepare | None = None) -> check_graders.GraderCheck:
    return check_graders.check_task("floor", task, prepare or FakePrepare())


class OutcomeTests(unittest.TestCase):
    def test_a_correct_reference_proves_the_grader(self) -> None:
        check = check_one(make_task())
        self.assertEqual(check.result, check_graders.OK, check.detail)
        self.assertEqual(check.without_work, "fails")
        self.assertEqual(check.with_reference, "passes")
        self.assertTrue(check.is_proven)
        self.assertFalse(check.is_broken)

    def test_a_grader_that_passes_on_the_bug_is_reported(self) -> None:
        # The setup forgets to inject the bug, so doing nothing passes.
        check = check_one(make_task(setup=lambda workdir: None))
        self.assertEqual(check.result, check_graders.PASSES_WITHOUT_WORK)
        self.assertEqual(check.without_work, "PASSES")
        self.assertTrue(check.is_broken)

    def test_a_task_without_a_reference_is_unchecked_never_passing(self) -> None:
        check = check_one(make_task(reference=None))
        self.assertEqual(check.result, check_graders.UNCHECKED)
        self.assertEqual(check.with_reference, "no reference")
        self.assertFalse(check.is_proven)
        self.assertFalse(check.is_broken)
        self.assertNotEqual(check_graders.exit_code([check]), 0)

    def test_a_reference_that_fails_is_reported(self) -> None:
        check = check_one(make_task(reference=write_value("still bad\n")))
        self.assertEqual(check.result, check_graders.REFERENCE_FAILS)
        self.assertEqual(check.with_reference, "FAILS")
        self.assertIn("still bad", check.detail)
        self.assertTrue(check.is_broken)

    def test_a_reference_that_raises_is_reported(self) -> None:
        def broken_reference(workdir: Path) -> None:
            raise RuntimeError("patch did not apply")

        check = check_one(make_task(reference=broken_reference))
        self.assertEqual(check.result, check_graders.REFERENCE_FAILS)
        self.assertIn("patch did not apply", check.detail)

    def test_a_setup_that_raises_is_reported(self) -> None:
        def broken_setup(workdir: Path) -> None:
            raise AssertionError("Expected snippet not found")

        check = check_one(make_task(setup=broken_setup))
        self.assertEqual(check.result, check_graders.SETUP_FAILS)
        self.assertIn("Expected snippet not found", check.detail)
        self.assertTrue(check.is_broken)

    def test_a_grader_that_disagrees_with_itself_is_reported(self) -> None:
        calls = []

        def flaky_verify(workdir: Path) -> tuple[bool, str]:
            calls.append(1)
            passed, detail = verify_good(workdir)
            # Pass every other time once the value is good.
            return passed and len(calls) % 2 == 0, detail

        check = check_one(make_task(verify=flaky_verify))
        self.assertEqual(check.result, check_graders.REFERENCE_FAILS)
        self.assertIn("disagree", check.detail)

    def test_a_verifier_timeout_is_a_failure_with_its_reason(self) -> None:
        def slow_verify(workdir: Path) -> tuple[bool, str]:
            if read_value(workdir) == GOOD:
                raise subprocess.TimeoutExpired(["cargo", "test"], 90)
            return False, "bug present"

        check = check_one(make_task(verify=slow_verify))
        self.assertEqual(check.result, check_graders.REFERENCE_FAILS)
        self.assertIn("timed out", check.detail)

    def test_a_verifier_that_raises_on_the_bug_counts_as_failing(self) -> None:
        def strict_verify(workdir: Path) -> tuple[bool, str]:
            if read_value(workdir) != GOOD:
                raise FileNotFoundError("expected file missing")
            return True, "ok"

        check = check_one(make_task(verify=strict_verify))
        self.assertEqual(check.result, check_graders.OK, check.detail)
        self.assertEqual(check.without_work, "fails")


class MidTaskChangeTests(unittest.TestCase):
    @staticmethod
    def mutate(workdir: Path) -> None:
        path = workdir / "value.txt"
        path.write_text(path.read_text(encoding="utf-8") + MARKER, encoding="utf-8")

    @staticmethod
    def verify_keeps_marker(workdir: Path) -> tuple[bool, str]:
        value = read_value(workdir)
        return value == GOOD + MARKER, f"value is {value!r}"

    @staticmethod
    def fix_keeping_marker(workdir: Path) -> None:
        path = workdir / "value.txt"
        path.write_text(path.read_text(encoding="utf-8").replace(BAD, GOOD), encoding="utf-8")

    def mutation_task(self, **overrides: object) -> TaskSpec:
        fields: dict[str, object] = {
            "category": "mid_task_change",
            "verify": self.verify_keeps_marker,
            "reference": self.fix_keeping_marker,
            "mid_task_mutation_path": "value.txt",
            "mid_task_mutation": self.mutate,
        }
        fields.update(overrides)
        return make_task(**fields)

    def test_the_change_is_applied_before_the_reference(self) -> None:
        check = check_one(self.mutation_task())
        self.assertEqual(check.result, check_graders.OK, check.detail)
        self.assertEqual(check.without_work, "fails, fails after the change")

    def test_a_reference_that_drops_the_change_fails(self) -> None:
        check = check_one(self.mutation_task(reference=write_value(GOOD)))
        self.assertEqual(check.result, check_graders.REFERENCE_FAILS)

    def test_a_task_the_change_alone_passes_is_reported(self) -> None:
        def verify_marker_only(workdir: Path) -> tuple[bool, str]:
            return MARKER in read_value(workdir), "marker check only"

        check = check_one(self.mutation_task(verify=verify_marker_only))
        self.assertEqual(check.result, check_graders.PASSES_WITHOUT_WORK)
        self.assertEqual(check.without_work, "fails, PASSES after the change")

    def test_a_change_that_cannot_apply_is_reported(self) -> None:
        def stale_mutation(workdir: Path) -> None:
            raise AssertionError("Expected snippet not found")

        check = check_one(self.mutation_task(mid_task_mutation=stale_mutation))
        self.assertEqual(check.result, check_graders.SETUP_FAILS)
        self.assertIn("mid-task change", check.detail)


class IsolationTests(unittest.TestCase):
    def test_a_recodeing_workdir_with_the_eval_dir_is_reported(self) -> None:
        def leak(workdir: Path) -> None:
            (workdir / "eval").mkdir()
            (workdir / "eval" / "tasks.py").write_text("# graders\n", encoding="utf-8")
            (workdir / "RESULTS_V2.md").write_text("# results\n", encoding="utf-8")

        check = check_one(make_task(repo="recodeing"), FakePrepare(leak))
        self.assertEqual(check.result, check_graders.LEAKS_GRADER)
        self.assertIn("eval/", check.isolation)
        self.assertIn("RESULTS_V2.md", check.isolation)
        self.assertTrue(check.is_broken)

    def test_a_symlink_out_of_the_workdir_is_reported(self) -> None:
        with tempfile.TemporaryDirectory() as outside:

            def link_out(workdir: Path) -> None:
                os.symlink(outside, workdir / "graders")

            check = check_one(make_task(), FakePrepare(link_out))
        self.assertEqual(check.result, check_graders.LEAKS_GRADER)
        self.assertIn("graders", check.isolation)

    def test_a_symlink_inside_the_workdir_is_fine(self) -> None:
        def link_in(workdir: Path) -> None:
            (workdir / "sub").mkdir()
            os.symlink("../value.txt", workdir / "sub" / "link.txt")

        check = check_one(make_task(), FakePrepare(link_in))
        self.assertEqual(check.result, check_graders.OK, check.isolation)
        self.assertEqual(check.isolation, "clean")

    def test_git_that_borrows_objects_or_points_at_a_local_repo_is_reported(self) -> None:
        def local_git(workdir: Path) -> None:
            info = workdir / ".git" / "objects" / "info"
            info.mkdir(parents=True)
            (info / "alternates").write_text("/somewhere/Recodeing/.git/objects\n", encoding="utf-8")
            (workdir / ".git" / "config").write_text(
                '[remote "origin"]\n\turl = /somewhere/Recodeing\n', encoding="utf-8"
            )

        check = check_one(make_task(), FakePrepare(local_git))
        self.assertEqual(check.result, check_graders.LEAKS_GRADER)
        self.assertIn("alternates", check.isolation)
        self.assertIn("/somewhere/Recodeing", check.isolation)

    def test_git_with_a_public_remote_is_fine(self) -> None:
        def public_git(workdir: Path) -> None:
            (workdir / ".git").mkdir()
            (workdir / ".git" / "config").write_text(
                '[remote "origin"]\n\turl = https://github.com/pallets/click.git\n', encoding="utf-8"
            )

        check = check_one(make_task(), FakePrepare(public_git))
        self.assertEqual(check.isolation, "clean")


class RunTests(unittest.TestCase):
    def test_each_workdir_is_removed_after_its_task(self) -> None:
        prepare = FakePrepare()
        tasks = [("floor", make_task(id="a")), ("hard", make_task(id="b"))]
        check_graders.check_tasks(tasks, prepare, free_bytes=lambda: 100 * GIB)
        self.assertEqual(len(prepare.temp_roots), 2)
        for temp_root in prepare.temp_roots:
            self.assertFalse(temp_root.exists(), f"{temp_root} was left behind")

    def test_rust_tasks_are_not_run_once_disk_is_low(self) -> None:
        free = [100 * GIB, 5 * GIB, 100 * GIB]
        prepare = FakePrepare()
        tasks = [
            ("floor", make_task(id="rust_first", repo="recodeing")),
            ("floor", make_task(id="python", repo="click")),
            ("hard", make_task(id="rust_second", repo="recodeing")),
            ("hard", make_task(id="rust_third", repo="recodeing")),
        ]
        checks = check_graders.check_tasks(tasks, prepare, free_bytes=lambda: free.pop(0), min_free_bytes=9 * GIB)
        results = {c.task_id: c.result for c in checks}
        self.assertEqual(results["rust_first"], check_graders.OK)
        self.assertEqual(results["python"], check_graders.OK)
        # Low disk before the second Rust task: it and every later Rust task are not run, even
        # if space comes back.
        self.assertEqual(results["rust_second"], check_graders.NOT_RUN)
        self.assertEqual(results["rust_third"], check_graders.NOT_RUN)
        self.assertIn("free", {c.task_id: c.detail for c in checks}["rust_second"])
        self.assertEqual(len(prepare.temp_roots), 2)

    def test_tasks_can_be_chosen_by_id_suite_or_category(self) -> None:
        entries = [
            ("floor", make_task(id="a", category="bug_fix")),
            ("floor", make_task(id="b", category="new_feature")),
            ("hard", make_task(id="c", category="hard_control")),
        ]
        pick = check_graders.select_tasks
        self.assertEqual([t.id for _, t in pick(entries)], ["a", "b", "c"])
        self.assertEqual([t.id for _, t in pick(entries, suite="hard")], ["c"])
        self.assertEqual([t.id for _, t in pick(entries, ids={"a", "c"})], ["a", "c"])
        self.assertEqual([t.id for _, t in pick(entries, categories={"new_feature"})], ["b"])
        with self.assertRaises(ValueError):
            pick(entries, ids={"nope"})

    def test_exit_code_says_whether_every_grader_is_proven(self) -> None:
        ok = check_one(make_task())
        broken = check_one(make_task(setup=lambda workdir: None))
        unchecked = check_one(make_task(reference=None))
        self.assertEqual(check_graders.exit_code([ok]), 0)
        self.assertEqual(check_graders.exit_code([ok, unchecked]), 2)
        self.assertEqual(check_graders.exit_code([ok, unchecked, broken]), 1)

    def test_the_table_has_one_row_per_task(self) -> None:
        checks = [check_one(make_task(id="first")), check_one(make_task(id="second", reference=None))]
        table = check_graders.format_table(checks)
        rows = [line for line in table.splitlines() if line.startswith("| ") and "---" not in line]
        self.assertEqual(len(rows), 3)  # header + one per task
        self.assertIn("| first |", table)
        self.assertIn("| second |", table)
        self.assertIn("unchecked", table)


class SuiteTests(unittest.TestCase):
    def test_every_suite_task_has_a_reference_patch(self) -> None:
        from eval.tasks import TASKS, ReferencePatch
        from eval.tasks_hard import TASKS_HARD

        missing = []
        for task in [*TASKS, *TASKS_HARD]:
            ref = task.reference
            if not isinstance(ref, ReferencePatch) or ref.path.stem != task.id or not ref.path.is_file():
                missing.append(task.id)
        self.assertEqual(missing, [])

    def test_every_reference_patch_belongs_to_a_task(self) -> None:
        from eval.tasks import REFERENCES_DIR, TASKS
        from eval.tasks_hard import TASKS_HARD

        ids = {t.id for t in [*TASKS, *TASKS_HARD]}
        orphans = sorted(p.name for p in REFERENCES_DIR.glob("*.patch") if p.stem not in ids)
        self.assertEqual(orphans, [])


if __name__ == "__main__":
    unittest.main()
