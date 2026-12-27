"""Runs `recode` and `recode-solo` on the same real tasks with the same model. ENGINES.md is the protocol.

    python3 engines.py smoke --recode BIN --solo BIN                       # free: a scripted model
    python3 engines.py probe --recode BIN --solo BIN --model anthropic/... # 1 task for each engine
    python3 engines.py full  --recode BIN --solo BIN --model anthropic/... # the comparison

BIN are Linux builds of one commit. Paid modes read the provider's key from the environment
(ANTHROPIC_API_KEY for anthropic/...), say the most they can spend and wait for "yes". An interrupted
run goes on with the same command and `--run <name>`. Finished trials are never run again.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import paired
import prices
import trials
from compare_engines import show
from draw_tasks import TASKS_FILE
from tally import Usage
from trials import ENGINES, IMPORT_PATHS, MAX_TRIES

HERE = Path(__file__).resolve().parent
SMOKE_SCRIPT = HERE / "engines-smoke.json"
SMOKE_MODEL = "anthropic/claude-sonnet-5-6"
FORMAT = "recode-engines-plan@v1"
WRONG_USE = 2

# The same for both engines, and decided before the first run (ENGINES.md, "Settings").
EFFORT = "high"
CEILING_USD = 5.0
RUN_CEILING_USD = 400.0
MAX_OUTPUT = 32_000
MAX_STEPS = 200
# What either engine passes on to its commands by itself. Both get the names of both.
ENV_NAMES = (
    "ALL_PROXY CARGO_TARGET_DIR RUSTC_WRAPPER SCCACHE_DIR SCCACHE_CACHE_SIZE CARGO_BUILD_JOBS CARGO_HOME "
    "RUSTUP_HOME GOPATH GOROOT GOCACHE JAVA_HOME VIRTUAL_ENV NVM_DIR CC CXX"
).split()

GUESS_REQUESTS, GUESS_PROMPT, GUESS_GROWTH, GUESS_OUTPUT = 30, 7_000, 1_800, 500

STOP_AFTER_UNGRADED = 3  # tasks in a row: the provider, the account or the machine has a problem
POLL_SECONDS = 1.0
SETTLED_FIELDS = ("mode", "seed", "settings", "binaries", "environment", "pairs")


class WrongUse(Exception):
    """Something is missing or does not fit. Said before anything starts."""


# --- the plan ---------------------------------------------------------------------------------------


def settings_for(model: str, ceiling: float, scripted: bool = False) -> dict[str, Any]:
    """What both adapters are given, in the words in which they write it down for each trial."""
    return {
        "model": model,
        "effort": EFFORT,
        "max_cost_usd": ceiling,
        "max_output": MAX_OUTPUT,
        "max_steps": MAX_STEPS,
        "env_names": ENV_NAMES,
        "scripted": scripted,
    }


def ordered_pairs(tasks: list[dict[str, str]], seed: int) -> list[dict[str, Any]]:
    """The tasks in a drawn order, mixed over the datasets, and which engine is started first in each."""
    by_name = {task["name"]: task for task in tasks}
    drawn = sorted(
        by_name, key=lambda name: hashlib.sha256(f"{seed}/order:{name}".encode()).digest()
    )
    orders = paired.stats.orders(ENGINES, len(drawn), seed)
    return [{"task": by_name[name], "order": order} for name, order in zip(drawn, orders)]


def build_plan(args: argparse.Namespace, kept: dict[str, Any]) -> dict[str, Any]:
    tasks = kept["tasks"] if args.mode == "full" else [kept[args.mode]]
    return {
        "format": FORMAT,
        "mode": args.mode,
        "seed": kept["seed"],
        "settings": settings_for(args.model, args.max_usd, scripted=args.mode == "smoke"),
        "binaries": {engine: {"sha256": _sha256(path)} for engine, path in args.binaries.items()},
        "environment": args.environment,
        "source": _source(),
        "pairs": ordered_pairs(tasks, kept["seed"]),
    }


def _sha256(path: Path) -> str:
    try:
        return hashlib.sha256(path.read_bytes()).hexdigest()
    except OSError as error:
        raise WrongUse(f"cannot read the program: {error}") from error


def _source() -> dict[str, Any]:
    """The commit this folder is at. That the programs were built from it is for a person to know."""

    def git(*words: str) -> str | None:
        done = subprocess.run(["git", *words], cwd=HERE, capture_output=True, text=True)
        return done.stdout.strip() if done.returncode == 0 else None

    changed = git("status", "--porcelain", "--", ":/crates", ":/solo")
    return {
        "commit": git("rev-parse", "HEAD"),
        "changed": None if changed is None else bool(changed),
    }


# --- the run ----------------------------------------------------------------------------------------


@dataclass(frozen=True)
class Job:
    pair: int
    engines: tuple[str, ...]
    process: subprocess.Popen[bytes]


class Runner:
    def __init__(self, folder: Path, args: argparse.Namespace):
        self.folder, self.args = folder, args
        self.running: list[Job] = []
        self.starts: dict[int, int] = {}
        self.ungraded_in_a_row = 0

    def go(self) -> str | None:
        """Runs what is left. Gives the reason when it stops before the end."""
        run = trials.read_run(self.folder)
        queue = [pair for pair in range(len(run.plan["pairs"])) if run.open_arms(pair)]
        why = None
        while self.running or (queue and not why):
            while queue and not why and len(self.running) < self.args.pairs_at_once:
                run = trials.read_run(self.folder)
                if not self.fits(run, queue[0]):
                    if not self.running:
                        why = "the next task could pass the ceiling of the run: raise --max-run-usd to go on"
                    break
                self._start(run, queue.pop(0))
            for job in self._ended():
                run = trials.read_run(self.folder)
                why = self._note(run, job) or why
                if run.open_arms(job.pair) and self.starts[job.pair] < MAX_TRIES:
                    queue.append(job.pair)
            time.sleep(POLL_SECONDS if self.running else 0)
        return why

    def stop(self) -> None:
        """After an interrupt. Harbor got it too and takes its containers down."""
        for job in self.running:
            try:
                job.process.wait(timeout=120)
            except subprocess.TimeoutExpired:
                job.process.terminate()

    def fits(self, run: trials.Run, pair: int) -> bool:
        if run.plan["settings"]["scripted"]:
            return True
        # Those that run now are in the folder without a result, so they count at their ceiling there.
        needed = run.ceiling * len(run.open_arms(pair))
        return run.charged_usd + needed <= self.args.max_run_usd

    def _start(self, run: trials.Run, pair: int) -> None:
        engines, planned = run.open_arms(pair), run.plan["pairs"][pair]
        parent = self.folder / "pairs" / f"{pair:04d}"
        parent.mkdir(parents=True, exist_ok=True)
        folder = parent / f"try-{len(list(parent.glob('try-*'))) + 1}"
        folder.mkdir()
        job = self._job(run.plan, planned["task"], engines, folder)
        (folder / "job.json").write_text(json.dumps(job, indent=1))
        started = {"engines": engines, "beside": len(self.running), "at": _now()}
        (folder / "started.json").write_text(json.dumps(started))
        with open(folder / "harbor.log", "wb") as log:
            process = subprocess.Popen(
                [*harbor_command(), "run", "-c", str(folder / "job.json"), "--yes"],
                cwd=folder,
                env={**os.environ, "PYTHONPATH": _python_path()},
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
            )
        self.running.append(Job(pair, engines, process))
        self.starts[pair] = self.starts.get(pair, 0) + 1

    def _job(
        self, plan: dict[str, Any], task: dict[str, str], engines: tuple[str, ...], folder: Path
    ) -> dict[str, Any]:
        """One Harbor job: this task, and the engines side by side, so provider load hits both."""
        settings = plan["settings"]
        shared = {
            "reasoning_effort": settings["effort"],
            **{
                name: settings[name]
                for name in ("max_cost_usd", "max_output", "max_steps", "env_names")
            },
        }
        if settings["scripted"]:
            shared["scripted_model"] = str(SMOKE_SCRIPT)
        # Solo always writes its conversation down. `recode` does so when it is asked to.
        extra = {"recode": {"save": True}, "recode-solo": {}}
        where = plan["environment"]
        return {
            "job_name": "job",
            "jobs_dir": str(folder),
            "n_concurrent_trials": len(ENGINES),
            "quiet": True,
            "retry": {"max_retries": 0},
            "environment": {"import_path" if ":" in where else "type": where},
            # A task on this machine has a path, and Harbor wants no name beside one.
            "tasks": [{k: v for k, v in task.items() if k != "name" or "path" not in task}],
            "agents": [
                {
                    "import_path": IMPORT_PATHS[engine],
                    "model_name": settings["model"],
                    "kwargs": {
                        "binary": str(self.args.binaries[engine]),
                        **shared,
                        **extra[engine],
                    },
                }
                for engine in engines
            ],
        }

    def _ended(self) -> list[Job]:
        ended = [job for job in self.running if job.process.poll() is not None]
        self.running = [job for job in self.running if job not in ended]
        return ended

    def _note(self, run: trials.Run, job: Job) -> str | None:
        """Says what became of a task, but not who solved it: nobody looks before the end."""
        last = [one for one in run.tries if one.pair == job.pair][-1]
        words = []
        for engine in job.engines:
            trial = last.trials.get(engine)
            if trial is None:
                words.append(f"{engine} left no result (see harbor.log in pairs/{job.pair:04d})")
            elif trial.graded:
                words.append(f"{engine} graded")
            else:
                words.append(f"{engine} has no result ({trial.stop}: {(trial.error or '')[:200]})")
        done = sum(not run.open_arms(pair) for pair in range(len(run.plan["pairs"])))
        name = run.plan["pairs"][job.pair]["task"]["name"]
        spent = f"${run.charged_usd:.2f} so far"
        print(f"[{done}/{len(run.plan['pairs'])}] {name}: {', '.join(words)}; {spent}", flush=True)
        whole = all(engine in last.trials and last.trials[engine].graded for engine in job.engines)
        self.ungraded_in_a_row = 0 if whole else self.ungraded_in_a_row + 1
        if self.ungraded_in_a_row >= STOP_AFTER_UNGRADED:
            return f"{STOP_AFTER_UNGRADED} tasks in a row had no result: {'; '.join(words)}"
        return None


def harbor_command() -> list[str]:
    return shlex.split(os.environ.get("HARBOR", "harbor"))


def _python_path() -> str:
    before = os.environ.get("PYTHONPATH")
    return f"{HERE}{os.pathsep}{before}" if before else str(HERE)


def _now() -> str:
    return datetime.now(UTC).isoformat(timespec="seconds")


# --- money ------------------------------------------------------------------------------------------


def most_left_usd(run: trials.Run, run_ceiling: float) -> float:
    """The most that going on can spend: every try that is left at its ceiling, and never past the run's."""
    pairs = range(len(run.plan["pairs"]))
    left = sum(run.tries_left(pair, engine) for pair in pairs for engine in ENGINES)
    return min(left * run.ceiling, max(0.0, run_ceiling - run.charged_usd))


