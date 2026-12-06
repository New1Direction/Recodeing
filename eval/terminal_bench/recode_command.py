"""What the harbor adapter runs in a task container, and how it reads what `recode` reported.

Plain functions over strings and lists. Nothing here imports harbor, starts a container or calls a
model, so `test_recode_command.py` runs anywhere. `recode_agent.py` is the harbor side.
"""

from __future__ import annotations

import json
import math
import shlex
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import asdict, dataclass

RECODE_VERSION = "0.9.0"
RELEASE_URL = "https://github.com/New1Direction/Recodeing/releases/download/v{version}/recode-{target}.tar.gz"
# SHA-256 of each Linux archive of the v0.9.0 release, copied from the release's own `.sha256`
# files on 2026-12-05. They are pinned here rather than downloaded beside the archive, so a
# release asset that changes after today stops the install instead of being trusted.
RELEASE_SHA256 = {
    "x86_64-unknown-linux-musl": "c8815558142b8474fb4b25941bf6788a593492a66ece1adf8598b0367d549d45",
    "aarch64-unknown-linux-musl": "bdf45e444e7148a98133eedcc38655b9ea4c56620fdf0d6477a9dc46eb394b25",
}
# `uname -m` spellings for each release target.
MACHINE_TARGETS = {
    "x86_64-unknown-linux-musl": ("x86_64", "amd64"),
    "aarch64-unknown-linux-musl": ("aarch64", "arm64"),
}
INSTALL_PATH = "/usr/local/bin/recode"

# The provider part of harbor's `-m provider/model`, and the variable that holds its key.
# `recode` reads the key from that variable itself; the adapter only passes it through.
PROVIDER_KEYS = {
    "anthropic": "ANTHROPIC_API_KEY",
    "openai": "OPENAI_API_KEY",
}

# The task container is thrown away after the trial, and nobody is there to answer a question.
# Since v0.9.0 a run that cannot ask refuses every change and command unless a mode is chosen
# (docs/REFERENCE.md, "The default permission mode"), so the adapter chooses both explicitly:
# `--gate free` acts without asking (the built-in floor still applies) and `--booth off` runs
# commands without the OS sandbox. That matches how harbor runs the other agents in these
# containers: Claude Code with `bypassPermissions`, Codex with
# `--dangerously-bypass-approvals-and-sandbox`, Gemini CLI with `--yolo`. The container is the
# sandbox. On Linux the booth would also refuse every command in a project under /tmp.
PERMISSION_ARGS = ("--gate", "free", "--booth", "off")
PERMISSION_FLAGS = frozenset({"--gate", "--booth", "--full-auto"})
# Flags the adapter sets itself; `extra_args` may not repeat or contradict them.
ADAPTER_FLAGS = frozenset(
    {
        "--provider",
        "--model",
        "--no-save",
        "--stream-input",
        "--stream-json",
        "--live-input",
        "--max-requests",
        "-x",
        "-p",
        "--prompt",
        "--resume",
        "--mock",
        "--output-format",
        "--swarm",
    }
)
# Short flags that take a value can have it attached (`-xTEXT`), so these are matched by prefix.
ADAPTER_SHORT_FLAGS = ("-x", "-p")

# Without `--max-requests`, a turn stops after 20 model requests, far too few for tasks with an
# 8-hour agent timeout. Other agents run there with no request cap, so the default is set high
# enough that the task's timeout or the spend ceiling (`max_cost_usd`) ends a long run first.
DEFAULT_MAX_REQUESTS = 1000
# `--stream-input` accepts at most 256 KiB of input, line endings included.
MAX_STREAM_INPUT_BYTES = 256 * 1024
MICRO_USD_PER_USD = 1_000_000


@dataclass(frozen=True)
class RecodeModel:
    """The provider and model `recode` is run with, from harbor's `provider/model` name."""

    provider: str
    model: str

    @property
    def key_env(self) -> str:
        return PROVIDER_KEYS[self.provider]


