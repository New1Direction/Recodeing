"""Probes that go on for minutes: killed at a drawn moment, and full load for as long as it takes to get warm."""

from __future__ import annotations

import random
import statistics
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor

import stats
from arms import Place, ProbeFailed
from probes_live import BOTH
from probes_short import EDIT_START, edit_call, places
from runner import Result, Row, Run
from wire import Say, TimedModel, call, outputs

TASK = "Append six lines, task 5512"
CARRY_ON = "Carry on, message 7421"  # words that no engine writes by itself
COMMANDS = 6
WORKERS = 4
LOOPS = 5
RESULTS_PER_LOOP = 5
NOMINAL_HEAT = 0


def _appending(body: bytes, _number: int) -> Say:
    if CARRY_ON.encode() in body:
        return Say("resumed 7421")
    done = outputs(body)
    if done < COMMANDS:
        return Say(calls=[call("execute_command", command=f"echo {done} >> log.txt; sleep 0.05")])
    return Say("finished")


def _start(place: Place, model: TimedModel) -> subprocess.Popen:
    process = subprocess.Popen(place.arm.once(TASK), cwd=place.project, env=place.env(model.port), stdin=subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)  # fmt: skip
    end = time.monotonic() + 20
    while not model.exchanges and time.monotonic() < end:
        time.sleep(0.0005)
    if not model.exchanges:
        process.kill()
        process.wait()
        raise ProbeFailed(f"{place.arm.name} sent no request in 20 s")
    return process


def recovery(run: Run) -> Result:
    """Killed with SIGKILL at a drawn moment of a turn that runs six commands, then opened again.

    Each engine is killed at the same share of its own working time, so that a slow one is not killed
    earlier in its work than a fast one. Asked afterwards: does that conversation open and answer; did a
    command run twice; does the conversation know of every command that ran.
    """
    kills = run.scale.kills
    moments = [random.Random(run.seed_for("recovery moments") + n).random() for n in range(kills)]
    working: dict[str, float] = {}
    seen: dict[str, dict[str, int]] = {arm: {"opened": 0, "repeated": 0, "forgotten": 0, "killed_at_work": 0} for arm in BOTH}
    with TimedModel(_appending) as model:
        for arm in BOTH:
            took = []
            for _ in range(3):
                with run.shop.place(run.shop.arm(arm), settle=False) as place:
                    model.restart()
                    process = _start(place, model)
                    began = time.perf_counter()
                    if process.wait(60) != 0:
                        raise ProbeFailed(f"{arm} failed without being killed")
                    took.append(time.perf_counter() - began)
            working[arm] = statistics.median(took)

        def measure(arm: str, repetition: int) -> Row:
            with run.shop.place(run.shop.arm(arm), settle=False) as place:
                model.restart()
                process = _start(place, model)
                time.sleep(moments[repetition] * working[arm])
                seen[arm]["killed_at_work"] += process.poll() is None
                process.kill()
                process.wait()
                time.sleep(0.1)  # a command that outlived the engine is done by then
                model.restart()
                opened, took = False, None
                try:
                    argv = place.go_on(CARRY_ON)
                    started = time.perf_counter()
                    said = place.run(argv, model.port)
                    took = (time.perf_counter() - started) * 1000
                    # The home holds an older conversation as well. Opening that one instead is not a success.
                    opened = "resumed 7421" in said and TASK.encode() in model.last_body
                    if not opened:
                        raise ProbeFailed("it opened, but not that conversation, or without an answer")
                except ProbeFailed as error:
                    result.facts.setdefault("why_not_opened", []).append(f"{arm}: {str(error)[:160]}")
                log = place.project / "log.txt"
                lines = log.read_text().split() if log.exists() else []
                seen[arm]["opened"] += opened
                seen[arm]["repeated"] += len(lines) != len(set(lines))
                known = model.last_body
                seen[arm]["forgotten"] += opened and any(f"echo {line} >> log.txt".encode() not in known for line in lines)
                return {"open_again_ms": took if opened else None}

        result = Result()
        run.repeat("recovery", BOTH, measure, kills, result)
    for arm in BOTH:
        counts = seen[arm]
        counts["kills"] = kills
        for bad, failures in (("not_opened", kills - counts["opened"]), ("repeated", counts["repeated"]), ("forgotten", counts["forgotten"])):
            counts[f"{bad}_at_most_percent"] = round(100 * stats.failure_bound(failures, kills), 1)
    result.facts |= seen | {"working_s": {arm: round(value, 3) for arm, value in working.items()}}
    result.notes.append("SIGKILL ends the program and not the machine: writes that were not synced survive it. What a power cut takes is "
                        "not measured here. Solo syncs less often (`syncs`), so it may lose more to one.")  # fmt: skip
    result.notes.append("`open_again_ms` of solo holds a turn more: it first goes on with the interrupted work by itself.")
    return result


