"""Tests for what the two engines' adapters share, and for the adapter of `recode-solo`.

They need Harbor installed, not Docker and not a model:

    python -m unittest test_engine_agents   # from this folder

The runs of the real programs are in test_engines_local.py.
"""

import asyncio
import hashlib
import json
import os
import re
import shutil
import tempfile
import unittest
from pathlib import Path, PurePosixPath
from types import SimpleNamespace
from unittest import mock

from harbor.agents.installed.base import AgentAuthenticationError
from harbor.models.agent.context import AgentContext
from harbor.models.trial.error_policy import policy_for

import engine_agent
import outcomes
from recodeing_agent import Recodeing
from solo_agent import RecodeingSolo

KEY = "sk-ant-test-not-a-real-key"
MODEL = "anthropic/claude-sonnet-5-6"
ARMS = (Recodeing, RecodeingSolo)


class Recorder:
    """Records what an agent asks of the container, and answers each command with `answer`."""

    default_user = None

    def __init__(self, answer=None):
        self.commands, self.uploads = [], {}
        self.answer = answer or (lambda command: ("", "", 0))

    async def exec(self, command, cwd=None, env=None, timeout_sec=None, user=None):
        self.commands.append(SimpleNamespace(command=command, env=env or {}, user=user))
        out, err, code = self.answer(command)
        return SimpleNamespace(stdout=out, stderr=err, return_code=code)

    async def upload_file(self, source_path, target_path):
        self.uploads[target_path] = Path(source_path).read_bytes()

    def run_of(self, agent):
        found = [c for c in self.commands if f">{agent.environment_logs_dir}/" in c.command]
        assert len(found) == 1, f"expected one run, got {len(found)}"
        return found[0]


class AgentTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="engine-agent-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.binary = self.tmp / "built-here"
        self.binary.write_bytes(b"a program")
        self.sha = hashlib.sha256(b"a program").hexdigest()
        keys = mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": KEY})
        keys.start()
        self.addCleanup(keys.stop)

    def equal_options(self):
        return {
            "binary": str(self.binary),
            "reasoning_effort": "high",
            "max_cost_usd": 5,
            "max_output": 32000,
            "max_steps": 200,
            "env_names": ["GOPATH", "CC"],
        }

    def make(self, arm, **options):
        logs = self.tmp / f"logs-{arm.name()}"
        logs.mkdir(exist_ok=True)
        options.setdefault("model_name", MODEL)
        return arm(logs_dir=logs, environment_logs_dir=PurePosixPath("/logs/agent"), **options)

    def start(self, arm, answer=None, **options):
        agent = self.make(arm, **{**self.equal_options(), **options})
        box = Recorder(answer)
        asyncio.run(agent.configure(box))
        asyncio.run(agent.run("Fix the 'build'", box, AgentContext()))
        return agent, box


class EqualSettingsTests(AgentTest):
    def test_solo_gets_every_setting_as_its_own_flag(self):
        agent, box = self.start(RecodeingSolo)
        command = box.run_of(agent).command
        for part in (
            "recode-solo -x 'Fix the '\"'\"'build'\"'\"''",
            "--json",
            "--booth off --network",
            "--gate free",
            "--provider anthropic --model claude-sonnet-5-6",
            "--effort high",
            "--max-usd 5.000000",
            "--max-requests 200",
            "--set max_rounds=200",
            "--set max_output=32000",
            "--set resend_unknown=0",
        ):
            self.assertIn(part, command)

    def test_recode_gets_the_same_ones_as_its_flags_and_settings(self):
        agent, box = self.start(Recodeing, save=True)
        command = box.run_of(agent).command
        for part in (
            "--booth off",
            "--gate free",
            "--provider anthropic --model claude-sonnet-5-6",
            "--effort high",
            "--output-per-request 32000",
            "--max-requests 200",
        ):
            self.assertIn(part, command)
        self.assertNotIn("--no-save", command)
        settings = json.loads(box.uploads[f"{Recodeing.RECODE_HOME_DIR}/config/settings.json"])
        self.assertEqual(
            settings,
            {
                "limits": {"max_cost_micro_usd": 5_000_000},
                "booth": {"env_allow": ["GOPATH", "CC"]},
            },
        )

    def test_solo_passes_the_same_names_on_to_commands(self):
        _, box = self.start(RecodeingSolo)
        found = box.uploads[f"{RecodeingSolo.RECODE_HOME_DIR}/config/solo/solo.json"]
        self.assertEqual(json.loads(found), {"env": ["GOPATH", "CC"]})

    def test_both_arms_write_down_the_same_settings_and_their_binary(self):
        kept = []
        for arm in ARMS:
            agent = self.make(arm, **self.equal_options())
            context = AgentContext()
            agent.populate_context_post_run(context)
            kept.append(context.metadata)
        self.assertEqual(kept[0]["settings"], kept[1]["settings"])
        self.assertEqual(kept[0]["settings"]["max_steps"], 200)
        self.assertEqual([one["binary_sha256"] for one in kept], [self.sha, self.sha])
        self.assertEqual([one["engine"] for one in kept], ["recode", "recode-solo"])

    def test_options_given_as_text_by_harbor_parse(self):
        agent = self.make(RecodeingSolo, max_cost_usd="3", max_steps="7", max_output="100")
        found = agent.settings
        self.assertEqual((found.max_cost_usd, found.max_steps, found.max_output), (3.0, 7, 100))

    def test_a_setting_that_is_not_given_is_left_to_the_engine(self):
        agent = self.make(RecodeingSolo, binary=str(self.binary))
        box = Recorder()
        asyncio.run(agent.configure(box))
        asyncio.run(agent.run("task", box, AgentContext()))
        for flag in ("--effort", "--max-usd", "--max-requests", "max_output", "max_rounds"):
            self.assertNotIn(flag, box.run_of(agent).command)

    def test_the_key_goes_in_the_environment_never_the_command(self):
        for arm in ARMS:
            with self.subTest(arm=arm.name()):
                agent, box = self.start(arm)
                self.assertEqual(box.run_of(agent).env.get("ANTHROPIC_API_KEY"), KEY)
                self.assertTrue(all(KEY not in one.command for one in box.commands))

    def test_a_real_model_without_its_key_stops_before_running(self):
        with mock.patch.dict(os.environ, {}, clear=True):
            box = Recorder()
            with self.assertRaisesRegex(AgentAuthenticationError, "ANTHROPIC_API_KEY"):
                asyncio.run(self.make(RecodeingSolo).run("task", box, AgentContext()))
            self.assertEqual(box.commands, [])


