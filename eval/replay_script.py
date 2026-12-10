"""Turn a saved Recodeing trial stream into a recode-mock@v1 script that replays its replies.

The model's recorded replies become the mock's steps, so a Recodeing build runs the same tool
calls again with no model and no cost. See eval/replay_tools.py for the command and its limits.
"""

from __future__ import annotations

import json
import os
import re
from collections.abc import Iterable, Iterator
from pathlib import Path

MOCK_FORMAT = "recode-mock@v1"
REVIEW_ID_PLACEHOLDER = "$review_id"
SCRIPT_NAME = "replay-mock.json"
# The claude-agent connection's scratch folder, made in the system temp folder for one run, and
# the folder a replay uses in its place, in the new trial's temp root.
_OLD_SCRATCH = re.compile(r"(?:/private)?/[^\s\"'\\]*?/recode-scratch-[A-Za-z0-9_]+")
REPLAY_SCRATCH = "replay-scratch"
# The scratchpad the claude CLI makes inside that folder and offers the model.
_PAD_TAIL = r"(?:/[^\s\"'\\]*?)?/scratchpad(?=[/\s\"'\\]|$)"
FILE_TOOLS = ("write_file", "read_file")


def stream_events(lines: Iterable[str]) -> Iterator[dict]:
    """The JSON events of a stream; lines that are not a JSON object (stray output) are left out."""
    for raw in lines:
        try:
            event = json.loads(raw)
        except ValueError:
            continue
        if isinstance(event, dict):
            yield event


def _is_helper(event: dict) -> bool:
    return event.get("parent_tool_use_id") is not None


def _old_roots(cwd: str) -> list[str]:
    """The old trial's temp root as recorded, and without the /private prefix macOS adds."""
    root = str(Path(cwd).parent)
    return [root, root.removeprefix("/private")] if root.startswith("/private/") else [root]


def _rewrite_paths(value: object, old_roots: list[str], new_root: str, scratch_dirs: set[str]) -> object:
    """`value` with the old trial's temp root and scratch folder moved into the new temp root.

    Adds each scratchpad the value names to `scratch_dirs`, so the replay can make it first.
    """
    text = json.dumps(value, ensure_ascii=False)
    for old in old_roots:
        text = text.replace(old, new_root)
    new_scratch = f"{new_root}/{REPLAY_SCRATCH}"
    text = _OLD_SCRATCH.sub(lambda _: new_scratch, text)
    found = re.findall(re.escape(new_scratch) + _PAD_TAIL, text)
    # Recorded model output is untrusted: a folder that leaves the scratch folder is not made.
    scratch_dirs.update(d for d in found if os.path.normpath(d).startswith(f"{new_scratch}/"))
    return json.loads(text)


def _is_scratch_file_call(call: dict, new_root: str) -> bool:
    """A file tool call into the scratch folder, which only the claude-agent connection grants."""
    tool_input = call.get("input")
    path = tool_input.get("path") if isinstance(tool_input, dict) else None
    return call.get("name") in FILE_TOOLS and isinstance(path, str) and path.startswith(f"{new_root}/{REPLAY_SCRATCH}/")


def _is_dry_run_patch(call: dict) -> bool:
    tool_input = call.get("input")
    return call.get("name") == "patch" and isinstance(tool_input, dict) and tool_input.get("dry_run", True) is True


def _relink_review_id(call: dict, after_dry_run: bool, info: dict) -> dict:
    """Point an applied patch at the review ID of this replay's dry run, which differs each run."""
    tool_input = call.get("input")
    if call.get("name") != "patch" or not isinstance(tool_input, dict) or "review_id" not in tool_input:
        return call
    if not after_dry_run:
        info["review_ids_stale"] += 1
        return call
    info["review_ids_relinked"] += 1
    return {**call, "input": {**tool_input, "review_id": REVIEW_ID_PLACEHOLDER}}


def _step(message: dict, calls: list[dict]) -> dict:
    text = "\n".join(b.get("text", "") for b in message.get("content", []) if b.get("type") == "text")
    step: dict = {}
    if text:
        step["text"] = text
    if calls:
        step["tool_calls"] = calls
    stop = message.get("stop_reason")
    if stop is not None and stop != ("tool_use" if calls else "end_turn"):
        step["stop"] = stop
    return step


