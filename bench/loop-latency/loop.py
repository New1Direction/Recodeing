#!/usr/bin/env python3
"""Time and trace whole edit, build and test loops through the real `recode` binary.

The model is a `recode-mock@v1` script that answers at once, so what is left is Recodeing's own
time and the commands' own time. Nothing uses the network. Two or more binaries can be compared:
their runs are interleaved, so a slow moment of the machine falls on all of them.

    python3 loop.py --program before=/path/recode --program after=/path/recode
    python3 loop.py --program before=... --program after=... --trace

One iteration is four requests and five tool calls: a search and a read, a patch, a build
command and a test command. The build and the test do almost nothing on purpose.
"""

import argparse
import json
import re
import shutil
import statistics
import subprocess
import tempfile
import time
from collections import Counter
from pathlib import Path

FOLDERS = 60
# A command's report of changed files also hashes every file whose inode changed in the last two
# seconds. A real project is older than that, so each fresh copy waits before the clock starts.
AGE = 2.2
BUILD = "sh build.sh"
TEST = "sh test.sh"


def make_project(home: Path, files: int) -> Path:
    project = home / "project"
    for index in range(files):
        folder = project / "src" / f"part{index % FOLDERS:02d}"
        folder.mkdir(parents=True, exist_ok=True)
        lines = [f"fn item_{index}_{line}() -> u32 {{ {line} }}" for line in range(40)]
        (folder / f"file{index:05d}.rs").write_text("\n".join(lines) + "\n")
    (project / "app.txt").write_text("version = 0\nname = demo\n")
    (project / "build.sh").write_text("mkdir -p out && cp app.txt out/app.txt && echo built\n")
    (project / "test.sh").write_text("grep -q '^version = ' out/app.txt && echo ok\n")
    (project / ".gitignore").write_text("out/\n")
    git = ["git", "-C", str(project), "-c", "user.name=bench", "-c", "user.email=bench@example.invalid"]
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "add", "-A"], check=True)
    subprocess.run([*git, "commit", "-qm", "start"], check=True)
    return project


def make_script(path: Path, iterations: int) -> None:
    def call(name, **arguments):
        return {"name": name, "input": arguments}

    steps = []
    for index in range(iterations):
        edit = {"path": "app.txt", "old_text": f"version = {index}\n", "new_text": f"version = {index + 1}\n"}
        steps += [
            {"tool_calls": [call("search_code", pattern="item_77_7\\b", path="src"), call("read_file", path="app.txt")]},
            {"tool_calls": [call("patch", dry_run=False, edits=[edit])]},
            {"tool_calls": [call("execute_command", command=BUILD)]},
            {"tool_calls": [call("execute_command", command=TEST)]},
        ]
    steps.append({"text": "Done."})
    path.write_text(json.dumps({"format": "recode-mock@v1", "steps": steps}))


def run(program: str, template: Path, iterations: int, options, trace: Path | None = None) -> float:
    """One turn in a fresh copy of the project and a fresh home. Returns its wall time in seconds."""
    with tempfile.TemporaryDirectory(dir=options.work) as folder:
        home = Path(folder)
        shutil.copytree(template, home / "project", symlinks=True)
        make_script(home / "script.json", iterations)
        time.sleep(AGE)
        argv = [program, "--mock", str(home / "script.json"), "--gate", "workspace", "--booth", options.booth,
                "--max-requests", str(iterations * 4 + 1), "-p", "Run the loop"]
        if trace:
            argv = ["strace", "-f", "-qq", "-s", "0", "-o", str(trace), *argv]
        env = {"HOME": str(home), "RECODE_HOME": str(home / "recode-home"), "PATH": "/usr/local/bin:/usr/bin:/bin"}
        started = time.perf_counter()
        done = subprocess.run(argv, cwd=home / "project", env=env, capture_output=True, text=True, timeout=600)
        seconds = time.perf_counter() - started
        version = (home / "project" / "app.txt").read_text().splitlines()[0]
        if done.returncode != 0 or version != f"version = {iterations}":
            raise SystemExit(f"the loop did not finish ({version}):\n{done.stdout[-2000:]}\n{done.stderr[-2000:]}")
        return seconds


