"""Replay the quick check states without GitHub, credentials or real waits."""

import io
import json
import subprocess
import unittest
from contextlib import redirect_stderr, redirect_stdout
from unittest.mock import patch

import quick_feedback as quick


def run_info(**changes):
    return dict({
        "id": 123, "head_sha": "a" * 40, "run_attempt": 1, "path": ".github/workflows/ci.yml",
        "event": "pull_request", "status": "in_progress", "conclusion": None,
        "html_url": "https://example.invalid/runs/123",
    }, **changes)


def page(**results):
    states = {name: "success" for name in quick.INPUTS}
    states[quick.SUMMARY] = None
    states.update(results)
    jobs = [
        dict(name=name, status="completed" if result else "queued", conclusion=result,
             head_sha="a" * 40, run_id=123, run_attempt=1, html_url=f"https://example.invalid/{name}")
        for name, result in states.items()
    ]
    return dict(total_count=len(jobs), jobs=jobs)


class QuickResult(unittest.TestCase):
    def test_all_inputs_finished_while_summary_still_queued(self):
        for event in ("push", "pull_request", "workflow_dispatch"):
            with self.subTest(event=event):
                data = page(**{"rust-tests": None, "orbd-tests": None})
                self.assertEqual(quick.assess(run_info(event=event), data)[0], "early_success")

    def test_one_failure_beats_other_pending_jobs(self):
        for name in (*quick.INPUTS, quick.SUMMARY):
            for result in ("failure", "cancelled", "timed_out"):
                with self.subTest(name=name, result=result):
                    data = page(**{"e2e": None, name: result})
                    state, message = quick.assess(run_info(), data)
                    self.assertEqual(state, "failure")
                    self.assertIn(f"https://example.invalid/{name}", message)

    def test_only_github_can_confirm_conditional_pr_skips(self):
        for skipped in (["minimum-rust", "lint", "e2e"], ["release-scripts"]):
            results = dict.fromkeys(skipped, "skipped")
            self.assertEqual(quick.assess(run_info(), page(**results))[0], "pending")
            for event in ("push", "workflow_dispatch"):
                self.assertEqual(quick.assess(run_info(event=event), page(**results))[0], "failure")
            for conclusion in ("success", "failure"):
                results[quick.SUMMARY] = conclusion
                self.assertEqual(quick.assess(run_info(), page(**results))[0], conclusion)
        for name in ("changes", "light", quick.SUMMARY):
            self.assertEqual(quick.assess(run_info(), page(**{name: "skipped"}))[0], "failure")

    def test_pending_missing_or_cancelled_is_never_green(self):
        self.assertEqual(quick.assess(run_info(), page(lint=None))[0], "pending")
        cancelled = run_info(status="completed", conclusion="cancelled")
        self.assertEqual(quick.assess(cancelled, page(**{quick.SUMMARY: "success"}))[0], "failure")
        for name in (*quick.INPUTS, quick.SUMMARY):
            data = page()
            data["jobs"] = [j for j in data["jobs"] if j["name"] != name]
            data["total_count"] -= 1
            self.assertEqual(quick.assess(run_info(), data)[0], "pending")
            with self.assertRaises(ValueError):
                quick.assess(run_info(status="completed", conclusion="success"), data)

    def test_reject_incomplete_duplicate_and_mixed_attempts(self):
        with self.assertRaises(ValueError):
            quick.assess(run_info(), dict(page(), total_count=101))
        data = page()
        data["jobs"][-1]["status"] = "unknown"
        with self.assertRaises(ValueError):
            quick.assess(run_info(), data)
        for change in (dict(name="lint"), dict(head_sha="b" * 40), dict(run_id=1), dict(run_attempt=2)):
            data = page()
            data["jobs"][0].update(change)
            with self.assertRaises(ValueError):
                quick.assess(run_info(), data)


class QuickCommand(unittest.TestCase):
    def invoke(self, args, responses, expected):
        stdout, stderr = io.StringIO(), io.StringIO()
        with patch.object(quick, "api", side_effect=responses) as api, redirect_stdout(stdout), redirect_stderr(stderr):
            self.assertEqual(quick.main([*args, "--json"]), expected)
        self.assertEqual(stderr.getvalue(), "")
        return json.loads(stdout.getvalue()), [c.args[1] for c in api.call_args_list]

    def test_watch_finds_head_then_pins_run_and_stops_before_summary(self):
        sha = "a" * 40
        answers = [dict(total_count=0, workflow_runs=[]), dict(total_count=1, workflow_runs=[run_info()]),
                   page(e2e=None), run_info(), page()]
        with patch.object(quick, "command", return_value=sha) as git, patch.object(quick.time, "sleep") as wait:
            result, requests = self.invoke(["--watch"], answers, 0)
        self.assertEqual(git.call_count, 1)
        self.assertEqual(wait.call_count, 2)
        self.assertIn(f"head_sha={sha}", requests[0])
        self.assertEqual(requests[-2:], ["runs/123", "runs/123/attempts/1/jobs?per_page=100"])
        self.assertEqual((result["status"], result["run_id"], result["head_sha"]), ("early_success", 123, sha))

    def test_no_run_is_pending_and_ambiguous_or_wrong_head_is_an_error(self):
        with patch.object(quick, "command", return_value="a" * 40):
            result, _ = self.invoke([], [dict(total_count=0, workflow_runs=[])], 3)
            self.assertEqual(result["status"], "pending")
            for runs in ([run_info(), run_info(id=321)], [run_info(head_sha="b" * 40)]):
                self.invoke([], [dict(total_count=len(runs), workflow_runs=runs)], 2)

    def test_run_only_reads_actions_and_reports_the_failed_job(self):
        responses = [subprocess.CompletedProcess([], 0, json.dumps(data), "") for data in (run_info(), page(lint="failure"))]
        output = io.StringIO()
        with patch.object(quick.subprocess, "run", side_effect=responses) as read, redirect_stdout(output):
            self.assertEqual(quick.main(["--run", "123"]), 1)
        self.assertIn("lint ended with failure", output.getvalue())
        for call in read.call_args_list:
            self.assertEqual(call.args[0][:4], ("gh", "api", "--method", "GET"))
            self.assertEqual(call.kwargs["stdin"], subprocess.DEVNULL)
            self.assertEqual(call.kwargs["env"]["GH_PROMPT_DISABLED"], "1")

    def test_wrong_workflow_and_unavailable_api_are_errors(self):
        for response in (run_info(path=".github/workflows/release.yml"), run_info(id=42),
                         FileNotFoundError("gh"), json.JSONDecodeError("invalid", "", 0)):
            result, _ = self.invoke(["--run", "123"], [response], 2)
            self.assertEqual(result["status"], "error")

    def test_deadline_bounds_the_last_wait(self):
        with patch.object(quick.time, "monotonic", side_effect=[0, 0, 0.5, 2]), patch.object(quick.time, "sleep") as wait:
            result, _ = self.invoke(["--run", "123", "--watch", "--timeout", "2"], [run_info(), page(lint=None)], 3)
        wait.assert_called_once_with(1.5)
        self.assertEqual(result["status"], "pending")

    def test_poll_period_includes_github_request_time(self):
        with patch.object(quick.time, "monotonic", side_effect=[0, 0, 1.5, 5]), patch.object(quick.time, "sleep") as wait:
            self.invoke(["--run", "123", "--watch"], [run_info(), page(e2e=None), run_info(), page()], 0)
        wait.assert_called_once_with(3.5)


if __name__ == "__main__":
    unittest.main()
