"""Probes of engines that stay: first output, waiting, many turns, and a conversation of megabytes."""

from __future__ import annotations

import statistics
import time

import mac
from arms import RECODE, SOLO, Live, ProbeFailed, loop_latency
from probes_short import places
from runner import Result, Row, Run
from wire import Say, Script, TimedModel, call

BOTH = [RECODE, SOLO]
MB = 1_000_000
FITS_MB = 2  # solo counts a token for each 3 bytes of a conversation it opens, and shortens one that fills the window


def first_output(run: Run) -> Result:
    """How soon the first word of a reply is on the engine's stdout, and what a turn costs around the model.

    `launch_to_text_ms` starts with the program and `message_to_request_ms` with the person's message.
    `text_delay_ms` is from the model's first piece to the engine's first line with text.
    """
    later_turns = 5

    def words(_body: bytes, _number: int) -> Say:
        return Say("alpha beta gamma delta epsilon", chunk=6, gap=0.002)

    with TimedModel(words) as model, places(run.shop, BOTH) as rooms:

        def measure(arm: str, _: int) -> Row:
            model.restart()
            turns = []
            with Live(rooms[arm], model.port) as live:
                turns = [live.turn(f"message {n}") for n in range(1 + later_turns)]
                launched = live.started
            if len(model.exchanges) != len(turns) or any(turn.first_text is None for turn in turns):
                raise ProbeFailed(f"{arm}: {len(model.exchanges)} requests for {len(turns)} turns, or a turn without text")
            later = list(zip(turns, model.exchanges))[1:]
            return {
                "launch_to_text_ms": (turns[0].first_text - launched) * 1000,
                "message_to_request_ms": statistics.median((seen.complete - turn.sent) * 1000 for turn, seen in later),
                "text_delay_ms": statistics.median((turn.first_text - seen.first_sent) * 1000 for turn, seen in later),
                "reply_to_ready_ms": statistics.median((turn.ended - seen.replied) * 1000 for turn, seen in later),
            }

        result = run.repeat("first_output", BOTH, measure)
    result.notes.append("`recode` holds back the last word of the text so far, to look for credentials in it. Its first line of text can "
                        "therefore hold less than the first piece.")  # fmt: skip
    return result


def idle(run: Run) -> Result:
    """A session that has answered once and now waits for the person."""
    seconds = run.scale.idle_seconds
    with TimedModel(Script(last="ready")) as model, places(run.shop, BOTH) as rooms:

        def measure(arm: str, _: int) -> Row:
            with Live(rooms[arm], model.port) as live:
                live.turn("hello")
                time.sleep(run.scale.rest_seconds)  # what follows a turn is not waiting yet
                before = mac.usage(live.pid)
                time.sleep(seconds)
                after = mac.usage(live.pid)
                count = mac.threads(live.pid)
            if before is None or after is None:
                raise ProbeFailed(f"{arm} is gone while it should wait")
            used = after.since(before)
            return {
                "footprint_mib": after.footprint_kib / 1024,
                "rss_mib": after.rss_kib / 1024,
                "wakeups_per_s": used["wakeups"] / seconds,
                "cpu_ms_per_s": used["cpu_ms"] / seconds,
                "threads": float(count) if count else None,
            }

        return run.repeat("idle", BOTH, measure, run.scale.slow_repetitions)


