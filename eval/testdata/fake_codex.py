"""A stand-in for `codex exec --json`, used by eval/test_run_matrix_codex.py.

eval/test_run_matrix_tokens.py also runs it in place of `claude -p --output-format stream-json`
and `recode --stream-json`: an `emit` step prints any JSON event.

Usage: python3 -I fake_codex.py SCENARIO.json [codex exec arguments, ignored]

It replays a scenario: a JSON list of steps, each printed or done in order, with flushes so
the runner sees events while this process is still running. It never calls a model and never
touches the network. Event shapes follow codex-rs/exec/src/exec_events.rs (rust-v0.172.0).
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

POLL_INTERVAL_S = 0.02


def emit(event: dict) -> None:
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()


def command_item(item_id: str, command: str, output: str, exit_code: int | None, status: str) -> dict:
    return {
        "id": item_id,
        "type": "command_execution",
        "command": command,
        "aggregated_output": output,
        "exit_code": exit_code,
        "status": status,
    }


def run_command(step: dict) -> None:
    """Read a file in the working directory, reported as a shell command item."""
    item_id = step.get("id", "item_0")
    command = f"/bin/zsh -lc 'cat {step['path']}'"
    emit({"type": "item.started", "item": command_item(item_id, command, "", None, "in_progress")})
    time.sleep(step.get("delay_s", 0.05))
    output = Path(step["path"]).read_text(encoding="utf-8")
    exit_code = step.get("exit_code", 0)
    status = "completed" if exit_code == 0 else "failed"
    emit({"type": "item.completed", "item": command_item(item_id, command, output, exit_code, status)})


def wait_for_text(step: dict) -> None:
    """Wait while running for a file to change; write what was seen to a marker file."""
    deadline = time.monotonic() + step["timeout_s"]
    seen = False
    while time.monotonic() < deadline:
        if step["text"] in Path(step["path"]).read_text(encoding="utf-8"):
            seen = True
            break
        time.sleep(POLL_INTERVAL_S)
    Path(step["marker"]).write_text("seen" if seen else "not seen", encoding="utf-8")


def spawn_sleeper(step: dict) -> None:
    """Start a child that keeps this process's stdout and stderr open.

    By default it stays in this process group, as a shell command would. With "escape" it
    starts its own session, as a daemonised server would, so a group kill does not reach it.
    """
    seconds = str(step.get("seconds", 60))
    child = subprocess.Popen(["sleep", seconds], start_new_session=step.get("escape", False))
    Path(step["pid_file"]).write_text(str(child.pid), encoding="utf-8")


def run_step(step: dict) -> None:
    kind = step["kind"]
    if kind == "emit":
        emit(step["event"])
    elif kind == "sleep":
        time.sleep(step["seconds"])
    elif kind == "command":
        run_command(step)
    elif kind == "wait_for_text":
        wait_for_text(step)
    elif kind == "stderr":
        sys.stderr.write("x" * step["bytes"] + "\n")
        sys.stderr.flush()
    elif kind == "spawn_sleeper":
        spawn_sleeper(step)
    elif kind == "env":
        emit({"type": "env", "name": step["name"], "value": os.environ.get(step["name"])})
    elif kind == "hang":
        time.sleep(3600)
    elif kind == "exit":
        sys.exit(step["code"])
    else:
        raise ValueError(f"unknown fake codex step: {kind}")


def main() -> int:
    steps = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    for step in steps:
        run_step(step)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
