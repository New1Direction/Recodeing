"""Probes of tools and files: each tool on projects of three sizes, commands, edits, going back a turn.

The time of a tool call is taken at the model: from the last byte of the reply that asks for it until the
request with its result has arrived whole. That is the tool and everything the engine does around it.
"""

from __future__ import annotations

import fcntl
import json
import os
import random
import re
import statistics
import subprocess
import time
import urllib.request
from collections.abc import Callable, Iterator
from contextlib import contextmanager

import bench
from arms import RECODE, SOLO, Live, Place, ProbeFailed
from probes_short import EDIT_START, edit_call, places
from runner import Result, Row, Run
from wire import Say, Script, TimedModel, call

READ_TOOLS = ("read_file", "list_files", "find_files", "search_code")
CHANGED_FILES = 100
CHANGED_GLOB = "src/*/file000??.rs"  # these are files 0 to 99, in every project size
CHANGED_LINE = "// changed by a command"


def tool_call(tool: str, engine: str, number: int, files: int) -> dict:
    """The `number`th call of a tool. All differ, as both engines notice a call that repeats itself."""
    at = number * 7 % min(files, 100)
    made: dict[str, Callable[[], dict]] = {
        "read_file": lambda: call(tool, path=f"src/part{at % 60:02d}/file{at:05d}.rs"),
        "list_files": lambda: call(tool, path=f"src/part{number % 60:02d}"),
        "find_files": lambda: call(tool, glob=f"src/**/file000{at:02d}.rs"),
        "search_code": lambda: call(tool, pattern=rf"item_{at}_7\b", path="src"),
        "patch": lambda: edit_call(engine, number),
        "execute_command": lambda: call(tool, command=f"true {number}"),
    }
    return made[tool]()


def checked_run(place: Place, model: TimedModel, steps: list[Say], edits: int) -> tuple[Row, list[float]]:
    """One turn of these steps. Its cost, and the engine's own time for each step; every result is checked."""
    (place.project / "app.txt").write_text(f"{EDIT_START}\nname = demo\n")
    model.restart(Script(steps))
    cost = place.cost(place.arm.once("Do the steps."), model.port)
    results, name = model.results(), place.arm.name
    if len(results) != len(steps):
        raise ProbeFailed(f"{name} returned {len(results)} results for {len(steps)} calls")
    if bad := next((text for text in results if text.startswith("Tool error")), None):
        raise ProbeFailed(f"{name}: {bad[:200]}")
    if (place.project / "app.txt").read_text().splitlines()[0] != f"version = {edits}":
        raise ProbeFailed(f"{name} did not make every edit")
    return cost, [ms for _, ms in model.own_times()]


def opening(engine: str) -> list[Say]:
    """Two steps that are not measured. A file has to be read before it may be changed, and solo's first
    snapshot runs beside the first reads and is waited for by the first command."""
    return [Say(calls=[call("read_file", path="app.txt")]), Say(calls=[call("execute_command", command="true first")])]


