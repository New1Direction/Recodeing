#!/usr/bin/env python3
"""Runs every task twice, once per arm, and records what it cost.

    python3 run.py --program BIN --model claude-opus-5-6 --out DIR

The arms are one Recodeing program with its built-in riffs off and on. `same_when_off.py` shows
that with them off it sends what the program before riffs sent; `--baseline BIN` runs that older
program instead. Both arms get the same words, files, model, effort, permission mode and an empty
home of their own. The two runs of a pair happen at the same time, so load on
the machine or the service touches both. A finished trial is never repeated: run the same
command again to go on after a stop. Work folders hold nothing that says which arm made them.

As root on Linux each run gets its own view of the disk and of the running programs: it sees its
own folder as /srv, an empty /tmp, and neither this repository (which holds the graders) nor other
runs. Elsewhere runs share these, which `trials.jsonl` records as `"private": false`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from suite import TASKS  # noqa: E402

ARMS = ("baseline", "riffs")
# Never handed to a run: a picture key would make the arms differ by more than the riffs.
HIDDEN = ("GEMINI_API_KEY", "GOOGLE_API_KEY", "AXE_PATH")
LOCK = threading.Lock()
REPOSITORY = Path(__file__).resolve().parents[2]
# Arguments: the run's folder, the program, the browser or "", how many folders to hide, those
# folders, then the command. The shell stays as the first process, so it collects the others.
PRIVATE = """set -e
folder=$1; program=$2; browser=$3; hide=$4; shift 4
mount --bind "$folder" /srv
mount --bind "$program" /srv/bin/recode
if [ -n "$browser" ]; then mount --bind "$browser" /srv/bin/browser; fi
while [ "$hide" -gt 0 ]; do mount --bind /srv/empty "$1"; shift; hide=$((hide - 1)); done
mount --bind /srv/tmp /var/tmp
mount --bind /srv/tmp /tmp
cd /srv/project
set +e
"$@"
exit $?
"""
UNSHARE = ["unshare", "--mount", "--pid", "--fork", "--kill-child", "--mount-proc"]


def can_be_private() -> bool:
    if sys.platform != "linux" or os.geteuid() != 0:
        return False
    test = [*UNSHARE, "sh", "-c", "mount --bind /srv /srv"]
    return subprocess.run(test, capture_output=True, check=False).returncode == 0


def folder(out: Path, arm: str, task: str, repeat: int, model: str) -> Path:
    """A name that is stable but does not show the arm."""
    code = hashlib.sha256(f"{model}|{task}|{repeat}|{arm}".encode()).hexdigest()[:10]
    return out / "work" / code


def prepare(root: Path, files: dict[str, str]) -> None:
    shutil.rmtree(root, ignore_errors=True)
    (root / "project").mkdir(parents=True)
    (root / "home").mkdir()
    for name, text in files.items():
        path = root / "project" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    git = ["git", "-c", "user.name=eval", "-c", "user.email=eval@example.invalid", "-c", "commit.gpgsign=false"]
    for command in (["init", "-q", "-b", "main"], ["add", "-A"], ["commit", "-q", "--allow-empty", "-m", "Start"]):
        subprocess.run([*git, *command], cwd=root / "project", check=True, capture_output=True)


def read_stream(path: Path) -> dict:
    """Tokens, time and tool calls, from the program's own event stream."""
    out: dict = {"usage": None, "duration_ms": None, "requests": None, "finished": False, "tools": {}, "final": ""}
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "assistant":
            for block in event["message"]["content"]:
                if block["type"] == "tool_use":
                    name = block["name"]
                    if name == "use_riff_tool":
                        name = f"riff:{(block.get('input') or {}).get('tool')}"
                    out["tools"][name] = out["tools"].get(name, 0) + 1
        elif event.get("type") == "result":
            out.update(usage=event.get("usage"), duration_ms=event.get("duration_ms"), requests=event.get("num_turns"))
            out.update(finished=event.get("subtype") == "success", final=(event.get("result") or "")[:4000])
    return out


def read_traces(home: Path) -> dict:
    """What the riff trace says: which riffs fitted, what was loaded, what helpers used."""
    out: dict = {"matched": [], "loaded": [], "bytes": 0, "helper_usage": []}
    for path in sorted((home / "recode" / "data" / "riff-traces").glob("*.jsonl")):
        for line in path.read_text(encoding="utf-8").splitlines():
            event = json.loads(line)
            if event["event"] == "matched":
                out["matched"].append(event["riff"])
            elif event["event"] == "loaded":
                out["loaded"].append(event["part"])
                out["bytes"] += event["bytes"]
            elif event["event"] == "helper":
                out["helper_usage"].append(event.get("usage"))
    return out


# These run only when a person types the name, so with riffs on their name comes first.
TYPED = ("research", "autoresearch")


