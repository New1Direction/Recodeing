#!/usr/bin/env python3
"""What MCP servers cost a conversation, through real `recode` binaries.

    python3 bench.py --program before=/path/recode --program after=/path/recode
    python3 bench.py --program before=... --program after=... --cache --model claude-opus-5-6

Without `--cache` the model is a script that answers at once, so nothing uses the network. With it, a
real model reads eight files in one message. In the next it finds a held-back tool among 40 and calls
it. For each request of that second message, this prints the tokens read from and written to the prompt
cache. This uses your plan or your key.
"""

import argparse
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
END = [{"text": "Done."}]


class Home:
    """A home and a project. Lists that Recodeing saves in it are there for the next conversation."""

    def __init__(self, folder: Path, tools: int, delay: float) -> None:
        self.folder = folder
        for name in ("project", "recode/config"):
            (folder / name).mkdir(parents=True)
        self.servers = ["--mcp-server", "bench"] if tools else []
        server = {"command": sys.executable, "args": ["-I", str(HERE / "server.py"), str(tools), str(delay)]}
        (folder / "recode/config/settings.json").write_text(json.dumps({"mcp": {"servers": {"bench": server}}}))

    def run(self, program: str, model: list[str], prompt: str, env: dict | None = None, take: str | None = None) -> tuple[float, list[dict]]:
        argv = [program, *self.servers, *model, *(["--resume", take] if take else []), "--gate", "free", "--booth", "off", "--stream-json", "-p", prompt]
        env = env or {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": str(self.folder)}
        started = time.perf_counter()
        done = subprocess.run(argv, cwd=self.folder / "project", env={**env, "RECODE_HOME": str(self.folder / "recode")},
                              capture_output=True, text=True, timeout=600, stdin=subprocess.DEVNULL)
        seconds = time.perf_counter() - started
        if done.returncode != 0:
            raise SystemExit(f"{program} failed:\n{done.stdout[-1500:]}\n{done.stderr[-1500:]}")
        return seconds * 1000, [json.loads(line) for line in done.stdout.splitlines()]

    def scripted(self, program: str, steps: list[dict]) -> float:
        script = self.folder / "script.json"
        script.write_text(json.dumps({"format": "recode-mock@v1", "steps": steps}))
        return self.run(program, ["--mock", str(script)], "go")[0]


def times(programs: dict[str, str], repeats: int) -> None:
    call = [{"tool_calls": [{"name": "mcp__bench__shelf_00", "input": {"id": "7"}}]}] + END
    cases = [("no server", 0, 0.0, END)]
    for delay in (0.0, 1.0):
        cases += [(f"server that starts in {delay:g} s, not used", 4, delay, END), (f"server that starts in {delay:g} s, one call", 4, delay, call)]
    print("| Conversation | " + " | ".join(programs) + " |\n|---|" + "---:|" * len(programs))
    for label, tools, delay, steps in cases:
        with tempfile.TemporaryDirectory() as folder:
            homes = {name: Home(Path(folder, name), tools, delay) for name in programs}
            took: dict[str, list[float]] = {name: [] for name in programs}
            # The first conversation is not counted: it is the one that has to ask the server.
            for turn in range(repeats + 1):
                for name, program in programs.items():
                    took[name].append(homes[name].scripted(program, steps))
            cells = [f"{statistics.median(ms[1:]):,.0f} ms ({min(ms[1:]):,.0f} to {max(ms[1:]):,.0f})" for ms in took.values()]
        print(f"| {label} | " + " | ".join(cells) + " |", flush=True)


def cache(programs: dict[str, str], repeats: int, provider: str, model: str) -> None:
    import os

    print("| Program | Search: read, written | Call: read, written | Answer: read, written | Right answer |\n|---|---:|---:|---:|---|")
    for _ in range(repeats):
        for name, program in programs.items():
            with tempfile.TemporaryDirectory() as folder:
                home = Home(Path(folder, "home"), 40, 0.0)
                for part in range(8):
                    lines = [f"Entry {part}-{index}: box {index * 7 % 991} moved to aisle {index * 13 % 87}." for index in range(180)]
                    (home.folder / f"project/log{part}.txt").write_text("\n".join(lines) + "\n")
                flags, env = ["--provider", provider, "--model", model, "--effort", "low"], dict(os.environ)
                _, events = home.run(program, flags, "Print each of log0.txt to log7.txt with a command of its own, then say only OK.", env)
                prompt = "Look up record 12 on shelf 37 of the archive and tell me its state in one line."
                _, events = home.run(program, flags, prompt, env, events[0]["session_id"])
                used = [event["usage"] for event in events if event.get("subtype") == "meter"]
                cells = [f"{one['cache_read_input_tokens']:,}, {one['cache_creation_input_tokens']:,}" for one in used]
                print(f"| {name} | {' | '.join(cells)} | {'yes' if 'on loan' in events[-1]['result'] else 'no'} |", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--repeats", type=int, default=9)
    parser.add_argument("--cache", action="store_true", help="measure the prompt cache with a real model")
    parser.add_argument("--provider", default="claude-agent")
    parser.add_argument("--model")
    options = parser.parse_args()
    programs = dict(item.split("=", 1) for item in options.program)
    if options.cache:
        if not options.model:
            parser.error("--cache needs --model")
        cache(programs, options.repeats, options.provider, options.model)
    else:
        times(programs, options.repeats)


if __name__ == "__main__":
    main()
