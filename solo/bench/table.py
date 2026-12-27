#!/usr/bin/env python3
"""Prints the comparison table of docs/SOLO.md from the JSON bench.py wrote. `--write` puts it between
the markers there, `--write=mac` between the second pair, so that no figure in the guide is typed by hand.

    bench/table.py bench/results/NAME.json [--write | --write=mac]
    bench/table.py --versions bench/results/FOLDER BEFORE NOW [--write]

The second form compares two versions: each figure is the median of the runs `BEFORE-1.json`, `BEFORE-2.json`
and so on in the folder. Limit: it says nothing about how far the runs were apart; the files do.
"""

import json
import statistics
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


def middle(runs):
    """The median of several reports, figure by figure. What is not a figure is that of the first."""
    first = runs[0]
    if isinstance(first, dict):
        return {key: middle([run[key] for run in runs if key in run]) for key in first}
    if isinstance(first, (int, float)) and not isinstance(first, bool):
        return statistics.median(runs)
    return first


def versions(folder, names):
    """One report in which each program is there once for each version, and the names of those columns."""
    engines = [who for who in WHO if who != "microcodex"]
    merged = {}
    for name in names:
        runs = [json.loads(path.read_text()) for path in sorted(folder.glob(f"{name}-*.json"))]
        report = middle([run["results"] for run in runs])
        for test, by_program in report.items():
            for program, value in by_program.items():
                merged.setdefault(test, {})[f"{program}|{name}"] = value
    machine = runs[0]["machine"]
    return {"results": merged, "machine": machine}, [f"{who}|{name}" for who in engines for name in names]


def main():
    if sys.argv[1] == "--versions":
        folder, names = Path(sys.argv[2]), sys.argv[3:5]
        report, columns = versions(folder, names)
        source, marker = folder, "bench versions"
    else:
        report, columns = json.loads(Path(sys.argv[1]).read_text()), WHO
        source, marker = Path(sys.argv[1]), {"--write": "bench", "--write=mac": "bench mac"}.get(sys.argv[-1])
    text = table(report, columns, source)
    if not sys.argv[-1].startswith("--write"):
        print(text)
        return
    begin, end = f"<!-- {marker} -->", f"<!-- /{marker} -->"
    head, rest = GUIDE.read_text(encoding="utf-8").split(begin, 1)
    GUIDE.write_text(head + begin + "\n" + text + "\n" + end + rest.split(end, 1)[1], encoding="utf-8")


def heading(who):
    program, _, version = who.partition("|")
    return f"{program}, `{version}`" if version else program


def table(report, columns, source):
    results, machine = report["results"], report["machine"]

    def get(test, *path, who):
        value = results.get(test, {}).get(who)
        for step in path:
            if not isinstance(value, dict):
                return None
            value = value.get(step)
        return value

    rows = []

    def row(name, test, *path, unit="", scale=lambda v: v, digits=None):
        cells = []
        for one in columns:
            value = get(test, *path, who=one)
            cells.append(figure(None if value is None else scale(value), unit, digits))
        rows.append([name, *cells])

    row("Program, stripped", "size", "bytes", unit=" MB", scale=lambda b: b / 1e6)
    row("Start (`--version`)", "startup", "warm_ms", "median", unit=" ms")
    row("Start with nothing cached", "startup", "cold_ms", "median", unit=" ms")
    row("One question answered, start to end", "one_turn", "ms", "median", unit=" ms")
    row("Peak memory of that", "one_turn", "peak_kib", "median", unit=" MB", scale=mib)
    row("Each command the model runs", "commands", "ms_per_command", "median", unit=" ms")
    for cell, who in enumerate(columns, 1):
        if who.startswith("recode-solo"):
            open_ = get("commands", "ms_per_command", "median", who=who.replace("recode-solo", "recode-solo, no sandbox"))
            rows[-1][cell] += f" ({figure(open_, ' ms')} without the sandbox)"
        elif who == "microcodex":
            rows[-1][cell] += " (has no sandbox)"
    row("CPU for each streamed piece", "streaming", "cpu_us_per_delta", unit=" µs")
    row("Peak memory of a 50,000-piece reply", "streaming", "peak_kib", "median", unit=" MB", scale=mib)
    row("Idle session: resident memory", "idle", "rss_kib", unit=" MB", scale=mib)
    row("Idle session: its own memory", "idle", "own_kib", unit=" MB", scale=mib)
    row("Idle session: wake-ups a second", "idle", "wakeups_per_s", digits=0)
    row("Idle after https: resident memory", "tls", "idle_rss_kib", unit=" MB", scale=mib)
    row("Idle after https: its own memory", "tls", "idle_own_kib", unit=" MB", scale=mib)
    row("Memory gained from turn 10 to 150", "growth", "grown_kib", unit=" MB", scale=mib)
    row("Conversations that open after a kill", "recovery", "resumed", digits=0)
    for cell in range(1, len(columns) + 1):
        if rows[-1][cell] != "–":
            rows[-1][cell] += f" of {get('recovery', 'rounds', who=columns[0]):.0f}"
    for count in ("8", "128", "1024"):
        cells = []
        for who in columns:
            one = get("crowd", count, who=who)
            cells.append("–" if not one else f"{figure(one['s'], ' s')}, {figure(one['peak_kib'] / 1024, ' MB')}")
        rows.append([f"{int(count):,} agents at once: time, memory", *cells])
    git = "microcodex (its git commands)"
    for name, *path in (("10,000 files: first snapshot", "first_ms"), ("… with nothing new", "unchanged_ms", "median"),
                        ("… with 1,000 changed", "thousand_changed_ms"), ("… putting 1,000 back", "restore_thousand_ms")):
        rows.append([name, *(figure(get("snapshots", *path, who=git if who == "microcodex" else who), " ms") for who in columns)])
    # Programs and rows that this machine measured nothing of are left out.
    shown = [0] + [i for i, who in enumerate(columns, 1) if any(who in by_program for by_program in results.values())]
    rows = [[r[i] for i in shown] for r in rows if any(r[i][0] != "–" for i in shown[1:])]
    lines = ["| | " + " | ".join(heading(columns[i - 1]) for i in shown[1:]) + " |", "| --- |" + " ---: |" * (len(shown) - 1)]
    lines += ["| " + " | ".join(r) + " |" for r in rows]
    lines += ["", f"Measured on {machine['date']}: {machine['cpu']}, {machine['cores']} cores, {machine['system']}. Medians; the spread is in"
              f" [`{source.name}`](../solo/bench/results/{source.name})."]
    return "\n".join(lines)


if __name__ == "__main__":
    main()
