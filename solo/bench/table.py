#!/usr/bin/env python3
"""Prints the comparison table of docs/SOLO.md from the JSON bench.py wrote. `--write` puts it between
the markers there, `--write=mac` between the second pair, so that no figure in the guide is typed by hand.

    bench/table.py bench/results/NAME.json [--write | --write=mac]
"""

import json
import sys
from pathlib import Path

GUIDE = Path(__file__).resolve().parents[2] / "docs/SOLO.md"
WHO = ["recode-solo", "microcodex", "recode (Rust)"]


def figure(value, unit="", digits=None):
    if value is None:
        return "–"
    if digits is None:
        digits = 0 if abs(value) >= 100 else 1 if abs(value) >= 10 else 2
    text = f"{value:,.{digits}f}"
    # 12, not 12.0: tests/claims.test.cjs would read the end of "12.0 ms" as a claim of no time at all.
    return text.removesuffix(".0") + unit


def mib(kib):
    return None if kib is None else kib / 1024


def main():
    report = json.loads(Path(sys.argv[1]).read_text())
    results, machine = report["results"], report["machine"]

    def get(test, *path, who):
        value = results.get(test, {}).get(who)
        for step in path:
            if not isinstance(value, dict):
                return None
            value = value.get(step)
        return value

    rows = []

    def row(name, test, *path, unit="", scale=lambda v: v, digits=None, who=WHO):
        cells = []
        for one in who:
            value = get(test, *path, who=one)
            cells.append(figure(None if value is None else scale(value), unit, digits))
        rows.append([name, *cells])

    row("Program, stripped", "size", "bytes", unit=" MB", scale=lambda b: b / 1e6)
    row("Start (`--version`)", "startup", "warm_ms", "median", unit=" ms")
    row("Start with nothing cached", "startup", "cold_ms", "median", unit=" ms")
    row("One question answered, start to end", "one_turn", "ms", "median", unit=" ms")
    row("Peak memory of that", "one_turn", "peak_kib", "median", unit=" MB", scale=mib)
    row("Each command the model runs", "commands", "ms_per_command", "median", unit=" ms")
    rows[-1][1] += " (" + figure(get("commands", "ms_per_command", "median", who="recode-solo, no sandbox"), " ms") + " without the sandbox)"
    rows[-1][2] += " (has no sandbox)"
    row("CPU for each streamed piece", "streaming", "cpu_us_per_delta", unit=" µs")
    row("Peak memory of a 50,000-piece reply", "streaming", "peak_kib", "median", unit=" MB", scale=mib)
    row("Idle session: resident memory", "idle", "rss_kib", unit=" MB", scale=mib)
    row("Idle session: its own memory", "idle", "own_kib", unit=" MB", scale=mib)
    row("Idle session: wake-ups a second", "idle", "wakeups_per_s", digits=0)
    row("Idle after https: resident memory", "tls", "idle_rss_kib", unit=" MB", scale=mib)
    row("Idle after https: its own memory", "tls", "idle_own_kib", unit=" MB", scale=mib)
    row("Memory gained from turn 10 to 150", "growth", "grown_kib", unit=" MB", scale=mib)
    row("Conversations that open after a kill", "recovery", "resumed", digits=0)
    for cell in range(1, 4):
        if rows[-1][cell] != "–":
            rows[-1][cell] += f" of {get('recovery', 'rounds', who=WHO[0])}"
    for count in ("8", "128", "1024"):
        cells = []
        for who in WHO:
            one = get("crowd", count, who=who)
            cells.append("–" if not one else f"{figure(one['s'], ' s')}, {figure(one['peak_kib'] / 1024, ' MB')}")
        rows.append([f"{int(count):,} agents at once: time, memory", *cells])
    git = "microcodex (its git commands)"
    for name, *path in (("10,000 files: first snapshot", "first_ms"), ("… with nothing new", "unchanged_ms", "median"),
                        ("… with 1,000 changed", "thousand_changed_ms"), ("… putting 1,000 back", "restore_thousand_ms")):
        rows.append([name, figure(get("snapshots", *path, who="recode-solo"), " ms"), figure(get("snapshots", *path, who=git), " ms"), "–"])
    # Programs and rows that this machine measured nothing of are left out.
    shown = [0] + [i for i, who in enumerate(WHO, 1) if any(who in by_program for by_program in results.values())]
    rows = [[r[i] for i in shown] for r in rows if any(r[i][0] != "–" for i in shown[1:])]
    lines = ["| | " + " | ".join(WHO[i - 1] for i in shown[1:]) + " |", "| --- |" + " ---: |" * (len(shown) - 1)]
    lines += ["| " + " | ".join(r) + " |" for r in rows]
    lines += ["", f"Measured on {machine['date']}: {machine['cpu']}, {machine['cores']} cores, {machine['system']}. Medians; the spread is in"
              f" [`{Path(sys.argv[1]).name}`](../solo/bench/results/{Path(sys.argv[1]).name})."]
    text = "\n".join(lines)
    where = {"--write": "bench", "--write=mac": "bench mac"}.get(sys.argv[-1])
    if where:
        begin, end = f"<!-- {where} -->", f"<!-- /{where} -->"
        head, rest = GUIDE.read_text(encoding="utf-8").split(begin, 1)
        GUIDE.write_text(head + begin + "\n" + text + "\n" + end + rest.split(end, 1)[1], encoding="utf-8")
    else:
        print(text)


main()
