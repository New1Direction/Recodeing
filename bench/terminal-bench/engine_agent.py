"""What the Harbor adapters of Recodeing's two engines share: `recodeing_agent.py` and `solo_agent.py`.

An adapter puts one program into the task container, runs one headless turn with the task as the
prompt, and reads what happened out of the program's event log. Everything that must be equal between
the engines is an option here, so that both adapters are given the same words for it. Each adapter turns
them into its own program's flags. What cannot be made equal is listed in ENGINES.md.
"""

from __future__ import annotations

import hashlib
import json
import os
import shlex
from abc import abstractmethod
from functools import cached_property
from pathlib import Path
from typing import Any, ClassVar, override

from pydantic import Field

from harbor.agents.installed.base import (
    AgentAuthenticationError,
    ApiConnectionClosedError,
    ApiInternalServerError,
    ApiOverloadedError,
    ApiRateLimitError,
    ApiUsageLimitError,
    BaseInstalledAgent,
    ModelNotFoundError,
    NetworkConnectionError,
    UnsupportedModelParametersError,
    with_prompt_template,
)
from harbor.agents.capabilities import AgentCapabilities
from harbor.agents.options import InstalledAgentOptions
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
import tally

EXIT_MARK = "recode-exit:"
# Recodeing's provider names, and the variable each one reads its key from.
PROVIDER_KEYS = {"anthropic": "ANTHROPIC_API_KEY", "openai": "OPENAI_API_KEY"}
PACKAGES = ("curl", "tar", "coreutils", "ca_certificates")
SCRIPTED_DIR = "/tmp/recode-model"
SCRIPTED_FILES = (
    Path(__file__).resolve().parents[2] / "solo/tests/mock_model.py",
    Path(__file__).resolve().with_name("scripted_model.py"),
)
NOT_A_KEY = "not-a-key"

INSTALL_HOST_BINARY = """set -eu
echo "{sha}  {sent}" | sha256sum -c -
install -m 755 {sent} /usr/local/bin/{program}
rm -f {sent}
"""

# The model of a free run: a small server beside the engine, inside the container.
START_SCRIPTED_MODEL = """port={folder}/port; rm -f "$port"
python3 {folder}/scripted_model.py {folder}/script.json "$port" >{log} 2>&1 & model=$!
trap 'kill $model 2>/dev/null' EXIT
for _ in $(seq 100); do [ -s "$port" ] && break; sleep 0.1; done
[ -s "$port" ] || {{ echo "the scripted model did not start" >&2; exit 97; }}
export ANTHROPIC_BASE_URL=http://127.0.0.1:$(cat "$port")
"""


class EngineCannotStart(RuntimeError):
    """The program is not usable in this container. Raised while Harbor sets the agent up, so the task
    is never graded: the trial is an error and not a task that the model failed."""


class EngineOptions(InstalledAgentOptions):
    """The settings that are the same for both engines. One left out is the engine's own default."""

    binary: str | None = Field(
        default=None,
        description="Host path of a Linux build of the program, to use instead of a release.",
    )
    max_cost_usd: float | None = Field(
        default=None,
        gt=0,
        description="Spend ceiling for one trial, in US dollars (limits.max_cost_micro_usd).",
    )
    max_output: int | None = Field(
        default=None, gt=0, description="Most output tokens of one model request."
    )
    max_steps: int | None = Field(
        default=None, gt=0, description="Most model requests in one trial."
    )
    env_names: list[str] | None = Field(
        default=None,
        description="Environment variables that the engine's commands get besides its own list.",
    )
    scripted_model: str | None = Field(
        default=None,
        description="Host path of a script for scripted_model.py: no model is called, nothing is spent.",
    )


