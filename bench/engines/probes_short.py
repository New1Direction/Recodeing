"""Probes of programs that start, do one thing and end: size, start, one turn, a streamed reply, syncs."""

from __future__ import annotations

import json
import shutil
import struct
import subprocess
import time
from collections.abc import Iterator, Sequence
from contextlib import contextmanager
from pathlib import Path

import bench
import mac
from arms import RECODE, SOLO, SPOKE, Place, ProbeFailed, Workshop, cost_figures, loop_latency
from runner import Result, Row, Run
from wire import Say, Script, TimedModel, call, encode

SYNC_COLUMNS = ("fsync", "f_fullfsync", "f_barrierfsync", "posix_spawn", "fork")
EDIT_START = "version = 0"


@contextmanager
def places(shop: Workshop, arms: Sequence[str], files: int = 100, warm: bool = True) -> Iterator[dict[str, Place]]:
    """One place for each arm, all of the same age, so that the wait for files to age is needed once."""
    made: dict[str, Place] = {}
    try:
        for name in arms:
            made[name] = Place(shop, shop.arm(name), files)
        time.sleep(loop_latency.AGE)
        if warm:
            for place in made.values():
                place.warm_up()
        yield made
    finally:
        for place in made.values():
            place.remove()


def size(run: Run) -> Result:
    """The program on disk, as built and without symbols, and what it loads."""
    result = Result()
    for name in (RECODE, SOLO):
        path = run.shop.engines[name]
        stripped = run.shop.top / f"{name}.stripped"
        shutil.copy(path, stripped)
        subprocess.run(["strip", str(stripped)], check=True, capture_output=True)
        loaded = subprocess.run(["otool", "-L", path], capture_output=True, text=True, check=True).stdout
        result.add(name, 0, {
            "as_built_mib": Path(path).stat().st_size / (1 << 20),
            "stripped_mib": stripped.stat().st_size / (1 << 20),
            "libraries": float(len(loaded.splitlines()) - 1),
        })  # fmt: skip
        stripped.unlink()
    result.orders.append([RECODE, SOLO])
    result.notes.append("Bytes on disk, the same every time: no interval is needed.")
    return result


def start(run: Run) -> Result:
    """`--version`: loading the program and nothing else. `floor` is /usr/bin/true, what any start costs here."""
    paths = {**run.shop.engines, "floor": "/usr/bin/true"}
    left: dict[str, list[float | None]] = {RECODE: [], SOLO: []}

    def once(arm: str) -> dict[str, float | None]:
        return cost_figures(bench.cost([paths[arm], "--version"], {"HOME": str(run.shop.top)}, "/"))

    def measure(arm: str, _: int) -> Row:
        warm = once(arm)
        row: Row = {"warm_ms": warm["ms"], "warm_minstructions": warm["own_minstructions"]}
        if arm != "floor":
            left[arm].append(mac.drop_from_cache(paths[arm]))
            cold = once(arm)
            row |= {"dropped_ms": cold["ms"], "dropped_pageins": cold["pageins"]}
            once(arm)  # back in the cache, so that the next warm start is one
        return row

    result = run.repeat("start", [RECODE, SOLO, "floor"], measure, run.scale.starts)
    result.facts["share_still_cached_after_dropping"] = {arm: max((v for v in seen if v is not None), default=None) for arm, seen in left.items()}
    result.notes.append("`dropped_ms` starts with the program's own pages read from the disk again. The system's libraries stay cached, "
                        "and the disk's own cache is not emptied, so it is not the start after a restart of the machine.")  # fmt: skip
    return result