class ScriptedModelTests(AgentTest):
    def test_a_scripted_model_is_served_to_both_and_no_key_goes_in(self):
        script = self.tmp / "script.json"
        script.write_text('{"steps": [{"text": "Done."}]}')
        for arm in ARMS:
            with self.subTest(arm=arm.name()):
                agent, box = self.start(arm, scripted_model=str(script))
                run = box.run_of(agent)
                self.assertNotIn(KEY, json.dumps(run.env))
                self.assertIn("scripted_model.py", run.command)
                self.assertIn("ANTHROPIC_BASE_URL=http://127.0.0.1:", run.command)
                names = {PurePosixPath(path).name for path in box.uploads}
                self.assertLessEqual({"mock_model.py", "scripted_model.py", "script.json"}, names)

    def test_python_is_installed_only_for_a_scripted_model(self):
        script = self.tmp / "script.json"
        script.write_text('{"steps": []}')
        for given, wanted in (({}, False), ({"scripted_model": str(script)}, True)):
            box = Recorder(works)
            asyncio.run(self.make(RecodeingSolo, binary=str(self.binary), **given).install(box))
            self.assertEqual(any("python3" in one.command for one in box.commands), wanted)


def works(command):
    """A Debian container in which the program starts and reaches for the network."""
    if "for manager in apt-get" in command:
        return "apt-get", "", 0
    if "call models" in command:
        return "", "recode-solo: Couldn't connect to server [models_unavailable]", 0
    return "", "", 0


