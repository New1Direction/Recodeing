"""Recodeing as a Harbor agent, to run Terminal-Bench with and without unplugged mode.

Harbor installs the released `recode` Linux binary into each task container (checked against
the release's SHA-256) and runs one headless turn with the task as the prompt:

    harbor run -d terminal-bench-sample@2.0 -a recodeing_agent:Recodeing \\
        -m anthropic/<model> --ak unplugged=true --ak max_cost_usd=3

The container is the sandbox, so both arms run with `--booth off --gate free`; the only
difference between them is `--unplugged`. See README.md.
"""

from __future__ import annotations

import json
import os
import re
import shlex
from pathlib import Path
from typing import Any, override

from pydantic import Field

from harbor.agents.installed.base import (
    AgentAuthenticationError,
    ApiConnectionClosedError,
    ApiInternalServerError,
    ApiOverloadedError,
    ApiRateLimitError,
    BaseInstalledAgent,
    ModelNotFoundError,
    NetworkConnectionError,
    UnknownApiError,
    UnsupportedModelParametersError,
    with_prompt_template,
)
from harbor.agents.options import InstalledAgentOptions
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
from outcomes import CONFIGURATION_ERRORS, CONFIGURATION_EXIT

RELEASES = "https://github.com/New1Direction/Recodeing/releases/download"
DEFAULT_VERSION = "1.5.5"
STREAM_LOG = "recode.jsonl"
STDERR_LOG = "recode.stderr"
EXIT_LOG = "recode.exit"
EXIT_MARK = "recode-exit:"
ERROR_CODE = re.compile(r'"error_code":"([a-z_]+)"')
METER_PREFIX = "[meter]"
MICRO_USD = 1_000_000
# Recodeing's provider names, and the variable each one reads its key from.
PROVIDER_KEYS = {"anthropic": "ANTHROPIC_API_KEY", "openai": "OPENAI_API_KEY"}
# Failures that are not the model's outcome, as the Harbor exception whose policy leaves the trial
# without a valid reward, so it is counted as an error and never as a task the model failed.
# Configuration codes not named here raise UnsupportedModelParametersError.
FAILURES: dict[str, type[Exception]] = {
    "auth_failed": AgentAuthenticationError,
    "no_credentials": AgentAuthenticationError,
    "unknown_model": ModelNotFoundError,
    "bad_model_ref": ModelNotFoundError,
    "spend_unknown": ModelNotFoundError,
    "rate_limited": ApiRateLimitError,
    "overloaded": ApiOverloadedError,
    "provider_error": ApiInternalServerError,
    "network_error": NetworkConnectionError,
    "timeout": NetworkConnectionError,
    "stream_error": ApiConnectionClosedError,
    "outcome_unknown": ApiConnectionClosedError,
    "meter_unavailable": UnknownApiError,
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


class RecodeingOptions(InstalledAgentOptions):
    unplugged: bool = Field(default=False, description="Run with --unplugged.")
    max_cost_usd: float | None = Field(
        default=None,
        gt=0,
        description="Spend ceiling for one trial, in US dollars (limits.max_cost_micro_usd).",
    )
    mock_script: str | None = Field(
        default=None,
        description="Host path of a recode-mock@v1 script: no model is called and nothing is spent.",
    )


class Recodeing(BaseInstalledAgent):
    """Installs the released `recode` binary and runs one headless turn per task."""

    options_model = RecodeingOptions
    # Outside the task's workspace, so the agent's settings and take never mix with the task.
    RECODE_HOME_DIR = "/tmp/recode-home"

    @staticmethod
    @override
    def name() -> str:
        return "recodeing"

    @override
    def get_version_command(self) -> str | None:
        return "recode --version"

    @override
    def parse_version(self, stdout: str) -> str:
        return stdout.strip().removeprefix("recode").strip()

    @property
    def settings(self) -> RecodeingOptions:
        return self.options

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        await self.ensure_system_dependencies(
            environment, ("curl", "tar", "coreutils", "ca_certificates")
        )
        base = f"{RELEASES}/v{self._version or DEFAULT_VERSION}"
        await self.exec_as_root(environment, command=INSTALL_SCRIPT.format(base=base))

    @override
    async def configure(self, environment: BaseEnvironment) -> None:
        home = self.RECODE_HOME_DIR
        await self.exec_as_agent(environment, command=f"mkdir -p {shlex.quote(home)}/config")
        if self.settings.mock_script:
            await environment.upload_file(self.settings.mock_script, self._remote_mock_path())
            return
        if self.settings.max_cost_usd is not None:
            limits = {
                "limits": {"max_cost_micro_usd": round(self.settings.max_cost_usd * MICRO_USD)}
            }
            await self._upload_config_text(
                environment,
                content=json.dumps(limits),
                remote_path=f"{home}/config/settings.json",
                filename="settings.json",
            )

    @override
    @with_prompt_template
    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        command = self._recode_command(instruction)
        env = {
            "RECODE_HOME": self.RECODE_HOME_DIR,
            "RECODE_PRESS_AUTOSTART": "0",
            **self._key_env(),
        }
        logs = self.environment_logs_dir
        result = await self.exec_as_agent(
            environment,
            command=(
                f"{command} >{shlex.quote(str(logs / STREAM_LOG))} "
                f"2>{shlex.quote(str(logs / STDERR_LOG))}; "
                f'code=$?; echo "$code" >{shlex.quote(str(logs / EXIT_LOG))}; '
                f'echo "{EXIT_MARK}$code"; '
                f'{{ grep -o \'"error_code":"[a-z_]*"\' {shlex.quote(str(logs / STREAM_LOG))} '
                "|| true; } | tail -n 1"
            ),
            env=env,
        )
        exit_code, error_code = _exit_code(result.stdout), _error_code(result.stdout)
        failure = _failure(exit_code, error_code)
        if failure is not None:
            raise failure(
                f"recode stopped with {error_code or f'exit {exit_code}'}, which is not the "
                f"model's outcome; see {STDERR_LOG} in the trial's agent logs"
            )

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        lines = _read_stream(self.logs_dir / STREAM_LOG)
        result = next((line for line in reversed(lines) if line.get("type") == "result"), {})
        usage = result.get("usage") or {}
        context.n_input_tokens = _total_input(usage)
        context.n_cache_tokens = usage.get("cache_read_input_tokens")
        context.n_output_tokens = usage.get("output_tokens")
        context.cost_usd = result.get("total_cost_usd")
        meters = [line for line in lines if line.get("subtype") == "meter"]
        last_meter_cost = meters[-1].get("total_cost_usd") if meters else None
        context.metadata = {
            "unplugged": self.settings.unplugged,
            "recode_exit": _read_exit(self.logs_dir / EXIT_LOG),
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

    def _recode_command(self, instruction: str) -> str:
        parts = [
            "recode",
            "--no-save",
            "--stream-json",
            "-x",
            instruction,
            "--booth",
            "off",
            "--gate",
            "free",
        ]
        if self.settings.mock_script:
            parts += ["--mock", self._remote_mock_path()]
        else:
            provider, model = self._provider_and_model()
            parts += ["--provider", provider, "--model", model]
        if self.settings.unplugged:
            parts.append("--unplugged")
        return shlex.join(parts)

    def _provider_and_model(self) -> tuple[str, str]:
        provider, _, model = (self.model_name or "").partition("/")
        if provider not in PROVIDER_KEYS or not model:
            known = ", ".join(sorted(PROVIDER_KEYS))
            raise ModelNotFoundError(
                f"model must be <provider>/<model> with provider one of: {known}"
            )
        return provider, model

    def _key_env(self) -> dict[str, str]:
        if self.settings.mock_script:
            return {}
        provider, _ = self._provider_and_model()
        name = PROVIDER_KEYS[provider]
        key = os.environ.get(name)
        if not key:
            raise AgentAuthenticationError(f"set {name} in the environment that runs harbor")
        return {name: key}

    def _remote_mock_path(self) -> str:
        return str(self.environment_logs_dir / "mock.json")


def _exit_code(stdout: str | None) -> int | None:
    for line in reversed((stdout or "").splitlines()):
        if line.startswith(EXIT_MARK):
            try:
                return int(line.removeprefix(EXIT_MARK))
            except ValueError:
                return None
    return None


def _error_code(stdout: str | None) -> str | None:
    found = ERROR_CODE.findall(stdout or "")
    return found[-1] if found else None


def _failure(exit_code: int | None, error_code: str | None) -> type[Exception] | None:
    if error_code in FAILURES:
        return FAILURES[error_code]
    if exit_code == CONFIGURATION_EXIT or error_code in CONFIGURATION_ERRORS:
        return UnsupportedModelParametersError
    return None


def _read_exit(path: Path) -> int | None:
    try:
        return int(path.read_text().strip())
    except (OSError, ValueError):
        return None


def _read_stream(path: Path) -> list[dict[str, Any]]:
    if not path.is_file():
        return []
    lines = []
    for raw in path.read_text(errors="replace").splitlines():
        try:
            parsed = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if isinstance(parsed, dict):
            lines.append(parsed)
    return lines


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