def turn(run: Run) -> Result:
    """One question, one answer, no tool: from the start of the program to its end, in a home it knows."""
    arms = ["recode", "solo", "solo-padded", "recode-nowait", "solo-nowait"]
    with TimedModel(Script()) as model, places(run.shop, arms) as rooms:
        sizes = {}
        for name, place in rooms.items():
            model.restart()
            place.run(place.arm.once("How large is this request?"), model.port)
            sizes[name] = {"request_bytes": len(model.first_body), "tools": len(json.loads(model.first_body)["tools"])}

        def measure(arm: str, _: int) -> Row:
            model.restart()
            row = rooms[arm].cost(rooms[arm].arm.once("What is the answer?"), model.port)
            if len(model.exchanges) != 1:
                raise ProbeFailed(f"{arm} sent {len(model.exchanges)} requests for one question")
            return row

        result = run.repeat("turn", arms, measure)
        result.facts["git_ls_files"] = _git(rooms["solo"])
    result.versus = (("solo", "recode"), ("solo-padded", "recode"), ("solo-nowait", "recode-nowait"))
    result.facts["first_request"] = sizes
    result.notes.append("Solo runs git four times in a turn, to list the project's files before and after it. What git costs depends on "
                        "which git is found first, so that is recorded. `recode` walks the folders itself and starts nothing.")  # fmt: skip
    return result


def _git(place: Place) -> dict[str, float | str | None]:
    """The git that solo finds, and what one listing of the project costs with it."""
    found = shutil.which("git") or "none"
    cost = cost_figures(bench.cost([found, "ls-files", "-z", "--cached", "--others", "--exclude-standard"], place.env(1), str(place.project)))
    return {"path": found, "ms": cost["ms"], "cpu_ms": cost["cpu_ms"], "footprint_peak_mib": cost["footprint_peak_mib"]}


def first_turn(run: Run) -> Result:
    """The same in a home that is empty: with the making of databases, folders and a first snapshot."""

    def measure(arm: str, _: int) -> Row:
        with TimedModel(Script()) as model, run.shop.place(run.shop.arm(arm), warm=False) as place:
            found = place.cost(place.arm.once("What is the answer?"), model.port)
            return {name: found[name] for name in ("ms", "cpu_ms", "written_kib")}

    return run.repeat("first_turn", [RECODE, SOLO], measure, run.scale.slow_repetitions)


