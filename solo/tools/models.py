#!/usr/bin/env python3
"""Writes src/models_table.inc from crates/recode-llm/src/caps.rs, the one place Recodeing keeps model
limits and prices. `--check` fails when the file is out of date instead of writing it.

Limits: it reads the constructor calls in that file's MODELS list by their shape, so a new kind of
row there needs a new rule here; an unknown row is an error, never skipped in silence. Image models
are left out, and so are DeepSeek's, which live in another file.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "crates/recode-llm/src/caps.rs"
TARGET = ROOT / "solo/src/models_table.inc"

SHAPES = {  # maker: (context, most output)
    "anthropic": (1_000_000, 128_000),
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
        maker, args = re.fullmatch(r"(\w+)\((.*?),?\s*\)", row, re.S).groups()
        a = split_args(args)
        if maker == "image":
            continue
        name = a[0].strip('"')
        if maker == "anthropic":
            at, long = optional_pair(a[3], dates)
            yield name, *SHAPES[maker], price(a[2]), at, long, 0, none
        elif maker == "openai":
            p = price(a[3])
            at, long = (272_000, (p[0] * 2, p[1] * 3 // 2, p[2] * 2, p[3] * 2)) if a[4] == "true" else (0, none)
            yield name, number(a[1]), 128_000, p, at, long, 0, none
        elif maker == "gemini":
            at, long = optional_pair(a[3], dates)
            when, new = optional_pair(a[4], dates)
            yield name, *SHAPES[maker], price(a[2]), at, long, when, new
        elif maker == "xai":
            yield name, number(a[1]), 0, price(a[3]), 199_999, price(a[4]), 0, none
        else:
            raise SystemExit(f"caps.rs has a kind of row this script does not know: {maker}")


def render(source):
    found = list(rows(source))
    calls = len(re.findall(r"^    (?:anthropic|openai|gemini|xai)\(", source.split("pub const MODELS", 1)[1], re.M))
    if len(found) != calls or not found:
        raise SystemExit(f"read {len(found)} of {calls} rows")
    lines = ["// Written by tools/models.py from crates/recode-llm/src/caps.rs. Do not edit.",
             "// {id, context, most output, price, long-prompt from, long price, change at, new price}"]
    for name, context, most, base, at, long, when, new in found:
        group = lambda p: "{" + ", ".join(map(str, p)) + "}"
        lines.append(f'{{"{name}", {context}, {most}, {group(base)}, {at}, {group(long)}, {when}u, {group(new)}}},')
    return "\n".join(lines) + "\n"


def main():
    text = render(SOURCE.read_text(encoding="utf-8"))
    if sys.argv[1:] == ["--check"]:
        if TARGET.read_text(encoding="utf-8") != text:
            raise SystemExit("src/models_table.inc is out of date: run solo/tools/models.py")
        print(f"models_table.inc matches caps.rs ({text.count(chr(10)) - 2} models)")
    else:
        TARGET.write_text(text, encoding="utf-8")


main()