CALL = re.compile(r"^(\d+) +(?:<\.\.\. )?(\w+)(?: resumed>|\()")
NEW_TASK = re.compile(r"^(\d+) +(?:<\.\.\. )?(clone3?|v?fork)\b.*= (\d+)$")
START = re.compile(r"^(\d+) +(clone3?|v?fork)\((.*)$")


def count(trace: Path) -> tuple[Counter, Counter]:
    """System calls of Recodeing's own threads, and how it started its child processes."""
    own, calls, starts, flags = None, Counter(), Counter(), {}
    for line in trace.read_text(errors="replace").splitlines():
        match = CALL.match(line)
        if not match:
            continue
        pid = match[1]
        own = own or {pid}
        begun = START.match(line)
        if begun:
            flags[pid] = begun[3]
        ended = NEW_TASK.match(line)
        if ended and pid in own:
            if "CLONE_THREAD" in flags.get(pid, ""):
                own.add(ended[3])
            else:
                shared = "CLONE_VM" in flags.get(pid, "") or ended[2] == "vfork"
                starts["shares memory (posix_spawn, vfork)" if shared else "copies page tables (fork)"] += 1
        if pid in own and "resumed>" not in line.split("(", 1)[0]:
            calls[match[2]] += 1
    return calls, starts


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--files", type=int, default=3000)
    parser.add_argument("--iterations", type=int, default=10)
    parser.add_argument("--repeats", type=int, default=15)
    parser.add_argument("--booth", default="required", choices=["off", "auto", "required"])
    parser.add_argument("--trace", action="store_true", help="count system calls with strace instead of timing")
    parser.add_argument("--work", help="folder for the temporary projects")
    parser.add_argument("--json", type=Path, help="also write the raw numbers here")
    options = parser.parse_args()
    programs = dict(item.split("=", 1) for item in options.program)
    raw = {"files": options.files, "iterations": options.iterations, "booth": options.booth}
    with tempfile.TemporaryDirectory(dir=options.work) as folder:
        template = make_project(Path(folder), options.files)
        if options.trace:
            for name, program in programs.items():
                tables = []
                for iterations in (0, options.iterations):
                    trace = Path(folder) / f"{name}-{iterations}.trace"
                    run(program, template, iterations, options, trace)
                    tables.append(count(trace))
                (idle, _), (busy, starts) = tables
                per = {call: (busy[call] - idle[call]) / options.iterations for call in busy}
                raw[name] = {"per_iteration": per, "starts": starts}
                print(f"\n{name}: system calls of recode itself, per iteration")
                ranked = sorted(per.items(), key=lambda item: -item[1])
                for call, value in ranked[:16] + [item for item in ranked[16:] if item[0] == "fsync"]:
                    print(f"  {call:<18}{value:>10.1f}")
                print(f"  {'all':<18}{sum(per.values()):>10.1f}")
                print(f"  child processes in the whole run: {dict(starts)}")
        else:
            times = {name: {0: [], options.iterations: []} for name in programs}
            for repeat in range(options.repeats + 1):
                for iterations in (0, options.iterations):
                    for name, program in programs.items():
                        seconds = run(program, template, iterations, options)
                        if repeat:  # the first round only warms the page cache
                            times[name][iterations].append(seconds)
            for name, runs in times.items():
                start = statistics.median(runs[0])
                each = sorted((seconds - start) / options.iterations * 1000 for seconds in runs[options.iterations])
                raw[name] = {"start_ms": start * 1000, "iteration_ms": each}
                print(f"{name:<10} start {start * 1000:6.1f} ms   one iteration: median "
                      f"{statistics.median(each):6.2f} ms, range {each[0]:.2f} to {each[-1]:.2f}  (n={len(each)})")
    if options.json:
        options.json.write_text(json.dumps(raw, indent=1))


if __name__ == "__main__":
    main()
