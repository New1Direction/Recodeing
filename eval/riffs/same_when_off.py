#!/usr/bin/env python3
"""Compares the requests two Recodeing programs send, byte for byte.

    python3 same_when_off.py --baseline BIN --candidate BIN

A local server stands in for the model service and keeps what it is sent, so this costs nothing
and needs no key. With `--builtin-riffs off` the candidate must send what the baseline sends.
With riffs on it reports how much a request that uses no riff grows.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

PROMPTS = ("Fix the failing test in parser.rs", "Build a landing page with a bar chart")
# Differences that come from the model table, not from riffs. Thinking is always on in these two
# models; the older program did not know them and left the field out.
MODEL_TABLE = {
    "claude-opus-5-6": ['/thinking: null -> {"type": "adaptive", "display": "omitted"}'],
    "claude-sonnet-5-6": ['/thinking: null -> {"type": "adaptive", "display": "omitted"}'],
}
MODELS = ("claude-opus-4-8", "claude-sonnet-5", "claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5")


class Recorder(BaseHTTPRequestHandler):
    seen: list[bytes] = []

    def do_POST(self) -> None:  # noqa: N802
        self.seen.append(self.rfile.read(int(self.headers["content-length"])))
        events = [
            {"type": "message_start", "message": {"id": "m", "type": "message", "role": "assistant", "model": "x", "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 1}}},
            {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
            {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "done"}},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 1}},
            {"type": "message_stop"},
        ]
        body = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events).encode()
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_: object) -> None:
        pass


def request(port: int, program: Path, model: str, prompt: str, extra: list[str]) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        project = Path(tmp, "project")
        project.mkdir()
        env = {"PATH": os.environ["PATH"], "HOME": tmp, "RECODE_HOME": f"{tmp}/recode",
               "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}", "ANTHROPIC_API_KEY": "placeholder", "NO_PROXY": "127.0.0.1"}
        Recorder.seen.clear()
        done = subprocess.run(
            [str(program), "--provider", "anthropic", "--model", model, "--gate", "workspace", "--booth", "off", *extra, "-p", prompt],
            cwd=project, env=env, capture_output=True, text=True, timeout=60, check=False)
        if not Recorder.seen:
            raise SystemExit(f"{program} sent nothing for {model}: {done.stderr[-400:]}")
        # The temporary folder and the conversation's own id differ from run to run.
        text = Recorder.seen[0].decode().replace(tmp, "/tmp/x")
        return json.loads(re.sub(r"tk_[0-9a-z]{26}", "tk_x", text))


def differences(a: object, b: object, at: str = "") -> list[str]:
    if isinstance(a, dict) and isinstance(b, dict):
        return [d for key in sorted({*a, *b}) for d in differences(a.get(key), b.get(key), f"{at}/{key}")]
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [d for i, (x, y) in enumerate(zip(a, b)) for d in differences(x, y, f"{at}/{i}")]
    return [] if a == b else [f"{at}: {json.dumps(a)[:120]} -> {json.dumps(b)[:120]}"]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    args = parser.parse_args()
    server = HTTPServer(("127.0.0.1", 0), Recorder)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    failed = 0
    for model in MODELS:
        for prompt in PROMPTS:
            old = request(server.server_port, args.baseline.resolve(), model, prompt, [])
            off = request(server.server_port, args.candidate.resolve(), model, prompt, ["--builtin-riffs", "off"])
            on = request(server.server_port, args.candidate.resolve(), model, prompt, [])
            found = differences(old, off)
            known = found == MODEL_TABLE.get(model)
            failed += bool(found) and not known
            grown = len(json.dumps(on, ensure_ascii=False)) - len(json.dumps(off, ensure_ascii=False))
            print(f"{model:20} {prompt[:38]:40} off: {'same' if not found else 'model table' if known else 'DIFFERS'}   on: +{grown} characters")
            for one in found[:6]:
                print("    " + one)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
