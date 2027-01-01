"""The tag may promote only a checked artifact from this workflow's main push."""

import copy
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_source as source  # noqa: E402

SHA = "a" * 40
RUN = {
    "id": 42, "workflow_id": 17, "path": ".github/workflows/release.yml",
    "event": "push", "head_branch": "main", "head_sha": SHA,
    "repository": {"id": 11}, "head_repository": {"id": 11},
    "run_attempt": 1, "status": "completed", "conclusion": "success",
}


def artifact(name, number):
    return {
        "name": name, "id": number, "digest": "sha256:" + "b" * 64,
        "size_in_bytes": 1800, "expired": False,
        "workflow_run": {"id": 42, "repository_id": 11, "head_repository_id": 11,
                         "head_branch": "main", "head_sha": SHA},
    }


class TestSource(unittest.TestCase):
    def setUp(self):
        self.run_info = copy.deepcopy(RUN)
        self.bundle = artifact("release-files", 1234)
        self.artifacts = [
            self.bundle,
            artifact("dist-macos-aarch64-apple-darwin-adhoc", 2345),
            artifact("dist-macos-x86_64-apple-darwin-adhoc", 3456),
        ]
        self.calls = []

    def api(self, endpoint):
        self.calls.append(endpoint)
        if endpoint == "runs/99":
            return {"workflow_id": 17}
        if endpoint == f"workflows/release.yml/runs?event=push&branch=main&head_sha={SHA}":
            return {"workflow_runs": [self.run_info] if self.run_info else []}
        if endpoint == "runs/42":
            return self.run_info
        if endpoint == "runs/42/artifacts":
            return {"artifacts": self.artifacts}
        self.fail(f"unexpected endpoint {endpoint}")

    def choose(self):
        return source.choose(self.api, 11, SHA, 99)

    def test_exact_verified_run_returns_only_the_bundle_id(self):
        result = self.choose()
        self.assertEqual((result.run_id, result.artifact_id), (42, 1234))

    def test_different_producer_or_sha_can_never_supply_the_binary(self):
        for key, value in [
            ("event", "pull_request"), ("event", "workflow_dispatch"), ("head_branch", "other"),
            ("repository", {"id": 13}), ("head_repository", {"id": 14}), ("head_sha", "d" * 40),
            ("path", ".github/workflows/ci.yml"), ("workflow_id", 18), ("id", 99),
        ]:
            with self.subTest(key=key, value=value):
                self.run_info = {**RUN, key: value}
                self.assertIsNone(self.choose().artifact_id)
        self.assertNotIn("runs/42/artifacts", self.calls)

    def test_missing_cancelled_rerun_or_expired_requires_new_builds(self):
        for run in [None, {**RUN, "conclusion": "cancelled"}, {**RUN, "run_attempt": 2}]:
            self.run_info = run
            self.assertIsNone(self.choose().run_id)
        self.run_info = RUN
        self.bundle["expired"] = True
        self.assertIsNone(self.choose().artifact_id)

    def test_both_mac_signing_modes_must_be_known_and_ad_hoc(self):
        self.artifacts[-1]["name"] = "dist-macos-x86_64-apple-darwin-developer-id"
        self.assertIsNone(self.choose().artifact_id)
        self.artifacts.pop()
        self.assertIsNone(self.choose().artifact_id)

    def test_an_active_build_is_awaited_and_rechecked(self):
        self.run_info = {**RUN, "status": "in_progress", "conclusion": None}

        def finish(seconds):
            self.assertGreater(seconds, 0)
            self.run_info = RUN

        with mock.patch.object(source.time, "sleep", side_effect=finish) as wait:
            self.assertEqual(self.choose().artifact_id, 1234)
            wait.assert_called_once()
        self.assertIn("runs/42", self.calls)

    def test_wait_is_bounded(self):
        self.run_info = {**RUN, "status": "queued", "conclusion": None}
        with mock.patch.object(source.time, "monotonic", side_effect=[0, 100_000]):
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                self.choose()

    def test_an_in_flight_run_cannot_change_its_source(self):
        self.run_info = {**RUN, "status": "in_progress", "conclusion": None}
        with mock.patch.object(source.time, "sleep", side_effect=lambda _: self.run_info.update(head_sha="d" * 40)):
            with self.assertRaisesRegex(RuntimeError, "changed identity"):
                self.choose()
        self.assertNotIn("runs/42/artifacts", self.calls)

    def test_api_error_does_not_become_an_implicit_rebuild(self):
        with self.assertRaisesRegex(RuntimeError, "unavailable"):
            source.choose(mock.Mock(side_effect=RuntimeError("unavailable")), 11, SHA, 99)

    def test_failed_build_cannot_be_hidden_by_a_new_one(self):
        self.run_info["conclusion"] = "failure"
        with self.assertRaisesRegex(RuntimeError, "failure"):
            self.choose()

    def test_wrong_artifact_owner_and_invalid_digest_are_errors(self):
        for key, value in [("id", 43), ("repository_id", 12), ("head_repository_id", 12),
                           ("head_sha", "d" * 40), ("head_branch", "other")]:
            with self.subTest(key=key):
                self.artifacts[0] = artifact("release-files", 1234)
                self.artifacts[0]["workflow_run"][key] = value
                with self.assertRaises(RuntimeError):
                    self.choose()
        for key, value in [("digest", "md5:abc"), ("id", "12\nsource=verified"), ("size_in_bytes", 0)]:
            with self.subTest(key=key):
                self.artifacts[0] = {**self.bundle, key: value}
                with self.assertRaises(RuntimeError):
                    self.choose()

    def test_ambiguous_bundle_is_an_error(self):
        self.artifacts.append(artifact("release-files", 2020))
        with self.assertRaises(RuntimeError):
            self.choose()

    def test_only_the_tag_without_signing_configuration_looks_for_a_build(self):
        for publish, signing in [("false", "false"), ("true", "true"), ("true", "")]:
            with self.subTest(publish=publish, signing=signing), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / "output"
                with mock.patch.dict(os.environ, {"PUBLISH": publish, "SIGNING_CONFIGURED": signing,
                                                  "GITHUB_OUTPUT": str(output)}, clear=True), \
                        mock.patch.object(source, "api") as api:
                    source.main()
                api.assert_not_called()
                self.assertEqual(output.read_text(), "source=build\n")

    def test_tag_outputs_only_ids_and_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "output"
            env = {"PUBLISH": "true", "SIGNING_CONFIGURED": "false", "GITHUB_OUTPUT": str(output),
                   "GITHUB_REPOSITORY_ID": "11", "GITHUB_SHA": SHA, "GITHUB_RUN_ID": "99"}
            with mock.patch.dict(os.environ, env, clear=True), mock.patch.object(source, "api", self.api):
                source.main()
            self.assertEqual(output.read_text().splitlines(), ["source=verified", "run_id=42", "artifact_id=1234"])


