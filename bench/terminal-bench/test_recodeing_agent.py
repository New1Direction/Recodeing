"""Tests for the Harbor adapter. They need Harbor installed, not Docker and not a model:

    uv pip install 'harbor==0.28.0'
    python -m unittest test_recodeing_agent   # from this folder

The last test runs the `recode` on PATH with a scripted model, so it costs nothing.
"""

import asyncio
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path, PurePosixPath
from types import SimpleNamespace
from unittest import mock

from harbor.agents.installed.base import AgentAuthenticationError
from harbor.models.agent.context import AgentContext
from harbor.models.trial.error_policy import policy_for

import outcomes
import recodeing_agent
from recodeing_agent import Recodeing

HERE = Path(__file__).resolve().parent
KEY = "sk-ant-test-not-a-real-key"


class RecordingEnvironment:
    """Records what the agent asks of the task environment and runs nothing."""

    default_user = None

    def __init__(self):
        self.commands = []
        self.uploads = {}

    async def exec(self, command, cwd=None, env=None, timeout_sec=None, user=None):
        self.commands.append(SimpleNamespace(command=command, env=env or {}, user=user))
        stdout = "recode-exit:0\n" if "--stream-json" in command else ""
        return SimpleNamespace(stdout=stdout, stderr="", return_code=0)

    async def upload_file(self, source_path, target_path):
        self.uploads[target_path] = Path(source_path).read_text()


class LocalEnvironment(RecordingEnvironment):
    """Runs the agent's commands on this machine, in `workdir`, as the task container would."""

    def __init__(self, workdir: Path):
        super().__init__()
        self.workdir = workdir

    async def exec(self, command, cwd=None, env=None, timeout_sec=None, user=None):
        self.commands.append(SimpleNamespace(command=command, env=env or {}, user=user))
        done = subprocess.run(
            ["bash", "-c", command],
            cwd=cwd or self.workdir,
            env={**os.environ, **(env or {})},
            capture_output=True,
            text=True,
            timeout=timeout_sec or 120,
        )
        return SimpleNamespace(stdout=done.stdout, stderr=done.stderr, return_code=done.returncode)

    async def upload_file(self, source_path, target_path):
        Path(target_path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source_path, target_path)


def make_agent(tmp: Path, home: Path | None = None, **options) -> Recodeing:
    logs = tmp / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    agent_class = Recodeing
    if home is not None:
        agent_class = type("LocalRecodeing", (Recodeing,), {"RECODE_HOME_DIR": str(home)})
    return agent_class(
        logs_dir=logs,
        environment_logs_dir=PurePosixPath(str(logs)),
        **options,
    )


def run_command(env: RecordingEnvironment):
    runs = [c for c in env.commands if "--stream-json" in c.command]
    assert len(runs) == 1, f"expected one recode run, got {len(runs)}"
    return runs[0]


class CommandTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="recodeing-agent-test-"))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def start(self, **options):
        agent = make_agent(self.tmp, **options)
        env = RecordingEnvironment()
        asyncio.run(agent.configure(env))
        asyncio.run(agent.run("Fix the 'build'", env, AgentContext()))
        return agent, env

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_the_default_arm_runs_headless_without_unplugged(self):
        _, env = self.start(model_name="anthropic/claude-sonnet-5-5")
        run = run_command(env)
        for part in (
            "--no-save",
            "--stream-json",
            "--booth off",
            "--gate free",
            "--provider anthropic",
            "--model claude-sonnet-5-5",
        ):
            self.assertIn(part, run.command)
        self.assertIn("-x 'Fix the '\"'\"'build'\"'\"''", run.command)
        self.assertNotIn("--unplugged", run.command)

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_the_unplugged_arm_differs_only_by_the_flag(self):
        _, plugged = self.start(model_name="anthropic/claude-sonnet-5-5")
        _, unplugged = self.start(model_name="anthropic/claude-sonnet-5-5", unplugged=True)
        self.assertEqual(
            run_command(unplugged).command.replace(" --unplugged", ""),
            run_command(plugged).command,
        )

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_the_key_goes_in_the_environment_never_the_command(self):
        _, env = self.start(model_name="anthropic/claude-sonnet-5-5")
        run = run_command(env)
        self.assertEqual(run.env.get("ANTHROPIC_API_KEY"), KEY)
        self.assertTrue(all(KEY not in c.command for c in env.commands))

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_a_spend_ceiling_is_written_for_a_real_model(self):
        _, env = self.start(model_name="anthropic/claude-sonnet-5-5", max_cost_usd=2.5)
        settings = env.uploads[f"{Recodeing.RECODE_HOME_DIR}/config/settings.json"]
        self.assertEqual(json.loads(settings), {"limits": {"max_cost_micro_usd": 2500000}})

    @mock.patch.dict(os.environ, {}, clear=True)
    def test_a_real_model_without_its_key_stops_before_running(self):
        agent = make_agent(self.tmp, model_name="anthropic/claude-sonnet-5-5")
        env = RecordingEnvironment()
        with self.assertRaisesRegex(AgentAuthenticationError, "ANTHROPIC_API_KEY"):
            asyncio.run(agent.run("task", env, AgentContext()))
        self.assertEqual(env.commands, [])

    async def finish(self, exit_code: int, error_code: str | None) -> None:
        """Run the agent against a container where recode stopped with these codes."""
        agent = make_agent(self.tmp, model_name="anthropic/claude-sonnet-5-5")
        env = RecordingEnvironment()
        tail = f'\n"error_code":"{error_code}"' if error_code else ""

        async def stopped(command, **_):
            out = f"{recodeing_agent.EXIT_MARK}{exit_code}{tail}\n"
            return SimpleNamespace(stdout=out, stderr="", return_code=0)

        env.exec = stopped
        await agent.run("task", env, AgentContext())

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_failures_that_are_not_the_models_leave_no_valid_reward(self):
        cases = {
            (2, "auth_failed"): "AgentAuthenticationError",
            (2, "no_credentials"): "AgentAuthenticationError",
            (2, "unknown_model"): "ModelNotFoundError",
            (1, "spend_unknown"): "ModelNotFoundError",
            (2, "usage_error"): "UnsupportedModelParametersError",
            (2, None): "UnsupportedModelParametersError",
            (1, "rate_limited"): "ApiRateLimitError",
            (1, "overloaded"): "ApiOverloadedError",
            (1, "provider_error"): "ApiInternalServerError",
            (1, "network_error"): "NetworkConnectionError",
            (1, "outcome_unknown"): "ApiConnectionClosedError",
        }
        for (exit_code, error_code), expected in cases.items():
            with self.subTest(error_code=error_code):
                with self.assertRaises(Exception) as caught:
                    asyncio.run(self.finish(exit_code, error_code))
                self.assertEqual(type(caught.exception).__name__, expected)
                self.assertFalse(policy_for(expected).has_valid_reward)

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_every_code_that_is_not_the_model_fails_without_a_valid_reward(self):
        for error_code in sorted(outcomes.NOT_THE_MODEL):
            with self.subTest(error_code=error_code):
                with self.assertRaises(Exception) as caught:
                    asyncio.run(self.finish(1, error_code))
                self.assertFalse(policy_for(type(caught.exception).__name__).has_valid_reward)

    @mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
    def test_running_out_of_steps_or_budget_is_the_models_own_outcome(self):
        for error_code in ("request_limit", "spend_limit", "turn_incomplete", "max_tokens", None):
            with self.subTest(error_code=error_code):
                asyncio.run(self.finish(1, error_code))

    def test_options_given_as_text_by_harbor_parse(self):
        agent = make_agent(
            self.tmp,
            model_name="anthropic/claude-sonnet-5-5",
            unplugged="true",
            max_cost_usd="3",
            version="1.4.1",
        )
        self.assertIs(agent.settings.unplugged, True)
        self.assertEqual(agent.settings.max_cost_usd, 3.0)
        env = RecordingEnvironment()
        asyncio.run(agent.install(env))
        self.assertIn("/v1.4.1/", env.commands[-1].command)

    def test_the_install_checks_the_release_checksum(self):
        agent = make_agent(self.tmp, model_name="anthropic/claude-sonnet-5-5", version="1.5.5")
        env = RecordingEnvironment()
        asyncio.run(agent.install(env))
        script = env.commands[-1].command
        self.assertIn(f"{recodeing_agent.RELEASES}/v1.5.5/recode-$target.tar.gz", script)
        self.assertIn("sha256sum -c", script)
        self.assertEqual(env.commands[-1].user, "root")


class UsageTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="recodeing-agent-test-"))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_usage_and_cost_come_from_the_result_line(self):
        agent = make_agent(self.tmp, model_name="anthropic/claude-sonnet-5-5", unplugged=True)
        lines = [
            {"type": "system", "subtype": "notice", "text": "[meter] step 1 · ..."},
            {"type": "system", "subtype": "notice", "text": "[meter] step 2 · ..."},
            {
                "type": "result",
                "subtype": "success",
                "is_error": False,
                "num_turns": 3,
                "duration_ms": 9000,
                "usage": {
                    "input_tokens": 1000,
                    "output_tokens": 200,
                    "cache_read_input_tokens": 4000,
                    "cache_creation_input_tokens": 500,
                },
                "total_cost_usd": 0.0421,
            },
        ]
        log = agent.logs_dir / recodeing_agent.STREAM_LOG
        log.write_text("not json\n" + "\n".join(json.dumps(line) for line in lines) + "\n")
        context = AgentContext()
        agent.populate_context_post_run(context)
        self.assertEqual(context.n_input_tokens, 5500)
        self.assertEqual(context.n_cache_tokens, 4000)
        self.assertEqual(context.n_output_tokens, 200)
        self.assertEqual(context.cost_usd, 0.0421)
        self.assertEqual(context.metadata["meter_lines"], 2)
        self.assertEqual(context.metadata["result_subtype"], "success")
        self.assertEqual(context.metadata["cost_usd_at_least"], 0.0421)
        self.assertTrue(context.metadata["unplugged"])

    def test_a_cut_run_keeps_cost_unknown_but_records_what_it_spent_at_least(self):
        agent = make_agent(self.tmp, model_name="anthropic/claude-sonnet-5-5")
        meters = [
            {"type": "system", "subtype": "meter", "total_cost_usd": 0.10},
            {"type": "system", "subtype": "meter", "total_cost_usd": 0.25},
        ]
        log = agent.logs_dir / recodeing_agent.STREAM_LOG
        log.write_text("\n".join(json.dumps(line) for line in meters) + "\n")
        context = AgentContext()
        agent.populate_context_post_run(context)
        self.assertIsNone(context.cost_usd)
        self.assertEqual(context.metadata["cost_usd_at_least"], 0.25)
        self.assertIsNone(context.metadata["result_subtype"])

    def test_a_run_with_no_stream_leaves_usage_unknown(self):
        agent = make_agent(self.tmp, model_name="anthropic/claude-sonnet-5-5")
        context = AgentContext()
        agent.populate_context_post_run(context)
        self.assertIsNone(context.cost_usd)
        self.assertIsNone(context.n_input_tokens)
        self.assertEqual(context.metadata["result_subtype"], None)
        self.assertIsNone(context.metadata["cost_usd_at_least"])


@unittest.skipUnless(shutil.which("recode"), "needs `recode` on PATH")
class ScriptedRunTests(unittest.TestCase):
    """The whole run, through the real binary, with a scripted model: no network, no cost."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="recodeing-agent-test-"))
        self.work = self.tmp / "app"
        self.work.mkdir()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def check_arm(self, unplugged: bool):
        agent = make_agent(
            self.tmp,
            home=self.tmp / "home",
            mock_script=str(HERE / "smoke-mock.json"),
            unplugged=unplugged,
        )
        env = LocalEnvironment(self.work)
        asyncio.run(agent.configure(env))
        asyncio.run(agent.run("Write the word done to answer.txt", env, AgentContext()))
        context = AgentContext()
        agent.populate_context_post_run(context)
        self.assertEqual((self.work / "answer.txt").read_text().strip(), "done")
        self.assertEqual(context.metadata["result_subtype"], "success")
        self.assertEqual(context.metadata["recode_exit"], 0)
        return context

    def test_the_default_arm_solves_the_scripted_task(self):
        context = self.check_arm(unplugged=False)
        self.assertEqual(context.metadata["meter_lines"], 0)

    def test_the_unplugged_arm_solves_it_and_shows_the_meter(self):
        context = self.check_arm(unplugged=True)
        self.assertGreaterEqual(context.metadata["meter_lines"], 1)


if __name__ == "__main__":
    unittest.main()
