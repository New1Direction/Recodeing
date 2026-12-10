from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import queue
import random
import shutil
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections import deque
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass, replace
from datetime import datetime, timezone
from pathlib import Path
from typing import IO

ROOT_DIR = Path(__file__).resolve().parent.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

from eval.replay_script import write_replay_script
from eval.run_eval import EDIT_TOOLS, TRUNCATION_MARKERS, copy_repo, permission_args
from eval.tasks import TASKS, TaskSpec, trial_cargo_env, write_trial_cargo_config
from eval.tasks_hard import TASKS_HARD

REPOS_FILE = ROOT_DIR / "eval" / "repos.json"
# Rust builds made before the trials; each Recodeing trial gets its own copy (see
# prepare_trial_workdir).
CARGO_CACHE_DIR = Path.home() / ".cache" / "recode-eval-cargo-target"

MODEL_MAP = {
    "sonnet": {
        "recode": "sonnet",
        "claude_code": "sonnet",
        "codex_cli": "gpt-6.2-astra",
    },
    "haiku": {
        "recode": "haiku",
        "claude_code": "haiku",
        "codex_cli": "gpt-6.2-astra",
    },
}

RATE_LIMIT_PATTERNS = (
    "http 429",
    "status 429",
    "error 429",
    "429 too many",
    "rate_limit",
    "rate limit",
    "overloaded_error",
    "too many requests",
)
USAGE_LIMIT_PATTERNS = (
    "hit your usage limit",
    "credit balance is too low",
    "purchase more credits",
    "quota exceeded",
)
# How long a harness that closed its output gets to exit before its process group is killed.
PROC_EXIT_GRACE_S = 5
# How often an idle output reader checks whether it should stop waiting.
LINE_POLL_S = 0.2
STDERR_TAIL_LINES = 200
TOKEN_FIELDS = ("input_tokens", "output_tokens", "cache_read_tokens", "cache_creation_tokens")


@dataclass(frozen=True)
class ConfigSpec:
    name: str
    kind: str  # "recode" | "claude_code" | "codex_cli"
    target: str  # binary path or CLI executable
    extra_args: tuple[str, ...] = ()  # recode flags for this arm only, from --config-args
    replay_stream: str | None = None  # a saved trial stream the mock replays in place of a model


def parse_config_spec(spec: str) -> ConfigSpec:
    # format: name=kind:target
    if "=" not in spec or ":" not in spec.split("=", 1)[1]:
        raise ValueError(f"Invalid --config '{spec}'. Expected name=kind:target")
    name, rhs = spec.split("=", 1)
    kind, target = rhs.split(":", 1)
    if kind not in ("recode", "claude_code", "codex_cli"):
        raise ValueError(f"Unsupported backend kind '{kind}'")
    target = target.strip()
    if "/" in target and not Path(target).is_absolute():
        target = str((Path.cwd() / target).resolve())
    return ConfigSpec(name=name.strip(), kind=kind, target=target)


def apply_config_args(configs: list[ConfigSpec], specs: list[str]) -> list[ConfigSpec]:
    """Give named recode arms the extra flags in `specs`: `NAME=ARGS`, split like a shell.

    Two arms can then run the same binary and differ only in these flags.
    """
    by_name = {cfg.name: cfg for cfg in configs}
    extra: dict[str, list[str]] = {}
    for spec in specs:
        if "=" not in spec:
            raise ValueError(f"Invalid --config-args '{spec}'. Expected NAME=ARGS")
        name, flags = spec.split("=", 1)
        name = name.strip()
        cfg = by_name.get(name)
        if cfg is None:
            raise ValueError(f"--config-args names no configured arm: '{name}'")
        if cfg.kind != "recode":
            raise ValueError(f"--config-args applies only to recode arms, not '{name}' ({cfg.kind})")
        extra.setdefault(name, []).extend(shlex.split(flags))
    return [
        replace(cfg, extra_args=cfg.extra_args + tuple(extra.get(cfg.name, [])))
        for cfg in configs
    ]


def recode_command(
    cfg: ConfigSpec, model_id: str, max_requests: int, prompt: str, mock_script: Path | None = None
) -> list[str]:
    """The command line for one recode trial, with the arm's own flags before the prompt.

    With `mock_script` the trial replays that script instead of asking a model.
    """
    extra = list(cfg.extra_args)
    source = ["--mock", str(mock_script)] if mock_script else ["--provider", "claude-agent", "--model", model_id]
    return [
        cfg.target,
        *source,
        "--no-save",
        "--stream-json",
        "--max-requests",
        str(max_requests),
        *permission_args(extra),
        *extra,
        "-x",
        prompt,
    ]


def cli_version_of(exe: str) -> str:
    try:
        out = subprocess.check_output([exe, "--version"], stderr=subprocess.STDOUT, text=True, timeout=5)
        return out.strip().splitlines()[0]
    except Exception:
        return "unknown"


def _kill_proc_tree(proc: subprocess.Popen) -> None:
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        try:
            proc.kill()
        except OSError:
            pass


