"""Many agents at once: active, idle and simulated; one process for all of them, and a process for each.

What the names mean, as the figures of one are easily quoted for another:

| Label | What it is |
| --- | --- |
| active | Each agent asks the model, reads a file, asks again and ends. The model thinks 50 ms each time, and answers nobody before all have asked, so that all are there at once |
| idle | Each agent has had one turn and waits for a person. No work, only memory and wake-ups |
| simulated | No agent at all: bare connections that send the same number of requests. The most this harness can serve |

All active agents talk to a scripted model. With a real one they wait far longer and use the same memory.
"""

from __future__ import annotations

import asyncio
import json
import subprocess
import threading
import time
from collections.abc import Callable, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field

import mac
from arms import RECODE, SOLO, Live, Place, ProbeFailed
from quiet import NORMAL_PRESSURE
from runner import Result, Row, Run
from wire import PATH, Say, TimedModel, call, outputs

THINK_S = 0.05
# Left for the system and the person's own programs. The guard acts long before macOS would.
KEEP_FREE_MIB = 3000.0
SWAP_GROWTH_MIB = 64.0
ROOM_FOR_ERROR = 1.3  # on the memory a larger crowd is expected to need
RECODE_IN_ONE_PROCESS = 4  # crates/recode-agent/src/worktree.rs: `max_parallel`
SERVER_BOUND = 0.5

ONE_EACH = "one process each"
MODES = ("recode, one process each", "solo, one process each", "solo, one process", "solo, one swarm", "recode, one process")
VERSUS = (
    ("solo, one process each", "recode, one process each"),
    ("solo, one process", "recode, one process each"),
    ("solo, one process", "recode, one process"),
)


class Stopped(ProbeFailed):
    """The guard ended it."""


