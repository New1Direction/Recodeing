"""Tests for the runner, engines.py, and for how it reads a run, trials.py.

Plain Python with a fake `harbor`: no Docker, no model. python -m unittest test_engines
"""

import contextlib
import io
import json
import os
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import engines
import trials

HERE = Path(__file__).resolve().parent
MODEL = "anthropic/claude-sonnet-5-6"


def tasks(count):
    def one(name):
        return {"name": name, "ref": "sha256:0", "source": "org/set"}

    return {
        "seed": 7,
        "datasets": [],
        "probe": one("org/probe"),
        "smoke": one("org/smoke"),
        "tasks": [one(f"org/t{at}") for at in range(count)],
    }


class RunnerTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="engines-test-")
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name)
        self.log = self.tmp / "calls"
        for name in engines.ENGINES:
            (self.tmp / name).write_bytes(name.encode())
        poll = mock.patch.object(engines, "POLL_SECONDS", 0.02)
        poll.start()
        self.addCleanup(poll.stop)
        self.env = {
            "HARBOR": shlex.join([sys.executable, str(HERE / "fake_harbor.py")]),
            "FAKE_HARBOR_LOG": str(self.log),
            "ANTHROPIC_API_KEY": "sk-test-not-real",
            "PATH": os.environ["PATH"],
        }

    def go(self, mode="full", *more, count=4, says=None, answer="yes", model=MODEL, **env):
        """One call of the runner. Gives its exit code; `self.said` is what it printed."""
        argv = [mode, "--runs-dir", str(self.tmp / "runs"), "--run", "r"]
        argv += ["--recode", str(self.tmp / "recode"), "--solo", str(self.tmp / "recode-solo")]
        argv += ["--model", model] if mode != "smoke" else []
        if "--environment" not in more:
            argv += ["--environment", "no:Docker"]
        given = {**self.env, "FAKE_HARBOR_SAYS": json.dumps(says or {}), **env}
        out = io.StringIO()
        with (
            mock.patch.dict(os.environ, given, clear=True),
            mock.patch("builtins.input", return_value=answer) as asked,
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(out),
        ):
            code = engines.main([*argv, *map(str, more)], kept=tasks(count))
        self.asked, self.said = asked.called, out.getvalue()
        return code

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines()]


class StartTests(RunnerTest):
    def test_a_paid_run_says_the_most_it_can_spend_and_waits_for_yes(self):
        self.assertEqual(self.go(answer="y"), 1)
        self.assertTrue(self.asked)
        # 4 tasks x 2 engines x 2 tries x $5
        self.assertIn("$80.00", self.said)
        self.assertEqual(self.calls(), [])
        self.assertEqual(self.go("full", "--max-run-usd", 25, answer=""), 1)
        self.assertIn("$25.00", self.said)
        self.assertEqual(self.calls(), [])

    def test_nobody_there_to_say_yes_is_a_no(self):
        with mock.patch.object(engines, "ask", side_effect=EOFError):
            self.assertEqual(self.go(), 1)
        self.assertEqual(self.calls(), [])

    def test_a_smoke_run_is_free_and_asks_for_nothing(self):
        self.assertEqual(self.go("smoke", ANTHROPIC_API_KEY=""), 0)
        self.assertFalse(self.asked)
        [call] = self.calls()
        self.assertEqual(call["task"], "org/smoke")
        for agent in call["job"]["agents"]:
            self.assertTrue(agent["kwargs"]["scripted_model"].endswith("engines-smoke.json"))

    def test_a_probe_is_one_task_for_each_engine_and_not_one_of_the_comparison(self):
        self.assertEqual(self.go("probe"), 0)
        self.assertTrue(self.asked)
        self.assertEqual([call["task"] for call in self.calls()], ["org/probe"])
        self.assertIn("$10.00", self.said)
        # What a whole run would cost by this probe: 2 engines x 4 tasks x $0.50
        self.assertIn("$4.00", self.said)

    def test_what_is_missing_is_said_before_anything_starts(self):
        for more, wanted in (
            ({"ANTHROPIC_API_KEY": ""}, "ANTHROPIC_API_KEY"),
            ({"model": "anthropic/no-such-model"}, "price"),
            ({"model": "claude-sonnet-5-6"}, "provider"),
            ({"HARBOR": "/no/such/harbor"}, "harbor"),
        ):
            with self.subTest(wanted=wanted):
                self.assertEqual(self.go(**more), 2)
                self.assertIn(wanted, self.said)
                self.assertFalse(self.asked)
        (self.tmp / "recode-solo").unlink()
        self.assertEqual(self.go(), 2)
        self.assertIn("recode-solo", self.said)
        self.assertEqual(self.calls(), [])

    def test_docker_that_is_not_running_is_said_before_anything_starts(self):
        docker = self.tmp / "bin/docker"
        docker.parent.mkdir()
        for exit_code, wanted in ((1, 2), (0, 0)):
            docker.write_text(f"#!/bin/sh\nexit {exit_code}\n")
            docker.chmod(0o755)
            path = f"{docker.parent}:{self.env['PATH']}"
            self.assertEqual(self.go("smoke", "--environment", "docker", PATH=path), wanted)
            self.assertEqual("Docker" in self.said, bool(exit_code))


