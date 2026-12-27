"""How each engine is started, and the throwaway home and project it runs in.

An arm is one engine with one set of options. The two that matter are `recode` and `solo`, both as they
ship. The others change one thing, to find out how much of a difference that one thing makes:

| Arm | What is different |
| --- | --- |
| `solo-padded` | Its instructions are filled up until its requests are as large as `recode`'s |
| `recode-open`, `solo-open` | Commands run without the sandbox |
| `recode-quiet` | No report of the files a command changed: solo has no such report |
| `recode-plain`, `solo-plain` | A file is synced with `fsync` where `F_FULLFSYNC` was asked for |
| `recode-nowait`, `solo-nowait` | Neither waits for the disk at all |

Commands and environments start from the classes in `solo/bench/bench.py`. Every process gets a home of
its own, a made-up key, and the address of the scripted model. None sees the real home.
"""

from __future__ import annotations

import json
import os
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field, replace
from pathlib import Path

import mac
from wire import ROOT

sys.path.insert(0, str(ROOT / "bench" / "loop-latency"))
import bench  # noqa: E402  solo/bench/bench.py; wire.py put its folder on the path
import loop as loop_latency  # noqa: E402

HERE = Path(__file__).resolve().parent
RECODE, SOLO = "recode", "solo"
STEP_LIMIT = 5000
ENDED = {RECODE: b'"subtype":"idle"', SOLO: b'"event":"idle"'}
SPOKE = {RECODE: b'"type":"text_delta"', SOLO: b'"event":"text",'}
OPENED = b'"id":1'


class ProbeFailed(RuntimeError):
    """An engine did not do what a probe asked of it, so there is nothing to compare."""


@dataclass(frozen=True)
class Arm:
    name: str
    engine: str
    path: str = ""
    booth: bool = True
    padded: bool = False
    report_changes: bool = True
    syncs: str | None = None  # see syncs.c: "plain" or "none"

    def program(self) -> bench.Program:
        """The class of `solo/bench/bench.py` that knows this engine's command line."""
        program = bench.Recode() if self.engine == RECODE else bench.Solo()
        program.path = self.path
        return program

    def options(self) -> list[str]:
        booth = {RECODE: ["--booth", "required" if self.booth else "off"], SOLO: [] if self.booth else ["--booth", "off"]}
        steps = {RECODE: [], SOLO: ["--set", f"max_rounds={STEP_LIMIT}"]}
        return booth[self.engine] + steps[self.engine]

    def once(self, text: str, events: bool = False) -> list[str]:
        """One task and an end. With `events`, each piece of the reply is a line of JSON on stdout."""
        lines = {RECODE: ["--stream-json", "--partial-messages"], SOLO: ["--json"]}
        return [*self.program().once(text), *self.options(), *(lines[self.engine] if events else [])]


ARMS = {
    arm.name: arm
    for arm in (
        Arm("recode", RECODE),
        Arm("solo", SOLO),
        Arm("solo-padded", SOLO, padded=True),
        Arm("recode-open", RECODE, booth=False),
        Arm("solo-open", SOLO, booth=False),
        Arm("recode-quiet", RECODE, report_changes=False),
        Arm("recode-plain", RECODE, syncs="plain"),
        Arm("solo-plain", SOLO, syncs="plain"),
        Arm("recode-nowait", RECODE, syncs="none"),
        Arm("solo-nowait", SOLO, syncs="none"),
    )
}


@dataclass
class Workshop:
    """What all probes share: the folder everything happens in, the small tools, the engines."""

    top: Path
    engines: dict[str, str]
    padding: int = 0
    templates: dict[int, Path] = field(default_factory=dict)

    @classmethod
    def open(cls, top: Path, recode: str, solo: str) -> Workshop:
        """Compile the tools and take private copies of the engines.

        A copy, because the installed file may be replaced or be running while this measures, and
        because `mac.drop_from_cache` must never touch a file that somebody uses.
        """
        compiler = os.environ.get("CC", "cc")
        bench.RUN = str(top / "run")
        subprocess.run([compiler, "-O2", "-o", bench.RUN, str(ROOT / "solo/bench/run.c")], check=True)
        library = [compiler, "-O2", "-dynamiclib", "-o", str(top / "syncs.dylib"), str(HERE / "syncs.c")]
        subprocess.run(library, check=True)
        engines = {}
        for name, source in ((RECODE, recode), (SOLO, solo)):
            (top / "bin").mkdir(exist_ok=True)
            engines[name] = str(top / "bin" / ("recode" if name == RECODE else "recode-solo"))
            shutil.copy(source, engines[name])
            for _ in range(3):  # the system looks a new program over on its first start
                subprocess.run([engines[name], "--version"], env={"HOME": str(top)}, check=True, capture_output=True)
        return cls(top, engines)

    def arm(self, name: str) -> Arm:
        return replace(ARMS[name], path=self.engines[ARMS[name].engine])

    def template(self, files: int) -> Path:
        """A git project of so many small source files, made once by `bench/loop-latency/loop.py`."""
        if files not in self.templates:
            home = self.top / f"template-{files}"
            home.mkdir()
            # A commit of thousands of files makes git pack them in the background, minutes later and in
            # the middle of a measurement. So that is off, and done here in the foreground instead.
            off = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "gc.auto", "GIT_CONFIG_VALUE_0": "0"}
            os.environ.update(off)
            try:
                project = loop_latency.make_project(home, files)
            finally:
                for name in off:
                    del os.environ[name]
            for command in (["config", "gc.auto", "0"], ["config", "maintenance.auto", "false"], ["repack", "-adq"]):
                subprocess.run(["git", "-C", str(project), *command], check=True)
            self.templates[files] = project
        return self.templates[files]

    @contextmanager
    def place(self, arm: Arm, files: int = 100, warm: bool = True, settle: bool = True) -> Iterator[Place]:
        """A project and a home. Warm: the engine has finished one conversation there, so that making its
        database, its folders and its first snapshot is not counted for one engine and not the other."""
        place = Place(self, arm, files)
        try:
            if settle:
                # Both engines look closer at a file whose times are newer than two seconds.
                time.sleep(loop_latency.AGE)
            if warm:
                place.warm_up()
            yield place
        finally:
            place.remove()