class InstallTests(AgentTest):
    def install(self, arm, answer=works, **options):
        box = Recorder(answer)
        asyncio.run(self.make(arm, **{"binary": str(self.binary), **options}).install(box))
        return box

    def test_the_host_binary_is_put_in_and_its_checksum_is_checked_there(self):
        for arm in ARMS:
            with self.subTest(arm=arm.name()):
                box = self.install(arm)
                (target, sent), *_ = box.uploads.items()
                self.assertEqual(sent, b"a program")
                script = next(c for c in box.commands if "sha256sum -c" in c.command)
                self.assertIn(self.sha, script.command)
                self.assertIn(target, script.command)
                self.assertIn(f"/usr/local/bin/{arm.PROGRAM}", script.command)
                self.assertEqual(script.user, "root")
                self.assertFalse(any("releases/download" in c.command for c in box.commands))

    def test_both_arms_get_the_same_packages(self):
        def packages(box):
            found = [c.command for c in box.commands if "apt-get install" in c.command]
            self.assertIn("ca-certificates", " ".join(found))
            return found

        self.assertEqual(packages(self.install(Recodeing)), packages(self.install(RecodeingSolo)))

    def test_solo_is_in_no_release_so_it_needs_the_host_binary(self):
        with self.assertRaisesRegex(engine_agent.EngineCannotStart, "binary"):
            asyncio.run(self.make(RecodeingSolo).install(Recorder()))

    def test_a_host_path_that_is_not_there_is_said_before_the_container_is_touched(self):
        box = Recorder()
        with self.assertRaisesRegex(engine_agent.EngineCannotStart, "no-such-file"):
            asyncio.run(self.make(RecodeingSolo, binary="/no-such-file").install(box))
        self.assertEqual(box.commands, [])

    def test_a_program_that_cannot_start_says_what_it_needs(self):
        def too_old(command):
            if "recode-solo --version" in command:
                return "", "libc.so.6: version `GLIBC_2.31' not found (required by recode-solo)", 1
            return "", "", 0

        with self.assertRaisesRegex(engine_agent.EngineCannotStart, "(?s)GLIBC_2.31.*glibc"):
            self.install(RecodeingSolo, too_old)

    def test_solo_without_libcurl_gets_it_installed_and_is_asked_again(self):
        asked = []

        def missing_at_first(command):
            if "call models" not in command:
                return "", "", 0
            asked.append(command)
            missing = "https needs the system's libcurl (libcurl.so.4), and it could not be loaded"
            return ("", missing, 0) if len(asked) == 1 else works(command)

        box = self.install(RecodeingSolo, missing_at_first)
        self.assertEqual(len(asked), 2)
        self.assertTrue(any("libcurl4" in c.command and c.user == "root" for c in box.commands))

    def test_solo_that_still_has_no_libcurl_is_an_error_and_not_a_failed_task(self):
        missing = "https needs the system's libcurl (libcurl.so.4), and it could not be loaded"

        def never(command):
            return ("", missing, 0) if "call models" in command else ("", "", 0)

        with self.assertRaisesRegex(engine_agent.EngineCannotStart, "libcurl"):
            self.install(RecodeingSolo, never)

    def test_the_check_for_libcurl_reaches_no_provider_and_carries_no_key(self):
        box = self.install(RecodeingSolo)
        check = next(c for c in box.commands if "call models" in c.command)
        self.assertIn("ANTHROPIC_BASE_URL=https://127.0.0.1:", check.command)
        self.assertNotIn(KEY, check.command + json.dumps(check.env))


def stopped(status, error="", code=1):
    """What the container prints when solo's last turn ended like this."""
    tail = f'"status":"{status}"\n"error":{json.dumps(error)}\n' if status else error + "\n"
    return lambda command: (f"{engine_agent.EXIT_MARK}{code}\n{tail}", "", 0)


class SoloStopTests(AgentTest):
    def finish(self, *how, **more):
        self.start(RecodeingSolo, stopped(*how, **more))

    def test_what_is_not_the_models_doing_leaves_no_valid_reward(self):
        cases = {
            ("rate_limited", "HTTP 429: slow down"): "ApiRateLimitError",
            ("rate_limited", "HTTP 503: down"): "ApiInternalServerError",
            ("rate_limited", "HTTP 529: overloaded"): "ApiOverloadedError",
            ("unreachable", "Couldn't connect to server"): "NetworkConnectionError",
            ("unknown_outcome", "the connection broke"): "ApiConnectionClosedError",
            ("refused", "HTTP 401: bad key"): "AgentAuthenticationError",
            ("refused", "HTTP 404: no such model"): "ModelNotFoundError",
            ("refused", "HTTP 400: Your credit balance is too low"): "ApiUsageLimitError",
            ("over_budget", "this model has no known price, so"): "ModelNotFoundError",
            (None, "recode-solo: anthropic needs a key [no_key]"): "AgentAuthenticationError",
            (None, "recode-solo: no such setting [bad_setting]"): "UnsupportedModelParametersError",
        }
        for how, expected in cases.items():
            with self.subTest(how=how):
                with self.assertRaises(Exception) as caught:
                    self.finish(*how)
                self.assertEqual(type(caught.exception).__name__, expected)
                self.assertFalse(policy_for(expected).has_valid_reward)

    def test_an_exit_of_2_is_a_wrong_argument(self):
        with self.assertRaises(Exception) as caught:
            self.finish(None, "recode-solo: there is no option --x", code=2)
        self.assertEqual(type(caught.exception).__name__, "UnsupportedModelParametersError")

    def test_every_outside_stop_raises_an_error_without_a_valid_reward(self):
        outside = {word for word, kind in outcomes.STOPS.items() if kind == outcomes.OUTSIDE}
        for word in sorted(outside):
            with self.subTest(word=word):
                raised = engine_agent.exception_for(word, "")
                self.assertFalse(policy_for(raised.__name__).has_valid_reward)

    def test_the_models_own_ends_and_the_engines_failures_are_graded(self):
        for how in (
            ("done", "", 0),
            ("round_limit", ""),
            ("over_budget", "the next request could pass the spend ceiling of $5.0000"),
            ("length", ""),
            ("context_overflow", "too long"),
            ("refused", "the model declined to answer"),
            ("error", "the disk is full"),
            ("cancelled", "", 130),
            ("done", "", 139),
        ):
            with self.subTest(how=how):
                self.finish(*how)