def parse_model(model_name: str | None) -> RecodeModel:
    """Split harbor's `-m` value, such as `anthropic/claude-sonnet-5-5`."""
    if not model_name or "/" not in model_name:
        raise ValueError(
            f"Recodeing needs a model named provider/model, such as anthropic/claude-sonnet-5-5; got {model_name!r}"
        )
    provider, model = model_name.split("/", 1)
    if provider not in PROVIDER_KEYS:
        known = ", ".join(sorted(PROVIDER_KEYS))
        raise ValueError(f"Recodeing's adapter runs the providers {known}, not {provider!r}")
    if not model or model != model.strip():
        raise ValueError(f"model name {model_name!r} has an empty or padded model part")
    return RecodeModel(provider=provider, model=model)


def check_version(version: str | None) -> str:
    """The version to install. Only the one whose checksums are pinned here can be installed."""
    wanted = (version or RECODE_VERSION).removeprefix("v")
    if wanted != RECODE_VERSION:
        raise ValueError(
            f"this adapter installs recode {RECODE_VERSION} only, whose checksums it pins; got {version!r}"
        )
    return wanted


def install_script(
    version: str = RECODE_VERSION,
    *,
    install_path: str = INSTALL_PATH,
    checksums: Mapping[str, str] = RELEASE_SHA256,
) -> str:
    """A POSIX shell script that installs the release binary, checking it against the pinned hash.

    Run as root. It needs curl, tar and sha256sum, and stops without installing anything when the
    machine has no Linux build or the download does not match. `install_path` and `checksums`
    are for tests.
    """
    version = check_version(version)
    arms = []
    for target, machines in MACHINE_TARGETS.items():
        arms.append(f"  {'|'.join(machines)}) target={target}; want={checksums[target]} ;;")
    url = RELEASE_URL.format(version=version, target="$target")
    lines = [
        "set -eu",
        'machine=$(uname -m)',
        'case "$machine" in',
        *arms,
        '  *) echo "recode install: no Linux build for $machine" >&2; exit 1 ;;',
        "esac",
        "command -v sha256sum >/dev/null 2>&1 || "
        "{ echo 'recode install: needs sha256sum to check the download' >&2; exit 1; }",
        'work=$(mktemp -d)',
        "trap 'rm -rf \"$work\"' EXIT",
        f'curl -fsSL --proto "=https" --tlsv1.2 --retry 3 -o "$work/recode.tar.gz" "{url}"',
        'got=$(sha256sum "$work/recode.tar.gz" | cut -d " " -f 1)',
        'if [ "$got" != "$want" ]; then',
        '  echo "recode install: checksum does not match (expected $want, got $got). Nothing was installed." >&2',
        "  exit 1",
        "fi",
        'tar -xzf "$work/recode.tar.gz" -C "$work"',
        'if [ ! -f "$work/recode" ] || [ -L "$work/recode" ]; then',
        '  echo "recode install: the archive has no recode program as a plain file. Nothing was installed." >&2',
        "  exit 1",
        "fi",
        'chmod 755 "$work/recode"',
        f'mv "$work/recode" {shlex.quote(install_path)}',
        f"{shlex.quote(install_path)} --version",
    ]
    return "\n".join(lines) + "\n"


def parse_version_output(stdout: str) -> str | None:
    """The version from `recode --version` (`recode 0.9.0`), or None when it says something else."""
    for line in stdout.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0] == "recode":
            return parts[1]
    return None


def check_extra_args(extra_args: Sequence[str]) -> None:
    """Refuse extra flags that would repeat or contradict the ones the adapter sets."""
    for arg in extra_args:
        flag = arg.split("=", 1)[0]
        if not arg.startswith("--"):
            flag = next((short for short in ADAPTER_SHORT_FLAGS if arg.startswith(short)), flag)
        if flag in ADAPTER_FLAGS:
            raise ValueError(f"extra_args may not set {flag}: the adapter sets it")


