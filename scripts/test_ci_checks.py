"""Check the early results, the full test gate and the Linux release build."""

import os
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

import quick_feedback

ROOT = Path(__file__).resolve().parents[1]
CI = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")


def job(name):
    start = CI.index(f"\n  {name}:\n")
    return re.split(r"\n  [a-z-]+:\n", CI[start + 1:], maxsplit=1)[0]


class TestCheck(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for folder in ["scripts", "orbd/scripts", "bin"]:
            (self.root / folder).mkdir(parents=True)
        shutil.copy(ROOT / "scripts/check.sh", self.root / "scripts")
        for command in ["bin/cargo", "scripts/check-light.sh", "orbd/scripts/check.sh"]:
            shim = self.root / command
            shim.write_text(
                '#!/bin/sh\n'
                'if [ "$*" = "nextest --version" ]; then exit "$NO_NEXTEST"; fi\n'
                'printf "%s %s\\n" "${0##*/}" "$*" >> calls\n'
                'exit "$FAIL"\n'
            )
            shim.chmod(0o700)

    def calls(self, *args, nextest=True, fail=0, want=0):
        env = dict(os.environ, PATH=f"{self.root}/bin:{os.environ['PATH']}",
                   NO_NEXTEST=str(int(not nextest)), FAIL=str(fail))
        result = subprocess.run(
            ["bash", "scripts/check.sh", *args], cwd=self.root, env=env,
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, want, result.stderr)
        log = self.root / "calls"
        return [line.strip() for line in log.read_text().splitlines()] if log.exists() else []

    workspace = "--locked --workspace --exclude orbd --exclude orbd-runner"

    def test_ci_runs_only_workspace_and_doc_tests(self):
        self.assertEqual(self.calls("--rust-only"), [
            f"cargo nextest run {self.workspace}", f"cargo test --doc {self.workspace}",
        ])

    def test_local_default_still_checks_everything(self):
        self.assertEqual(self.calls(), [
            f"cargo nextest run {self.workspace}", f"cargo test --doc {self.workspace}",
            "check.sh", "check-light.sh",
        ])

    def test_plain_cargo_includes_doctests(self):
        self.assertEqual(self.calls("--rust-only", nextest=False), [f"cargo test {self.workspace}"])

    def test_typo_does_not_start_a_build(self):
        self.assertEqual(self.calls("--rust-onyl", want=2), [])

    def test_failure_stops_the_script(self):
        self.assertEqual(self.calls(fail=7, want=7), [f"cargo nextest run {self.workspace}"])

    def test_parallel_jobs_keep_the_same_paths_and_run_each_suite_once(self):
        for part, command in [
            ("rust-tests", "scripts/check.sh --rust-only"),
            ("orbd-tests", "orbd/scripts/check.sh"),
            ("light", "scripts/check-light.sh --parallel"),
        ]:
            self.assertIn(f"run: {command}\n", job(part))
            self.assertEqual(CI.count(f"run: {command}\n"), 1)
        for part in ["rust-tests", "orbd-tests"]:
            self.assertIn("needs: changes\n", job(part))
            self.assertIn("if: github.event_name != 'pull_request' || needs.changes.outputs.rust == 'true'", job(part))
        self.assertIn("needs: [changes, light, rust-tests, orbd-tests]", job("fast-checks"))

    def test_parallel_light_checks_wait_for_every_group_and_propagate_failures(self):
        shutil.copy(ROOT / "scripts/check-light.sh", self.root / "scripts")
        for name in ("node", "python3", "nvim"):
            shim = self.root / "bin" / name
            shim.write_text(
                '#!/bin/sh\n'
                'case "$*" in\n'
                '  *"-s examples "*) group=examples ;;\n'
                '  *"-s eval "*) group=eval ;;\n'
                '  *"-s scripts "*) group=scripts ;;\n'
                '  *) group=${0##*/} ;;\n'
                'esac\n'
                'echo "tested $group" >&2\n'
                'if [ "$FAIL_GROUP" = "$group" ]; then exit 7; fi\n'
            )
            shim.chmod(0o700)
        for fail in ("", "examples", "eval", "scripts", "node", "nvim"):
            with self.subTest(fail=fail):
                env = dict(os.environ, PATH=f"{self.root}/bin:{os.environ['PATH']}",
                           TMPDIR=str(self.root), FAIL_GROUP=fail)
                result = subprocess.run(
                    ["bash", "scripts/check-light.sh", "--parallel"], cwd=self.root, env=env,
                    text=True, capture_output=True, check=False, timeout=10,
                )
                output = result.stdout + result.stderr
                self.assertEqual(result.returncode, 7 if fail else 0, output)
                for group in ("examples", "eval", "scripts", "node"):
                    self.assertEqual(output.count(f"tested {group}"), 1, output)
                self.assertEqual(output.count("tested nvim"), int(fail in ("", "nvim")), output)
                self.assertEqual(list(self.root.glob("tmp.*")), [])

    def test_release_budget_checks_the_linked_binary(self):
        release = job("release-build")
        step = release.split("- name: Check C++ linkage", 1)[1].split("\n      - name:", 1)[0]
        script = textwrap.dedent(step.split("run: |\n", 1)[1])
        ldd = self.root / "bin/ldd"
        ldd.write_text(
            '#!/bin/sh\n'
            'test "$1" = target/release/recode || exit 2\n'
            'echo "$LIBRARIES"\n'
            'exit "$RESULT"\n'
        )
        ldd.chmod(0o700)
        for libraries, code, expected in [
            ("libc.so.6", "0", 0),
            ("libstdc++.so.6 => /lib/libstdc++.so.6", "0", 1),
            ("", "2", 2),
        ]:
            with self.subTest(libraries=libraries, code=code):
                env = dict(os.environ, PATH=f"{self.root}/bin:{os.environ['PATH']}",
                           LIBRARIES=libraries, RESULT=code)
                result = subprocess.run(["bash", "-euo", "pipefail", "-c", script],
                                        cwd=self.root, env=env, capture_output=True, check=False)
                self.assertEqual(result.returncode, expected)

    def test_quick_result_is_independent_of_the_long_tests(self):
        quick = job(quick_feedback.SUMMARY)
        self.assertIn(f"needs: [{', '.join(quick_feedback.INPUTS)}]", quick)
        self.assertNotIn("cargo ", quick)
        for name in ["light", "changes", "minimum-rust", "lint", "e2e", "release-scripts"]:
            self.assertIn(f"needs.{name}.result", quick)

    def test_quick_summary_only_needs_a_lightweight_shell(self):
        quick = job("quick-feedback")
        self.assertIn("runs-on: ubuntu-slim\n", quick)
        self.assertIn("permissions: {}", quick)
        self.assertNotIn("uses:", quick)

    def test_quick_result_rejects_missing_or_failed_jobs(self):
        script = textwrap.dedent(job("quick-feedback").split("run: |\n", 1)[1])
        for expected in ["success", "skipped"]:
            env = dict(os.environ, BASE_OK="true", RUST_EXPECTED=expected, SCRIPTS_EXPECTED=expected,
                       MINIMUM=expected, LINT=expected, E2E=expected, SCRIPTS=expected)
            for override in [{}, {"BASE_OK": "false"}, {"MINIMUM": "failure"}, {"LINT": "cancelled"},
                             {"E2E": ""}, {"SCRIPTS": "failure"}]:
                with self.subTest(expected=expected, override=override):
                    result = subprocess.run(
                        ["bash", "-euo", "pipefail", "-c", script], env={**env, **override},
                        capture_output=True, check=False,
                    )
                    self.assertEqual(result.returncode == 0, not override)