class Place:
    def __init__(self, shop: Workshop, arm: Arm, files: int) -> None:
        self.shop, self.arm = shop, arm
        self.top = Path(tempfile.mkdtemp(prefix="place-", dir=shop.top))
        self.home, self.project = self.top / "home", self.top / "project"
        self.home.mkdir()
        # -c: the copy shares its blocks with the template, so 10,000 files cost no disk space.
        subprocess.run(["cp", "-Rc", str(shop.template(files)), str(self.project)],
                       check=True, capture_output=True)  # fmt: skip
        self._settings()

    def _settings(self) -> None:
        """Only limits that a long run would hit, and nothing that reaches the network."""
        config = self.home / "recode" / "config"
        (config / "solo").mkdir(parents=True)
        booth = {"report_shell_changes": self.arm.report_changes}
        rust = {"limits": {"max_steps": STEP_LIMIT}, "bounce": {"enabled": False}, "ui": {"check_updates": False}, "booth": booth}
        (config / "settings.json").write_text(json.dumps(rust))
        (config / "solo" / "solo.json").write_text(json.dumps({"max_in_flight": 4096}))
        if self.arm.padded:
            words = "Plain words that ask for nothing. " * (self.shop.padding // 34 + 1)
            (config / "solo" / "AGENTS.md").write_text(words[: self.shop.padding])

    def env(self, port: int, counts: Path | None = None) -> dict[str, str]:
        env = {**self.arm.program().env(str(self.home), port), "RECODE_PRESS_AUTOSTART": "0"}
        if self.arm.syncs or counts:
            env["DYLD_INSERT_LIBRARIES"] = str(self.shop.top / "syncs.dylib")
            env["ENGINES_SYNC"] = self.arm.syncs or "full"
        if counts:
            env["ENGINES_COUNTS"] = str(counts)
        return env

    def warm_up(self) -> None:
        from wire import Script, TimedModel

        with TimedModel(Script(last="ready")) as model:
            self.run(self.arm.once("warm up"), model.port)

    def run(self, argv: list[str], port: int, counts: Path | None = None) -> str:
        """Run it without measuring, and return what it printed. Any failure ends the probe.

        It prints to a file, so that no reader of this program can slow it down.
        """
        with tempfile.TemporaryFile(dir=self.top) as said:
            done = subprocess.run(argv, env=self.env(port, counts), cwd=self.project, stdin=subprocess.DEVNULL,
                                  stdout=said, stderr=subprocess.PIPE, timeout=600, check=False)  # fmt: skip
            if done.returncode != 0:
                raise ProbeFailed(f"{self.arm.name} ended with {done.returncode}: {done.stderr.decode(errors='replace').strip()[-400:]}")
            said.seek(0)
            return said.read().decode(errors="replace")

    def cost(self, argv: list[str], port: int) -> dict[str, float | None]:
        """Run it through `solo/bench/run.c` and return what it took."""
        found = bench.cost(argv, self.env(port), str(self.project))
        if found["exit"] != 0:
            raise ProbeFailed(f"{self.arm.name} ended with {found['exit']}")
        return cost_figures(found)

    def newest_session(self) -> str:
        """The id of the conversation written to last. Asked of the files for solo: its `--continue` compares
        whole seconds, and takes any of the conversations of the last one."""
        if self.arm.engine == RECODE:
            listed = subprocess.run([self.arm.path, "--list-takes"], env=self.env(1), capture_output=True, text=True, check=True).stdout
            found = next((word for word in listed.split() if word.startswith("tk_")), None)
        else:
            journals = (self.home / "recode/data/solo/sessions").glob("*/journal.jsonl")
            newest = max(journals, key=lambda path: path.stat().st_mtime_ns, default=None)
            found = newest.parent.name if newest else None
        if found is None:
            raise ProbeFailed(f"{self.arm.name} has saved no conversation")
        return found

    def go_on(self, text: str) -> list[str]:
        """The command that opens the newest conversation again and sends it a message."""
        if self.arm.engine == SOLO:
            return [self.arm.path, "--resume", self.newest_session(), "-x", text]
        return [*self.arm.once(text), "--resume", self.newest_session()]

    def remove(self) -> None:
        shutil.rmtree(self.top, ignore_errors=True)


def cost_figures(found: dict[str, float]) -> dict[str, float | None]:
    """The figures of `run.c` under the names used here, with energy only where it can be believed.

    `own_...` and the footprint are of the engine's process alone. An engine that hands work to other
    programs would look cheap by them, as solo does with git, so the CPU time of those is given beside.
    """
    own = found.get("own_cpu_ms")
    energy = found["energy_nj"] / 1e6 if "energy_nj" in found else None
    instructions = found.get("instructions")
    return {
        "ms": found["ms"],
        "cpu_ms": found["cpu_ms"],
        "own_cpu_ms": own,
        "children_cpu_ms": max(0.0, found["cpu_ms"] - own) if own is not None else None,
        "own_minstructions": instructions / 1e6 if instructions else None,
        "p_core_share": found["p_instructions"] / instructions if instructions else None,
        "own_energy_mj": mac.believable_energy(energy, own),
        "footprint_peak_mib": found["footprint_peak_kib"] / 1024 if "footprint_peak_kib" in found else None,
        "rss_peak_mib": found["peak_kib"] / 1024,
        "written_kib": found["written_bytes"] / 1024 if "written_bytes" in found else None,
        "pageins": found.get("pageins"),
    }


@dataclass(frozen=True)
class Turn:
    """One turn of a live session, by `time.perf_counter()`."""

    sent: float
    first_text: float | None
    ended: float


class Live:
    """An engine that stays and is sent one turn after another, as an editor or a terminal would.

    `recode` says nothing before its first message, so there is no moment at which both are known to be
    ready. What is comparable is the time from `started` to the first text of the first turn.
    """

    def __init__(self, place: Place, port: int, sessions: int = 1) -> None:
        self.arm = place.arm
        program = self.arm.program()
        argv = program.serve()
        if self.arm.engine == RECODE:
            argv += ["--partial-messages", *self.arm.options()]
        self.started = time.perf_counter()
        self.process = subprocess.Popen(argv, cwd=place.project, env=place.env(port), stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, bufsize=0)  # fmt: skip
        self._rest = b""
        self.ids: list[str] = []
        if self.arm.engine == SOLO:
            self._open_sessions(json.loads(program.open_line(str(place.project))), sessions)

    @property
    def pid(self) -> int:
        return self.process.pid

    def _open_sessions(self, request: dict, sessions: int) -> None:
        request["params"]["settings"] |= {"booth": self.arm.booth, "max_rounds": STEP_LIMIT}
        for _ in range(sessions):
            self.send(json.dumps(request))
            answer = json.loads(next(line for _, line in self.lines() if OPENED in line))
            if "error" in answer:
                raise ProbeFailed(f"solo opened no session: {answer['error']}")
            self.ids.append(answer["result"]["session"])

    def send(self, line: str) -> None:
        self.process.stdin.write(line.encode() + b"\n")

    def lines(self, timeout: float = 60) -> Iterator[tuple[float, bytes]]:
        """Each line it prints, with the moment the read that brought it returned."""
        handle = self.process.stdout.fileno()
        while True:
            while b"\n" in self._rest:
                line, self._rest = self._rest.split(b"\n", 1)
                yield time.perf_counter(), line
            if not select.select([handle], [], [], timeout)[0]:
                raise ProbeFailed(f"{self.arm.name} said nothing for {timeout:.0f} s")
            got = os.read(handle, 1 << 20)
            if not got:
                raise ProbeFailed(f"{self.arm.name} ended early with {self.process.wait()}")
            self._rest += got

    def turn(self, text: str) -> Turn:
        sent, first = time.perf_counter(), None
        self.send(self.arm.program().turn_line(text))
        for at, line in self.lines():
            if first is None and SPOKE[self.arm.engine] in line:
                first = at
            if ENDED[self.arm.engine] in line:
                return Turn(sent, first, at)
        raise ProbeFailed("unreachable: lines() raises at the end")

    def close(self) -> None:
        self.process.kill()
        self.process.wait()
        for pipe in (self.process.stdin, self.process.stdout):
            pipe.close()

    def __enter__(self) -> Live:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


def version(path: str) -> str:
    done = subprocess.run([path, "--version"], env={"HOME": "/nonexistent"}, capture_output=True, text=True, check=True)
    found = re.search(r"\d+\.\d+\.\d+\S*", done.stdout)
    return found[0] if found else "unknown"