def ask() -> str:
    return input("Type yes to start: ")


def agreed(run: trials.Run, run_ceiling: float) -> bool:
    count = len(run.plan["pairs"])
    print(
        f"{run.plan['mode']}: {count} task(s) for each of 2 engines, with {run.plan['settings']['model']}."
    )
    print(f"Counted so far: ${run.charged_usd:.2f}. A trial stops at ${run.ceiling:.2f}.")
    print(f"The most this can spend now is ${most_left_usd(run, run_ceiling):.2f}, at list prices.")
    if run.plan["mode"] == "full":
        guess = 2 * count * expected_trial_usd(run.plan["settings"]["model"])
        print(
            f"A whole run may cost about ${guess:.2f}. That is a guess: a probe measures one trial."
        )
    try:
        return ask() == "yes"
    except EOFError:
        return False


def expected_trial_usd(model: str) -> float:
    """What one trial may cost before anybody measured one: a guess, spelled out in ENGINES.md.

    A conversation of GUESS_REQUESTS requests that starts with GUESS_PROMPT tokens and grows by
    GUESS_GROWTH each time. What was sent before is read from the provider's cache.
    """
    usages = [
        Usage(
            fresh=0,
            output=GUESS_OUTPUT,
            cache_read=GUESS_PROMPT + GUESS_GROWTH * (at - 1) if at else 0,
            cache_write=GUESS_GROWTH if at else GUESS_PROMPT,
        )
        for at in range(GUESS_REQUESTS)
    ]
    cost = prices.cost_usd(model, usages)
    if cost is None:
        raise WrongUse(f"{model} has no known price")
    return cost