def _maybe_trigger_mutation(
    task: TaskSpec,
    workdir: Path,
    tool_name: str,
    args_obj: dict,
    content: str,
    is_error: bool,
    mutated_count: int,
) -> int:
    if task.mid_task_mutation is None or is_error:
        return mutated_count
    should_check = (mutated_count == 0 and tool_name in ("read_file", "Read", "search_code", "Grep", "execute_command", "Bash")) or (
        mutated_count < 2
        and (
            tool_name == "preview_patch"
            or (tool_name == "patch" and (args_obj or {}).get("dry_run", True) is True)
        )
    )
    if not should_check:
        return mutated_count
    target_rel = task.mid_task_mutation_path.lstrip("./")
    target_name = Path(target_rel).name
    matched = False
    if tool_name in ("read_file", "Read"):
        rel_arg = str((args_obj or {}).get("path") or (args_obj or {}).get("file_path") or "").lstrip("./")
        matched = rel_arg == target_rel or rel_arg.endswith("/" + target_rel)
        if matched and task.mid_task_trigger_substring:
            matched = task.mid_task_trigger_substring in content
    elif tool_name in ("search_code", "Grep", "execute_command", "Bash"):
        args_text = json.dumps(args_obj or {}, sort_keys=True)
        matched = (target_rel in args_text or target_name in args_text or target_rel in content or target_name in content)
        if matched and task.mid_task_trigger_substring:
            matched = task.mid_task_trigger_substring in content or target_rel in args_text
    else:
        for ed in (args_obj or {}).get("edits") or []:
            rel_arg = str((ed or {}).get("path", "")).lstrip("./")
            if rel_arg == target_rel or rel_arg.endswith("/" + target_rel):
                matched = True
                break
    if matched:
        try:
            task.mid_task_mutation(workdir)
        except AssertionError:
            return mutated_count
        return mutated_count + 1
    return mutated_count


def _detect_limit(text: str) -> str | None:
    low = text.lower()
    if any(p in low for p in USAGE_LIMIT_PATTERNS):
        return "blocked_usage_limit"
    if any(p in low for p in RATE_LIMIT_PATTERNS):
        return "rate_limited"
    return None


def stream_log_path(
    streams_dir: Path | None, cfg: ConfigSpec, model_alias: str, task: TaskSpec, run_idx: int
) -> Path | None:
    """Where a trial's raw event stream is kept, or None when streams are not kept."""
    if streams_dir is None:
        return None
    return streams_dir / f"{cfg.name}__{model_alias}__{task.id}__r{run_idx}.jsonl"


def trial_claude_tmpdir(workdir: Path) -> Path:
    """The `claude` CLI's temporary folder for one trial, made inside the trial's temp root.

    Unset, the CLI keeps scratch files, background output and any build the model makes there in
    /private/tmp/claude-UID/, which outlives the trial. Inside the temp root, the trial's cleanup
    removes it.
    """
    folder = workdir.parent / "claude-tmp"
    folder.mkdir(exist_ok=True)
    return folder


def open_stream_log(path: Path | None) -> IO[str] | None:
    """Open a trial's stream file for writing, replacing an earlier attempt's; None keeps none."""
    if path is None:
        return None
    path.parent.mkdir(parents=True, exist_ok=True)
    return path.open("w", encoding="utf-8")


