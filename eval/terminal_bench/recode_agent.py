"""A harbor agent that runs Recodeing (`recode`) inside a Terminal-Bench task container.

From the repository root, with harbor installed and the provider key exported:

    PYTHONPATH=. harbor run -d terminal-bench/terminal-bench@4.1.0 \\
      -a eval.terminal_bench.recode_agent:RecodeAgent -m anthropic/claude-sonnet-5-5 \\
      --ak max_cost_usd=25 -k 5

README.md beside this file has the exact pilot and full-run commands and the limits. Written
against harbor 0.28.0. The command building and log reading live in `recode_command.py`, which
does not import harbor, so they are tested without harbor, Docker or a model.
"""

from __future__ import annotations

import uuid
from typing import Any, ClassVar, override

from harbor.agents.installed.base import (
    BaseInstalledAgent,
    ErrorPattern,
    with_prompt_template,
)
from harbor.agents.options import InstalledAgentOptions
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
from pydantic import Field

from .recode_command import (
    DEFAULT_MAX_REQUESTS,
    INSTALL_PATH,
    RECODE_VERSION,
    check_version,
    install_script,
    parse_model,
    parse_stream,
    parse_version_output,
    run_args,
    run_shell_command,
    settings_json,
    split_extra_args,
    stream_input_line,
)

STDOUT_NAME = "recode.jsonl"
STDERR_NAME = "recode.stderr.txt"
# Recodeing's settings and data folder inside the container. Only settings.json is written there
# (the spend ceiling and web search switch); `--no-save` keeps the conversation in memory.
RECODE_HOME = "/tmp/recode-home"


class RecodeOptions(InstalledAgentOptions):
    """`--ak key=value` options for the Recodeing agent."""

    max_requests: int = Field(
        default=DEFAULT_MAX_REQUESTS,
        ge=1,
        description="recode --max-requests: the most model requests one trial may make.",
    )
    max_cost_usd: float | None = Field(
        default=None,
        gt=0,
        description=(
            "Per-trial spend ceiling in US dollars, from Recodeing's own price table. The trial "
            "stops before the request that would start past it. Omit for no ceiling."
        ),
    )
    extra_args: str | None = Field(
        default=None,
        description="More recode flags, shell-quoted, such as '--thinking'.",
    )


class RecodeAgent(BaseInstalledAgent):
    """Installs the released `recode` binary in the task container and runs one task with it."""

    options_model = RecodeOptions
    # Harbor names the error behind a failed command by searching its output for phrases such as
    # "rate limit" or "Connection refused", and some of those names make harbor retry the trial.
    # recode's output holds whatever the task's own commands printed, so such a phrase says
    # nothing about the run. With no patterns every non-zero exit is a plain agent error: the
    # trial is graded as it stands and not run again.
    ERROR_PATTERNS: ClassVar[list[ErrorPattern]] = []

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        super().__init__(*args, **kwargs)
        self._recode_model = parse_model(self.model_name)
        self._version = check_version(self._version)
        options = self._recode_options
        self._extra_args = split_extra_args(options.extra_args)
        # Fail before any container starts, not at the first model request.
        if not self._get_env(self._recode_model.key_env):
            raise ValueError(
                f"{self._recode_model.key_env} is not set; export it before `harbor run`"
            )

    @property
    def _recode_options(self) -> RecodeOptions:
        if not isinstance(self.options, RecodeOptions):
            raise TypeError("harbor did not parse the Recodeing options")
        return self.options

    @staticmethod
    @override
    def name() -> str:
        return "recodeing"

    @override
    def get_version_command(self) -> str | None:
        return f"{INSTALL_PATH} --version"

    @override
    def parse_version(self, stdout: str) -> str:
        return parse_version_output(stdout) or stdout.strip()

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        if await self.is_requested_version_installed(environment):
            return
        await self.ensure_system_dependencies(environment, ("ca_certificates", "curl", "tar"))
        await self.exec_as_root(environment, command=install_script(RECODE_VERSION))

    @override
    @with_prompt_template
    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        options = self._recode_options
        model = self._recode_model
        args = run_args(model, options.max_requests, self._extra_args)
        key = self._get_env(model.key_env)
        if not key:
            raise ValueError(f"{model.key_env} is not set")
        # The key travels in the exec environment, never in the command text harbor logs.
        env = {model.key_env: key, "RECODE_HOME": RECODE_HOME}

        await self.exec_as_agent(environment, command=f"mkdir -p {RECODE_HOME}/config")
        settings = settings_json(options.max_cost_usd, options.disable_web_search)
        if settings is not None:
            await self._upload_config_text(
                environment,
                content=settings,
                remote_path=f"{RECODE_HOME}/config/settings.json",
                filename="settings.json",
            )
        # The instruction goes in a file on stdin, not on the command line: no quoting, and no
        # limit on one argument's length (128 KiB on Linux).
        input_path = f"/tmp/recode-instruction-{uuid.uuid4().hex}.jsonl"
        await self._upload_config_text(
            environment,
            content=stream_input_line(instruction),
            remote_path=input_path,
            filename="instruction.jsonl",
        )
        logs = self.environment_logs_dir
        await self.exec_as_agent(
            environment,
            command=run_shell_command(
                args,
                input_path,
                (logs / STDOUT_NAME).as_posix(),
                (logs / STDERR_NAME).as_posix(),
            ),
            env=env,
        )

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        stream = self.logs_dir / STDOUT_NAME
        if not stream.is_file():
            # Nothing was reported: every count stays unknown.
            self.logger.warning("no %s from recode; tokens and cost are unknown", STDOUT_NAME)
            return
        with stream.open(encoding="utf-8", errors="replace") as lines:
            summary = parse_stream(lines)
        counts = summary.harbor_counts()
        context.n_input_tokens = counts["n_input_tokens"]
        context.n_cache_tokens = counts["n_cache_tokens"]
        context.n_output_tokens = counts["n_output_tokens"]
        context.cost_usd = counts["cost_usd"]
        context.metadata = {**(context.metadata or {}), "recode": summary.metadata()}