def trial(args: argparse.Namespace, task, arm: str, repeat: int) -> None:
    root = folder(args.out, arm, task.id, repeat, args.model)
    prepare(root, task.files)
    binary, switch = args.program, []
    if arm == "baseline":
        binary, switch = (args.baseline, []) if args.baseline else (args.program, ["--builtin-riffs", "off"])
    typed = arm == "riffs" and task.domain in TYPED
    prompt = f"/{task.domain} {task.prompt}" if typed else task.prompt
    seen = Path("/srv") if args.private else root
    command = ["/srv/bin/recode" if args.private else str(binary), *switch, "--provider", args.provider, "--model", args.model, "--effort", args.effort,
               "--gate", "workspace", "--booth", "off", "--stream-json", "-p", prompt]
    env = {k: v for k, v in os.environ.items() if k not in HIDDEN}
    env.update(HOME=str(seen / "home"), RECODE_HOME=str(seen / "home" / "recode"))
    if args.private:
        for name in ("bin", "empty", "tmp"):
            (root / name).mkdir()
        (root / "tmp").chmod(0o1777)
        browser = env.get("RECODE_CHROME_BIN", "")
        for name in ("recode", "browser"):
            (root / "bin" / name).touch()
        if browser:
            env["RECODE_CHROME_BIN"] = "/srv/bin/browser"
        hidden = [str(path) for path in args.hide if path.is_dir()]
        command = [*UNSHARE, "sh", "-c", PRIVATE, "run", str(root), str(binary), browser, str(len(hidden)), *hidden, *command]
    started = time.time()
    timed_out = False
    with open(root / "stream.jsonl", "wb") as stream, open(root / "errors.txt", "wb") as errors:
        child = subprocess.Popen(command, cwd=root / "project", env=env, stdout=stream, stderr=errors,
                                 stdin=subprocess.DEVNULL, start_new_session=True)
        try:
            child.wait(task.timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
        # Servers the run left behind end with it. `unshare` takes its whole family along.
        try:
            os.killpg(child.pid, signal.SIGKILL if args.private else signal.SIGTERM)
        except ProcessLookupError:
            pass
        child.wait(20)
    shutil.rmtree(root / "tmp", ignore_errors=True)
    record = {
        "task": task.id, "domain": task.domain, "arm": arm, "repeat": repeat, "model": args.model,
        "effort": args.effort, "wall_s": round(time.time() - started, 2), "exit": child.returncode,
        "timed_out": timed_out, "private": args.private, "folder": root.name, "started": int(started), "typed": typed,
        **read_stream(root / "stream.jsonl"), "riffs": read_traces(root / "home"),
    }
    with LOCK, open(args.out / "trials.jsonl", "a", encoding="utf-8") as log:
        log.write(json.dumps(record) + "\n")
    print(f"{task.id:28} {arm:9} r{repeat} {record['wall_s']:7.1f}s out={(record['usage'] or {}).get('output_tokens')} "
          f"{'TIMEOUT' if timed_out else '' if record['finished'] else 'NOT FINISHED'}", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, help="an older program for the baseline arm")
    parser.add_argument("--provider", default="claude-agent")
    parser.add_argument("--model", default="claude-opus-5-6")
    parser.add_argument("--effort", default="medium")
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--pairs", type=int, default=3, help="pairs that run at the same time")
    parser.add_argument("--tasks", nargs="*", help="task ids or domains; all when absent")
    parser.add_argument("--hide", type=Path, action="append", default=[REPOSITORY], help="one more folder a run must not see")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out = args.out.resolve()
    args.program = args.program.resolve()
    args.baseline = args.baseline and args.baseline.resolve()
    args.private = can_be_private()
    args.out.mkdir(parents=True, exist_ok=True)
    log = args.out / "trials.jsonl"
    done = {(t["model"], t["task"], t["repeat"], t["arm"]) for t in map(json.loads, log.read_text().splitlines())} if log.exists() else set()
    chosen = [t for t in TASKS if not args.tasks or t.id in args.tasks or t.domain in args.tasks]
    # Each domain is spread over the whole run, so that tasks that draw pictures do not all run at once.
    size = Counter(t.domain for t in chosen)
    nth: Counter = Counter()
    place = {}
    for task in chosen:
        nth[task.domain] += 1
        place[task.id] = (nth[task.domain] - 0.5) / size[task.domain]
    chosen.sort(key=lambda t: (place[t.id], t.id))

    def pair(item) -> None:
        task, repeat = item
        with ThreadPoolExecutor(2) as both:
            for work in [both.submit(trial, args, task, arm, repeat) for arm in ARMS if (args.model, task.id, repeat, arm) not in done]:
                work.result()

    with ThreadPoolExecutor(args.pairs) as pool:
        for work in [pool.submit(pair, (task, repeat)) for repeat in range(args.repeats) for task in chosen]:
            work.result()


if __name__ == "__main__":
    main()