def _run_recode_trial(
    cfg: ConfigSpec,
    model_alias: str,
    task: TaskSpec,
    workdir: Path,
    max_requests: int,
    timeout_s: int,
    stream_log: Path | None = None,
) -> dict:
    model_id = MODEL_MAP[model_alias]["recode"]
    mock_script = write_replay_script(Path(cfg.replay_stream), workdir) if cfg.replay_stream else None
    cmd = recode_command(cfg, model_id, max_requests, task.prompt, mock_script)
    env = trial_cargo_env(os.environ, workdir)
    for k in ("CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"):
        env.pop(k, None)
    env["CLAUDE_CODE_TMPDIR"] = str(trial_claude_tmpdir(workdir))

    t0 = time.monotonic()
    timed_out = False
    proc = subprocess.Popen(
        cmd,
        cwd=str(workdir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
        text=True,
        bufsize=1,
        env=env,
        start_new_session=True,
    )

    def watchdog() -> None:
        nonlocal timed_out
        timed_out = True
        _kill_proc_tree(proc)

    timer = threading.Timer(timeout_s, watchdog)
    timer.daemon = True
    timer.start()

    metrics = {
        "requests_used": 0,
        "tool_calls": 0,
        "edit_calls": 0,
        "failed_edits": 0,
        "truncated_outputs": 0,
        # Unknown until the final `result` event reports them; see `_result_usage_tokens`.
        **dict.fromkeys(TOKEN_FIELDS),
        "runner_error": "",
        "model_reported": model_id,
        "mutated_mid_task": False,
    }
    pending_calls: dict[str, dict] = {}
    mutated = 0

    sink: IO[str] | None = None
    try:
        # Opened once the process runs, so a failure here still reaches the cleanup below.
        sink = open_stream_log(stream_log)
        assert proc.stdout is not None
        for raw_line in proc.stdout:
            if sink is not None:
                sink.write(raw_line if raw_line.endswith("\n") else raw_line + "\n")
            line = raw_line.strip()
            if not line or not line.startswith("{"):
                continue
            try:
                ev = json.loads(line)
            except json.JSONDecodeError:
                continue
            ev_type = ev.get("type")
            subtype = ev.get("subtype")

            # A `system`/`meter` event's total leaves out the request in flight, so a run killed
            # after one has an unknown total. Tokens come from the final `result` event only.
            if ev_type == "assistant":
                metrics["requests_used"] += 1
                msg = ev.get("message") or {}
                if msg.get("model"):
                    metrics["model_reported"] = str(msg["model"])
                for blk in msg.get("content") or []:
                    if blk.get("type") == "tool_use":
                        cid = blk.get("id", "")
                        pending_calls[cid] = {
                            "name": blk.get("name", ""),
                            "args": blk.get("input", {}),
                        }
            elif ev_type == "system" and subtype == "tool_started":
                cid = ev.get("tool_use_id", "")
                if cid not in pending_calls:
                    pending_calls[cid] = {
                        "name": ev.get("name", ""),
                        "args": ev.get("input", {}),
                    }
            elif ev_type == "user":
                msg = ev.get("message") or {}
                tool_meta = ev.get("tool") or {}
                for blk in msg.get("content") or []:
                    if blk.get("type") == "tool_result":
                        cid = blk.get("tool_use_id", "")
                        meta = pending_calls.pop(cid, {"name": tool_meta.get("name", ""), "args": {}})
                        content = blk.get("content", "")
                        if isinstance(content, list):
                            content = "\n".join(p.get("text", "") for p in content if isinstance(p, dict))
                        elif not isinstance(content, str):
                            content = json.dumps(content)
                        is_error = bool(blk.get("is_error"))
                        metrics["tool_calls"] += 1
                        if any(m in content for m in TRUNCATION_MARKERS):
                            metrics["truncated_outputs"] += 1
                        if meta["name"] in EDIT_TOOLS:
                            metrics["edit_calls"] += 1
                            if is_error:
                                metrics["failed_edits"] += 1
                        mutated = _maybe_trigger_mutation(
                            task, workdir, meta["name"], meta.get("args") or {}, content, is_error, mutated
                        )
                        if mutated > 0:
                            metrics["mutated_mid_task"] = True
            elif ev_type == "result":
                metrics["requests_used"] = int(ev.get("num_turns") or metrics["requests_used"])
                metrics.update(_result_usage_tokens(ev.get("usage")))
                if ev.get("is_error"):
                    metrics["runner_error"] = str(ev.get("error") or "execution_error")
    finally:
        timer.cancel()
        if sink is not None:
            sink.close()
        if proc.poll() is None:
            _kill_proc_tree(proc)
        try:
            stderr_text = proc.stderr.read() if proc.stderr else ""
        except Exception:
            stderr_text = ""
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            _kill_proc_tree(proc)

    if timed_out:
        metrics["runner_error"] = "timeout"
    elif not metrics["runner_error"]:
        lim = _detect_limit(stderr_text)
        if lim:
            metrics["runner_error"] = f"{lim}: {stderr_text[-300:]}"
        elif proc.returncode != 0 and stderr_text:
            metrics["runner_error"] = f"exit_{proc.returncode}: {stderr_text[-300:]}"
        elif proc.returncode != 0:
            metrics["runner_error"] = f"exit_{proc.returncode}"

    metrics["wall_time_s"] = round(time.monotonic() - t0, 3)
    metrics["cap_hit"] = metrics["requests_used"] >= max_requests
    return metrics


def _run_claude_code_trial(
    cfg: ConfigSpec,
    model_alias: str,
    task: TaskSpec,
    workdir: Path,
    max_requests: int,
    timeout_s: int,
    stream_log: Path | None = None,
) -> dict:
    model_arg = MODEL_MAP[model_alias]["claude_code"]
    cmd = [
        cfg.target,
        "-p",
        "--model",
        model_arg,
        "--setting-sources",
        "local",
        "--strict-mcp-config",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--dangerously-skip-permissions",
        task.prompt,
    ]
    env = trial_cargo_env(os.environ, workdir)
    for k in ("CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"):
        env.pop(k, None)
    env["CLAUDE_CODE_TMPDIR"] = str(trial_claude_tmpdir(workdir))

    t0 = time.monotonic()
    timed_out = False
    cap_killed = False
    proc = subprocess.Popen(
        cmd,
        cwd=str(workdir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
        text=True,
        bufsize=1,
        env=env,
        start_new_session=True,
    )

    def watchdog() -> None:
        nonlocal timed_out
        timed_out = True
        _kill_proc_tree(proc)

    timer = threading.Timer(timeout_s, watchdog)
    timer.daemon = True
    timer.start()

    metrics = {
        "requests_used": 0,
        "tool_calls": 0,
        "edit_calls": 0,
        "failed_edits": 0,
        "truncated_outputs": 0,
        # Unknown until the final `result` event reports them: a run killed at the timeout or the
        # request cap never sends one.
        **dict.fromkeys(TOKEN_FIELDS),
        "runner_error": "",
        "model_reported": model_arg,
        "mutated_mid_task": False,
    }
    seen_assistant_msg_ids: set[str] = set()
    pending_calls: dict[str, dict] = {}
    mutated = 0

    sink: IO[str] | None = None
    try:
        # Opened once the process runs, so a failure here still reaches the cleanup below.
        sink = open_stream_log(stream_log)
        assert proc.stdout is not None
        for raw_line in proc.stdout:
            if sink is not None:
                sink.write(raw_line if raw_line.endswith("\n") else raw_line + "\n")
            line = raw_line.strip()
            if not line or not line.startswith("{"):
                continue
            try:
                ev = json.loads(line)
            except json.JSONDecodeError:
                continue
            ev_type = ev.get("type")
            if ev_type == "system" and ev.get("subtype") == "init":
                if ev.get("model"):
                    metrics["model_reported"] = str(ev["model"])
            elif ev_type == "assistant":
                msg = ev.get("message") or {}
                if msg.get("model"):
                    metrics["model_reported"] = str(msg["model"])
                mid = msg.get("id") or f"idx_{len(seen_assistant_msg_ids)}"
                if mid not in seen_assistant_msg_ids:
                    seen_assistant_msg_ids.add(mid)
                    metrics["requests_used"] = len(seen_assistant_msg_ids)
                for blk in msg.get("content") or []:
                    if blk.get("type") == "tool_use":
                        cid = blk.get("id", "")
                        pending_calls[cid] = {
                            "name": blk.get("name", ""),
                            "args": blk.get("input", {}),
                        }
                if metrics["requests_used"] >= max_requests:
                    # Allow current tool round to run only up to strict turn cap
                    if metrics["requests_used"] > max_requests:
                        cap_killed = True
                        _kill_proc_tree(proc)
                        break
            elif ev_type == "user":
                msg = ev.get("message") or {}
                for blk in msg.get("content") or []:
                    if blk.get("type") == "tool_result":
                        cid = blk.get("tool_use_id", "")
                        meta = pending_calls.pop(cid, {"name": "", "args": {}})
                        content = blk.get("content", "")
                        if isinstance(content, list):
                            content = "\n".join(p.get("text", "") for p in content if isinstance(p, dict))
                        elif not isinstance(content, str):
                            content = json.dumps(content)
                        is_error = bool(blk.get("is_error"))
                        metrics["tool_calls"] += 1
                        if meta["name"] in ("Edit", "Write", "MultiEdit", "NotebookEdit"):
                            metrics["edit_calls"] += 1
                            if is_error:
                                metrics["failed_edits"] += 1
                        if "truncated" in content.lower():
                            metrics["truncated_outputs"] += 1
                        mutated = _maybe_trigger_mutation(
                            task, workdir, meta["name"], meta.get("args") or {}, content, is_error, mutated
                        )
                        if mutated > 0:
                            metrics["mutated_mid_task"] = True
            elif ev_type == "result":
                metrics["requests_used"] = int(ev.get("num_turns") or metrics["requests_used"])
                metrics.update(_result_usage_tokens(ev.get("usage")))
                if ev.get("is_error"):
                    err_txt = str(ev.get("result") or ev.get("error") or "claude_error")
                    metrics["runner_error"] = err_txt[:400]
    finally:
        timer.cancel()
        if sink is not None:
            sink.close()
        if proc.poll() is None:
            _kill_proc_tree(proc)
        try:
            stderr_text = proc.stderr.read() if proc.stderr else ""
        except Exception:
            stderr_text = ""
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            _kill_proc_tree(proc)

    if timed_out:
        metrics["runner_error"] = "timeout"
    elif cap_killed:
        metrics["runner_error"] = f"cap_hit ({max_requests} requests)"
    elif stderr_text and not metrics["runner_error"]:
        lim = _detect_limit(stderr_text)
        if lim:
            metrics["runner_error"] = f"{lim}: {stderr_text[-300:]}"

    metrics["wall_time_s"] = round(time.monotonic() - t0, 3)
    metrics["cap_hit"] = cap_killed or metrics["requests_used"] >= max_requests
    return metrics


def _parse_event_line(raw_line: str) -> dict | None:
    line = raw_line.strip()
    if not line.startswith("{"):
        return None
    try:
        ev = json.loads(line)
    except json.JSONDecodeError:
        return None
    return ev if isinstance(ev, dict) else None


class _Watchdog:
    """Kills a process group after `timeout_s` and says when to stop waiting for its output."""

    def __init__(self, proc: subprocess.Popen, timeout_s: float) -> None:
        self._proc = proc
        self._fired_at: float | None = None
        self._timer = threading.Timer(timeout_s, self._fire)
        self._timer.daemon = True
        self._timer.start()

    def _fire(self) -> None:
        self._fired_at = time.monotonic()
        _kill_proc_tree(self._proc)

    @property
    def fired(self) -> bool:
        return self._fired_at is not None

    def output_overdue(self) -> bool:
        """True once the kill is a grace period old. A process outside the killed group (a
        daemonised server, say) can hold the pipe open; the runner stops waiting for it."""
        return self._fired_at is not None and time.monotonic() - self._fired_at > PROC_EXIT_GRACE_S

    def cancel(self) -> None:
        self._timer.cancel()


class _PipeReader:
    """Reads a pipe line by line on its own thread, so a read that never returns cannot hold
    up the runner. Subclasses decide what to keep."""

    def __init__(self, stream: IO[str]) -> None:
        self._stream = stream
        self._thread = threading.Thread(target=self._read, daemon=True)
        self._thread.start()

    def _read(self) -> None:
        try:
            for line in self._stream:
                self._take(line)
        except (OSError, ValueError) as exc:
            self._take(f"[runner could not read the pipe: {exc}]\n")
        finally:
            self._done()

    def _take(self, line: str) -> None:
        raise NotImplementedError

    def _done(self) -> None:
        pass

    def finish(self, wait_s: float) -> None:
        """Wait briefly for the reader, then close the pipe unless a read is still blocked on
        it (closing it then would wait for that read)."""
        self._thread.join(timeout=wait_s)
        if not self._thread.is_alive():
            self._stream.close()


class _LineQueue(_PipeReader):
    """Hands a pipe's lines to the runner's thread as they arrive."""

    def __init__(self, stream: IO[str]) -> None:
        self._queue: queue.Queue[str | None] = queue.Queue()
        super().__init__(stream)

    def _take(self, line: str) -> None:
        self._queue.put(line)

    def _done(self) -> None:
        self._queue.put(None)

    def lines(self, should_stop: Callable[[], bool]) -> Iterator[str]:
        """Yield lines until the pipe closes or `should_stop()` turns true."""
        while not should_stop():
            try:
                line = self._queue.get(timeout=LINE_POLL_S)
            except queue.Empty:
                continue
            if line is None:
                return
            yield line


class _TailKeeper(_PipeReader):
    """Drains a pipe, keeping only its last lines (for error messages)."""

    def __init__(self, stream: IO[str], keep_last: int) -> None:
        self._tail: deque[str] = deque(maxlen=keep_last)
        self._lock = threading.Lock()
        super().__init__(stream)

    def _take(self, line: str) -> None:
        with self._lock:
            self._tail.append(line)

    def text(self) -> str:
        with self._lock:
            return "".join(self._tail)


def _finish_readers(readers: Iterable[_PipeReader], wait_s: float) -> None:
    """Give all readers one shared grace period to see their pipes close."""
    deadline = time.monotonic() + wait_s
    for reader in readers:
        reader.finish(max(0.0, deadline - time.monotonic()))


def _wait_then_kill(proc: subprocess.Popen) -> None:
    """Give a process that closed its output time to exit, then kill its process group."""
    try:
        proc.wait(timeout=PROC_EXIT_GRACE_S)
        return
    except subprocess.TimeoutExpired:
        _kill_proc_tree(proc)
    try:
        proc.wait(timeout=PROC_EXIT_GRACE_S)
    except subprocess.TimeoutExpired:
        pass


def _codex_shell_result(item: object) -> tuple[str, dict, str, bool] | None:
    """Map a finished `codex exec --json` item to what `_maybe_trigger_mutation` takes.

    Codex reports shell commands as `command_execution` items; they go in as `Bash`, as Claude
    Code's shell calls do. No other Codex item can match a mutation trigger, so they give None.
    Item shapes: codex-rs/exec/src/exec_events.rs (rust-v0.172.0).
    """
    if not isinstance(item, dict) or item.get("type") != "command_execution":
        return None
    exit_code = item.get("exit_code")
    is_error = item.get("status") != "completed" or exit_code not in (None, 0)
    args_obj = {"command": str(item.get("command") or "")}
    return "Bash", args_obj, str(item.get("aggregated_output") or ""), is_error


def _whole_count(value: object) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        return None
    return value


def _result_usage_tokens(usage: object) -> dict[str, int | None]:
    """Token fields from the `usage` block of a final `result` event.

    Claude Code and Recodeing both end their stream with a `result` event whose usage is the
    run's total, in the Anthropic field names. A missing or null block or field is unknown, not 0:
    Recodeing writes null for a count the provider did not report.
    """
    if not isinstance(usage, dict):
        return dict.fromkeys(TOKEN_FIELDS)
    return {
        "input_tokens": _whole_count(usage.get("input_tokens")),
        "output_tokens": _whole_count(usage.get("output_tokens")),
        "cache_read_tokens": _whole_count(usage.get("cache_read_input_tokens")),
        "cache_creation_tokens": _whole_count(usage.get("cache_creation_input_tokens")),
    }


def _codex_usage_tokens(usage: object) -> dict[str, int | None] | None:
    """Turn a `turn.completed` usage block into the record's token fields, or None if unknown.

    Codex's `input_tokens` include cached reads and cache writes: both come from the Responses
    API's `input_tokens_details`, and Codex's own test (`parses_cache_write_token_usage` in
    codex-api/src/sse/responses.rs) has input 100 = cached 40 + cache writes 60, with total 110
    = input + output. The record keeps fresh input, cache reads and cache writes apart, as the
    Claude runners do.
    The usage is the thread's running total, so the last block wins. Codex sends all zeros
    when no token report reached it, which is unknown, not zero.
    """
    if not isinstance(usage, dict):
        return None
    input_tokens = _whole_count(usage.get("input_tokens"))
    cached = _whole_count(usage.get("cached_input_tokens"))
    output_tokens = _whole_count(usage.get("output_tokens"))
    if input_tokens is None or cached is None or output_tokens is None:
        return None
    if input_tokens == 0 and output_tokens == 0:
        return None
    # Older Codex builds have no cache_write_input_tokens field: cache writes are then unknown.
    cache_write = _whole_count(usage.get("cache_write_input_tokens"))
    fresh_input = input_tokens - cached - (cache_write or 0)
    if fresh_input < 0:
        return None
    return {
        "input_tokens": fresh_input,
        "output_tokens": output_tokens,
        "cache_read_tokens": cached,
        "cache_creation_tokens": cache_write,
    }


def _codex_error_message(ev: dict) -> str:
    err = ev.get("error")
    if isinstance(err, dict) and err.get("message"):
        return str(err["message"])
    return str(ev.get("message") or err or ev.get("type"))


@dataclass
class _CodexEvents:
    """What a `codex exec --json` event stream reported."""

    tokens: dict[str, int | None] | None = None
    mutations: int = 0
    turn_completed: bool = False
    turn_error: str = ""
    stream_error: str = ""


def _read_codex_events(lines: Iterable[str], task: TaskSpec, workdir: Path) -> _CodexEvents:
    """Read Codex's events as they arrive, firing the mid-task mutation as the other runners do."""
    seen = _CodexEvents()
    for raw_line in lines:
        ev = _parse_event_line(raw_line)
        if ev is None:
            continue
        ev_type = ev.get("type")
        if ev_type == "item.completed":
            shell_result = _codex_shell_result(ev.get("item"))
            if shell_result is not None:
                tool_name, args_obj, content, is_error = shell_result
                seen.mutations = _maybe_trigger_mutation(
                    task, workdir, tool_name, args_obj, content, is_error, seen.mutations
                )
        elif ev_type == "turn.completed":
            seen.turn_completed = True
            seen.tokens = _codex_usage_tokens(ev.get("usage")) or seen.tokens
        elif ev_type == "turn.failed":
            seen.turn_error = _codex_error_message(ev)
        elif ev_type == "error":
            seen.stream_error = _codex_error_message(ev)
    return seen


def _codex_runner_error(timed_out: bool, seen: _CodexEvents, returncode: int | None, stderr_text: str) -> str:
    if timed_out:
        return "timeout"
    if seen.turn_error:
        return seen.turn_error
    # Codex also sends `error` events for failures it retries, so one is only the cause when
    # the turn never completed.
    if seen.stream_error and not seen.turn_completed:
        return seen.stream_error
    if returncode != 0:
        return (stderr_text or f"exit {returncode}")[-400:]
    return ""


def _run_codex_cli_trial(
    cfg: ConfigSpec,
    model_alias: str,
    task: TaskSpec,
    workdir: Path,
    max_requests: int,
    timeout_s: int,
) -> dict:
    model_id = MODEL_MAP[model_alias]["codex_cli"]
    cmd = [
        cfg.target,
        "exec",
        "--json",
        "--ephemeral",
        "--skip-git-repo-check",
        "--sandbox",
        "workspace-write",
        task.prompt,
    ]
    env = trial_cargo_env(os.environ, workdir)
    # The trial's own copy of the cargo cache: a build here holds the agent's edits.

    t0 = time.monotonic()
    proc = subprocess.Popen(
        cmd,
        cwd=str(workdir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
        text=True,
        encoding="utf-8",
        errors="replace",
        bufsize=1,
        env=env,
        start_new_session=True,
    )
    watchdog = _Watchdog(proc, timeout_s)
    assert proc.stdout is not None and proc.stderr is not None
    stdout_reader = _LineQueue(proc.stdout)
    # Stderr is drained apart: a full stderr pipe would stop Codex writing events.
    stderr_reader = _TailKeeper(proc.stderr, STDERR_TAIL_LINES)

    try:
        seen = _read_codex_events(stdout_reader.lines(watchdog.output_overdue), task, workdir)
    finally:
        watchdog.cancel()
        _wait_then_kill(proc)
        _finish_readers((stdout_reader, stderr_reader), PROC_EXIT_GRACE_S)

    return {
        # `codex exec --json` has no event per model request and does not report every tool
        # call (patches rejected before they apply, image views and dynamic tools have no item),
        # so these counts are unknown. No request cap is applied to Codex.
        "requests_used": None,
        "tool_calls": None,
        "edit_calls": None,
        "failed_edits": None,
        "truncated_outputs": None,
        "cap_hit": None,
        **(seen.tokens or dict.fromkeys(TOKEN_FIELDS)),
        "runner_error": _codex_runner_error(watchdog.fired, seen, proc.returncode, stderr_reader.text()),
        "model_reported": model_id,
        "mutated_mid_task": seen.mutations > 0,
        "wall_time_s": round(time.monotonic() - t0, 3),
    }


def _count_or_unknown(value: object) -> int | None:
    """A count a runner observed, or None when it was not observed. Unknown is not zero."""
    return None if value is None else int(value)


def _sum_if_known(*values: int | None) -> int | None:
    if any(v is None for v in values):
        return None
    return sum(values)


def _rate_pct(part: int | None, whole: int | None) -> float | None:
    if part is None or whole is None:
        return None
    return round(part / whole * 100.0, 2) if whole else 0.0


def _shown(value: object) -> str:
    return "unknown" if value is None else str(value)


def remove_grader_traces(workdir: Path) -> None:
    """Remove from a copy of the Recodeing repo what would show an agent what grades it.

    eval/ holds the graders and their reference solutions, and RESULTS*.md describe them. The
    snapshot's .git borrows its objects from the local Recodeing repo and names it as `origin`,
    so `git show origin/main:eval/tasks.py` would print the graders.
    """
    for name in ("eval", ".git"):
        path = workdir / name
        if path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)
        elif path.exists() or path.is_symlink():
            path.unlink()
    for results in workdir.glob("RESULTS*.md"):
        results.unlink()


def mark_sources_new(workdir: Path) -> None:
    """Give every file in a fresh copy of the Recodeing repo the current modification time.

    The copy keeps the source's times, which are older than the builds in the cargo cache. Cargo
    decides a crate is up to date by those times alone, so it would reuse a cached build of any
    crate the trial does not edit, and that build may come from another trial's edited code. With
    new times every workspace crate is built from the workdir; built dependencies are still reused.
    """
    for dirpath, _dirnames, filenames in os.walk(workdir):
        for name in filenames:
            path = Path(dirpath) / name
            if not path.is_symlink():
                os.utime(path)


def prepare_trial_workdir(task: TaskSpec, suite_name: str, repos: dict, temp_root: Path) -> Path:
    """Copy the task's repo into `temp_root` and run its setup: the workdir an agent starts in.

    eval/check_graders.py uses this too, so the graders are checked in the same workdir.
    """
    workdir = temp_root / task.repo
    copy_repo(Path(repos[task.repo]["path"]), workdir)
    if task.repo == "recodeing":
        remove_grader_traces(workdir)
        mark_sources_new(workdir)
        if CARGO_CACHE_DIR.exists():
            copy_repo(CARGO_CACHE_DIR, temp_root / "cargo-target")
        write_trial_cargo_config(temp_root)
    task.setup(workdir)
    if suite_name == "hard":
        git_dir = workdir / ".git"
        if git_dir.exists():
            shutil.rmtree(git_dir, ignore_errors=True)
    return workdir


def execute_one_trial(
    cfg: ConfigSpec,
    cli_ver: str,
    model_alias: str,
    task: TaskSpec,
    suite_name: str,
    run_idx: int,
    repos: dict,
    max_requests: int,
    timeout_s: int,
    streams_dir: Path | None = None,
) -> dict:
    temp_root = Path(tempfile.mkdtemp(prefix=f"v2-{cfg.name}-{task.id}-r{run_idx}-"))
    try:
        workdir = prepare_trial_workdir(task, suite_name, repos, temp_root)

        if cfg.kind == "recode":
            metrics = _run_recode_trial(
                cfg,
                model_alias,
                task,
                workdir,
                max_requests,
                timeout_s,
                stream_log=stream_log_path(streams_dir, cfg, model_alias, task, run_idx),
            )
        elif cfg.kind == "claude_code":
            metrics = _run_claude_code_trial(
                cfg,
                model_alias,
                task,
                workdir,
                max_requests,
                timeout_s,
                stream_log=stream_log_path(streams_dir, cfg, model_alias, task, run_idx),
            )
        else:
            metrics = _run_codex_cli_trial(cfg, model_alias, task, workdir, max_requests, timeout_s)

        lim = _detect_limit(metrics.get("runner_error", ""))
        try:
            passed_1, detail_1 = task.verify(workdir)
            passed_2, detail_2 = task.verify(workdir)
            grader_consistent = bool(passed_1) == bool(passed_2)
        except subprocess.TimeoutExpired:
            passed_1, detail_1 = False, "verifier timed out (possible top-level I/O hang on import)"
            passed_2, detail_2 = False, detail_1
            grader_consistent = True

        in_tok = _count_or_unknown(metrics["input_tokens"])
        out_tok = _count_or_unknown(metrics["output_tokens"])
        cr_tok = _count_or_unknown(metrics["cache_read_tokens"])
        cc_tok = _count_or_unknown(metrics["cache_creation_tokens"])
        cached_tok = _sum_if_known(cr_tok, cc_tok)
        total_tok = _sum_if_known(in_tok, out_tok, cached_tok)

        if lim == "blocked_usage_limit":
            status = "blocked_usage_limit"
            taxonomy = "BLOCKED_USAGE_LIMIT"
        elif lim == "rate_limited":
            status = "rate_limited"
            taxonomy = "rate_limited"
        elif metrics["runner_error"] == "timeout":
            status = "completed"
            taxonomy = "timeout"
        elif metrics["cap_hit"] and not passed_1:
            status = "completed"
            taxonomy = "cap_hit"
        elif metrics["runner_error"] and not passed_1:
            status = "completed"
            taxonomy = "runner_error"
        elif not passed_1:
            status = "completed"
            taxonomy = "failed_verification"
        else:
            status = "completed"
            taxonomy = "ok"

        ec = _count_or_unknown(metrics["edit_calls"])
        tc = _count_or_unknown(metrics["tool_calls"])
        failed_edits = _count_or_unknown(metrics["failed_edits"])
        truncated = _count_or_unknown(metrics["truncated_outputs"])
        return {
            "timestamp": datetime.now(timezone.utc).isoformat(),
            "status": status,
            "error_taxonomy": taxonomy,
            "config": cfg.name,
            "backend": cfg.kind,
            "cli_version": cli_ver,
            "model_alias": model_alias,
            "model_reported": metrics["model_reported"],
            "suite": suite_name,
            "task_id": task.id,
            "category": task.category,
            "repo": task.repo,
            "run_idx": run_idx,
            "passed": bool(passed_1),
            "passed_recheck": bool(passed_2),
            "grader_consistent": grader_consistent,
            "verify_detail": detail_1[:400],
            "verify_recheck_detail": "" if grader_consistent else detail_2[:400],
            "requests_used": _count_or_unknown(metrics["requests_used"]),
            "max_requests": max_requests,
            "cap_hit": None if metrics["cap_hit"] is None else bool(metrics["cap_hit"]),
            "tool_calls": tc,
            "edit_calls": ec,
            "failed_edits": failed_edits,
            "failed_edit_rate_pct": _rate_pct(failed_edits, ec),
            "truncated_outputs": truncated,
            "truncated_output_rate_pct": _rate_pct(truncated, tc),
            "input_tokens": in_tok,
            "output_tokens": out_tok,
            "cache_read_tokens": cr_tok,
            "cache_creation_tokens": cc_tok,
            "cached_tokens": cached_tok,
            "total_tokens": total_tok,
            "wall_time_s": metrics["wall_time_s"],
            "mutated_mid_task": bool(metrics["mutated_mid_task"]),
            "runner_error": metrics.get("runner_error", ""),
        }
    finally:
        shutil.rmtree(temp_root, ignore_errors=True)


def load_completed(jsonl_path: Path) -> dict[tuple[str, str, str, int], dict]:
    records: dict[tuple[str, str, str, int], dict] = {}
    if not jsonl_path.exists():
        return records
    for line in jsonl_path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        key = (row["config"], row["model_alias"], row["task_id"], int(row["run_idx"]))
        records[key] = row
    return records


def main() -> int:
    parser = argparse.ArgumentParser(description="Resumable interleaved V2 evaluation matrix runner")
    parser.add_argument("--out-dir", required=True, help="Output directory (stores trials.jsonl)")
    parser.add_argument("--configs", nargs="+", required=True, help="name=kind:target entries")
    parser.add_argument(
        "--config-args",
        action="append",
        default=[],
        metavar="NAME=ARGS",
        help="Extra recode flags for one arm, split like a shell; repeatable. "
        "Example: bg='--delegate-readonly --delegate-background'",
    )
    parser.add_argument("--models", nargs="+", default=["sonnet"], choices=["sonnet", "haiku"])
    parser.add_argument("--suite", default="all", choices=["floor", "hard", "all"])
    parser.add_argument("--tasks", default="", help="Optional comma-separated task ID filter")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--max-requests", type=int, default=60)
    parser.add_argument("--timeout", type=int, default=360)
    parser.add_argument("--concurrency", type=int, default=2)
    parser.add_argument(
        "--streams-dir",
        default="",
        help="Keep each Recodeing and Claude Code trial's raw event stream here, one file a trial",
    )
    parser.add_argument("--seed", type=int, default=20261201)
    parser.add_argument("--no-interleave", action="store_true")
    args = parser.parse_args()

    repos = json.loads(REPOS_FILE.read_text(encoding="utf-8"))
    configs = apply_config_args([parse_config_spec(c) for c in args.configs], args.config_args)
    cli_versions = {c.name: cli_version_of(c.target) for c in configs}

    task_entries: list[tuple[str, TaskSpec]] = []
    if args.suite in ("floor", "all"):
        task_entries.extend(("floor", t) for t in TASKS)
    if args.suite in ("hard", "all"):
        task_entries.extend(("hard", t) for t in TASKS_HARD)
    if args.tasks:
        wanted = {x.strip() for x in args.tasks.split(",") if x.strip()}
        task_entries = [(s, t) for s, t in task_entries if t.id in wanted]

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    jsonl_path = out_dir / "trials.jsonl"

    existing = load_completed(jsonl_path)

    # Build randomized block schedule: for each model -> run_idx -> task -> shuffled configs
    rng = random.Random(args.seed)
    schedule: list[tuple[ConfigSpec, str, str, TaskSpec, int]] = []
    for model_alias in args.models:
        for run_idx in range(args.runs):
            block_tasks = list(task_entries)
            if not args.no_interleave:
                rng.shuffle(block_tasks)
            for suite_name, task in block_tasks:
                cfgs = list(configs)
                if not args.no_interleave:
                    rng.shuffle(cfgs)
                for cfg in cfgs:
                    key = (cfg.name, model_alias, task.id, run_idx)
                    prev = existing.get(key)
                    if prev and prev.get("status") in ("completed", "blocked_usage_limit"):
                        continue
                    schedule.append((cfg, model_alias, suite_name, task, run_idx))

    print(
        f"[matrix] pending={len(schedule)} (already done={len(existing)}) "
        f"configs={[c.name for c in configs]} models={args.models} runs={args.runs} max_requests={args.max_requests}",
        flush=True,
    )
    if not schedule:
        return 0

    write_lock = threading.Lock()
    blocked_flag = threading.Event()
    consec_rate_limits = 0

    def run_with_backoff(item: tuple[ConfigSpec, str, str, TaskSpec, int]) -> dict:
        cfg, model_alias, suite_name, task, run_idx = item
        if blocked_flag.is_set():
            return {"status": "skipped_after_block"}
        delays = [15, 30, 60]
        rec: dict = {}
        for attempt in range(len(delays) + 1):
            try:
                rec = execute_one_trial(
                    cfg,
                    cli_versions[cfg.name],
                    model_alias,
                    task,
                    suite_name,
                    run_idx,
                    repos,
                    args.max_requests,
                    args.timeout,
                    Path(args.streams_dir) if args.streams_dir else None,
                )
            except Exception as exc:
                rec = {
                    "timestamp": datetime.now(timezone.utc).isoformat(),
                    "status": "completed",
                    "error_taxonomy": "runner_error",
                    "config": cfg.name,
                    "backend": cfg.kind,
                    "cli_version": cli_versions[cfg.name],
                    "model_alias": model_alias,
                    "model_reported": MODEL_MAP[model_alias][cfg.kind],
                    "suite": suite_name,
                    "task_id": task.id,
                    "category": task.category,
                    "repo": task.repo,
                    "run_idx": run_idx,
                    "passed": False,
                    "passed_recheck": False,
                    "grader_consistent": True,
                    "verify_detail": f"harness_exception: {exc}",
                    "verify_recheck_detail": "",
                    # The trial's counts were lost with the exception: unknown, not zero.
                    "requests_used": None,
                    "max_requests": args.max_requests,
                    "cap_hit": None,
                    "tool_calls": None,
                    "edit_calls": None,
                    "failed_edits": None,
                    "failed_edit_rate_pct": None,
                    "truncated_outputs": None,
                    "truncated_output_rate_pct": None,
                    "input_tokens": None,
                    "output_tokens": None,
                    "cache_read_tokens": None,
                    "cache_creation_tokens": None,
                    "cached_tokens": None,
                    "total_tokens": None,
                    "wall_time_s": None,
                    "mutated_mid_task": False,
                    "runner_error": f"harness_exception: {exc}"[:400],
                }
                break
            if rec["status"] != "rate_limited":
                break
            if attempt < len(delays):
                wait_s = delays[attempt]
                print(
                    f"[429 backoff] {cfg.name}/{model_alias}/{task.id}#r{run_idx} sleeping {wait_s}s",
                    flush=True,
                )
                time.sleep(wait_s)
        with write_lock:
            nonlocal consec_rate_limits
            if rec["status"] == "rate_limited":
                consec_rate_limits += 1
                if consec_rate_limits >= 4:
                    blocked_flag.set()
            else:
                consec_rate_limits = 0
            with jsonl_path.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(rec) + "\n")
                fh.flush()
                os.fsync(fh.fileno())
        mark = "PASS" if rec.get("passed") else rec.get("error_taxonomy", "FAIL")
        print(
            f"[{mark}] {cfg.name} {model_alias} {task.id}#r{run_idx} "
            f"req={_shown(rec.get('requests_used'))}/{args.max_requests} tok={_shown(rec.get('total_tokens'))} "
            f"t={_shown(rec.get('wall_time_s'))}s",
            flush=True,
        )
        return rec

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.concurrency)) as pool:
        futs = [pool.submit(run_with_backoff, item) for item in schedule]
        for fut in concurrent.futures.as_completed(futs):
            fut.result()

    if blocked_flag.is_set():
        print("[matrix] STOPPED EARLY due to persistent rate limiting (BLOCKED_RATE_LIMIT); trials saved.", flush=True)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