class WorkflowTest(unittest.TestCase):
    def test_only_read_only_jobs_can_fetch_a_different_runs_files(self):
        workflow = (SCRIPTS.parent / ".github/workflows/release.yml").read_text()
        builds, rest = workflow.split("\n  check-files:\n")
        check, rest = rest.split("\n  release:\n")
        publish = rest.split("\n  install-clean:\n")[0]
        self.assertEqual(builds.count("if: needs.plan.outputs.source == 'build'"), 2)
        self.assertIn("dist-macos-${{ matrix.target }}-${{ steps.signing.outputs.mode }}", builds)
        for line in [
            "needs.plan.result == 'success'", "needs.plan.outputs.publish == 'true'",
            "needs.build-macos.result == 'success' && needs.build-linux.result == 'success'",
            "needs.build-macos.result == 'skipped' && needs.build-linux.result == 'skipped'",
            "run-id: ${{ needs.plan.outputs.run_id }}", "artifact-ids: ${{ needs.plan.outputs.artifact_id }}",
            "digest-mismatch: error", "sha256sum --check --strict", 'cmp "$RUNNER_TEMP/main.SHA256SUMS"',
            'cmp "$RUNNER_TEMP/main.notes.md"', "stamp_homebrew.py", "name: release-files",
        ]:
            self.assertIn(line, check)
        self.assertNotIn(": write", check)
        for line in ["needs.check-files.result == 'success'", "needs.plan.outputs.publish == 'true'",
                     "name: release-files", "subject-checksums: dist/SHA256SUMS"]:
            self.assertIn(line, publish)
        for line in ["actions/checkout", "github-token:", "run-id:", "artifact-ids:"]:
            self.assertNotIn(line, publish)