def stream(run: Run) -> Result:
    """What one piece of a reply costs: read, understood, checked, and with `--json` printed again.

    Pieces that come all at once are timed without events. Events are timed with pieces that come one by
    one, as from a model: `recode` ends a turn when more than 32 lines wait for its own writer, so in a burst
    only the lucky runs would be left to time. How often that happens is counted, for both engines.
    """
    scale = run.scale
    live = scale.pieces // 10
    whole = {
        "small": encode(Say("word")),
        "pieces": encode(Say("word " * scale.pieces, chunk=5)),
        "bulk": encode(Say('let x = "a\\nb"; // 1\n' * (scale.big_pieces * 100), chunk=2000)),
    }
    bulk_mb = len(whole["bulk"]) / 1e6
    result = Result()
    with TimedModel(Script()) as model, places(run.shop, [RECODE, SOLO]) as rooms:

        def costs(arm: str, say: Say, events: bool = False) -> dict[str, float | None]:
            model.restart(lambda _body, _number: say)
            return rooms[arm].cost(rooms[arm].arm.once("Write a lot.", events), model.port)

        def at_once(arm: str, _: int) -> Row:
            small, many, bulk = (costs(arm, Say(raw=whole[kind])) for kind in ("small", "pieces", "bulk"))
            return {
                "cpu_us_per_piece": (many["own_cpu_ms"] - small["own_cpu_ms"]) * 1000 / scale.pieces,
                "kinstructions_per_piece": (many["own_minstructions"] - small["own_minstructions"]) * 1000 / scale.pieces,
                "cpu_ms_per_mb": (bulk["own_cpu_ms"] - small["own_cpu_ms"]) / bulk_mb,
                "footprint_peak_mib": many["footprint_peak_mib"],
                "own_energy_mj": many["own_energy_mj"],
            }

        def one_by_one(arm: str, _: int) -> Row:
            small = costs(arm, Say("word", chunk=5, gap=0.0005), events=True)
            many = costs(arm, Say("word " * live, chunk=5, gap=0.0005), events=True)
            return {"cpu_us_per_live_piece_with_events": (many["own_cpu_ms"] - small["own_cpu_ms"]) * 1000 / live}

        half = max(1, scale.repetitions // 2)
        run.repeat("stream", [RECODE, SOLO], at_once, half, result)
        run.repeat("stream events", [RECODE, SOLO], one_by_one, half, result)
        tries, bursts = max(3, half), {}
        for name, place in rooms.items():
            ended_early, printed = 0, []
            for _ in range(tries):
                model.restart(lambda _body, _number: Say(raw=whole["pieces"]))
                try:
                    printed.append(place.run(place.arm.once("Write a lot.", events=True), model.port).encode().count(SPOKE[name]))
                except ProbeFailed as error:
                    if "could not keep up" not in str(error):
                        raise
                    ended_early += 1
            bursts[name] = {"runs": tries, "ended_early": ended_early, "events_printed": printed}
    result.facts |= {"pieces_at_once": scale.pieces, "pieces_one_by_one": live, "bulk_mb": round(bulk_mb, 2), "burst_with_events_to_a_file": bursts}
    result.notes.append("`recode` looks for credentials in the reply as it streams. Solo does not look at the model's own words.")
    result.notes.append("With JSON events, `recode` can end a turn with an error when many pieces come at once: at most 32 lines may wait for "
                        "its writer (crates/recode/src/line.rs, `QUEUED_LINES`). No model writes that fast, but a proxy that holds back a "
                        "reply and lets it go at once does. How often depends on the machine, so the count is no rate.")  # fmt: skip
    return result


def edit_call(arm_engine: str, version: int) -> dict:
    """The next edit of app.txt. `recode` wants to be told that this is not a rehearsal."""
    change = {"path": "app.txt", "old_text": f"version = {version}\n", "new_text": f"version = {version + 1}\n"}
    return call("patch", edits=[change], **({"dry_run": False} if arm_engine == RECODE else {}))


def syncs(run: Run) -> Result:
    """How often each engine makes the disk catch up, and starts a process. Counted, not timed."""
    times = 10
    result = Result()
    with places(run.shop, [RECODE, SOLO]) as rooms:
        for name, place in rooms.items():

            def steps(kind: str, engine: str = name) -> list[Say]:
                if kind == "turn":
                    return []
                if kind == "patch":
                    return [Say(calls=[call("read_file", path="app.txt")]), *(Say(calls=[edit_call(engine, n)]) for n in range(times))]
                made = {"read_file": lambda n: {"path": f"src/part{n:02d}/file{n:05d}.rs"}, "execute_command": lambda n: {"command": f"true {n}"}}
                return [Say(calls=[call(kind, **made[kind](n))]) for n in range(times)]

            counts = place.top / "counts"
            seen = {}
            for kind in ("turn", "read_file", "patch", "execute_command"):
                (place.project / "app.txt").write_text(f"{EDIT_START}\nname = demo\n")
                counts.write_bytes(bytes(8 * len(SYNC_COLUMNS)))
                with TimedModel(Script(steps(kind))) as model:
                    place.run(place.arm.once("Do it."), model.port, counts)
                seen[kind] = dict(zip(SYNC_COLUMNS, struct.unpack(f"{len(SYNC_COLUMNS)}Q", counts.read_bytes())))
            plain = seen["turn"]
            result.facts[name] = {"turn": plain} | {
                f"one_{kind}": {column: round((seen[kind][column] - plain[column]) / times, 1) for column in SYNC_COLUMNS}
                for kind in ("read_file", "patch", "execute_command")
            }  # fmt: skip
    result.notes.append("`one_...` is one step of a turn: the call, and the model request that carries its result.")
    return result