# --- full load -------------------------------------------------------------------------------------


def _loop_answer(engine: str):  # noqa: ANN202 - a function of (body, number)
    """A search and a read, an edit, a build, a test, five times over. As `bench/loop-latency/loop.py`."""

    def answer(body: bytes, _number: int) -> Say:
        loop, at = divmod(outputs(body), RESULTS_PER_LOOP)
        if loop >= LOOPS:
            return Say("Done.")
        steps = {
            0: [call("search_code", pattern=rf"item_{loop}_7\b", path="src"), call("read_file", path="app.txt")],
            2: [edit_call(engine, loop)],
            3: [call("execute_command", command=f"sh build.sh {loop}")],
            4: [call("execute_command", command=f"sh test.sh {loop}")],
        }
        return Say(calls=steps[at])

    return answer


def per_bin(spans: list[tuple[float, float]], seconds: float, bins: int, worth: float) -> list[float]:
    """Work done in each bin, per minute. A run that crosses from one bin to the next counts for both by its share."""
    width = seconds / bins
    totals = [0.0] * bins
    for begin, end in spans:
        for at in range(bins):
            inside = min(end, (at + 1) * width) - max(begin, at * width)
            if inside > 0 and end > begin:
                totals[at] += worth * inside / (end - begin)
    return [total / width * 60 for total in totals]


def sustained(run: Run) -> Result:
    """Four workers per engine that never wait, one engine after the other with a pause to cool down."""
    seconds = run.scale.sustained_seconds
    bins = max(3, round(seconds / 60))
    result = Result()
    run.watch.heating = True

    def one(place: Place, model: TimedModel, began: float) -> list[tuple[float, float, float | None]]:
        done = []
        while (at := time.perf_counter() - began) < seconds:
            (place.project / "app.txt").write_text(f"{EDIT_START}\nname = demo\n")
            cost = place.cost(place.arm.once("Run the loop."), model.port)
            if not (place.project / "app.txt").read_text().startswith(f"version = {LOOPS}\n"):
                raise ProbeFailed(f"{place.arm.name} did not finish a loop")
            done.append((at, time.perf_counter() - began, cost["own_energy_mj"]))
        return done

    def measure(arm: str, _: int) -> Row:
        waited = time.monotonic()
        while time.monotonic() - waited < run.scale.cool_seconds or (run.watch.heat.level() or 0) > NOMINAL_HEAT:
            time.sleep(1)
            if time.monotonic() - waited > run.scale.cool_seconds + 600:
                raise ProbeFailed("the machine did not cool down in ten minutes more")
        heat = [0] * bins
        with TimedModel(_loop_answer(arm)) as model, places(run.shop, [arm]) as rooms:
            more = [Place(run.shop, run.shop.arm(arm), 100) for _ in range(WORKERS - 1)]
            try:
                for place in more:
                    place.warm_up()
                before, began = model.cpu_ms(), time.perf_counter()
                with ThreadPoolExecutor(WORKERS) as pool:
                    jobs = [pool.submit(one, place, model, began) for place in (rooms[arm], *more)]
                    while not all(job.done() for job in jobs):
                        at = min(bins - 1, int((time.perf_counter() - began) / seconds * bins))
                        heat[at] = max(heat[at], run.watch.heat.level() or 0)
                        time.sleep(0.2)
                    runs = [span for job in jobs for span in job.result()]
                served = (model.cpu_ms() - before) / 1000 / (time.perf_counter() - began)
            finally:
                for place in more:
                    place.remove()
        rate = per_bin([(begin, end) for begin, end, _ in runs], seconds, bins, LOOPS)
        energy = [mj for _, _, mj in runs if mj is not None]
        result.facts[arm] = {"loops_per_minute": [round(value, 1) for value in rate], "thermal_level": heat, "model_server_share": round(served, 3)}
        return {
            "loops_per_minute": statistics.mean(rate),
            "minutes_per_1000_loops": 1000 / statistics.mean(rate),
            "last_over_first": rate[-1] / rate[0],
            "own_mj_per_loop": sum(energy) / len(energy) / LOOPS if energy else None,
        }

    run.repeat("sustained", BOTH, measure, 1, result)
    result.facts["seconds_per_engine"], result.facts["workers"] = seconds, WORKERS
    result.notes.append("One long run of each engine: a description, not a test. An engine that waits more for the disk heats the machine less.")
    return result
