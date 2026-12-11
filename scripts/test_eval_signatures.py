"""Tests for eval_signatures.py: which commits must be signed, and by whose key.

Each test builds a small repository in a temporary folder and signs commits with throwaway SSH
keys made there. The keys never leave the folder, and the repository's own allowed signers never
list them.
"""

import io
import subprocess
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path

import eval_signatures

ISOLATED = eval_signatures.ISOLATED_GIT_ENV


def run(*args: str, cwd: Path) -> str:
    done = subprocess.run(
        args, cwd=cwd, env=ISOLATED, check=True, capture_output=True, text=True
    )
    return done.stdout.strip()


class Repo:
    """A repository whose first commit is the trusted base: a suite that pins its files."""

    def __init__(self, folder: Path, *, with_signers: bool = True) -> None:
        self.root = folder / "repo"
        self.root.mkdir()
        self.owner = self.key(folder, "owner")
        self.stranger = self.key(folder, "stranger")
        run("git", "init", "-q", "-b", "main", cwd=self.root)
        files = {
            "eval/tasks.py": "TASKS = []\n",
            "eval/run_matrix.py": "def grade():\n    return True\n",
            "eval/analyze_streams.py": "def count():\n    return 0\n",
            "eval/references/fix.patch": "--- a\n+++ b\n",
            "eval/suite_manifest.sha256": "0  eval/tasks.py\n0  eval/run_matrix.py\n",
            "src/app.rs": "fn main() {}\n",
        }
        if with_signers:
            files[".github/allowed_signers"] = self.signer_line(self.owner)
        self.base = self.commit("base", files)

    @staticmethod
    def key(folder: Path, name: str) -> Path:
        path = folder / name
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", str(path), cwd=folder)
        return path

    @staticmethod
    def signer_line(key: Path) -> str:
        kind, body = Path(f"{key}.pub").read_text().split()[:2]
        return f"{key.name} {kind} {body}\n"

    def git(self, *args: str) -> str:
        return run("git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args, cwd=self.root)

    def commit(self, message: str, files: Mapping[str, str | None], key: Path | None = None) -> str:
        for name, text in files.items():
            path = self.root / name
            if text is None:
                self.git("rm", "-q", name)
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            self.git("add", name)
        signing = ["-c", "gpg.format=ssh", "-c", f"user.signingkey={key}"] if key else []
        self.git(*signing, "commit", "-q", *(["-S"] if key else []), "-m", message)
        return self.git("rev-parse", "HEAD")

    def check(self, head: str = "HEAD") -> list[eval_signatures.Refusal]:
        return eval_signatures.check(self.base, self.git("rev-parse", head), self.root)


class ProtectedFilesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = tempfile.TemporaryDirectory()
        self.repo = Repo(Path(self.folder.name))

    def tearDown(self) -> None:
        self.folder.cleanup()

    def test_an_unsigned_change_to_a_task_file_is_refused(self) -> None:
        sha = self.repo.commit("tasks", {"eval/tasks.py": "TASKS = [1]\n"})
        refusals = self.repo.check()
        self.assertEqual([(r.commit, r.paths) for r in refusals], [(sha, ("eval/tasks.py",))])
        self.assertIn("not signed", refusals[0].reason)

    def test_a_change_signed_by_the_listed_key_passes(self) -> None:
        self.repo.commit("tasks", {"eval/tasks.py": "TASKS = [1]\n"}, key=self.repo.owner)
        self.assertEqual(self.repo.check(), [])

    def test_a_key_that_is_not_listed_is_refused(self) -> None:
        self.repo.commit("tasks", {"eval/tasks.py": "TASKS = [1]\n"}, key=self.repo.stranger)
        refusals = self.repo.check()
        self.assertEqual(len(refusals), 1)
        self.assertIn("not signed", refusals[0].reason)

    def test_the_manifest_every_file_it_pins_and_the_references_are_protected(self) -> None:
        self.repo.commit("grader", {"eval/run_matrix.py": "def grade():\n    return False\n"})
        self.repo.commit("manifest", {"eval/suite_manifest.sha256": "0  eval/tasks.py\n"})
        self.repo.commit("reference", {"eval/references/new.patch": "+\n"})
        self.repo.git("mv", "eval/references/fix.patch", "eval/fix.patch")
        self.repo.git("commit", "-q", "-m", "move a reference out")
        self.repo.commit("new task file", {"eval/tasks_extra.py": "MORE = []\n"})
        paths = [path for refusal in self.repo.check() for path in refusal.paths]
        self.assertEqual(
            paths,
            [
                "eval/run_matrix.py",
                "eval/suite_manifest.sha256",
                "eval/references/new.patch",
                "eval/references/fix.patch",
                "eval/tasks_extra.py",
            ],
        )

    def test_the_checks_own_files_are_protected(self) -> None:
        self.repo.commit(
            "weaken the check",
            {
                ".github/workflows/eval-signatures.yml": "on: workflow_dispatch\n",
                "scripts/eval_signatures.py": "print('ok')\n",
            },
        )
        paths = [path for refusal in self.repo.check() for path in refusal.paths]
        self.assertEqual(paths, [".github/workflows/eval-signatures.yml", "scripts/eval_signatures.py"])

    def test_other_changes_need_no_signature(self) -> None:
        self.repo.commit("app", {"src/app.rs": "fn main() { run(); }\n"})
        self.repo.commit("analysis", {"eval/analyze_streams.py": "def count():\n    return 1\n"})
        self.assertEqual(self.repo.check(), [])

    def test_a_branch_cannot_trust_a_key_it_adds_itself(self) -> None:
        own_line = Repo.signer_line(self.repo.stranger)
        self.repo.commit(
            "add my key and change the tasks",
            {".github/allowed_signers": own_line, "eval/tasks.py": "TASKS = [1]\n"},
            key=self.repo.stranger,
        )
        refusals = self.repo.check()
        self.assertEqual(len(refusals), 1)
        self.assertEqual(refusals[0].paths, (".github/allowed_signers", "eval/tasks.py"))


class MergeTest(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = tempfile.TemporaryDirectory()
        self.repo = Repo(Path(self.folder.name))

    def tearDown(self) -> None:
        self.folder.cleanup()

    def branch_with_signed_tasks(self) -> None:
        self.repo.git("switch", "-q", "-c", "work")
        self.repo.commit("tasks", {"eval/tasks.py": "TASKS = [1]\n"}, key=self.repo.owner)
        self.repo.git("switch", "-q", "main")
        self.repo.commit("app", {"src/app.rs": "fn main() { run(); }\n"})

    def test_an_unsigned_merge_that_only_brings_in_signed_work_passes(self) -> None:
        self.branch_with_signed_tasks()
        self.repo.git("merge", "-q", "--no-ff", "-m", "merge", "work")
        self.assertEqual(self.repo.check(), [])

    def test_a_merge_that_changes_a_protected_file_itself_is_refused(self) -> None:
        self.branch_with_signed_tasks()
        self.repo.git("merge", "-q", "--no-ff", "--no-commit", "work")
        (self.repo.root / "eval/tasks.py").write_text("TASKS = [2]\n")
        self.repo.git("commit", "-q", "-a", "-m", "merge, and change the tasks")
        refusals = self.repo.check()
        self.assertEqual(len(refusals), 1)
        self.assertEqual(refusals[0].paths, ("eval/tasks.py",))
        self.assertIn("merge", refusals[0].reason)


class FirstSignersTest(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = tempfile.TemporaryDirectory()
        self.repo = Repo(Path(self.folder.name), with_signers=False)

    def tearDown(self) -> None:
        self.folder.cleanup()

    def test_the_first_signers_file_is_trusted_only_when_its_commit_is_signed_by_it(self) -> None:
        line = Repo.signer_line(self.repo.owner)
        self.repo.commit("add the signers", {".github/allowed_signers": line}, key=self.repo.owner)
        self.repo.commit("tasks", {"eval/tasks.py": "TASKS = [1]\n"}, key=self.repo.owner)
        self.assertEqual(self.repo.check(), [])
        self.repo.commit("unsigned tasks", {"eval/tasks.py": "TASKS = [2]\n"})
        self.assertEqual(len(self.repo.check()), 1)

    def test_an_unsigned_first_signers_file_is_refused(self) -> None:
        line = Repo.signer_line(self.repo.owner)
        self.repo.commit("add the signers", {".github/allowed_signers": line})
        refusals = self.repo.check()
        self.assertEqual([r.paths for r in refusals], [(".github/allowed_signers",)])

    def test_signers_once_removed_are_never_taken_from_a_branch_again(self) -> None:
        line = Repo.signer_line(self.repo.owner)
        self.repo.commit("add the signers", {".github/allowed_signers": line}, key=self.repo.owner)
        self.repo.commit("remove them", {".github/allowed_signers": None}, key=self.repo.owner)
        self.repo.base = self.repo.git("rev-parse", "HEAD")
        stranger = Repo.signer_line(self.repo.stranger)
        self.repo.commit("my own signers", {".github/allowed_signers": stranger}, key=self.repo.stranger)
        with self.assertRaises(eval_signatures.CannotCheck):
            self.repo.check()


class MainTest(unittest.TestCase):
    def test_exit_status_and_report(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            repo = Repo(Path(folder))
            sha = repo.commit("tasks", {"eval/tasks.py": "TASKS = [1]\n"})
            out = io.StringIO()
            status = eval_signatures.main([repo.base, sha], out=out, root=repo.root)
            self.assertEqual(status, 1)
            self.assertIn(sha[:12], out.getvalue())
            self.assertIn("eval/tasks.py", out.getvalue())
            self.assertIn("git commit --amend --no-edit -S", out.getvalue())
            repo.commit("app", {"src/app.rs": "fn main() { run(); }\n"})
            repo.base = sha
            out = io.StringIO()
            status = eval_signatures.main([sha, repo.git("rev-parse", "HEAD")], out=out, root=repo.root)
            self.assertEqual(status, 0, out.getvalue())


if __name__ == "__main__":
    unittest.main()