class EstimateTests(RunnerTest):
    def test_the_figures_of_the_protocol(self):
        """ENGINES.md quotes these. If one changes, change it there."""
        self.assertAlmostEqual(engines.expected_trial_usd(MODEL), 0.391, places=3)
        self.assertAlmostEqual(440 * engines.expected_trial_usd(MODEL), 172, delta=1)

    def test_a_whole_run_says_what_it_may_cost_and_that_this_is_a_guess(self):
        self.go(answer="no")
        self.assertIn("$3.13", self.said)
        self.assertIn("guess", self.said)


class FairnessTests(RunnerTest):
    def test_both_engines_of_a_task_run_in_one_job_with_equal_settings(self):
        self.go()
        self.assertEqual(len(self.calls()), 4)
        for call in self.calls():
            self.assertEqual(set(call["engines"]), set(engines.ENGINES))
            self.assertEqual(call["job"]["n_concurrent_trials"], 2)
            self.assertEqual(call["job"]["retry"], {"max_retries": 0})
            kwargs = [dict(agent["kwargs"]) for agent in call["job"]["agents"]]
            for one in kwargs:
                one.pop("binary")
                one.pop("save", None)
            self.assertEqual(kwargs[0], kwargs[1])
            self.assertEqual(kwargs[0]["reasoning_effort"], "high")
            self.assertEqual({agent["model_name"] for agent in call["job"]["agents"]}, {MODEL})

    def test_no_key_is_written_into_the_run(self):
        self.go()
        for path in (self.tmp / "runs").rglob("*"):
            if path.is_file():
                self.assertNotIn("sk-test-not-real", path.read_text(), path)

    def test_the_order_comes_from_the_seed_and_each_engine_is_first_as_often(self):
        kept = tasks(20)
        order = engines.ordered_pairs(kept["tasks"], seed=7)
        self.assertEqual(order, engines.ordered_pairs(kept["tasks"], seed=7))
        self.assertNotEqual(order, engines.ordered_pairs(kept["tasks"], seed=8))
        self.assertNotEqual([pair["task"] for pair in order], kept["tasks"])
        self.assertEqual(sum(pair["order"][0] == "recode" for pair in order), 10)

    def test_the_plan_is_written_before_the_first_task_and_says_everything(self):
        self.go()
        plan = json.loads((self.tmp / "runs/r/plan.json").read_text())
        self.assertEqual(plan["settings"], engines.settings_for(MODEL, engines.CEILING_USD))
        self.assertEqual(plan["seed"], 7)
        self.assertEqual(len(plan["pairs"]), 4)
        self.assertEqual(set(plan["binaries"]), set(engines.ENGINES))
        self.assertNotIn(str(self.tmp), json.dumps(plan))


