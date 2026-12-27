"""Both real programs, through their adapters, with a scripted model: no Docker, no network, no cost.

    python -m unittest test_engines_local   # from this folder, with Harbor installed

They need the `recode` on PATH and solo/build/recode-solo, both for this machine. Each run has a
temporary HOME and RECODE_HOME (local_container.py).
"""

import asyncio
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path, PurePosixPath

from harbor.models.agent.context import AgentContext
from harbor.models.task.config import EnvironmentConfig
from harbor.models.trial.paths import TrialPaths

import trials
from local_container import LocalContainer
from recodeing_agent import Recodeing
from solo_agent import RecodeingSolo

HERE = Path(__file__).resolve().parent
RECODE = shutil.which("recode")
SOLO = HERE.parents[1] / "solo/build/recode-solo"
MODEL = "anthropic/claude-sonnet-5-6"
BINARIES = {Recodeing: RECODE, RecodeingSolo: str(SOLO)}

WRITE = {"name": "execute_command", "args": {"command": "echo done > answer.txt"}}
FAIL = {"name": "execute_command", "args": {"command": "exit 3"}}


@unittest.skipUnless(RECODE and SOLO.is_file(), "needs `recode` on PATH and solo/build/recode-solo")
class RealProgramTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="engines-local-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)

    def run_arm(self, arm, steps, env=None, **options):
        """One headless turn in a stand-in container. Gives the context and the files it left."""
        script = self.tmp / "script.json"
        script.write_text(json.dumps({"steps": steps}))
        logs = self.tmp / f"{arm.name()}-logs"
        shutil.rmtree(logs, ignore_errors=True)
        settings = {"max_cost_usd": 5, "max_output": 32000, "max_steps": 200, **options}
        agent = arm(
            logs_dir=logs,
            environment_logs_dir=PurePosixPath("/logs/agent"),
            model_name=MODEL,
            binary=BINARIES[arm],
            scripted_model=str(script),
            reasoning_effort="high",
            **settings,
        )
        box = LocalContainer(
            environment_dir=self.tmp,
            environment_name="local",
            session_id="local",
            trial_paths=TrialPaths(self.tmp / "trial"),
            task_env_config=EnvironmentConfig(),
            persistent_env=env or {},
        )

        async def whole():
            await box.start(force_build=False)
            try:
                await agent.install(box)
                await agent.configure(box)
                try:
                    await agent.run("Write the word done to answer.txt", box, AgentContext())
                finally:
                    await box.download_dir("/logs/agent", logs)
                return {p.name: p.read_text() for p in (box.root / "app").iterdir() if p.is_file()}
            finally:
                await box.stop(delete=True)

        try:
            files = asyncio.run(whole())
        finally:
            self.context = AgentContext()
            agent.populate_context_post_run(self.context)
        return self.context, files

    def both(self, steps, **options):
        for arm in BINARIES:
            with self.subTest(arm=arm.name()):
                yield self.run_arm(arm, steps, **options)

    def test_both_solve_the_scripted_task_and_are_measured_alike(self):
        seen = []
        for context, files in self.both([{"calls": [WRITE]}, {"calls": [FAIL]}, {"text": "Done."}]):
            kept = context.metadata
            self.assertEqual(files, {"answer.txt": "done\n"})
            self.assertEqual((kept["stop"], kept["exit"], kept["requests"]), ("finished", 0, 3))
            self.assertEqual((kept["calls"], kept["failed_calls"]), (2, 1))
            seen.append({k: kept[k] for k in ("tokens", "list_cost_usd", "models", "settings")})
        self.assertEqual(seen[0], seen[1])
        self.assertAlmostEqual(seen[0]["list_cost_usd"], 3 * (2000 + 200 + 20 + 750) / 1e6)

    def test_the_step_limit_stops_both_after_the_same_number_of_requests(self):
        steps = [{"calls": [{**WRITE, "args": {"command": f"echo {n}"}}]} for n in range(9)]
        for context, _ in self.both(steps, max_steps=4):
            self.assertEqual(context.metadata["stop"], "step_limit")
            self.assertEqual(context.metadata["requests"], 4)

    def test_the_spend_ceiling_stops_both_before_a_request_could_pass_it(self):
        for context, files in self.both(
            [{"calls": [WRITE]}, {"text": "Done."}], max_cost_usd=0.005
        ):
            self.assertEqual(context.metadata["stop"], "spend_limit")
            self.assertEqual(context.metadata["requests"], 0)
            self.assertEqual(context.metadata["list_cost_usd"], 0)
            self.assertEqual(files, {})

    def test_the_same_variables_reach_a_command_in_both(self):
        show = {"command": 'echo "$GOPATH|$MY_TOOL|$HIDDEN_KEY" > answer.txt'}
        steps = [{"calls": [{"name": "execute_command", "args": show}]}, {"text": "Done."}]
        env = {"GOPATH": "/go", "MY_TOOL": "yes", "HIDDEN_KEY": "secret"}
        for _, files in self.both(steps, env=env, env_names=["GOPATH", "MY_TOOL"]):
            self.assertEqual(files["answer.txt"], "/go|yes|\n")