def _init_cwd(events: list[dict]) -> str:
    for event in events:
        if event.get("type") == "system" and event.get("subtype") == "init" and event.get("cwd"):
            return str(event["cwd"])
    raise ValueError("stream has no init line with the trial's working folder")


def mock_script_from_stream(lines: Iterable[str], workdir: Path) -> tuple[dict, dict]:
    """A mock script replaying the stream's replies in `workdir`, and counts about the conversion.

    Paths inside the old trial's temp root are moved into `workdir`'s parent, the new temp root.
    Raises ValueError for a stream that cannot be replayed faithfully.
    """
    events = list(stream_events(lines))
    cwd = _init_cwd(events)
    if Path(cwd).name != workdir.name:
        raise ValueError(f"stream ran in repo '{Path(cwd).name}', not '{workdir.name}'")
    if any(e.get("type") == "assistant" and _is_helper(e) for e in events):
        raise ValueError("stream has helper replies; the mock cannot replay helper sessions")
    old_roots, new_root = _old_roots(cwd), str(workdir.parent)
    info = {"replies": 0, "tool_calls": 0, "review_ids_relinked": 0, "review_ids_stale": 0, "scratch_file_calls": 0}
    scratch_dirs: set[str] = set()
    steps: list[dict] = []
    after_dry_run = False
    for event in events:
        if event.get("type") != "assistant":
            continue
        message = event.get("message") or {}
        recorded = [b for b in message.get("content", []) if b.get("type") == "tool_use"]
        calls = [
            _relink_review_id(
                {"id": b["id"], "name": b["name"], "input": _rewrite_paths(b.get("input", {}), old_roots, new_root, scratch_dirs)},
                after_dry_run,
                info,
            )
            for b in recorded
        ]
        after_dry_run = any(_is_dry_run_patch(c) for c in calls)
        info["scratch_file_calls"] += sum(1 for c in calls if _is_scratch_file_call(c, new_root))
        steps.append(_step(message, calls))
        info["replies"] += 1
        info["tool_calls"] += len(calls)
    info["scratch_dirs"] = sorted(scratch_dirs)
    return {"format": MOCK_FORMAT, "steps": steps}, info


def write_replay_script(stream: Path, workdir: Path) -> Path:
    """Write the replay script for `stream` next to `workdir`, in the trial's temp root."""
    with stream.open(encoding="utf-8") as handle:
        script, info = mock_script_from_stream(handle, workdir)
    for folder in info["scratch_dirs"]:
        Path(folder).mkdir(parents=True, exist_ok=True)
    path = workdir.parent / SCRIPT_NAME
    path.write_text(json.dumps(script), encoding="utf-8")
    return path


def _result_chars(content: object) -> int:
    if isinstance(content, str):
        return len(content)
    if isinstance(content, list):
        return sum(len(b.get("text", "")) for b in content if isinstance(b, dict))
    return 0


def tool_results(lines: Iterable[str]) -> list[tuple[str, bool | None, int]]:
    """(tool, is_error, output chars) for each top-level call, in call order.

    A call with no result has an unknown outcome (None) and no output.
    """
    order: list[tuple[str, str]] = []
    outcomes: dict[str, tuple[bool, int]] = {}
    for event in stream_events(lines):
        if _is_helper(event):
            continue
        content = (event.get("message") or {}).get("content")
        if not isinstance(content, list):
            continue
        for block in content:
            if event.get("type") == "assistant" and block.get("type") == "tool_use":
                order.append((block["id"], block["name"]))
            elif event.get("type") == "user" and block.get("type") == "tool_result":
                outcomes[block.get("tool_use_id")] = (block.get("is_error") is True, _result_chars(block.get("content")))
    results: list[tuple[str, bool | None, int]] = []
    for call_id, name in order:
        is_error, chars = outcomes.get(call_id, (None, 0))
        results.append((name, is_error, chars))
    return results