class MetadataTests(AgentTest):
    def kept(self, arm, lines, exit_code):
        agent = self.make(arm, **self.equal_options())
        text = "\n".join(json.dumps(line) for line in lines)
        (agent.logs_dir / agent.STREAM_LOG).write_text(text + "\n")
        if exit_code is not None:
            (agent.logs_dir / agent.EXIT_LOG).write_text(f"{exit_code}\n")
        context = AgentContext()
        agent.populate_context_post_run(context)
        return context

    def solo_lines(self, status="done", error=None):
        receipt = {
            "status": status,
            "requests": 1,
            "resent": 0,
            "tokens": {"known": True},
            "cost_micro_usd": 3450,
        }
        if error:
            receipt["error"] = error
        usage = {
            "input": 1000,
            "output": 20,
            "cache_read": 300,
            "cache_write": 500,
            "cost_micro_usd": 3480,
        }
        return [
            {"event": "turn.start", "turn": 1},
            {"event": "usage", **usage},
            {"event": "turn.end", "status": status, "receipt": receipt},
        ]

    def test_solo_fills_in_harbors_counts_with_cached_input_included(self):
        context = self.kept(RecodeingSolo, self.solo_lines(), 0)
        self.assertEqual(context.n_input_tokens, 1800)
        self.assertEqual(context.n_cache_tokens, 300)
        self.assertEqual(context.n_output_tokens, 20)
        self.assertAlmostEqual(context.cost_usd, 0.00348)
        self.assertEqual(context.metadata["stop"], "finished")
        self.assertEqual(context.metadata["requests"], 1)

    def test_recode_keeps_its_own_metadata_and_gets_the_shared_one(self):
        usage = {"input_tokens": 1000, "output_tokens": 20, "cache_read_input_tokens": 0}
        lines = [
            {"type": "system", "subtype": "meter", "usage": usage},
            {
                "type": "result",
                "subtype": "error",
                "error_code": "spend_limit",
                "num_turns": 1,
                "usage": usage,
            },
        ]
        context = self.kept(Recodeing, lines, 1)
        self.assertEqual(context.metadata["stop"], "spend_limit")
        self.assertEqual(context.metadata["error_code"], "spend_limit")
        # recode reports no cost. Its adapter does not make one up: the list price has its own name.
        self.assertIsNone(context.cost_usd)
        self.assertAlmostEqual(context.metadata["list_cost_usd"], 0.0022)

    def test_a_run_that_was_killed_has_no_stop_and_no_cost_only_a_lower_bound(self):
        context = self.kept(RecodeingSolo, self.solo_lines()[:2], None)
        self.assertIsNone(context.metadata["stop"])
        self.assertIsNone(context.cost_usd)
        self.assertIsNone(context.n_input_tokens)
        self.assertGreater(context.metadata["list_cost_at_least_usd"], 0)

    def test_a_done_turn_with_a_bad_exit_is_not_a_finished_one(self):
        self.assertEqual(
            self.kept(RecodeingSolo, self.solo_lines(), 139).metadata["stop"], "engine_crash"
        )
        self.assertEqual(
            self.kept(RecodeingSolo, self.solo_lines(), 1).metadata["stop"], "engine_error"
        )


class ShellTests(unittest.TestCase):
    def test_the_last_turns_status_is_read_out_of_a_long_receipt(self):
        """The shell part of the solo adapter, run by a real shell on a real-looking log."""
        import subprocess

        with tempfile.TemporaryDirectory() as folder:
            log, err = Path(folder) / "log", Path(folder) / "err"
            first = {"event": "turn.end", "status": "done", "receipt": {"status": "done"}}
            files = [{"path": f"f{at}", "status": "added"} for at in range(5000)]
            last = {
                "event": "turn.end",
                "status": "refused",
                "receipt": {"status": "refused", "error": 'HTTP 400: "x" is bad', "files": files},
            }
            log.write_text(
                "".join(json.dumps(x, separators=(",", ":")) + "\n" for x in (first, last))
            )
            err.write_text("recode-solo: note\n")
            shell = RecodeingSolo.last_words(str(log), str(err))
            out = subprocess.run(
                ["sh", "-c", shell], capture_output=True, text=True, check=True
            ).stdout
        self.assertLess(len(out), 1000)
        self.assertEqual(re.findall(r'"status":"([a-z_]+)"', out), ["refused"])
        self.assertIn("HTTP 400:", out)
        self.assertNotIn("note", out)


if __name__ == "__main__":
    unittest.main()
