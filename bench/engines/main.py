"""Compares the two engines of this repository on this machine. Start it with `run.sh`; read PROTOCOL.md first."""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import os
import platform
import random
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

import crowd
import endpoints
import facts
import mac
import probes_live
import probes_load
import probes_short
import probes_tools
import quiet
import report
import runner
from arms import RECODE, SOLO, ProbeFailed, Workshop, version
from wire import ROOT, Script, TimedModel

SCHEMA = "recode-engines-bench@v1"
RESULTS = Path(__file__).resolve().parent / "results"
FREE_GIB = 3
# The order they run in. What heats the machine comes last.
PROBES = {
    "size": probes_short.size, "start": probes_short.start, "turn": probes_short.turn, "first_turn": probes_short.first_turn,
    "stream": probes_short.stream, "syncs": probes_short.syncs, "first_output": probes_live.first_output, "idle": probes_live.idle,
    "tools": probes_tools.tools, "commands": probes_tools.commands, "edit": probes_tools.edit, "going_back": probes_tools.going_back,
    "growth": probes_live.growth, "long_context": probes_live.long_context, "recovery": probes_load.recovery, "crowd": crowd.crowd,
    "sustained": probes_load.sustained,
}  # fmt: skip


def options(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="bench/engines/run.sh", description=__doc__)
    scale = parser.add_mutually_exclusive_group()
    scale.add_argument("--quick", action="store_true", help="prove that every probe works, in about two minutes; never a result (the default)")
    scale.add_argument("--full", action="store_true", help="a run that can support a claim, if the machine is quiet; one to two hours, estimated")
    parser.add_argument("--only", metavar="PROBE[,PROBE]", help="of: " + ", ".join(PROBES))
    parser.add_argument("--seed", type=int, help="of the orders, the kill moments and the intervals; drawn and recorded if not given")
    parser.add_argument("--recode", default=str(ROOT / "target/release/recode"), help="the Rust engine (default: this checkout's release build)")
    parser.add_argument("--solo", default=str(ROOT / "solo/build/recode-solo"), help="the C++ engine (default: this checkout's build)")
    parser.add_argument("--out", type=Path, default=RESULTS, help="the folder for the result (default: bench/engines/results)")
    parser.add_argument("--agree", nargs="+", type=Path, metavar="JSON", help="run nothing; say whether these runs agree within 2%%")
    chosen = parser.parse_args(argv)
    chosen.only = chosen.only.split(",") if chosen.only else list(PROBES)
    if unknown := [name for name in chosen.only if name not in PROBES]:
        parser.error(f"there is no probe {', '.join(unknown)}; there are {', '.join(PROBES)}")
    for name, file in ((RECODE, chosen.recode), (SOLO, chosen.solo)):
        if not chosen.agree and not os.access(file, os.X_OK):
            parser.error(f"{file} is not there. Build it, or name another with --{name}")
    return chosen


def engine(file: str) -> dict[str, str | int]:
    """What was measured, without the path: it can hold the owner's name."""
    return {"version": version(file), "bytes": Path(file).stat().st_size, "sha256": hashlib.sha256(Path(file).read_bytes()).hexdigest()}


def commit() -> str:
    def git(*what: str) -> str:
        return subprocess.run(["git", "-C", str(ROOT), *what], capture_output=True, text=True, check=False).stdout.strip()

    return (git("rev-parse", "HEAD") or "unknown") + (" with changes" if git("status", "--porcelain") else "")


def padding(shop: Workshop) -> int:
    """How many bytes solo's instructions need more for its first request to be as large as `recode`'s."""
    sizes = {}
    for name in (RECODE, SOLO):
        with TimedModel(Script()) as model, shop.place(shop.arm(name), settle=False) as place:
            place.run(place.arm.once("hello"), model.port)
            sizes[name] = model.exchanges[0].bytes
    if sizes[RECODE] < sizes[SOLO]:
        raise ProbeFailed("solo's request is the larger one now, so the arm solo-padded makes no sense any more")
    return sizes[RECODE] - sizes[SOLO]