def growth(run: Run) -> Result:
    """Memory and the time of a turn while one session goes on, with 2 KB more for the model each time."""
    marks = run.scale.turns

    def reply(_body: bytes, number: int) -> Say:
        return Say(f"some words {number:06d} " * 111)

    with TimedModel(reply) as model, places(run.shop, BOTH) as rooms:

        def measure(arm: str, _: int) -> Row:
            model.restart()
            row: Row = {}
            took: list[float] = []
            with Live(rooms[arm], model.port) as live:
                for number in range(1, marks[-1] + 1):
                    turn = live.turn(f"question {number}")
                    took.append((turn.ended - turn.sent) * 1000)
                    if number in marks:
                        now = mac.usage(live.pid)
                        if now is None:
                            raise ProbeFailed(f"{arm} is gone after turn {number}")
                        row |= {
                            f"footprint_mib@{number}": now.footprint_kib / 1024,
                            f"rss_mib@{number}": now.rss_kib / 1024,
                            f"ms_per_turn@{number}": statistics.median(took[-10:]),
                        }
            sizes = [seen.bytes for seen in model.exchanges]
            if len(sizes) != marks[-1] or sizes != sorted(sizes):
                raise ProbeFailed(f"{arm} shortened the conversation or lost a turn, so its memory cannot be compared")
            row["kib_per_turn"] = (row[f"footprint_mib@{marks[-1]}"] - row[f"footprint_mib@{marks[0]}"]) * 1024 / (marks[-1] - marks[0])
            return row

        result = run.repeat("growth", BOTH, measure, run.scale.slow_repetitions)
        result.facts["last_request_mb"] = round(model.exchanges[-1].bytes / MB, 2) if model.exchanges else None
    return result


def long_context(run: Run) -> Result:
    """One turn that reads file after file until each request carries megabytes, as `bench/loop-latency/growth.py`.
    Then a conversation that still fits the model's window, opened again by a new process."""
    steps, size = run.scale.long_steps, run.scale.long_file
    fitting = min(steps, FITS_MB * MB // size)
    targets = [mb for mb in (0.25, 0.5, 1, 2, 4) if mb * MB < steps * size]
    line = '    let value_{n} = compute(input_{n}, "some text here"); // a comment about step {n} and its result\n'

    with TimedModel(Script()) as model, places(run.shop, BOTH) as rooms:
        for place in rooms.values():
            (place.project / "long").mkdir()
            for step in range(steps):
                text = "".join(line.format(n=step * 1000 + n) for n in range(size // len(line) + 1))
                (place.project / "long" / f"f{step}.txt").write_text(text[:size])
        time.sleep(loop_latency.AGE)
        script = [Say(calls=[call("read_file", path=f"long/f{step}.txt", limit=2000)]) for step in range(steps)]

        def measure(arm: str, _: int) -> Row:
            model.restart(Script(script))
            before = model.cpu_ms()
            cost = rooms[arm].cost(rooms[arm].arm.once("Read them all."), model.port)
            served = model.cpu_ms() - before
            sizes = [seen.bytes for seen in model.exchanges]
            if len(sizes) != steps + 1 or sizes != sorted(sizes) or sizes[-1] < steps * size:
                raise ProbeFailed(f"{arm} sent {len(sizes)} requests, the last of {sizes[-1]} bytes: not the whole conversation")
            row: Row = {}
            for mb in targets:
                near = [ms for sent, ms in model.own_times() if abs(sent - mb * MB) <= max(0.15 * mb * MB, size)]
                row[f"ms_per_step@{mb}MB"] = statistics.median(near) if near else None
            row |= {"cpu_ms": cost["cpu_ms"], "footprint_peak_mib": cost["footprint_peak_mib"], "own_energy_mj": cost["own_energy_mj"],
                    "written_mib": cost["written_kib"] / 1024, "model_server_cpu_ms": served}  # fmt: skip
            model.restart(Script(script[:fitting]))
            rooms[arm].run(rooms[arm].arm.once("Read some of them."), model.port)
            again = rooms[arm].go_on("Go on.")
            model.restart(Script())
            row["open_again_ms"] = rooms[arm].cost(again, model.port)["ms"]
            if model.exchanges[0].bytes < fitting * size:
                raise ProbeFailed(f"{arm} went on with another or a shortened conversation")
            return row

        result = run.repeat("long_context", BOTH, measure, run.scale.slow_repetitions)
        result.facts |= {"megabytes": round(steps * size / MB, 2), "megabytes_opened_again": round(fitting * size / MB, 2)}
    result.notes.append("The scripted model says that each request was 100 tokens, and shortening is turned off in `recode`, so neither "
                        "engine shortens the conversation during the turn. With a real model both would, long before 4 MB.")  # fmt: skip
    return result
