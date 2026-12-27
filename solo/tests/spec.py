"""What spec/recode-solo-v1.md says about methods, events and receipts, and where a real message differs.

The specification is read, not repeated here: whoever adds a member has to write it down there.
"""

import json
import os
import re

SPEC = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../spec/recode-solo-v1.md")
ENVELOPE = {"event", "seq", "at"}
# What a receipt may leave out, and what a command in the background does not know yet.
SOMETIMES_IN_RECEIPT = {"error", "github"}
NOT_KNOWN_IN_BACKGROUND = {"exit", "ms", "output_bytes"}


def _section(title, text=None):
    if text is None:
        with open(SPEC) as file:
            text = file.read()
    return text.split(f"\n## {title}\n", 1)[1].split("\n## ", 1)[0]


def _rows(section):
    """The cells of each row of a table, without its head."""
    lines = [line for line in section.splitlines() if line.startswith("|")]
    return [[cell.strip() for cell in line.strip("|").split("|")] for line in lines[2:]]


def _names(cell):
    return set(re.findall(r"`([^`]+)`", cell))


def methods(text=None):
    return {name for row in _rows(_section("Methods", text)) for name in _names(row[0])}


def events(text=None):
    """Each event with the members it always has and those it sometimes has."""
    return {name: (_names(row[1]), _names(row[2])) for row in _rows(_section("Events", text)) for name in _names(row[0])}


def receipt(text=None):
    return json.loads(re.search(r"```json\n(.*?)```", _section("recode-receipt@v1", text), re.S)[1])


def promised(text):
    """Every name that this text of the specification promises to keep. scripts/released_names.py holds it to that."""
    names = [f"method {name}" for name in methods(text)]
    for event, (always, sometimes) in events(text).items():
        names += [f"event {event}", *(f"event {event}: {member}" for member in always | sometimes)]

    def walk(value, path):
        if isinstance(value, list) and value:
            walk(value[0], path)
        elif isinstance(value, dict):
            for key, inner in value.items():
                names.append(f"receipt {path}{key}")
                walk(inner, f"{path}{key}.")
    walk(receipt(text), "")
    return sorted(names)


def _differs(what, has, always, sometimes=frozenset()):
    missing, extra = sorted(always - has), sorted(has - always - set(sometimes))
    return [f"{what} lacks {name}" for name in missing] + [f"{what} has {name}, which the specification does not name" for name in extra]


def event_problems(message, known):
    name = message["event"]
    if name == "lagged":
        return _differs(name, set(message), {"event", "dropped"})
    if name not in known:
        return [f"the specification has no event {name}"]
    always, sometimes = known[name]
    # Swarms belong to no session.
    envelope = ENVELOPE if name.startswith("swarm.") else ENVELOPE | {"session"}
    return _differs(name, set(message), always | envelope, sometimes)


def receipt_problems(real, example):
    problems = _differs("a receipt", set(real), set(example) - SOMETIMES_IN_RECEIPT, SOMETIMES_IN_RECEIPT)
    for part in ("tokens", "snapshots", "memory", "github", "benchmark"):
        if real.get(part) is not None:
            problems += _differs(part, set(real[part]), set(example[part]))
    for part in ("files", "commands", "tests"):
        for item in real[part]:
            waits = NOT_KNOWN_IN_BACKGROUND if item.get("background") else set()
            problems += _differs(f"one of {part}", set(item), set(example[part][0]) - waits)
    return problems
