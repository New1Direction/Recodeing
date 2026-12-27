"""Recodeing as a Harbor agent, to run Terminal-Bench with and without unplugged mode.

Harbor installs the released `recode` Linux binary into each task container (checked against
the release's SHA-256) and runs one headless turn with the task as the prompt:

    harbor run -d terminal-bench-sample@2.0 -a recodeing_agent:Recodeing \\
        -m anthropic/<model> --ak unplugged=true --ak max_cost_usd=3

The container is the sandbox, so both arms run with `--booth off --gate free`; the only
difference between them is `--unplugged`. See README.md.
"""

from __future__ import annotations

import re
import shlex
from typing import Any, override

from pydantic import Field

from harbor.agents.installed.base import (
    AgentAuthenticationError,
    ApiConnectionClosedError,
    ApiInternalServerError,
    ApiOverloadedError,
    ApiRateLimitError,
    ModelNotFoundError,
    NetworkConnectionError,
    UnknownApiError,
    UnsupportedModelParametersError,
)
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

import outcomes
import tally
from engine_agent import EXIT_MARK as EXIT_MARK  # test_recodeing_agent.py reads it here
from engine_agent import EngineAgent, EngineOptions
from outcomes import CONFIGURATION_ERRORS, CONFIGURATION_EXIT

RELEASES = "https://github.com/New1Direction/Recodeing/releases/download"
DEFAULT_VERSION = "1.5.5"
STREAM_LOG = "recode.jsonl"
STDERR_LOG = "recode.stderr"
EXIT_LOG = "recode.exit"
ERROR_CODE = re.compile(r'"error_code":"([a-z_]+)"')
METER_PREFIX = "[meter]"
MICRO_USD = 1_000_000
# Failures that are not the model's outcome, as the Harbor exception whose policy leaves the trial
# without a valid reward, so it is counted as an error and never as a task the model failed.
# Configuration codes not named here raise UnsupportedModelParametersError.
FAILURES: dict[str, type[Exception]] = {
    "auth_failed": AgentAuthenticationError,
    "no_credentials": AgentAuthenticationError,
    "unknown_model": ModelNotFoundError,
    "bad_model_ref": ModelNotFoundError,
    "spend_unknown": ModelNotFoundError,
    "spend_unpriced": ModelNotFoundError,
    "rate_limited": ApiRateLimitError,
    "overloaded": ApiOverloadedError,
    "provider_error": ApiInternalServerError,
    "network_error": NetworkConnectionError,
    "timeout": NetworkConnectionError,
    "stream_error": ApiConnectionClosedError,
    "outcome_unknown": ApiConnectionClosedError,
    "meter_unavailable": UnknownApiError,
    "spend_meter_unavailable": UnknownApiError,
}

INSTALL_SCRIPT = """set -eu
case "$(uname -m)" in
  x86_64|amd64) target=x86_64-unknown-linux-musl ;;
  aarch64|arm64) target=aarch64-unknown-linux-musl ;;
  *) echo "recode: no release build for $(uname -m)" >&2; exit 1 ;;
esac
work=$(mktemp -d)
cd "$work"
curl -fsSL -o recode.tar.gz "{base}/recode-$target.tar.gz"
curl -fsSL -o recode.sha256 "{base}/recode-$target.sha256"
echo "$(cut -d ' ' -f 1 recode.sha256)  recode.tar.gz" | sha256sum -c -
tar -xzf recode.tar.gz
install -m 755 recode /usr/local/bin/recode
cd /
rm -rf "$work"
recode --version
"""


class RecodeingOptions(EngineOptions):
    unplugged: bool = Field(default=False, description="Run with --unplugged.")
    save: bool = Field(
        default=False, description="Save the conversation, as `recode` does without --no-save."
    )
    mock_script: str | None = Field(
        default=None,
        description="Host path of a recode-mock@v1 script: no model is called and nothing is spent.",
    )


