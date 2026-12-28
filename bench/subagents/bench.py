#!/usr/bin/env python3
"""How Recodeing holds up with a great many subagents in one session. No model is asked.

    bench/subagents/bench.py RECODE [--sizes 1000,10000,100000] [--json FILE] [--check] [--no-browser]

RECODE is a release build of the program. The history is made by crates/recode-store/examples/subagents.rs.

| Part | What is measured |
| --- | --- |
| Loading | The list of conversations, the session with all the reports, the figures of a Home panel, `recode top`, and going on with the session in the terminal |
| Memory | The most the dashboard and the resumed agent used, and the page's own |
| Events | Writes that the agent loop makes for subagents, four processes' worth at a time |
| Page | How long Home and the session take to show, the longest time the page did not answer, a key |
| Crash | One process killed in the middle of its work, and every subagent stranded at once |

`--check` fails when something is over its limit in LIMITS. The limits are the same for every size: that is the
point. A session with 100,000 subagents may not feel different from one with 10.

# Limits

- This is about what subagents leave behind: saved work, reports, events. It does not run 100,000 at once.
  Recodeing starts 16 in a swarm and 3 helpers a turn, and recode-solo 1,024.
- The scale of a disk and a processor is in every figure. Compare runs on the same machine only.
- The page is measured in headless Chromium, and only when node and Playwright are there.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from collections.abc import Callable
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
TITLE = "Research with subagents"
PANEL = '<!DOCTYPE html><html><head><meta name="recode-panel" content="agents costs tools"></head><body></body></html>'
JOBS, WRITTEN, KILLED, REPEATS = 4, 200, 100, 5
START_S = 30.0
# A recovery that takes longer is stopped and reported as this long.
LONGEST_S = 60.0

# What a person may wait, whatever the size. Times in ms, memory in MiB.
LIMITS: dict[str, float] = {
    "list_ms": 100,
    "session_ms": 200,
    "panel_ms": 500,
    "panel_again_ms": 50,
    "top_ms": 300,
    "resume_ms": 1500,
    "dashboard_mib": 250,
    "resume_mib": 250,
    "recover_ms": 5000,
    "page_home_busy_ms": 200,
    "page_session_ms": 1500,
    "page_session_busy_ms": 400,
    "page_key_ms": 100,
    "page_heap_mib": 100,
}
NAMES = {
    "seed_s": "Making the history, s",
    "disk_mib": "Database, MiB",
    "list_ms": "List of conversations, ms",
    "session_ms": "Session with all reports, ms",
    "panel_ms": "Figures of a Home panel, first time, ms",
    "panel_again_ms": "Figures of a Home panel, right after, ms",
    "top_ms": "`recode top`, ms",
    "resume_ms": "Going on in the terminal, ms",
    "dashboard_mib": "Dashboard, most memory, MiB",
    "resume_mib": "Resumed agent, most memory, MiB",
    "events_per_second": "Events written each second",
    "subagent_ms_p99": "One subagent's writes, slowest 1%, ms",
    "recover_ms": "Recovery with all stranded, ms",
    "page_home_ms": "Page: Home, ms",
    "page_home_busy_ms": "Page: Home, longest without an answer, ms",
    "page_session_ms": "Page: opening the session, ms",
    "page_session_busy_ms": "Page: session, longest without an answer, ms",
    "page_rows": "Page: rows shown",
    "page_key_ms": "Page: slowest key, ms",
    "page_heap_mib": "Page: memory, MiB",
}


class Failed(Exception):
    pass


def tool() -> Path:
    command = ["cargo", "build", "--release", "--locked", "-q", "-p", "recode-store", "--example", "subagents"]
    done = subprocess.run(command, cwd=ROOT, stderr=subprocess.PIPE, text=True, check=False)
    if done.returncode:
        raise SystemExit(done.stderr)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    return target / "release" / "examples" / "subagents"


class Place:
    """A home and a project of their own, so that nothing of the person's is read or changed."""

    def __init__(self, recode: Path, subagents: Path) -> None:
        self.recode, self.subagents = recode, subagents
        self.top = Path(tempfile.mkdtemp(prefix="recode-subagents-")).resolve()
        self.project = self.top / "project"
        self.project.mkdir()
        self.db = self.top / "state" / "data" / "recode.db"
        self.db.parent.mkdir(parents=True)
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.top),
            "RECODE_HOME": str(self.top / "state"),
            "RECODE_NO_UPDATE_CHECK": "1",
            "BROWSER": "true",
            # Nobody listens there, so a model is never reached.
            "RECODE_LOCAL_CHAT_URL": "http://127.0.0.1:9/v1",
        }

    def make(self, *args: object) -> dict[str, Any]:
        command = [str(self.subagents), *map(str, args)]
        done = subprocess.run(command, capture_output=True, text=True, check=False)
        if done.returncode:
            raise Failed(f"{command[1]}: {done.stderr.strip()[-600:]}")
        return json.loads(done.stdout.splitlines()[-1])

    def run(self, *args: str, input_ok: bool = False) -> tuple[float, float, str]:
        """How long the program took in ms, the most memory in MiB, and what it said."""
        with tempfile.TemporaryFile("w+") as out:
            began = time.perf_counter()
            command = [str(self.recode), *args]
            child = subprocess.Popen(command, cwd=self.project, env=self.env, stdin=subprocess.DEVNULL, stdout=out, stderr=out)
            _, status, usage = os.wait4(child.pid, 0)
            took = (time.perf_counter() - began) * 1e3
            child.returncode = os.waitstatus_to_exitcode(status)
            out.seek(0)
            said = out.read()
        if child.returncode and not input_ok:
            raise Failed(f"recode {' '.join(args)[:80]}: {said[-600:]}")
        per_mib = 1048576 if sys.platform == "darwin" else 1024
        return took, usage.ru_maxrss / per_mib, said