def exception_for(stop: str, error: str) -> type[Exception]:
    """The Harbor exception for a stop of kind OUTSIDE. Its policy leaves the trial without a valid
    reward, so it counts as an error and never as a task the model failed."""
    if stop == "provider":
        if "HTTP 429" in error:
            return ApiRateLimitError
        return ApiOverloadedError if "HTTP 529" in error else ApiInternalServerError
    if stop == "configuration":
        if any(sign in error for sign in ("HTTP 401", "HTTP 403", "[no_key]")):
            return AgentAuthenticationError
        if any(sign in error for sign in ("HTTP 404", "no known price")):
            return ModelNotFoundError
        return UnsupportedModelParametersError
    return {
        "network": NetworkConnectionError,
        "unknown_outcome": ApiConnectionClosedError,
        "billing": ApiUsageLimitError,
    }[stop]


class EngineAgent(BaseInstalledAgent):
    """One headless turn per task. A subclass says which program, with which flags."""

    options_model = EngineOptions
    capabilities = AgentCapabilities(reasoning_effort=True)
    PROGRAM: ClassVar[str]
    STREAM_LOG: ClassVar[str]
    STDERR_LOG: ClassVar[str]
    EXIT_LOG: ClassVar[str]
    # Outside the task's workspace, so the agent's settings and sessions never mix with the task.
    RECODE_HOME_DIR = "/tmp/recode-home"

    # --- what a subclass says -------------------------------------------------------------------

    @abstractmethod
    def engine_command(self, instruction: str) -> str:
        """The command line of one headless turn."""

    @abstractmethod
    def engine_settings(self) -> dict[str, dict[str, Any]]:
        """Settings files to write, by their path under `RECODE_HOME/config`."""

    @staticmethod
    @abstractmethod
    def last_words(log: str, err: str) -> str:
        """Shell that prints why the turn ended, out of the event log. It must not fail."""

    @abstractmethod
    def raise_if_outside(self, exit_code: int | None, printed: str) -> None:
        """Raise when what ended the run is not the model's doing and not the engine's."""

    @abstractmethod
    def stop_word(self, lines: list[dict[str, Any]], exit_code: int) -> str:
        """Why the run ended, as one of `outcomes.STOPS`."""

    @abstractmethod
    def read_tally(self, lines: list[dict[str, Any]]) -> tally.Tally:
        """What the run did, out of its event log."""

    async def install_release(self, environment: BaseEnvironment) -> None:
        raise EngineCannotStart(
            f"{self.PROGRAM} is in no release: give the host path of a Linux build as `binary`"
        )

    def engine_env(self) -> dict[str, str]:
        return {"RECODE_HOME": self.RECODE_HOME_DIR}

    # --- what they share ------------------------------------------------------------------------

    @property
    def settings(self) -> Any:
        return self.options

    @override
    def get_version_command(self) -> str | None:
        return f"{self.PROGRAM} --version"

    @override
    def parse_version(self, stdout: str) -> str:
        return stdout.strip().removeprefix(self.PROGRAM).strip()

    @cached_property
    def binary_sha256(self) -> str | None:
        if self.settings.binary is None:
            return None
        try:
            return hashlib.sha256(Path(self.settings.binary).read_bytes()).hexdigest()
        except OSError as error:
            raise EngineCannotStart(f"cannot read the {self.PROGRAM} binary: {error}") from error

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        sha = self.binary_sha256
        python = ("python3",) if self.settings.scripted_model else ()
        await self.ensure_system_dependencies(environment, PACKAGES + python)
        if sha is None:
            await self.install_release(environment)
            return
        sent = f"/tmp/{self.PROGRAM}.sent"
        await environment.upload_file(self.settings.binary, sent)
        script = INSTALL_HOST_BINARY.format(sha=sha, sent=sent, program=self.PROGRAM)
        await self.exec_as_root(environment, command=script)
        await self.check_it_starts(environment)

    async def check_it_starts(self, environment: BaseEnvironment) -> None:
        try:
            await self.exec_as_agent(environment, command=f"{self.PROGRAM} --version")
        except RuntimeError as error:
            raise EngineCannotStart(
                f"{self.PROGRAM} does not start in this container: {error}\n"
                "The binary must be a Linux build for this container's processor, and a build that "
                "uses the system's libraries needs a glibc as new as the one it was built for."
            ) from error

    @override
    async def configure(self, environment: BaseEnvironment) -> None:
        folders = [f"{self.RECODE_HOME_DIR}/config"]
        files = self.engine_settings()
        folders += [f"{folders[0]}/{Path(name).parent}" for name in files if "/" in name]
        if self.settings.scripted_model:
            folders.append(SCRIPTED_DIR)
        await self.exec_as_agent(environment, command=f"mkdir -p {shlex.join(folders)}")
        if self.settings.scripted_model:
            for source in SCRIPTED_FILES:
                await environment.upload_file(source, f"{SCRIPTED_DIR}/{source.name}")
            await environment.upload_file(
                self.settings.scripted_model, f"{SCRIPTED_DIR}/script.json"
            )
        for name, content in files.items():
            await self._upload_config_text(
                environment,
                content=json.dumps(content),
                remote_path=f"{folders[0]}/{name}",
                filename=Path(name).name,
            )

    @override
    @with_prompt_template
    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        command = self.engine_command(instruction)
        env = {**self.engine_env(), **self.key_env()}
        logs = self.environment_logs_dir
        log, err, code = (
            shlex.quote(str(logs / name))
            for name in (self.STREAM_LOG, self.STDERR_LOG, self.EXIT_LOG)
        )
        result = await self.exec_as_agent(
            environment,
            command=(
                f"{self._start_scripted_model()}{command} >{log} 2>{err}; "
                f'code=$?; echo "$code" >{code}; echo "{EXIT_MARK}$code"; '
                f"{self.last_words(log, err)}"
            ),
            env=env,
        )
        self.raise_if_outside(read_exit_mark(result.stdout), result.stdout or "")

    def shared_metadata(self, lines: list[dict[str, Any]]) -> dict[str, Any]:
        """What the comparison of the engines reads. The same names for both."""
        exit_code = read_exit(self.logs_dir / self.EXIT_LOG)
        return {
            "engine": self.PROGRAM,
            "binary_sha256": self.binary_sha256,
            "settings": {
                "model": self.model_name,
                "effort": self.settings.reasoning_effort,
                "max_cost_usd": self.settings.max_cost_usd,
                "max_output": self.settings.max_output,
                "max_steps": self.settings.max_steps,
                "env_names": self.settings.env_names,
                "scripted": bool(self.settings.scripted_model),
            },
            "exit": exit_code,
            # None: the run did not come to its own end. Harbor's exception says why.
            "stop": None if exit_code is None else self.stop_word(lines, exit_code),
            **tally.metadata(self.read_tally(lines), self.model_name or ""),
        }

    def event_lines(self) -> list[dict[str, Any]]:
        path = self.logs_dir / self.STREAM_LOG
        return tally.lines_of(path.read_text(errors="replace")) if path.is_file() else []

    def provider_and_model(self) -> tuple[str, str]:
        provider, _, model = (self.model_name or "").partition("/")
        if provider not in PROVIDER_KEYS or not model:
            known = ", ".join(sorted(PROVIDER_KEYS))
            raise ModelNotFoundError(
                f"model must be <provider>/<model> with provider one of: {known}"
            )
        return provider, model

    def key_env(self) -> dict[str, str]:
        provider, _ = self.provider_and_model()
        name = PROVIDER_KEYS[provider]
        if self.settings.scripted_model:
            if provider != "anthropic":
                raise ModelNotFoundError("the scripted model stands in for an anthropic/ model")
            return {name: NOT_A_KEY}
        key = os.environ.get(name)
        if not key:
            raise AgentAuthenticationError(f"set {name} in the environment that runs harbor")
        return {name: key}

    def _start_scripted_model(self) -> str:
        if not self.settings.scripted_model:
            return ""
        log = shlex.quote(str(self.environment_logs_dir / "scripted-model.log"))
        return START_SCRIPTED_MODEL.format(folder=SCRIPTED_DIR, log=log)


def read_exit_mark(stdout: str | None) -> int | None:
    for line in reversed((stdout or "").splitlines()):
        if line.startswith(EXIT_MARK):
            try:
                return int(line.removeprefix(EXIT_MARK))
            except ValueError:
                return None
    return None


def read_exit(path: Path) -> int | None:
    try:
        return int(path.read_text().strip())
    except (OSError, ValueError):
        return None