TASK_TOML = """version = "1.0"
[agent]
timeout_sec = 120.0
[verifier]
timeout_sec = 60.0
[environment]
build_timeout_sec = 60.0
"""
CHECK = """#!/bin/bash
if [ "$(cat /app/hello.txt)" = "Hello, world!" ]; then echo 1; else echo 0; fi > /logs/verifier/reward.txt
"""


@unittest.skipUnless(RECODE and SOLO.is_file(), "needs `recode` on PATH and solo/build/recode-solo")
class WholeRunTests(unittest.TestCase):
    """engines.py, the real Harbor and both real programs. Only the container and the model are stand-ins."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="engines-whole-")
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name).resolve()
        self.task = self.tmp / "hello"
        for name, text in (
            ("task.toml", TASK_TOML),
            ("instruction.md", 'Create hello.txt with "Hello, world!" in it.\n'),
            ("environment/Dockerfile", "FROM scratch\n"),
            ("tests/test.sh", CHECK),
        ):
            (self.task / name).parent.mkdir(parents=True, exist_ok=True)
            (self.task / name).write_text(text)

    def command(self, *more, recode=RECODE):
        """`engines.py smoke` as its own process, with a home folder that is not the real one."""
        kept = {"seed": 1, "tasks": [], "smoke": {"path": str(self.task), "name": "local/hello"}}
        code = "import json, sys, engines; sys.exit(engines.main(sys.argv[2:], json.loads(sys.argv[1])))"
        argv = [sys.executable, "-B", "-c", code, json.dumps(kept), "smoke", "--run", "r"]
        argv += ["--runs-dir", str(self.tmp / "runs"), "--recode", recode, "--solo", str(SOLO)]
        argv += ["--environment", "local_container:LocalContainer", *more]
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.tmp / "home"),
            "HARBOR": f"{sys.executable} -m harbor.cli.main",
        }
        return {"args": argv, "cwd": HERE, "env": env, "text": True}

    def smoke(self, *more, **how):
        done = subprocess.run(**self.command(*more, **how), capture_output=True, timeout=300)
        return done.returncode, done.stdout + done.stderr

    def logs(self):
        return "".join(p.read_text()[-3000:] for p in (self.tmp / "runs").rglob("harbor.log"))

    def test_a_smoke_run_goes_through_harbor_and_both_engines(self):
        code, said = self.smoke()
        self.assertEqual(code, 0, said + self.logs())
        run = trials.read_run(self.tmp / "runs/r")
        found = {engine: run.result(0, engine) for engine in trials.ENGINES}
        for engine, trial in found.items():
            with self.subTest(engine=engine):
                self.assertTrue(trial.solved, trial)
                self.assertEqual((trial.stop, trial.kept["requests"]), ("finished", 2))
                self.assertEqual(trial.kept["settings"], run.plan["settings"])
                self.assertEqual(
                    trial.kept["binary_sha256"], run.plan["binaries"][engine]["sha256"]
                )
                self.assertGreater(trial.seconds, 0)
                self.assertGreater(trial.cost, 0)
        self.assertEqual(found["recode"].checksum, found["recode-solo"].checksum)
        self.assertEqual(run.charged_usd, 0)
        again, said = self.smoke()
        self.assertEqual(again, 0, said)
        self.assertEqual(len(trials.read_run(self.tmp / "runs/r").tries), 1)

    def test_an_interrupted_run_goes_on_with_what_was_not_finished(self):
        slow = self.tmp / "slow"
        slow.write_text('#!/bin/sh\n[ "$1" = --version ] || sleep 60\n')
        with open(self.tmp / "said", "w") as said:
            running = subprocess.Popen(
                **self.command(recode=str(slow)), stdout=said, stderr=said, start_new_session=True
            )
            for _ in range(600):
                if any((self.tmp / "runs").rglob("recode-solo.exit")):
                    break
                time.sleep(0.1)
            time.sleep(3)  # so that solo's own trial is graded and written down
            os.killpg(running.pid, signal.SIGINT)
            self.assertEqual(running.wait(timeout=60), 1)
        text = (self.tmp / "said").read_text()
        self.assertIn("interrupted", text)
        run = trials.read_run(self.tmp / "runs/r")
        self.assertEqual(run.tries[0].cut_off, ("recode",), text + self.logs())
        self.assertTrue(run.result(0, "recode-solo").solved)
        self.assertEqual(run.open_arms(0), ("recode",))

    def test_a_program_that_cannot_start_is_no_failed_task(self):
        broken = self.tmp / "broken"
        broken.write_text("not a program")
        code, said = self.smoke(recode=str(broken))
        self.assertEqual(code, 0, said + self.logs())
        run = trials.read_run(self.tmp / "runs/r")
        trial = run.result(0, "recode")
        self.assertEqual((trial.stop, trial.solved, trial.ran), ("not_run", None, False))
        self.assertIn("EngineCannotStart", trial.error)
        self.assertTrue(run.result(0, "recode-solo").solved)
        self.assertEqual(len(run.tries), 2)


if __name__ == "__main__":
    unittest.main()