class Dashboard:
    def __init__(self, place: Place) -> None:
        self.most_kib = 0
        args = ["dashboard", "--project", str(place.project), "--provider", "local", "--model", "none"]
        self.child = subprocess.Popen([str(place.recode), *args], env=place.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        assert self.child.stdout is not None
        said, until = "", time.monotonic() + START_S
        while not (found := re.search(r"(http://127\.0\.0\.1:\d+)/#(\w{64})", said)):
            line = self.child.stdout.readline()
            said += line
            if not line or time.monotonic() > until:
                raise Failed(f"the dashboard did not start: {said[-600:]}")
        self.link, self.base, self.token = found[0], found[1], found[2]
        threading.Thread(target=self._watch, daemon=True).start()

    def _watch(self) -> None:
        while self.child.poll() is None:
            done = subprocess.run(["ps", "-o", "rss=", "-p", str(self.child.pid)], capture_output=True, text=True, check=False)
            self.most_kib = max(self.most_kib, int(done.stdout.strip() or 0))
            time.sleep(0.05)

    def ask(self, path: str, body: object = None) -> Any:
        headers = {"Authorization": f"Bearer {self.token}", "Origin": self.base, "Content-Type": "application/json"}
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.base + path, data, headers)
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(request, timeout=120) as answer:
            return json.loads(answer.read())

    def close(self) -> None:
        self.child.send_signal(signal.SIGTERM)
        try:
            self.child.wait(10)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait()


def middle(work: Callable[[], object]) -> float:
    times = []
    for _ in range(REPEATS):
        began = time.perf_counter()
        work()
        times.append((time.perf_counter() - began) * 1e3)
    return statistics.median(times)


def loading(place: Place, parent: str, browser: bool) -> dict[str, float]:
    page = place.top / "panel.html"
    page.write_text(PANEL)
    place.run("press", "publish", str(page), "--title", "Agents")
    figures: dict[str, float] = {}
    dashboard = Dashboard(place)
    try:
        figures["list_ms"] = middle(lambda: dashboard.ask("/api/takes"))
        shown = dashboard.ask("/api/takes")["takes"]
        if [take["id"] for take in shown][:1] != [parent]:
            raise Failed(f"the session is not first in the list: {[take['id'] for take in shown][:3]}")
        figures["session_ms"] = middle(lambda: dashboard.ask(f"/api/takes/{parent}"))
        offer = dashboard.ask("/api/panels")["offers"][0]
        dashboard.ask("/api/panels/pin", {"id": offer["id"], "allow": [read["name"] for read in offer["reads"]]})
        began = time.perf_counter()
        dashboard.ask("/api/panels/data")
        figures["panel_ms"] = (time.perf_counter() - began) * 1e3
        figures["panel_again_ms"] = middle(lambda: dashboard.ask("/api/panels/data"))
        if browser:
            command = ["node", str(HERE / "browser.cjs"), dashboard.link, TITLE]
            done = subprocess.run(command, capture_output=True, text=True, check=False)
            if done.returncode:
                raise Failed(f"the page: {done.stderr.strip()[-800:]}")
            said = json.loads(done.stdout.splitlines()[-1])
            if said["errors"]:
                raise Failed(f"errors on the page: {said['errors'][:3]}")
            figures.update({f"page_{name}": value for name, value in said.items() if name != "errors"})
    finally:
        dashboard.close()
        place.run("press", "stop", input_ok=True)
    figures["dashboard_mib"] = dashboard.most_kib / 1024
    return figures