class Recodeing(EngineAgent):
    """Installs the released `recode` binary, or a host build, and runs one headless turn per task."""

    options_model = RecodeingOptions
    PROGRAM = "recode"
    STREAM_LOG = STREAM_LOG
    STDERR_LOG = STDERR_LOG
    EXIT_LOG = EXIT_LOG

    @staticmethod
    @override
    def name() -> str:
        return "recodeing"

    @override
    async def install_release(self, environment: BaseEnvironment) -> None:
        base = f"{RELEASES}/v{self._version or DEFAULT_VERSION}"
        await self.exec_as_root(environment, command=INSTALL_SCRIPT.format(base=base))

    @override
    async def configure(self, environment: BaseEnvironment) -> None:
        await super().configure(environment)
        if self.settings.mock_script:
            await environment.upload_file(self.settings.mock_script, self._remote_mock_path())

    @override
    def engine_settings(self) -> dict[str, dict[str, Any]]:
        if self.settings.mock_script:
            return {}
        found: dict[str, Any] = {}
        if self.settings.max_cost_usd is not None:
            ceiling = round(self.settings.max_cost_usd * MICRO_USD)
            found["limits"] = {"max_cost_micro_usd": ceiling}
        if self.settings.env_names:
            found["booth"] = {"env_allow": self.settings.env_names}
        return {"settings.json": found} if found else {}

    @override
    def engine_env(self) -> dict[str, str]:
        return {**super().engine_env(), "RECODE_PRESS_AUTOSTART": "0"}

    @override
    def key_env(self) -> dict[str, str]:
        return {} if self.settings.mock_script else super().key_env()

    @staticmethod
    @override
    def last_words(log: str, err: str) -> str:
        return f'{{ grep -o \'"error_code":"[a-z_]*"\' {log} || true; }} | tail -n 1'

    @override
    def raise_if_outside(self, exit_code: int | None, printed: str) -> None:
        error_code = _error_code(printed)
        failure = _failure(exit_code, error_code)
        if failure is not None:
            raise failure(
                f"recode stopped with {error_code or f'exit {exit_code}'}, which is not the "
                f"model's outcome; see {STDERR_LOG} in the trial's agent logs"
            )

    @override
    def stop_word(self, lines: list[dict[str, Any]], exit_code: int) -> str:
        result = _result(lines)
        code = result.get("error_code")
        return outcomes.stop_of_recode(code, exit_code, str(result.get("error") or ""))

    @override
    def read_tally(self, lines: list[dict[str, Any]]) -> tally.Tally:
        return tally.of_recode(lines)

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        lines = self.event_lines()
        result = _result(lines)
        usage = result.get("usage") or {}
        context.n_input_tokens = _total_input(usage)
        context.n_cache_tokens = usage.get("cache_read_input_tokens")
        context.n_output_tokens = usage.get("output_tokens")
        context.cost_usd = result.get("total_cost_usd")
        meters = [line for line in lines if line.get("subtype") == "meter"]
        last_meter_cost = meters[-1].get("total_cost_usd") if meters else None
        shared = self.shared_metadata(lines)
        context.metadata = {
            **shared,
            "unplugged": self.settings.unplugged,
            "recode_exit": shared["exit"],
            "result_subtype": result.get("subtype"),
            "is_error": result.get("is_error"),
            "error_code": result.get("error_code"),
            "num_turns": result.get("num_turns"),
            "duration_ms": result.get("duration_ms"),
            "meter_lines": sum(1 for line in lines if _is_meter(line)),
            # What the run is known to have spent: the whole cost when the result line has it,
            # else the last meter's total, which leaves out any request still in flight.
            "cost_usd_at_least": (
                context.cost_usd if context.cost_usd is not None else last_meter_cost
            ),
        }

    @override
    def engine_command(self, instruction: str) -> str:
        options = self.settings
        parts = ["recode"] if options.save else ["recode", "--no-save"]
        parts += ["--stream-json", "-x", instruction, "--booth", "off", "--gate", "free"]
        if options.mock_script:
            parts += ["--mock", self._remote_mock_path()]
        else:
            provider, model = self.provider_and_model()
            parts += ["--provider", provider, "--model", model]
        if options.reasoning_effort:
            parts += ["--effort", options.reasoning_effort]
        if options.max_output is not None:
            parts += ["--output-per-request", str(options.max_output)]
        if options.max_steps is not None:
            parts += ["--max-requests", str(options.max_steps)]
        if options.unplugged:
            parts.append("--unplugged")
        return shlex.join(parts)

    def _remote_mock_path(self) -> str:
        return str(self.environment_logs_dir / "mock.json")


def _result(lines: list[dict[str, Any]]) -> dict[str, Any]:
    return next((line for line in reversed(lines) if line.get("type") == "result"), {})


def _error_code(stdout: str | None) -> str | None:
    found = ERROR_CODE.findall(stdout or "")
    return found[-1] if found else None


def _failure(exit_code: int | None, error_code: str | None) -> type[Exception] | None:
    if error_code in FAILURES:
        return FAILURES[error_code]
    if exit_code == CONFIGURATION_EXIT or error_code in CONFIGURATION_ERRORS:
        return UnsupportedModelParametersError
    return None


def _total_input(usage: dict[str, Any]) -> int | None:
    """Harbor counts input including cache reads and writes; Recodeing reports them apart."""
    fresh = usage.get("input_tokens")
    if fresh is None:
        return None
    cached = (usage.get("cache_read_input_tokens") or 0) + (
        usage.get("cache_creation_input_tokens") or 0
    )
    return fresh + cached


def _is_meter(line: dict[str, Any]) -> bool:
    return line.get("subtype") == "notice" and str(line.get("text", "")).startswith(METER_PREFIX)