def split_extra_args(extra_args: str | None) -> list[str]:
    """Parse the `extra_args` agent option, a shell-quoted string, into arguments."""
    args = shlex.split(extra_args) if extra_args else []
    check_extra_args(args)
    return args


def permission_args(extra_args: Sequence[str]) -> list[str]:
    """`--gate free --booth off`, unless the extra args choose a mode themselves."""
    chosen = {arg.split("=", 1)[0] for arg in extra_args}
    if chosen & PERMISSION_FLAGS:
        return []
    return list(PERMISSION_ARGS)


def run_args(model: RecodeModel, max_requests: int, extra_args: Sequence[str] = ()) -> list[str]:
    """The `recode` command line for one trial. The task instruction arrives on stdin."""
    if max_requests < 1:
        raise ValueError(f"max_requests must be at least 1, got {max_requests}")
    check_extra_args(extra_args)
    return [
        INSTALL_PATH,
        "--provider",
        model.provider,
        "--model",
        model.model,
        "--no-save",
        "--stream-input",
        "--stream-json",
        *permission_args(extra_args),
        "--max-requests",
        str(max_requests),
        *extra_args,
    ]


def run_shell_command(args: Sequence[str], input_path: str, stdout_path: str, stderr_path: str) -> str:
    """Shell text that runs `recode` with the instruction on stdin and its output in files.

    The input file is opened before it is removed, so `recode` reads all of it and the file is
    gone while the agent works. The JSON stream and the diagnostics go to separate files, so the
    stream stays parseable. On a non-zero exit the last lines of stderr are printed, so harbor's
    error record says what happened.
    """
    inp, out, err = (shlex.quote(p) for p in (input_path, stdout_path, stderr_path))
    return (
        f"{{ rm -f {inp}; {shlex.join(args)} >{out} 2>{err}; }} <{inp}; "
        "status=$?; "
        'if [ "$status" -ne 0 ]; then '
        'echo "recode exited with status $status; the end of its stderr follows" >&2; '
        f"tail -n 40 {err} >&2; "
        "fi; "
        'exit "$status"'
    )


def stream_input_line(instruction: str) -> str:
    """The task instruction as one `recode-line@v1` user message for `--stream-input`."""
    if not instruction.strip():
        raise ValueError("the task instruction is empty")
    line = json.dumps({"type": "user", "message": {"content": instruction}}, ensure_ascii=False) + "\n"
    size = len(line.encode("utf-8"))
    if size > MAX_STREAM_INPUT_BYTES:
        raise ValueError(
            f"the task instruction is {size} bytes as a JSON line; recode --stream-input takes at most {MAX_STREAM_INPUT_BYTES}"
        )
    return line


def settings_json(max_cost_usd: float | None, disable_web_search: bool) -> str | None:
    """Recodeing's `settings.json` for one trial, or None when the defaults are wanted.

    `max_cost_usd` becomes the spend ceiling (docs/REFERENCE.md, "Spend ceiling"), which stops
    the take before the first request that starts once the total has reached it.
    `disable_web_search` turns off `search_web`; `fetch_page` stays available.
    """
    settings: dict[str, object] = {}
    if max_cost_usd is not None:
        if not math.isfinite(max_cost_usd) or max_cost_usd <= 0:
            raise ValueError(f"max_cost_usd must be a positive number of dollars, got {max_cost_usd}")
        settings["limits"] = {"max_cost_micro_usd": round(max_cost_usd * MICRO_USD_PER_USD)}
    if disable_web_search:
        settings["web"] = {"search": "none"}
    if not settings:
        return None
    return json.dumps(settings, indent=2) + "\n"


# ---- Reading the output ------------------------------------------------------------------------


