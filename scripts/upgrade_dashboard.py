"""What an earlier release's dashboard saved is there in this build's, and stays there when this one saves more.

`upgrade_check.py` uses it. In the home and project that it made, the earlier program's dashboard saves one entry of
each kind in SAVES. Then the new program's dashboard must show each as it was, take a second entry of its kind, and
still show the first. At last the earlier program looks again: which kinds it still reads is said, and is no fault.

# Limits

- Conversations of the dashboard are those of the terminal, which `upgrade_check.py` looks at. Threads, swarms and
  shared rooms are gone when a dashboard ends, in every version.
- No bot, remote agent or Walk Away run is started: only what a person saves is looked at, not what a run leaves.
- Not the Mac app, which keeps its window and its choices itself.
"""

from __future__ import annotations

import json
import os
import re
import signal
import subprocess
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from dataclasses import dataclass

ADDRESS = re.compile(r"(http://[^/\s]+)/#(\S+)")
SWITCHED_ON = {"RECODE_BOTS": "1", "RECODE_LABS": "1"}
NOT_THERE = (404, 405)
FEATURE_NOT_BUILT = "feature_not_built"
# How long a program that can no longer be signalled may take to be gone.
ENDING_SECONDS = 5


class Failed(Exception):
    pass


@dataclass(frozen=True)
class Kind:
    """Something that a dashboard saves: how, and where in which reply it shows."""

    name: str
    save: str
    first: dict
    second: dict
    read: str
    at: str
    """The part of the reply that holds it."""
    replaced: bool = False
    """The second entry takes the place of the first, as with a setting."""


SAVES = (
    Kind("materials", "/api/appearance/materials", {"scope": "global", "state": {"glass": 4}},
         {"scope": "project", "state": {"glass": 5}}, "/api/appearance/materials", "global"),
    Kind("wallpaper", "/api/wallpapers/selection", {"source": "none", "dim": 30, "blur": 4, "reactive": False},
         {"source": "none", "dim": 10, "blur": 0, "reactive": True}, "/api/wallpapers", "selection", replaced=True),
    Kind("lessons", "/api/memory/lessons", {"topic": "tests", "lesson": "Run them first."},
         {"topic": "style", "lesson": "Short names."}, "/api/memory/lessons", "lessons"),
    Kind("handoffs", "/api/memory/bounce", {"enabled": True, "threshold_percent": 70},
         {"enabled": True, "threshold_percent": 60}, "/api/memory/bounce", "bounce", replaced=True),
    Kind("pins", "/api/pins", {"title": "First", "kind": "file", "target": "a.txt", "must_contain": ["two"]},
         {"title": "Second", "kind": "file", "target": "a.txt", "must_contain": ["t"]}, "/api/pins", "pins"),
    Kind("automations", "/api/automations", {"name": "First", "prompt": "Look", "interval_minutes": 1440, "enabled": False},
         {"name": "Second", "prompt": "Look", "interval_minutes": 60, "enabled": False}, "/api/automations", "automations"),
    Kind("browser notes", "/api/field/memory", {"content": "The form needs a date."},
         {"content": "And a name.", "append": True}, "/api/field/memory", "content"),
    Kind("browser routines", "/api/field/routines", {"name": "First", "steps": [{"action": "read"}]},
         {"name": "Second", "steps": [{"action": "read"}]}, "/api/field/routines", "routines"),
    Kind("bots", "/api/bots", {"name": "First", "responsibility": "Keep the tests green"},
         {"name": "Second", "responsibility": "Keep the docs right"}, "/api/bots", ""),
    Kind("remote agents", "/api/orbs/config", {"default_driver": "ssh_docker", "ssh_host": "dev@example.invalid"},
         {"fly_region": "ams"}, "/api/orbs", "config"),
    Kind("triggers", "/api/orbs/triggers", {"kind": "webhook", "label_or_filter": "agent", "spend_cap_usd": 3.0},
         {"kind": "webhook", "label_or_filter": "other", "spend_cap_usd": 4.0}, "/api/orbs", "triggers"),
)  # fmt: skip