def say_estimate(run: trials.Run, tasks: int) -> None:
    """What a whole run would cost if every trial cost what the probe's did."""
    known = [trial.cost for one in run.tries for trial in one.trials.values()]
    if not known or None in known:
        print("The cost of a trial is not known, so there is no estimate for a whole run.")
        return
    mean = sum(known) / len(known)
    print(
        f"By this probe a whole run costs 2 x {tasks} x ${mean:.2f} = ${2 * tasks * mean:.2f}. "
        "One task can be far from the mean of all."
    )


# --- the command ------------------------------------------------------------------------------------


def parse(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Compare recode and recode-solo on real tasks.")
    parser.add_argument("mode", choices=("smoke", "probe", "full"))
    parser.add_argument("--recode", type=Path, required=True, help="Linux build of recode")
    parser.add_argument("--solo", type=Path, required=True, help="Linux build of recode-solo")
    parser.add_argument("--model", help="anthropic/<model> or openai/<model>")
    parser.add_argument("--max-usd", type=float, default=CEILING_USD, help="ceiling of one trial")
    parser.add_argument("--max-run-usd", type=float, help="ceiling of the whole run")
    parser.add_argument("--pairs-at-once", type=int, default=1, help="tasks side by side")
    parser.add_argument("--run", help="name of the run; give it again to go on")
    parser.add_argument("--runs-dir", type=Path, default=HERE / "runs")
    parser.add_argument(
        "--environment", default="docker", help="Harbor's environment type, or its import path"
    )
    args = parser.parse_args(argv)
    args.binaries = {"recode": args.recode.resolve(), "recode-solo": args.solo.resolve()}
    if args.max_run_usd is None:
        args.max_run_usd = RUN_CEILING_USD if args.mode == "full" else len(ENGINES) * args.max_usd
    if args.mode == "smoke":
        args.model = SMOKE_MODEL
    return args


def check(args: argparse.Namespace) -> None:
    if shutil.which(harbor_command()[0]) is None:
        raise WrongUse("harbor not found: uv tool install 'harbor==0.28.0', or set HARBOR")
    if args.environment == "docker" and not _docker_runs():
        raise WrongUse("Docker is not running")
    if args.max_usd <= 0 or args.max_run_usd <= 0 or args.pairs_at_once < 1:
        raise WrongUse("ceilings and --pairs-at-once must be above 0")
    if args.mode == "smoke":
        return
    provider, _, model = (args.model or "").partition("/")
    if provider not in ("anthropic", "openai") or not model:
        raise WrongUse("--model is <provider>/<model> with the provider anthropic or openai")
    if prices.listed(args.model) is None:
        raise WrongUse(f"{args.model} has no known price, so no ceiling could be kept")
    key = f"{provider.upper()}_API_KEY"
    if not os.environ.get(key):
        raise WrongUse(f"set {key} first")


def _docker_runs() -> bool:
    if shutil.which("docker") is None:
        return False
    return subprocess.run(["docker", "info"], capture_output=True).returncode == 0


def open_run(folder: Path, plan: dict[str, Any]) -> trials.Run:
    """The run as it stands. One that was started otherwise is not gone on with."""
    if not (folder / "plan.json").exists():
        return trials.Run(plan, ())
    run = trials.read_run(folder)
    other = [name for name in SETTLED_FIELDS if run.plan[name] != plan[name]]
    if other:
        raise WrongUse(f"{folder.name} was started with other {', '.join(other)}: use a new --run")
    return run


def main(argv: list[str], kept: dict[str, Any] | None = None) -> int:
    args = parse(argv)
    kept = kept or json.loads(TASKS_FILE.read_text())
    folder = args.runs_dir / (args.run or f"{args.mode}-{datetime.now():%Y%m%d-%H%M%S}")
    try:
        check(args)
        run = open_run(folder, build_plan(args, kept))
    except WrongUse as wrong:
        print(f"engines: {wrong}", file=sys.stderr)
        return WRONG_USE
    if run.finished:
        print("Every trial of this run is finished.")
    else:
        if args.mode != "smoke" and not agreed(run, args.max_run_usd):
            print("Not started.")
            return 1
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "plan.json").write_text(json.dumps(run.plan, indent=1) + "\n")
        why = work(Runner(folder, args), folder)
        if why:
            print(f"Stopped: {why}.")
    return end(folder, len(kept["tasks"]))


def work(runner: Runner, folder: Path) -> str | None:
    try:
        return runner.go()
    except KeyboardInterrupt:
        runner.stop()
        return "interrupted"


def end(folder: Path, tasks: int) -> int:
    run = trials.read_run(folder)
    print(f"Run folder: {folder}")
    if run.plan["mode"] == "probe":
        say_estimate(run, tasks)
    show(folder)
    if not run.finished:
        print(f"Not finished. The same command with --run {folder.name} goes on.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
