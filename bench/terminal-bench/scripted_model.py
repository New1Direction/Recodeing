"""A model that says what a script tells it to, over HTTP, for runs that cost nothing.

    python3 scripted_model.py script.json port-file

It runs inside the task container beside the engine, so both engines send real requests and nothing
leaves the container. The provider side is solo/tests/mock_model.py, copied in next to this file.

The script is `{"steps": [{"text": "...", "calls": [{"name": "...", "args": {...}}]}, ...]}`. One step
answers one request. The last step is said again to every request after it.
"""

from __future__ import annotations

import json
import sys
import threading
from pathlib import Path

from mock_model import Model, Say, call

USAGE = {"input_tokens": 1000, "cache_read_input_tokens": 200, "cache_creation_input_tokens": 300}


def answers(steps: list[dict]):
    def answer(_body, number: int) -> Say:
        step = steps[min(number, len(steps) - 1)]
        calls = [call(one["name"], **one["args"]) for one in step.get("calls", ())]
        return Say(step.get("text", ""), calls, usage={**USAGE, **step.get("usage", {})})

    return answer


def main(script: str, port_file: str) -> None:
    model = Model(answers(json.loads(Path(script).read_text())["steps"]))
    Path(port_file).write_text(str(model.port))
    threading.Event().wait()


if __name__ == "__main__":
    main(*sys.argv[1:])