def tools(run: Run) -> Result:
    """Every tool both engines have, on projects of three sizes. One sample is the median of one run's calls."""
    result = Result()
    calls = run.scale.calls
    for files in run.scale.sizes:
        kinds = [*READ_TOOLS, "patch", "execute_command"]
        answers: dict[str, dict[str, int]] = {}
        with TimedModel(Script()) as model, places(run.shop, [RECODE, SOLO], files) as rooms:

            def measure(arm: str, repetition: int) -> Row:
                order = random.Random(run.seed_for("tools") + repetition).sample(kinds, len(kinds))
                labels = [kind for kind in order for _ in range(calls)]
                made = [tool_call(kind, arm, n, files) for kind in order for n in range(calls)]
                first = opening(arm)
                _, times = checked_run(rooms[arm], model, first + [Say(calls=[one]) for one in made], edits=calls)
                measured = list(zip(labels, times[len(first) :]))
                texts = list(zip(labels, model.results()[len(first) :]))
                answers[arm] = {kind: sum(len(text) for label, text in texts if label == kind) // calls for kind in kinds}
                for one, (label, text) in zip(made, texts):
                    if label == "search_code" and "item_" not in text:
                        raise ProbeFailed(f"{arm} did not find {one['args']['pattern']}")
                return {f"{kind}@{files}": statistics.median(ms for label, ms in measured if label == kind) for kind in kinds}

            run.repeat(f"tools {files}", [RECODE, SOLO], measure, result=result)
        result.facts[f"bytes_per_result@{files}"] = answers
    result.notes.append("`recode` lists the files a command changed, which reads the times of every file twice; solo does not. "
                        "The `commands` probe has an arm without that list.")  # fmt: skip
    result.notes.append("`patch`: `recode` makes the drive empty its cache for each file (F_FULLFSYNC), solo does not. See the `edit` probe.")
    return result


def commands(run: Run) -> Result:
    """`true`, again and again in one turn: what starting a process costs, with the sandbox and without."""
    count = run.scale.calls * 2
    arms = ["recode", "solo", "recode-open", "solo-open", "recode-quiet"]
    with TimedModel(Script()) as model, places(run.shop, arms) as rooms:

        def measure(arm: str, _: int) -> Row:
            place = rooms[arm]
            first = opening(place.arm.engine)
            none, _times = checked_run(place, model, first, edits=0)
            steps = [Say(calls=[tool_call("execute_command", arm, n, 100)]) for n in range(count)]
            cost, times = checked_run(place, model, first + steps, edits=0)
            return {
                "ms_per_command": statistics.median(times[len(first) :]),
                "cpu_ms_per_command": (cost["cpu_ms"] - none["cpu_ms"]) / count,
                "own_energy_mj": cost["own_energy_mj"],
            }

        result = run.repeat("commands", arms, measure)
    result.versus = (("solo", "recode"), ("solo-open", "recode-open"), ("solo", "recode-quiet"))
    floor = [bench.cost(["/bin/sh", "-c", "true"], {"HOME": str(run.shop.top)}, "/")["ms"] for _ in range(20)]
    result.facts["floor_ms_of_sh_c_true"] = round(statistics.median(floor), 2)
    return result


def edit(run: Run) -> Result:
    """The same edit under three rules for the disk: as each engine ships, both with plain `fsync`, neither waiting."""
    arms = ["recode", "solo", "recode-plain", "solo-plain", "recode-nowait", "solo-nowait"]
    calls = run.scale.calls
    with TimedModel(Script()) as model, places(run.shop, arms) as rooms:

        def measure(arm: str, _: int) -> Row:
            engine = rooms[arm].arm.engine
            first = opening(engine)
            steps = [Say(calls=[edit_call(engine, n)]) for n in range(calls)]
            _cost, times = checked_run(rooms[arm], model, first + steps, edits=calls)
            return {"ms_per_patch": statistics.median(times[len(first) :])}

        result = run.repeat("edit", arms, measure)
    result.versus = (("solo", "recode"), ("solo-plain", "recode-plain"), ("solo-nowait", "recode-nowait"))
    result.facts["disk_ms"] = _disk(run)
    return result


def _disk(run: Run) -> dict[str, float]:
    """What the two kinds of sync cost on this disk, for 4 KB just written."""
    path = run.shop.top / "sync-test"
    ways = {"fsync": os.fsync, "f_fullfsync": lambda handle: fcntl.fcntl(handle, fcntl.F_FULLFSYNC)}
    found = {}
    for name, sync in ways.items():
        times = []
        with open(path, "wb", buffering=0) as handle:
            for _ in range(20):
                handle.write(bytes(4096))
                started = time.perf_counter()
                sync(handle.fileno())
                times.append((time.perf_counter() - started) * 1000)
        found[name] = round(statistics.median(times), 3)
    path.unlink()
    return found


# --- going back ------------------------------------------------------------------------------------


def _changed(place: Place) -> int:
    return sum(CHANGED_LINE in path.read_text() for path in place.project.glob(CHANGED_GLOB))


@contextmanager
def undoing(place: Place, model: TimedModel) -> Iterator[Callable[[], None]]:
    """A running engine, ready to take back the last turn. Only the call itself is to be timed."""
    if place.arm.engine == SOLO:
        with Live(place, model.port, sessions=0) as live:
            request = {"id": 1, "method": "session.open", "params": {"resume": place.newest_session()}}
            live.send(json.dumps(request))
            opened = json.loads(next(line for _, line in live.lines() if b'"id":1' in line))
            turns = opened["result"]["turns"]

            def rewind() -> None:
                live.send(json.dumps({"id": 2, "method": "rewind", "params": {"turn": turns}}))
                answer = json.loads(next(line for _, line in live.lines() if b'"id":2' in line))
                if "error" in answer:
                    raise ProbeFailed(f"solo: {answer['error']}")

            yield rewind
        return
    script = place.top / "nothing.json"
    script.write_text(json.dumps({"format": "recode-mock@v1", "steps": [{"text": "hi"}]}))
    argv = [place.arm.path, "dashboard", "--port", "0", "--project", str(place.project), "--mock", str(script)]
    server = subprocess.Popen(argv, cwd=place.project, env=place.env(model.port), stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)  # fmt: skip
    try:
        link = next((m for line in server.stdout if (m := re.search(r"(http://127\.0\.0\.1:\d+)\S*?#\S*?([A-Za-z0-9_-]{20,})", line))), None)
        if link is None:
            raise ProbeFailed("the dashboard of recode gave no link")
        headers = {"Authorization": f"Bearer {link[2]}", "Origin": link[1], "Content-Type": "application/json"}

        def undo() -> None:
            request = urllib.request.Request(f"{link[1]}/api/undo/apply", data=b"{}", headers=headers)
            with urllib.request.urlopen(request, timeout=60) as answer:
                answer.read()

        yield undo
    finally:
        server.terminate()
        try:
            server.wait(10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()
        server.stdout.close()


def going_back(run: Run) -> Result:
    """What it costs to be able to take a turn back, and to do it, on projects of three sizes.

    Three turns in a new home: the first look at the project, a turn that changes nothing, and one whose
    command changes 100 files. Then that last turn is taken back.
    """
    result = Result()
    change = f"for f in {CHANGED_GLOB}; do echo '{CHANGED_LINE}' >> \"$f\"; done"
    for files in run.scale.sizes:
        kept: dict[str, list[int]] = {RECODE: [], SOLO: []}

        def measure(arm: str, _: int) -> Row:
            with TimedModel(Script()) as model, run.shop.place(run.shop.arm(arm), files, warm=False) as place:
                first = place.cost(place.arm.once("Look."), model.port)
                again = place.cost(place.arm.once("Look again."), model.port)
                model.restart(Script([Say(calls=[call("execute_command", command=change)])]))
                changed = place.cost(place.arm.once("Change some files."), model.port)
                if _changed(place) != CHANGED_FILES:
                    raise ProbeFailed(f"the command of {arm} changed {_changed(place)} files, not {CHANGED_FILES}")
                row = {f"first_turn_ms@{files}": first["ms"], f"same_turn_ms@{files}": again["ms"],
                       f"changing_turn_ms@{files}": changed["ms"], f"turn_footprint_mib@{files}": again["footprint_peak_mib"]}  # fmt: skip
                with undoing(place, model) as undo:
                    started = time.perf_counter()
                    try:
                        undo()
                        row[f"undo_ms@{files}"] = (time.perf_counter() - started) * 1000
                    except (ProbeFailed, OSError) as error:  # a refusal is an answer; what is on disk decides
                        result.facts.setdefault("refused", {})[f"{arm}@{files}"] = str(error)[:200]
                back = CHANGED_FILES - _changed(place)
                kept[arm].append(back)
                if back != CHANGED_FILES:
                    row[f"undo_ms@{files}"] = None  # the time of half the work is no time to compare
                return row

        run.repeat(f"going_back {files}", [RECODE, SOLO], measure, max(run.scale.slow_repetitions, 1), result)
        result.facts[f"files_put_back_of_{CHANGED_FILES}@{files}"] = kept
    result.notes.append("`recode` keeps at most 1,500 files and 16 MiB of a project for undo, files over 512 KiB not at all. Solo keeps "
                        "every file up to 64 MiB. Above 1,500 files `recode` does less work here, and can take back less.")  # fmt: skip
    return result
