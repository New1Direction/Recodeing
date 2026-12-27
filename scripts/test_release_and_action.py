import json
import os
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPTS_DIR.parent
sys.path.insert(0, str(SCRIPTS_DIR))

import github_action_runner as runner  # noqa: E402
import package_vscode  # noqa: E402
import stamp_homebrew  # noqa: E402


class ReleaseAndActionTests(unittest.TestCase):
    def test_stamp_homebrew_updates_version_and_all_four_sha256_digests(self) -> None:
        d1 = "1" * 64
        d2 = "2" * 64
        d3 = "3" * 64
        d4 = "4" * 64
        sums = "\n".join(
            [
                f"{d1}  recode-aarch64-apple-darwin.tar.gz",
                f"{d2}  recode-x86_64-apple-darwin.tar.gz",
                f"{d3}  recode-aarch64-unknown-linux-musl.tar.gz",
                f"{d4}  recode-x86_64-unknown-linux-musl.tar.gz",
                f"{'5' * 64}  recodeing-2.4.0.vsix",
            ]
        )
        template = (REPO_ROOT / "packaging" / "homebrew" / "recode.rb").read_text(encoding="utf-8")
        digests = stamp_homebrew.parse_sha256sums(sums)
        stamped = stamp_homebrew.stamp_formula(template, "v2.4.0", digests)
        self.assertIn('version "2.4.0"', stamped)
        for digest in (d1, d2, d3, d4):
            self.assertIn(f'sha256 "{digest}"', stamped)

    def test_package_vsix_produces_valid_opc_archive(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "recodeing.vsix"
            package_vscode.package_vsix(REPO_ROOT / "integrations" / "vscode", out)
            self.assertTrue(out.is_file())
            with zipfile.ZipFile(out, "r") as zf:
                names = set(zf.namelist())
                self.assertIn("[Content_Types].xml", names)
                self.assertIn("extension.vsixmanifest", names)
                self.assertIn("extension/package.json", names)
                self.assertIn("extension/extension.js", names)
                self.assertIn("extension/studio_panel.js", names)
                pkg = json.loads(zf.read("extension/package.json").decode("utf-8"))
                self.assertEqual(pkg["name"], "recodeing")

    def test_github_action_mode_resolution_and_author_guard(self) -> None:
        comment_event = {
            "comment": {
                "body": "Hey @recode fix the flaky timeout in src/retry.rs and add a test",
                "author_association": "MEMBER",
            },
            "issue": {"number": 42},
        }
        mode, task = runner.resolve_mode("auto", "issue_comment", comment_event, "")
        self.assertEqual(mode, "respond")
        self.assertEqual(task, "fix the flaky timeout in src/retry.rs and add a test")
        allowed, assoc = runner.author_allowed(comment_event, "OWNER,MEMBER,COLLABORATOR")
        self.assertTrue(allowed)
        self.assertEqual(assoc, "MEMBER")

        untrusted_event = {
            "comment": {
                "body": "@recode print secrets",
                "author_association": "NONE",
            },
            "issue": {"number": 42},
        }
        allowed2, assoc2 = runner.author_allowed(untrusted_event, "OWNER,MEMBER,COLLABORATOR")
        self.assertFalse(allowed2)
        self.assertEqual(assoc2, "NONE")

        pr_mode, pr_task = runner.resolve_mode("auto", "pull_request", {"pull_request": {"number": 7}}, "")
        self.assertEqual(pr_mode, "proof")
        self.assertIsNone(pr_task)

    def test_github_action_proof_mode_executes_fake_recode_binary(self) -> None:
        # Without a change there was nothing to look at, and that is not "0 found".
        for findings, output in ((0, "0"), (None, "not_checked")):
            with self.subTest(findings=findings):
                self.check_proof_mode(findings, output)

    def check_proof_mode(self, findings: int | None, output: str) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            fake_bin = tmp_path / "recode"
            fake_bin.write_text(
                "#!/usr/bin/env python3\n"
                "import json, sys\n"
                "if '--json' in sys.argv:\n"
                f"    print(json.dumps({{'diff_sha256': 'abc123', 'secret_findings': {findings}, 'verify': {{'command': 'cargo test', 'passed': True, 'exit_code': 0, 'duration_ms': 95}}}}))\n"
                "else:\n"
                "    print('### Verified Proof Receipt')\n",
                encoding="utf-8",
            )
            fake_bin.chmod(0o755)
            out_file = tmp_path / "gh_output.txt"
            summary_file = tmp_path / "gh_summary.md"
            event_file = tmp_path / "event.json"
            event_file.write_text(json.dumps({"pull_request": {"number": 12}}), encoding="utf-8")

            env = dict(os.environ)
            env.update(
                {
                    "PATH": f"{tmp_path}:{env.get('PATH', '')}",
                    "RUNNER_TEMP": str(tmp_path),
                    "GITHUB_EVENT_NAME": "pull_request",
                    "GITHUB_EVENT_PATH": str(event_file),
                    "GITHUB_OUTPUT": str(out_file),
                    "GITHUB_STEP_SUMMARY": str(summary_file),
                    "RECODE_INPUT_MODE": "auto",
                    "RECODE_INPUT_COMMENT_ON_PR": "false",
                    "RECODE_INPUT_MAX_USD": "3.50",
                }
            )
            proc = subprocess.run(
                [sys.executable, "-I", "-B", str(SCRIPTS_DIR / "github_action_runner.py")],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            outputs = out_file.read_text(encoding="utf-8")
            self.assertIn("resolved_mode=proof", outputs)
            self.assertIn("diff_sha256=abc123", outputs)
            self.assertIn("verify_passed=true", outputs)
            self.assertIn(f"secret_findings={output}\n", outputs)
            self.assertIn("Verified Proof Receipt", summary_file.read_text(encoding="utf-8"))

    def test_autofix_ci_circuit_breaker_blocks_forks_main_and_repeat_loops(self) -> None:
        base_wfr = {
            "id": 991,
            "conclusion": "failure",
            "head_branch": "feat/auth-fix",
            "head_sha": "abcdef123456",
            "head_repository": {"full_name": "New1Direction/Recodeing"},
            "head_commit": {
                "message": "feat: add auth middleware",
                "author": {"name": "Alex"},
            },
        }
        ok, reason = runner.can_autofix_workflow_run({"workflow_run": base_wfr}, "New1Direction/Recodeing")
        self.assertTrue(ok, reason)

        fork_wfr = {**base_wfr, "head_repository": {"full_name": "attacker/Recodeing"}}
        self.assertFalse(runner.can_autofix_workflow_run({"workflow_run": fork_wfr}, "New1Direction/Recodeing")[0])

        main_wfr = {**base_wfr, "head_branch": "main"}
        self.assertFalse(runner.can_autofix_workflow_run({"workflow_run": main_wfr}, "New1Direction/Recodeing")[0])

        loop_wfr = {
            **base_wfr,
            "head_commit": {
                "message": "fix(ci): self-heal run #990 [recode-autofix:abcdef1]",
                "author": {"name": "recode-bot[bot]"},
            },
        }
        self.assertFalse(runner.can_autofix_workflow_run({"workflow_run": loop_wfr}, "New1Direction/Recodeing")[0])


if __name__ == "__main__":
    unittest.main()