class Dashboard:
    """A dashboard that runs, and the private link it printed."""

    def __init__(self, origin: str, token: str) -> None:
        self.origin, self.token = origin, token

    def ask(self, method: str, path: str, body: dict | None = None) -> tuple[int, object]:
        """The status, and the reply: as JSON when it is."""
        headers = {"Origin": self.origin, "Authorization": f"Bearer {self.token}", "Content-Type": "application/json"}
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.origin + path, method=method, data=data, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=60) as reply:
                code, text = reply.status, reply.read().decode()
        except urllib.error.HTTPError as error:
            code, text = error.code, error.read().decode()
        try:
            return code, json.loads(text)
        except json.JSONDecodeError:
            return code, text

    def saved(self, kind: Kind, body: dict) -> bool:
        """Saves `body`. False when this version or build does not have the kind."""
        code, reply = self.ask("POST", kind.save, body)
        if code in NOT_THERE or isinstance(reply, dict) and FEATURE_NOT_BUILT in (reply.get("error"), reply.get("code")):
            return False
        if code != 200:
            raise Failed(f"{kind.name}: saving ended with {code}: {str(reply)[:200]}")
        return True

    def shown(self, kind: Kind) -> object:
        code, reply = self.ask("GET", kind.read)
        if code != 200:
            raise Failed(f"{kind.name}: reading ended with {code}: {str(reply)[:200]}")
        return reply[kind.at] if kind.at else reply  # type: ignore[index]


def lost(before: object, after: object, where: str = "") -> str | None:
    """The first place where `after` lacks something of `before`. More fields, entries or text is no loss."""
    if isinstance(before, dict) and isinstance(after, dict):
        places = ((f"{where}.{key}", value, after.get(key)) for key, value in before.items())
        return next((gone for at, old, new in places if (gone := lost(old, new, at))), None)
    if isinstance(before, list) and isinstance(after, list):
        gone = (entry for entry in before if not any(lost(entry, other) is None for other in after))
        return next((f"{where}: no {json.dumps(entry)[:200]}" for entry in gone), None)
    if isinstance(before, str) and isinstance(after, str) and before in after:
        return None
    return None if before == after else f"{where}: {before!r} became {after!r}"


@contextmanager
def running(start: Callable[..., subprocess.Popen], program: str, script: list[str]) -> Iterator[Dashboard | str]:
    """The dashboard of `program`, or what it said when it has none. Ended when the block ends."""
    process = start(program, "dashboard", *script, "--port", "0", more=SWITCHED_ON)
    try:
        found = next((link for line in process.stdout if (link := ADDRESS.search(line))), None)
        yield Dashboard(*found.groups()) if found else process.stderr.read().strip()
    finally:
        if process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except (ProcessLookupError, PermissionError):
                # The child can exit between poll and killpg. On macOS that can give
                # PermissionError, some milliseconds before the child can be waited for.
                # A failure to signal a live child still matters.
                with suppress(subprocess.TimeoutExpired):
                    process.wait(timeout=ENDING_SECONDS)
                if process.poll() is None:
                    raise
        process.communicate(timeout=60)


def check(start: Callable[..., subprocess.Popen], old: str, new: str, script: list[str]) -> str:
    """Raises Failed when something is lost, else says what was looked at."""
    with running(start, old, script) as dashboard:
        if isinstance(dashboard, str):
            return f"dashboard not checked: the old program has none ({dashboard[-120:]})"
        kinds = [kind for kind in SAVES if dashboard.saved(kind, kind.first)]
        before = {kind.name: dashboard.shown(kind) for kind in kinds}
    if not kinds:
        raise Failed("the old dashboard saved nothing")

    with running(start, new, script) as dashboard:
        if isinstance(dashboard, str):
            if FEATURE_NOT_BUILT in dashboard:
                return "dashboard not checked: this build has none"
            raise Failed(f"the new dashboard does not start: {dashboard[-300:]}")
        absent, faults = [], []
        for kind in kinds:
            code, reply = dashboard.ask("GET", kind.read)
            if FEATURE_NOT_BUILT in str(reply):
                absent.append(kind.name)
                continue
            was = before[kind.name]
            gone = lost(was, dashboard.shown(kind))
            if dashboard.saved(kind, kind.second) and not kind.replaced:
                # What the second entry says itself takes the place of what was there.
                kept = {name: value for name, value in was.items() if name not in kind.second} if isinstance(was, dict) else was
                gone = gone or lost(kept, dashboard.shown(kind))
            faults += [f"{kind.name}{gone}"] if gone else []
    if faults:
        raise Failed("; ".join(faults))

    kept = [kind for kind in kinds if kind.name not in absent]
    said = f"dashboard: {', '.join(kind.name for kind in kept)} kept"
    said += f", {', '.join(absent)} not in this build" if absent else ""
    return f"{said}; {gone_back(start, old, script, kept)}"


def gone_back(start: Callable[..., subprocess.Popen], old: str, script: list[str], kinds: list[Kind]) -> str:
    """Which kinds the old dashboard still reads, now that the new one saved some."""
    with running(start, old, script) as dashboard:
        if isinstance(dashboard, str):
            return f"the old dashboard no longer starts: {dashboard[-160:]}"
        unread = [kind.name for kind in kinds if dashboard.ask("GET", kind.read)[0] != 200]
    return f"the old one no longer reads {', '.join(unread)}" if unread else "the old one still reads them"