def terminal(place: Place, parent: str) -> dict[str, float]:
    figures = {"top_ms": middle(lambda: place.run("top", "--once"))}
    script = place.top / "mock.json"
    script.write_text(json.dumps({"format": "recode-mock@v1", "steps": [{"text": "Going on."}] * 4}))
    took, memory, said = place.run("--mock", str(script), "--resume", parent, "-x", "Go on", input_ok=True)
    if "Going on." not in said:
        raise Failed(f"the session could not be resumed: {said[-600:]}")
    return figures | {"resume_ms": took, "resume_mib": memory}


def crash(place: Place, parent: str, size: int) -> dict[str, float]:
    command = [str(place.subagents), "crash", str(place.db), parent, str(KILLED)]
    child = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
    assert child.stdout is not None
    child.stdout.readline()
    time.sleep(0.2)
    child.kill()
    child.wait()
    after = place.make("recover", place.db)
    # All that were at work, and the one that the kill met, if it did.
    if not (KILLED <= after["interrupted"] <= KILLED + 1 and after["open_tools"] >= KILLED):
        raise Failed(f"after the kill: {after}")
    check_sound(after)
    place.make("strand", place.db, size)
    command = [str(place.subagents), "recover", str(place.db)]
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=LONGEST_S, check=True)
    except subprocess.TimeoutExpired:
        print(f"{size:,} subagents: recovery was stopped after {LONGEST_S:.0f} s", file=sys.stderr)
        return {"recover_ms": LONGEST_S * 1e3}
    after = json.loads(done.stdout)
    if after["interrupted"] != size or after["lost_calls"] != size or after["open_tools"] != size:
        raise Failed(f"with {size} stranded: {after}")
    check_sound(after)
    return {"recover_ms": after["recover_ms"]}


def check_sound(after: dict[str, Any]) -> None:
    if not after["sound"] or after["still_running"] or after["found_again"]:
        raise Failed(f"the history is not in order: {after}")


def measure(recode: Path, subagents: Path, size: int, browser: bool) -> dict[str, float]:
    place = Place(recode, subagents)
    try:
        made = place.make("seed", place.db, place.project, size)
        parent = made["parent"]
        figures = {"seed_s": made["seconds"], "disk_mib": made["bytes"] / 1048576}
        figures |= loading(place, parent, browser)
        figures |= terminal(place, parent)
        written = place.make("write", place.db, parent, WRITTEN, JOBS)
        figures |= {name: written[name] for name in ("events_per_second", "subagent_ms_p99")}
        return figures | crash(place, parent, size)
    finally:
        shutil.rmtree(place.top, ignore_errors=True)


def shown(value: float | None) -> str:
    if value is None:
        return "not measured"
    return f"{value:,.0f}" if value >= 100 else f"{value:,.1f}"


def table(results: dict[int, dict[str, float]]) -> str:
    lines = ["| | " + " | ".join(f"{size:,}" for size in results) + " | Limit |", "| --- |" + " ---: |" * (len(results) + 1)]
    for name, words in NAMES.items():
        cells = [shown(figures.get(name)) for figures in results.values()]
        lines.append(f"| {words} | {' | '.join(cells)} | {shown(LIMITS[name]) if name in LIMITS else ''} |")
    return "\n".join(lines)


def over(results: dict[int, dict[str, float]]) -> list[str]:
    return [
        f"{size:,} subagents: {NAMES[name]} is {shown(figures[name])}, over {shown(limit)}"
        for size, figures in results.items()
        for name, limit in LIMITS.items()
        if figures.get(name, 0) > limit
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("recode", type=Path)
    parser.add_argument("--sizes", default="1000,10000,100000")
    parser.add_argument("--json", type=Path)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--no-browser", action="store_true")
    args = parser.parse_args()
    subagents = tool()
    results: dict[int, dict[str, float]] = {}
    for size in map(int, args.sizes.split(",")):
        began = time.monotonic()
        try:
            results[size] = measure(args.recode.resolve(), subagents, size, not args.no_browser)
        except Failed as error:
            print(f"{size:,} subagents: {error}", file=sys.stderr)
            return 1
        print(f"{size:,} subagents: {time.monotonic() - began:.0f} s", file=sys.stderr)
    print(table(results))
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n")
    wrong = over(results)
    for line in wrong:
        print(line, file=sys.stderr)
    return 1 if args.check and wrong else 0


if __name__ == "__main__":
    raise SystemExit(main())