class ResumeTests(RunnerTest):
    def test_a_finished_trial_is_never_paid_for_again(self):
        self.go()
        self.assertEqual(self.go(), 0)
        self.assertEqual(len(self.calls()), 4)

    def test_a_trial_that_was_cut_off_is_run_again_and_counts_at_its_ceiling(self):
        self.assertEqual(self.go("probe", says={"recode-solo": {"no_result": True}}), 1)
        self.assertEqual(self.calls()[0]["engines"].count("recode-solo"), 1)
        # $0.50 for the finished one and the whole $5 for the one nobody knows about.
        run = trials.read_run(self.tmp / "runs/r")
        self.assertAlmostEqual(run.charged_usd, 5.5)
        self.assertEqual(self.go("probe", "--max-run-usd", 11), 0)
        self.assertEqual(self.calls()[-1]["engines"], ["recode-solo"])
        self.assertAlmostEqual(trials.read_run(self.tmp / "runs/r").charged_usd, 6.0)

    def test_a_trial_that_harbor_cancelled_was_cut_off_and_does_not_use_up_a_try(self):
        """Harbor writes a result for a trial that an interrupt ended. It is no result of the engine."""
        says = {
            "recode-solo": {
                "stop": None,
                "exception": "CancelledError",
                "graded": False,
                "cost": None,
            }
        }
        for _ in range(2):
            self.assertEqual(self.go("probe", "--max-run-usd", 10.5, says=says), 1)
        run = trials.read_run(self.tmp / "runs/r")
        self.assertEqual(run.tries_left(0, "recode-solo"), 2)
        self.assertAlmostEqual(run.charged_usd, 0.5 + 2 * 5)

    def test_an_error_that_is_not_the_models_is_tried_once_more_and_then_dropped(self):
        says = {"org/t1/recode": {"stop": "provider", "cost": 0.1, "graded": False}}
        self.assertEqual(self.go(says=says), 0)
        again = [call["engines"] for call in self.calls() if call["task"] == "org/t1"]
        self.assertEqual((sorted(again[0]), again[1:]), (["recode", "recode-solo"], [["recode"]]))
        self.assertEqual(self.go(says=says), 0)
        self.assertEqual(len(self.calls()), 5)

    def test_a_failed_task_is_a_result_and_is_not_tried_again(self):
        self.go(
            says={"org/t1": {"solved": False}, "org/t2": {"stop": "engine_crash", "solved": False}}
        )
        self.assertEqual(len(self.calls()), 4)

    def test_an_interrupt_ends_the_run_so_that_it_can_go_on(self):
        code = "import json, sys, engines; sys.exit(engines.main(sys.argv[2:], json.loads(sys.argv[1])))"
        argv = [sys.executable, "-B", "-c", code, json.dumps(tasks(2)), "full", "--run", "r"]
        argv += ["--runs-dir", str(self.tmp / "runs"), "--model", MODEL]
        argv += ["--recode", str(self.tmp / "recode"), "--solo", str(self.tmp / "recode-solo")]
        argv += ["--environment", "no:Docker"]
        env = {**self.env, "FAKE_HARBOR_SAYS": json.dumps({"recode-solo": {"sleep": 60}})}
        # A terminal sends the interrupt to the whole group, so the runner gets one of its own here.
        running = subprocess.Popen(
            argv, cwd=HERE, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
            stderr=subprocess.STDOUT, start_new_session=True,
        )  # fmt: skip
        self.addCleanup(running.stdout.close)
        running.stdin.write("yes\n")
        running.stdin.close()
        finished = self.tmp / "runs/r"
        for _ in range(200):
            if any(finished.glob("pairs/*/try-1/job/*__recode/result.json")):
                break
            time.sleep(0.05)
        os.killpg(running.pid, signal.SIGINT)
        self.assertEqual(running.wait(timeout=20), 1)
        self.assertIn("interrupted", running.stdout.read())
        run = trials.read_run(finished)
        self.assertAlmostEqual(run.charged_usd, 5.5)
        self.assertEqual(self.go(count=2), 0)
        self.assertEqual([call["engines"] for call in self.calls()][1], ["recode-solo"])

    def test_another_setting_or_program_is_another_run(self):
        self.go(count=2)
        self.assertEqual(self.go("full", "--max-usd", 3, count=2), 2)
        self.assertIn("settings", self.said)
        (self.tmp / "recode").write_bytes(b"built again")
        self.assertEqual(self.go(count=2), 2)
        self.assertIn("binaries", self.said)
        self.assertEqual(len(self.calls()), 2)