@dataclass(frozen=True)
class TokenCounts:
    """One `recode-line@v1` usage object. Every count is None when it was not reported."""

    fresh_input: int | None
    cache_read: int | None
    cache_write: int | None
    output: int | None

    @property
    def input_with_cache(self) -> int | None:
        """Fresh input plus cache reads and writes, harbor's `n_input_tokens`; None if any is unknown."""
        parts = (self.fresh_input, self.cache_read, self.cache_write)
        if any(part is None for part in parts):
            return None
        return sum(part for part in parts if part is not None)


@dataclass(frozen=True)
class RunSummary:
    """What one `recode --stream-json` run reported about itself."""

    has_result: bool
    subtype: str | None
    is_error: bool | None
    error_code: str | None
    num_turns: int | None
    stop_reason: str | None
    usage: TokenCounts | None
    cost_usd: float | None
    permission_denials: int | None
    # The running total on the main agent's last `meter` line. Without a `result` line (the run
    # was killed, for example at the task timeout) it leaves out the request in flight, so it is
    # only a lower bound on what the run used.
    last_meter_total: TokenCounts | None

    def harbor_counts(self) -> dict[str, int | float | None]:
        """Values for harbor's AgentContext. Unknown stays None; it is never written as 0."""
        usage = self.usage
        return {
            "n_input_tokens": usage.input_with_cache if usage else None,
            "n_cache_tokens": usage.cache_read if usage else None,
            "n_output_tokens": usage.output if usage else None,
            "cost_usd": self.cost_usd,
        }

    def metadata(self) -> dict[str, object]:
        """Everything above as plain JSON values, for harbor's `AgentContext.metadata`."""
        return asdict(self)


def _count(value: object) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        return None
    return value


def _dollars(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    if not math.isfinite(value) or value < 0:
        return None
    return float(value)


def _text(value: object) -> str | None:
    return value if isinstance(value, str) else None


def token_counts(usage: object) -> TokenCounts | None:
    """A usage object's counts, or None when there is no usage object at all."""
    if not isinstance(usage, dict):
        return None
    return TokenCounts(
        fresh_input=_count(usage.get("input_tokens")),
        cache_read=_count(usage.get("cache_read_input_tokens")),
        cache_write=_count(usage.get("cache_creation_input_tokens")),
        output=_count(usage.get("output_tokens")),
    )


def _events(lines: Iterable[str]) -> Iterable[dict]:
    for raw in lines:
        line = raw.strip()
        if not line.startswith("{"):
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(event, dict):
            yield event


def parse_stream(lines: Iterable[str]) -> RunSummary:
    """Read a `recode-line@v1` stream. Lines that are not JSON objects, and kinds this does not
    know, are skipped, as the format asks of readers."""
    result: dict | None = None
    last_meter_total: TokenCounts | None = None
    for event in _events(lines):
        kind = event.get("type")
        if kind == "result":
            result = event
        elif (
            kind == "system"
            and event.get("subtype") == "meter"
            and event.get("parent_tool_use_id") is None
        ):
            last_meter_total = token_counts(event.get("total_usage")) or last_meter_total
    if result is None:
        return RunSummary(
            has_result=False,
            subtype=None,
            is_error=None,
            error_code=None,
            num_turns=None,
            stop_reason=None,
            usage=None,
            cost_usd=None,
            permission_denials=None,
            last_meter_total=last_meter_total,
        )
    is_error = result.get("is_error")
    denials = result.get("permission_denials")
    return RunSummary(
        has_result=True,
        subtype=_text(result.get("subtype")),
        is_error=is_error if isinstance(is_error, bool) else None,
        error_code=_text(result.get("error_code")),
        num_turns=_count(result.get("num_turns")),
        stop_reason=_text(result.get("stop_reason")),
        usage=token_counts(result.get("usage")),
        cost_usd=_dollars(result.get("total_cost_usd")),
        permission_denials=len(denials) if isinstance(denials, list) else None,
        last_meter_total=last_meter_total,
    )
