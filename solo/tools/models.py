#!/usr/bin/env python3
"""Writes src/models_table.inc from the lists where Recodeing keeps model limits and prices, caps_claude.rs,
caps_openai.rs and caps.rs in crates/recode-llm/src. `--check` fails when the file is out of date instead of writing it.

Limits: it reads the constructor calls in those MODELS lists by their shape, so a new kind of row there
needs a new rule here. An unknown row is an error, and so is a kind with no row at all: its list may have
moved to a file this does not read. Image models are left out, and so are DeepSeek's (caps_deepseek.rs).
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCES = [ROOT / "crates/recode-llm/src" / name for name in ("caps_claude.rs", "caps_openai.rs", "caps.rs")]
KINDS = ("anthropic", "long", "short", "without_fast", "claude_through_openrouter", "gemini", "xai")
TARGET = ROOT / "solo/src/models_table.inc"

SHAPES = {  # kind of row: (context, most output)
    "anthropic": (1_000_000, 128_000),
    "claude_through_openrouter": (1_000_000, 128_000),
    "long": (1_050_000, 128_000),
    "short": (400_000, 128_000),
    "gemini": (1_048_576, 65_536),
}


def split_args(text):
    out, depth, part = [], 0, ""
    for char in text:
        if char in "([":
            depth += 1
        elif char in ")]":
            depth -= 1
        if char == "," and depth == 0:
            out.append(part.strip())
            part = ""
        else:
            part += char
    if part.strip():
        out.append(part.strip())
    return out


def number(text):
    return int(text.replace("_", ""))


def price(text):
    inside = re.fullmatch(r"price\((.*)\)", text, re.S)
    if not inside:
        raise SystemExit(f"not a price: {text}")
    return tuple(number(p) for p in split_args(inside[1]))


def optional_pair(text, dates):
    if text == "None":
        return 0, (0, 0, 0, 0)
    inside = re.fullmatch(r"Some\(\((.*)\)\)", text, re.S)
    first, second = split_args(inside[1])
    return dates.get(first) or number(first), price(second)


def rows(source):
    dates = {k: number(v) for k, v in re.findall(r"const (\w+_20\d\d): u64 = ([\d_]+);", source)}
    body = source.split("pub const MODELS: &[ModelInfo] = &[", 1)[1].split("\n];", 1)[0]
    body = re.sub(r"//[^\n]*", "", body)
    none = (0, 0, 0, 0)
    for row in split_args(body):
        kind, args = re.fullmatch(r"(\w+)\((.*?),?\s*\)", row, re.S).groups()
        if kind == "without_fast":  # Solo has no fast tier, so the row inside says it all
            kind, args = re.fullmatch(r"(\w+)\((.*?),?\s*\)", args.strip(), re.S).groups()
        a = split_args(args)
        if kind == "image":
            continue
        name = a[0].strip('"')
        if kind == "anthropic":
            at, long = optional_pair(a[3], dates)
            yield name, *SHAPES[kind], price(a[2]), at, long, 0, none
        elif kind == "claude_through_openrouter":
            yield name, *SHAPES[kind], price(a[1]), 0, none, 0, none
        elif kind == "long":
            p = price(a[2])
            yield name, *SHAPES[kind], p, 272_000, (p[0] * 2, p[1] * 3 // 2, p[2] * 2, p[3] * 2), 0, none
        elif kind == "short":
            yield name, *SHAPES[kind], price(a[2]), 0, none, 0, none
        elif kind == "gemini":
            at, long = optional_pair(a[3], dates)
            when, new = optional_pair(a[4], dates)
            yield name, *SHAPES[kind], price(a[2]), at, long, when, new
        elif kind == "xai":
            yield name, number(a[1]), 0, price(a[3]), 199_999, price(a[4]), 0, none
        else:
            raise SystemExit(f"the price lists have a kind of row this script does not know: {kind}")


def render(sources):
    found = [row for source in sources for row in rows(source)]
    lists = "".join(source.split("pub const MODELS", 1)[1] for source in sources)
    calls = {kind: len(re.findall(rf"^    {kind}\(", lists, re.M)) for kind in KINDS}
    if len(found) != sum(calls.values()) or not all(calls.values()):
        raise SystemExit(f"read {len(found)} rows, and the lists have {calls}")
    lines = ["// Written by tools/models.py from the caps*.rs lists in crates/recode-llm/src. Do not edit.",
             "// {id, context, most output, price, long-prompt from, long price, change at, new price}"]
    for name, context, most, base, at, long, when, new in found:
        group = lambda p: "{" + ", ".join(map(str, p)) + "}"
        lines.append(f'{{"{name}", {context}, {most}, {group(base)}, {at}, {group(long)}, {when}u, {group(new)}}},')
    return "\n".join(lines) + "\n"


def main():
    text = render([source.read_text(encoding="utf-8") for source in SOURCES])
    if sys.argv[1:] == ["--check"]:
        if TARGET.read_text(encoding="utf-8") != text:
            raise SystemExit("src/models_table.inc is out of date: run solo/tools/models.py")
        print(f"models_table.inc matches the price lists ({text.count(chr(10)) - 2} models)")
    else:
        TARGET.write_text(text, encoding="utf-8")


main()