class CeilingTests(RunnerTest):
    def test_no_task_starts_that_could_pass_the_ceiling_of_the_run(self):
        # Each pair takes $1. The third could take 2 + 10 = $12.
        self.assertEqual(self.go("full", "--max-run-usd", 11.5), 1)
        self.assertEqual(len(self.calls()), 2)
        self.assertIn("--max-run-usd", self.said)
        self.assertEqual(self.go("full", "--max-run-usd", 40), 0)
        self.assertEqual(len(self.calls()), 4)

    def test_tasks_side_by_side_are_counted_at_their_ceiling_while_they_run(self):
        self.go(count=2)
        folder = self.tmp / "runs/r"
        shutil.rmtree(folder / "pairs/0001")
        for result in folder.glob("pairs/0000/try-1/job/*/result.json"):
            result.unlink()
        # The first task has begun and nothing is known of it: 2 x $5. The other could take 2 x $5.
        run = trials.read_run(folder)
        for ceiling, fits in ((19.99, False), (20.0, True)):
            runner = engines.Runner(folder, SimpleNamespace(max_run_usd=ceiling))
            self.assertIs(runner.fits(run, 1), fits)

    def test_tasks_do_run_side_by_side(self):
        self.assertEqual(self.go("full", "--pairs-at-once", 4), 0)
        started = (self.tmp / "runs/r").glob("pairs/*/*/started.json")
        self.assertGreater(max(json.loads(one.read_text())["beside"] for one in started), 0)

    def test_an_unknown_cost_counts_as_the_whole_ceiling(self):
        says = {"org/t0": {"cost": None, "at_least": 0.2}}
        self.go(says=says)
        self.assertAlmostEqual(trials.read_run(self.tmp / "runs/r").charged_usd, 3 * 1.0 + 2 * 5)

    def test_a_trial_whose_agent_never_ran_cost_nothing(self):
        says = {"org/t0/recode-solo": {"ran": False, "exception": "EngineCannotStart"}}
        self.go(says=says)
        run = trials.read_run(self.tmp / "runs/r")
        self.assertAlmostEqual(run.charged_usd, 3.5)

    def test_three_tasks_in_a_row_without_a_result_stop_the_run(self):
        says = {"recode": {"stop": "billing", "cost": 0.0, "graded": False}}
        self.assertEqual(self.go(says=says, count=9), 1)
        self.assertEqual(len(self.calls()), 3)
        self.assertIn("billing", self.said)


class TrialTests(unittest.TestCase):
    def read(self, **says):
        import fake_harbor

        task = {"name": "org/t", "source": "org/set"}
        return trials.read_trial(fake_harbor.trial("recode-solo", task, {}, says))

    def test_a_graded_trial(self):
        found = self.read()
        self.assertEqual(
            (found.engine, found.task, found.stop), ("recode-solo", "org/t", "finished")
        )
        self.assertTrue(found.graded and found.solved)
        self.assertEqual((found.cost, found.seconds), (0.5, 60))

    def test_a_reward_does_not_count_when_the_stop_was_outside(self):
        found = self.read(stop="provider", solved=False)
        self.assertFalse(found.graded)
        self.assertIsNone(found.solved)

    def test_harbors_time_limit_is_a_limit_and_is_graded(self):
        found = self.read(stop=None, exception="AgentTimeoutError", solved=False)
        self.assertEqual(found.stop, "time_limit")
        self.assertIs(found.solved, False)

    def test_an_engine_that_could_not_start_is_not_a_failed_task(self):
        found = self.read(ran=False, exception="EngineCannotStart")
        self.assertEqual((found.engine, found.stop), ("recode-solo", "not_run"))
        self.assertFalse(found.graded)
        self.assertIn("EngineCannotStart", found.error)

    def test_a_check_that_broke_leaves_no_grade(self):
        found = self.read(graded=False, exception="VerifierTimeoutError")
        self.assertEqual(found.stop, "no_grade")
        self.assertFalse(found.graded)


if __name__ == "__main__":
    unittest.main()