def labelled(watch: quiet.Watch, scale: runner.Scale) -> tuple[str, dict]:
    reasons = dict(watch.reasons)
    if scale.name != "full":
        reasons = {f"--{scale.name} has too few repetitions for any claim": 1, **reasons}
    return ("exploratory" if reasons else "quiet"), {"reasons": reasons, "looks": watch.looks}


def hardware_warning(model: str | None) -> str | None:
    if model in quiet.TARGET_MODELS:
        return None
    return (f"Measured on {model}, which is not the MacBook Air the project aims at ({', '.join(quiet.TARGET_MODELS)}). That one has no fan. "
            "Nothing here says how either engine does on it under load that lasts.")  # fmt: skip


def measure(chosen: argparse.Namespace, top: Path) -> dict:
    scale = runner.FULL if chosen.full else runner.QUICK
    seed = chosen.seed if chosen.seed is not None else random.SystemRandom().randrange(1 << 31)
    started, clock = datetime.now(timezone.utc), time.monotonic()
    watch = quiet.Watch()
    watch.full("before", seconds=0.5 if scale.name == "quick" else 5.0)
    if watch.reasons:
        print("exploratory: " + "; ".join(watch.reasons), file=sys.stderr)
    shop = Workshop.open(top, chosen.recode, chosen.solo)
    shop.padding = padding(shop)
    run = runner.Run(shop, scale, seed, watch)
    probes = {}
    for name in (name for name in PROBES if name in chosen.only):
        probes[name] = {**runner.run_probe(run, name, PROBES[name]), "not_even": facts.for_probe(name)}
    watch.heating = False
    label, seen = labelled(watch, scale)
    engines, model = {RECODE: engine(chosen.recode), SOLO: engine(chosen.solo)}, mac.machine()
    default = Path(chosen.recode).resolve() == (ROOT / "target/release/recode").resolve()
    return {
        "schema": SCHEMA, "started": started.isoformat(timespec="seconds"), "seconds": round(time.monotonic() - clock, 1), "label": label,
        "machine": model, "hardware_warning": hardware_warning(model["model"]), "python": platform.python_version(), "commit": commit(),
        "engines": engines, "padding_bytes": shop.padding, "seed": seed, "scale": dataclasses.asdict(scale), "quiet": seen,
        "builds_differ": None if default else "`recode` is not this checkout's build: the two engines may not be of the same commit.",
        "decision": endpoints.decide(probes, seed, label == "quiet"), "probes": probes,
    }  # fmt: skip


def save(document: dict, folder: Path) -> Path:
    """Both files under a name of their own. An earlier result is never written over."""
    folder.mkdir(parents=True, exist_ok=True)
    name = f"{document['started'][:10]}-{(document['machine']['model'] or 'unknown').replace(',', '-')}"
    number, file = 1, folder / f"{name}.json"
    while file.exists():
        number += 1
        file = folder / f"{name}-{number}.json"
    file.write_text(json.dumps(document, indent=1) + "\n")
    file.with_suffix(".md").write_text(report.markdown(document))
    return file


def main(argv: list[str]) -> int:
    chosen = options(argv)
    if chosen.agree:
        print(report.agreement([json.loads(file.read_text()) for file in chosen.agree]))
        return 0
    if sys.platform != "darwin" or platform.machine() != "arm64":
        print("this harness reads macOS counters on Apple silicon; elsewhere use solo/bench/bench.py", file=sys.stderr)
        return 2
    where = os.environ.get("BENCH_DIR", "/var/tmp")
    if (free := shutil.disk_usage(where).free / (1 << 30)) < FREE_GIB:
        print(f"only {free:.1f} GiB are free in {where}; {FREE_GIB} are needed", file=sys.stderr)
        return 2
    # So that a run that is told to stop still ends its engines and removes its folder.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(128 + signal.SIGTERM))
    top = Path(tempfile.mkdtemp(prefix="recode-engines-", dir=where))
    try:
        document = measure(chosen, top)
    finally:
        shutil.rmtree(top, ignore_errors=True)
    file = save(document, chosen.out)
    print(f"{document['label']}; {document['decision']['answer']}\n{file}\n{file.with_suffix('.md')}")
    return 1 if any(probe["error"] for probe in document["probes"].values()) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
