"""Recodeing's second engine, `recode-solo`, as a Harbor agent.

    harbor run -d <dataset> -a solo_agent:RecodeingSolo -m anthropic/<model> \\
        --ak binary=/path/to/recode-solo --ak max_cost_usd=5

Solo is in no release, so the host gives a Linux build of it. Solo is linked against the system's glibc
and loads the system's libcurl when it first needs https. Both are checked while Harbor sets the
container up, because a program that cannot start says nothing about the task.
"""

from __future__ import annotations

import re
import shlex
from typing import Any, override

from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

import outcomes
import tally
from engine_agent import EngineAgent, EngineCannotStart, exception_for

STATUS = re.compile(r'^"status":"([a-z_]+)"$', re.M)
NO_LIBCURL = "could not be loaded"
REACHED_FOR_NETWORK = "models_unavailable"

# Asks for the models of a provider that is a closed port of this machine. Nothing leaves the
# container, and solo has to load libcurl to find out that nobody answers.
CHECK_LIBCURL = """home=$(mktemp -d)
RECODE_HOME="$home" ANTHROPIC_API_KEY=not-a-key ANTHROPIC_BASE_URL=https://127.0.0.1:9 \\
  recode-solo call models '{"provider":"anthropic"}' 2>&1 || true
rm -rf "$home"
"""

INSTALL_LIBCURL = """set -eu
if command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq
  apt-get install -y -qq libcurl4 || apt-get install -y -qq libcurl4t64
elif command -v dnf >/dev/null 2>&1; then dnf install -y -q libcurl
elif command -v yum >/dev/null 2>&1; then yum install -y -q libcurl
else echo "no package manager here that has a glibc build of libcurl" >&2; exit 1
fi
"""


class RecodeingSolo(EngineAgent):
    """Installs a host build of `recode-solo` and runs one headless turn per task."""

    PROGRAM = "recode-solo"
    STREAM_LOG = "recode-solo.jsonl"
    STDERR_LOG = "recode-solo.stderr"
    EXIT_LOG = "recode-solo.exit"

    @staticmethod
    @override
    def name() -> str:
        return "recodeing-solo"

    @override
    async def check_it_starts(self, environment: BaseEnvironment) -> None:
        await super().check_it_starts(environment)
        said = await self._ask_for_the_network(environment)
        if NO_LIBCURL in said:
            try:
                await self.exec_as_root(environment, command=INSTALL_LIBCURL)
            except RuntimeError as error:
                raise EngineCannotStart(f"solo needs the system's libcurl: {error}") from error
            said = await self._ask_for_the_network(environment)
        if NO_LIBCURL in said:
            raise EngineCannotStart(f"solo cannot load libcurl after installing it: {said}")
        if REACHED_FOR_NETWORK not in said:
            raise EngineCannotStart(f"solo's network check gave an answer nobody expected: {said}")

    async def _ask_for_the_network(self, environment: BaseEnvironment) -> str:
        result = await self.exec_as_agent(environment, command=CHECK_LIBCURL)
        return f"{result.stdout or ''}{result.stderr or ''}".strip()

    @override
    def engine_settings(self) -> dict[str, dict[str, Any]]:
        names = self.settings.env_names
        return {"solo/solo.json": {"env": names}} if names else {}

    @override
    def engine_command(self, instruction: str) -> str:
        provider, model = self.provider_and_model()
        options = self.settings
        parts = ["recode-solo", "-x", instruction, "--json"]
        # The container is the sandbox. `recode` with its booth off has the network as well.
        parts += ["--booth", "off", "--network", "--gate", "free"]
        parts += ["--provider", provider, "--model", model]
        if options.reasoning_effort:
            parts += ["--effort", options.reasoning_effort]
        if options.max_cost_usd is not None:
            parts += ["--max-usd", f"{options.max_cost_usd:.6f}"]
        if options.max_steps is not None:
            # Solo's own limit of rounds is lower, so it is moved out of the way.
            parts += ["--max-requests", str(options.max_steps)]
            parts += ["--set", f"max_rounds={options.max_steps}"]
        if options.max_output is not None:
            parts += ["--set", f"max_output={options.max_output}"]
        # `recode` never sends a request again whose outcome is unknown.
        parts += ["--set", "resend_unknown=0"]
        return shlex.join(parts)

    @staticmethod
    @override
    def last_words(log: str, err: str) -> str:
        # The receipt can be long, so only the status and the error come out of it.
        return (
            f'last=$(grep \'"event":"turn.end"\' {log} | tail -n 1); '
            'if [ -n "$last" ]; then '
            'printf \'%s\\n\' "$last" | grep -o \'"status":"[a-z_]*"\' | head -n 1; '
            'printf \'%s\\n\' "$last" | grep -oE \'"error":"([^"\\\\]|\\\\.)*"\' '
            "| head -n 1 | cut -c 1-400; "
            f"else tail -n 1 {err} | cut -c 1-400; fi; true"
        )

    @override
    def raise_if_outside(self, exit_code: int | None, printed: str) -> None:
        found = STATUS.search(printed)
        # What follows the exit code is the error: the turn's, or what the program said without one.
        said = printed.partition('"error":"')[2] if found else printed
        stop = outcomes.stop_of_solo(found and found.group(1), exit_code, said.strip())
        if outcomes.STOPS[stop] == outcomes.OUTSIDE:
            raise exception_for(stop, said)(
                f"recode-solo stopped with {stop}, which is not the model's outcome: "
                f"{said.strip()[:400]}; see {self.STDERR_LOG} in the trial's agent logs"
            )

    @override
    def stop_word(self, lines: list[dict[str, Any]], exit_code: int) -> str:
        ends = [line for line in lines if line.get("event") == "turn.end"]
        if not ends:
            return outcomes.stop_of_solo(None, exit_code)
        receipt = ends[-1].get("receipt") or {}
        return outcomes.stop_of_solo(
            ends[-1].get("status"), exit_code, str(receipt.get("error") or "")
        )

    @override
    def read_tally(self, lines: list[dict[str, Any]]) -> tally.Tally:
        return tally.of_solo(lines)

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        kept = self.shared_metadata(self.event_lines())
        tokens = kept["tokens"]
        if tokens["input"] is not None:
            # Harbor counts input including cache reads and writes. Solo reports them apart.
            cached = (tokens["cache_read"] or 0) + (tokens["cache_write"] or 0)
            context.n_input_tokens = tokens["input"] + cached
        context.n_cache_tokens = tokens["cache_read"]
        context.n_output_tokens = tokens["output"]
        context.cost_usd = kept["list_cost_usd"]
        context.metadata = kept
