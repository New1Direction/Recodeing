#!/usr/bin/env python3
"""Time what Recodeing itself adds to each model request while one conversation grows.

A server on this machine plays the model. It answers at once, and each answer asks for one more file
to be read, so every request carries all the files before it. The time from the end of an answer
to the start of the next request is Recodeing's own: running the tool, saving, checking and sending.

    python3 growth.py --program before=/path/recode --program after=/path/recode
"""

import argparse
import asyncio
import json
import os
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

GROUPS = 8
LINE = '    let value_{n} = compute(input_{n}, "some text here"); // a comment about step {n}\n'


def reply(step: int, last: bool, tool: str = "read_file") -> bytes:
    if last:
        block = {"type": "text", "text": ""}
        delta = {"type": "text_delta", "text": "done"}
    else:
        block = {"type": "tool_use", "id": f"toolu_{step:06d}", "name": tool, "input": {}}
        delta = {"type": "input_json_delta", "partial_json": json.dumps({"path": f"f{step}.txt"})}
    message = {"id": f"m{step}", "type": "message", "role": "assistant", "model": "bench", "content": []}
    message |= {"stop_reason": None, "usage": {"input_tokens": 10, "output_tokens": 1}}
    stop = {"stop_reason": "end_turn" if last else "tool_use"}
    events = [
        {"type": "message_start", "message": message},
        {"type": "content_block_start", "index": 0, "content_block": block},
        {"type": "content_block_delta", "index": 0, "delta": delta},
        {"type": "content_block_stop", "index": 0},
        {"type": "message_delta", "delta": stop, "usage": {"output_tokens": 5}},
        {"type": "message_stop"},
    ]
    return b"".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n".encode() for e in events)


async def run(program: str, steps: int, size: int, opencode: bool = False) -> dict:
    """One conversation. Returns the size of each request, the wait before it, and the CPU time."""
    with tempfile.TemporaryDirectory(prefix="recode-growth-") as folder:
        home, project = Path(folder, "home"), Path(folder, "project")
        (home / "recode" / "config").mkdir(parents=True)
        project.mkdir()
        for step in range(steps):
            text = "".join(LINE.format(n=step * 1000 + line) for line in range(size // 70 + 1))
            (project / f"f{step}.txt").write_text(text[:size])
        settings = {"limits": {"max_steps": steps + 5}, "bounce": {"enabled": False}}
        (home / "recode" / "config" / "settings.json").write_text(json.dumps(settings))
        waits: list[tuple[int, float]] = []
        answered = None
        count = 0
        missing = []

        async def serve(reader, writer):
            nonlocal answered, count
            try:
                while True:
                    head = await reader.readuntil(b"\r\n\r\n")
                    arrived = time.perf_counter()
                    fields = dict(line.lower().split(b":", 1) for line in head.split(b"\r\n")[1:] if b":" in line)
                    length = int(fields.get(b"content-length", 0))
                    data = await reader.readexactly(length)
                    if not head.startswith(b"POST"):
                        writer.write(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
                        await writer.drain()
                        continue
                    if answered is not None:
                        waits.append((length, (arrived - answered) * 1000))
                    # A rejected tool can look extremely fast. Require a marker
                    # from the requested file in each follow-up before reporting.
                    if count and size >= 64 and f"compute(input_{(count - 1) * 1000},".encode() not in data:
                        missing.append(count - 1)
                    body = reply(count, count >= steps, "read" if opencode else "read_file")
                    count += 1
                    writer.write(
                        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: %d\r\n\r\n" % len(body)
                    )
                    writer.write(body)
                    await writer.drain()
                    answered = time.perf_counter()
            except (asyncio.IncompleteReadError, ConnectionError):
                pass
            finally:
                writer.close()

        server = await asyncio.start_server(serve, "127.0.0.1", 0, limit=1 << 20)
        port = server.sockets[0].getsockname()[1]
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "RECODE_HOME": str(home / "recode"),
            "ANTHROPIC_API_KEY": "not-a-real-key",
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}",
        }
        command = [program, "--provider", "anthropic", "--model", "bench", "--gate", "free", "--booth", "off"]
        if opencode:
            provider = {
                "npm": "@ai-sdk/anthropic", "name": "Loopback",
                "options": {"baseURL": f"http://127.0.0.1:{port}/v1", "apiKey": "not-a-key"},
                "models": {"bench": {"name": "Benchmark", "limit": {"context": 1000000, "output": 4096}}},
            }
            settings = {
                "enabled_providers": ["local"], "provider": {"local": provider},
                "autoupdate": False, "share": "disabled", "compaction": {"auto": False, "prune": False},
            }
            (project / "opencode.json").write_text(json.dumps(settings))
            env.update(OPENCODE_DISABLE_AUTOUPDATE="1", OPENCODE_DISABLE_MODELS_FETCH="1")
            command = [program, "--standalone", "run", "--format", "json", "-m", "local/bench",
                       "--title", "Mock reads", "read them all"]
        else:
            command.extend(["-x", "read them all"])
        before = os.times()
        process = await asyncio.create_subprocess_exec(
            *command, cwd=project, env=env,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        )
        _, errors = await process.communicate()
        after = os.times()
        server.close()
        if process.returncode or len(waits) != steps:
            raise SystemExit(f"{program}: exit {process.returncode} after {len(waits)} steps\n{errors.decode()[-800:]}")
        if missing:
            raise SystemExit(f"{program}: missing file contents after reads {missing[:8]}")
        cpu = after.children_user + after.children_system - before.children_user - before.children_system
        return {"waits": waits, "cpu": cpu}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--steps", type=int, default=400, help="files read, one per request")
    parser.add_argument("--size", type=int, default=6000, help="bytes in each file")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--opencode", metavar="PATH", help="also test a local OpenCode binary using the same files")
    args = parser.parse_args()
    programs = dict(item.split("=", 1) for item in args.program)
    if args.opencode:
        if "opencode" in programs:
            parser.error("use --opencode PATH for the OpenCode adapter")
        programs["opencode"] = args.opencode
    runs: dict[str, list[dict]] = {name: [] for name in programs}
    for _ in range(args.rounds):
        for name, path in programs.items():
            runs[name].append(asyncio.run(run(path, args.steps, args.size, bool(args.opencode and name == "opencode"))))
    print(f"{args.steps} requests, {args.size} bytes more in each; median of {args.rounds} runs, in ms")
    if args.opencode:
        print("The size column refers to the first Recodeing binary. Final request bytes by program")
        for name, samples in runs.items():
            print(f"{name:>12} {samples[0]['waits'][-1][0]:>12}")
    print(f"{'request':>12} {'size':>9}" + "".join(f"{name:>12}" for name in programs))
    group = max(1, args.steps // GROUPS)
    for start in range(0, args.steps - group + 1, group):
        part = slice(start, start + group)
        middle = next(iter(runs.values()))[0]["waits"][part][group // 2][0]
        row = f"{start + 1:>5} to {start + group:<4}{middle / 1e6:>7.2f} MB"
        for name in programs:
            row += f"{statistics.median(wait for one in runs[name] for _, wait in one['waits'][part]):>12.2f}"
        print(row)
    print(f"{'CPU seconds':>22}" + "".join(f"{statistics.median(r['cpu'] for r in runs[n]):>12.2f}" for n in programs))


if __name__ == "__main__":
    main()