@dataclass
class Guard:
    """Watches memory while a crowd runs, and ends the crowd before the machine is short of it."""

    pids: Callable[[], Sequence[int]]
    stop: Callable[[], None]
    peak_kib: float = 0.0
    why: str | None = None
    _done: threading.Event = field(default_factory=threading.Event)

    def __enter__(self) -> Guard:
        self._swap = mac.swap_used_mib() or 0.0
        self._thread = threading.Thread(target=self._watch, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._done.set()
        self._thread.join()

    def _watch(self) -> None:
        while not self._done.is_set():
            self.peak_kib = max(self.peak_kib, mac.footprint_kib(self.pids()))
            if why := trouble(mac.pressure_level(), mac.available_mib(), (mac.swap_used_mib() or 0.0) - self._swap):
                self.why = why
                self.stop()
                return
            self._done.wait(0.025)


def trouble(pressure: int | None, available: float | None, swapped: float) -> str | None:
    """Why a crowd has to end now, if it has to. A machine that cannot be read is trouble too."""
    if pressure is None or available is None:
        return "memory pressure could not be read"
    if pressure != NORMAL_PRESSURE:
        return f"memory pressure reached level {pressure}"
    if available < KEEP_FREE_MIB:
        return f"only {available:.0f} MiB were left"
    if swapped > SWAP_GROWTH_MIB:
        return f"the system swapped out {swapped:.0f} MiB"
    return None


def too_many(count: int, processes: int, each_mib: float | None, available: float | None, running: int, most: int | None) -> str | None:
    """Why a crowd of this size must not be started, judged by what the one before it needed."""
    if available is None or most is None:
        return "the free memory or the process limit could not be read"
    if processes > 1 and running + processes * 2 > most * 0.8:
        return f"{processes} more processes would come too near the limit of {most}"
    if each_mib is not None and (need := count * each_mib * ROOM_FOR_ERROR) > available - KEEP_FREE_MIB:
        return f"it would need about {need:.0f} MiB of the {available:.0f} there are"
    return None


def _answer(body: bytes, _number: int) -> Say:
    if outputs(body) == 0:
        return Say(calls=[call("read_file", path="app.txt")], delay=THINK_S)
    return Say("done", delay=THINK_S)


def _running() -> int:
    """How many processes this person has now."""
    return len(subprocess.run(["ps", "-xo", "pid="], capture_output=True, text=True, check=False).stdout.split())


def _active_processes(place: Place, argvs: list[list[str]], port: int, fine: tuple[int, ...]) -> tuple[float, Guard]:
    """Start all of them, wait for all of them."""
    env, started, running = place.env(port), time.perf_counter(), []

    def stop() -> None:
        for one in list(running):
            one.kill()

    with Guard(lambda: [one.pid for one in list(running) if one.returncode is None], stop) as guard:
        try:
            for argv in argvs:
                if guard.why is None:
                    running.append(subprocess.Popen(argv, cwd=place.project, env=env, stdin=subprocess.DEVNULL,
                                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))  # fmt: skip
            codes = [one.wait(300) for one in running]
        finally:
            stop()
            for one in running:
                one.wait()
    if guard.why:
        raise Stopped(guard.why)
    if bad := [code for code in codes if code not in fine]:
        raise ProbeFailed(f"{len(bad)} of {len(codes)} processes failed, the first with {bad[0]}")
    return time.perf_counter() - started, guard


def _active_sessions(place: Place, count: int, port: int) -> tuple[float, Guard]:
    """One `recode-solo serve` with so many sessions, each with a journal that is synced as in `-x`."""
    with Live(place, port, sessions=0) as live:
        with Guard(lambda: [live.pid], live.process.kill) as guard:
            opening = json.loads(live.arm.program().open_line(str(place.project)))
            # From a thread of its own: neither side may wait for the other to empty a full pipe.
            threading.Thread(target=lambda: [live.send(json.dumps(opening)) for _ in range(count)], daemon=True).start()
            try:
                ids, waiting = [], count
                for _, line in live.lines(120):
                    if b'"id":1,' in line:
                        ids.append(json.loads(line)["result"]["session"])
                    if len(ids) == count:
                        break
                sends = [json.dumps({"id": 2, "method": "turn.send", "params": {"session": one, "text": "look"}}) for one in ids]
                threading.Thread(target=lambda: [live.send(line) for line in sends], daemon=True).start()
                for _, line in live.lines(120):
                    waiting -= b'"event":"idle"' in line
                    if waiting == 0:
                        break
            except (ProbeFailed, KeyError) as error:
                raise Stopped(guard.why) if guard.why else ProbeFailed(f"solo with {count} sessions: {error}") from error
        return time.perf_counter() - live.started, guard


def _active(run: Run, mode: str, count: int) -> Row:
    engine = RECODE if mode.startswith(RECODE) else SOLO
    with TimedModel(_answer) as model, run.shop.place(run.shop.arm(engine), settle=run.scale.settle_crowds) as place:
        model.wait_for(count)
        served = model.cpu_ms()
        if mode.endswith(ONE_EACH):
            took, guard = _active_processes(place, [place.arm.once("look")] * count, model.port, (0,))
        elif mode == "solo, one process":
            took, guard = _active_sessions(place, count, model.port)
        elif mode == "solo, one swarm":
            spec = {"task": "look", "agents": count, "checks": ["true"], "settings": {"provider": "openai", "model": "gpt-6-luna"},
                    "budget": {"max_requests": 9999}}  # fmt: skip
            (place.top / "spec.json").write_text(json.dumps(spec))
            # A swarm in which nobody changed anything has no winner, and says so with 1.
            took, guard = _active_processes(place, [[place.arm.path, "swarm", str(place.top / "spec.json")]], model.port, (0, 1))
        else:
            argv = [part for part in place.arm.once("look") if part not in ("-x", "look")]
            took, guard = _active_processes(place, [argv + ["--worktree-task=look"] * count], model.port, (0,))
        if len(model.exchanges) != 2 * count:
            raise ProbeFailed(f"{mode}: {len(model.exchanges)} requests from {count} agents, not {2 * count}")
        if model.peak < count:
            raise ProbeFailed(f"{mode}: only {model.peak} of {count} agents waited for the model at the same time")
        return {
            f"active_s@{count}": took,
            f"active_footprint_mib@{count}": guard.peak_kib / 1024,
            f"active_mib_per_agent@{count}": guard.peak_kib / 1024 / count,
            f"model_server_share@{count}": (model.cpu_ms() - served) / 1000 / took,
        }


def _idle(run: Run, mode: str, count: int) -> Row:
    engine = RECODE if mode.startswith(RECODE) else SOLO
    shared = mode == "solo, one process"
    seconds = max(1.0, run.scale.idle_seconds / 4)
    lives: list[Live] = []
    with TimedModel(lambda _body, _number: Say("ready")) as model, run.shop.place(run.shop.arm(engine), settle=run.scale.settle_crowds) as place:

        def stop() -> None:
            for one in list(lives):
                one.process.kill()

        try:
            with Guard(lambda: [one.pid for one in list(lives)], stop) as guard:
                try:
                    if shared:
                        lives.append(Live(place, model.port, sessions=count))
                        for one in lives[0].ids:
                            lives[0].send(json.dumps({"id": 2, "method": "turn.send", "params": {"session": one, "text": "hello"}}))
                            next(line for _, line in lives[0].lines() if b'"event":"idle"' in line)
                    else:

                        def begin(_: int) -> None:
                            if guard.why is None:
                                live = Live(place, model.port)
                                lives.append(live)
                                live.turn("hello")

                        with ThreadPoolExecutor(8) as pool:
                            list(pool.map(begin, range(count)))
                    time.sleep(run.scale.rest_seconds)
                except (ProbeFailed, OSError) as error:
                    raise Stopped(guard.why) if guard.why else error
            if guard.why:
                raise Stopped(guard.why)
            before = [mac.usage(one.pid) for one in lives]
            time.sleep(seconds)
            after = [mac.usage(one.pid) for one in lives]
            if None in before or None in after:
                raise ProbeFailed(f"{mode}: a waiting process is gone")
            footprint = sum(one.footprint_kib for one in after) / 1024
            return {
                f"idle_footprint_mib@{count}": footprint,
                f"idle_mib_per_agent@{count}": footprint / count,
                f"idle_rss_mib@{count}": sum(one.rss_kib for one in after) / 1024,
                f"idle_wakeups_per_s@{count}": sum(b.wakeups - a.wakeups for a, b in zip(before, after)) / seconds,
            }
        finally:
            for one in lives:
                one.close()


async def _client(port: int) -> None:
    reader, writer = await asyncio.open_connection("127.0.0.1", port, limit=1 << 20)
    for body in (b'{"input":[]}', b'{"input":[{"type": "function_call_output"}]}'):
        writer.write(b"POST %s HTTP/1.1\r\nHost: x\r\nContent-Length: %d\r\n\r\n" % (PATH.encode(), len(body)) + body)
        await reader.readuntil(b"\r\n0\r\n\r\n")
    writer.close()


def _simulated(count: int) -> float:
    async def everybody() -> None:
        await asyncio.gather(*(_client(model.port) for _ in range(count)))

    with TimedModel(_answer) as model:
        started = time.perf_counter()
        asyncio.run(everybody())
        return time.perf_counter() - started


def crowd(run: Run) -> Result:
    """Crowds of growing size, until all sizes are done or the guard says stop."""
    result = Result(versus=VERSUS)
    kinds = (("active", _active, MODES), ("idle", _idle, MODES[:3]))
    simulated = {}
    for count in run.scale.crowds:
        simulated[count] = round(_simulated(count), 3)
    for kind, probe, modes in kinds:
        each: dict[str, float] = {}
        ended: dict[str, str] = {}
        for count in run.scale.crowds:
            going = []
            for mode in modes:
                processes = count if mode.endswith(ONE_EACH) else 1
                why = ended.get(mode)
                if mode == "recode, one process" and count > RECODE_IN_ONE_PROCESS:
                    why = f"not supported: at most {RECODE_IN_ONE_PROCESS} tasks run at a time in one process"
                elif why is None:
                    why = too_many(count, processes, each.get(mode), mac.available_mib(), _running(), mac.sysctl("kern.maxprocperuid"))
                if why:
                    result.unsupported[f"{kind}, {mode}, {count}"] = why
                else:
                    going.append(mode)
            if not going:
                continue

            def measure(mode: str, _: int) -> Row:
                if mode in ended:
                    raise Stopped(ended[mode])
                try:
                    return probe(run, mode, count)
                except Stopped as error:
                    ended[mode] = result.unsupported[f"{kind}, {mode}, {count}"] = f"stopped by the guard: {error}"
                    raise

            run.repeat(f"{kind} {count}", going, measure, run.scale.slow_repetitions, result)
            for mode in going:
                seen = [v for v in result.samples.get(f"{kind}_mib_per_agent@{count}", {}).get(mode, []) if v is not None]
                if seen:
                    each[mode] = max(seen)
    shares = {k: v for k, v in result.samples.items() if k.startswith("model_server_share")}
    result.facts["simulated_s"] = simulated
    result.facts["model_server_was_the_limit"] = sorted(
        f"{mode} at {metric.split('@')[1]}" for metric, by in shares.items() for mode, seen in by.items()
        if max((v for v in seen if v is not None), default=0) > SERVER_BOUND
    )  # fmt: skip
    result.notes += [
        "`solo, one swarm` does not sync its members' journals and copies no project here, so it is not durable as the others are. "
        "It is shown and not compared.",
        "`recode, one process` is `--worktree-task`. It also adds, commits and removes a git worktree for each task.",
        "All processes of a crowd share one home and one project. The processes of `recode` therefore share one database and wait "
        "for each other's writes; those of solo have a journal each and share the lock of the snapshots.",
        "Solo's limit of 64 requests at once is raised to 4,096 in its settings. `recode` has no such limit between processes.",
    ]
    return result
