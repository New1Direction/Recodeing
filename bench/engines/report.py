"""One run as Markdown: the decision first, then every figure, and what stands against each."""

from __future__ import annotations

import json
import zlib
from collections.abc import Iterator, Sequence

import endpoints
import facts
import stats

UNKNOWN = "unknown"


def number(value: float | None) -> str:
    """Three figures that count. Unknown is a word, so that nobody reads it as nothing."""
    if value is None:
        return UNKNOWN
    if value == 0:
        return "0"
    size = abs(value)
    return f"{value:,.0f}" if size >= 100 else f"{value:.1f}" if size >= 10 else f"{value:.2f}" if size >= 1 else f"{value:.3g}"


def table(head: Sequence[str], rows: Sequence[Sequence[str]]) -> list[str]:
    def line(cells: Sequence[str]) -> str:
        return "| " + " | ".join(cell.replace("|", "\\|").replace("\n", " ") for cell in cells) + " |"

    return [line(head), "|" + "|".join([" --- ", *([" ---: "] * (len(head) - 1))]) + "|", *map(line, rows), ""]


def middle(column: Sequence[float | None]) -> str:
    seen = stats.describe(column)
    return number(seen["median"]) + (f" (p95 {number(seen['p95'])})" if seen["p95"] is not None else "")


def ratio(found: dict) -> str:
    if found["ratio"] is None:
        return UNKNOWN
    span = "no interval" if found["ratio_low"] is None else f"{found['ratio_low']:.2f} to {found['ratio_high']:.2f}"
    return f"{found['ratio']:.2f} ({span})"


def seed_of(seed: int, *names: str) -> int:
    """Every interval is drawn from a seed of its own, which only depends on the run's seed and its name."""
    return seed ^ zlib.crc32("/".join(names).encode())


def _decision(document: dict) -> Iterator[str]:
    found = document["decision"]
    yield from ("## Decision", "", f"Is solo at least not worse than `recode`? **{found['answer']}**", "")
    yield f"Lower is better in every line. A ratio is solo over `recode`; \"not worse\" means that its whole interval is under {found['margin']:.2f}."
    yield ""
    rows = [[f"`{name}`", ratio(one), str(one["pairs"]), one["verdict"]] for name, one in found["each"].items()]
    yield from table(["Primary endpoint", "Ratio (95% interval)", "Pairs", "Verdict"], rows)
    kills = [[engine, *(str(one[kind]) for kind in ("kills", *endpoints.COUNTED))] for engine, one in found["recovery"].items() if one]
    if kills:
        yield from table(["Killed at a drawn moment", "Kills", "Not opened again", "A command ran twice", "A command was forgotten"], kills)


def _probe(name: str, probe: dict, seed: int) -> Iterator[str]:
    yield from (f"## `{name}`", "")
    if probe["error"]:
        yield from (f"**This probe failed and has no result:** {probe['error']}".replace("\n", " "), "")
    rows, arms = [], []
    for by_arm in probe["samples"].values():
        arms += [arm for arm in by_arm if arm not in arms]
    for metric, by_arm in probe["samples"].items():
        rows.append([endpoints.label(metric), *(middle(by_arm[arm]) if arm in by_arm else "not measured" for arm in sorted(arms))])
    if rows:
        yield from table(["Median", *(f"`{arm}`" for arm in sorted(arms))], rows)
    rows = []
    for candidate, baseline in probe["versus"]:
        for metric, by_arm in probe["samples"].items():
            if candidate in by_arm and baseline in by_arm:
                found = stats.compare(by_arm[candidate], by_arm[baseline], seed_of(seed, name, metric, candidate))
                said = stats.verdict(found["ratio_low"], found["ratio_high"], endpoints.MARGIN) if endpoints.judged(metric) else "no verdict"
                rows.append([f"{endpoints.label(metric)}: `{candidate}` / `{baseline}`", ratio(found), str(found["pairs"]), said])
    if rows:
        yield from table(["Paired ratio", "Ratio (95% interval)", "Pairs", "Verdict"], rows)
    if probe["failures"]:
        yield f"{len(probe['failures'])} samples failed. The other engine's sample of that repetition is not compared either:"
        yield ""
        yield from (f"- `{one['arm']}`, repetition {one['repetition']}: {one['why']}".replace("\n", " ") for one in probe["failures"][:10])
        yield ""
    if probe["unsupported"]:
        yield from ("Not run:", "", *(f"- {what}: {why}" for what, why in probe["unsupported"].items()), "")
    if probe["facts"]:
        yield from ("Counted or seen:", "", *(f"- {key}: `{json.dumps(value)}`" for key, value in probe["facts"].items()), "")
    against = [f"- Favours {one['favours']}. {one['what']} {one['handling']}" for one in probe["not_even"]]
    if against or probe["notes"]:
        yield from ("What is not even, and what to know:", "", *against, *(f"- {note}" for note in probe["notes"]), "")


def markdown(document: dict) -> str:
    machine, quiet = document["machine"], document["quiet"]
    lines = [f"# Engines on {machine['model']}, {document['started'][:10]}", "", f"Label: **{document['label']}**", ""]
    if document["label"] == "exploratory":
        lines += ["This run supports no claim, for these reasons (and how often):", ""]
        lines += [f"- {why}: {count}" for why, count in quiet["reasons"].items()] + [""]
    if document["hardware_warning"]:
        lines += [f"**{document['hardware_warning']}**", ""]
    lines += table(["", "Value"], [
        ["Machine", f"{machine['cpu']}, {machine['memory_gib']} GiB, macOS {machine['macos']}"],
        *([f"`{name}`", f"{one['version']}, {one['bytes']:,} bytes, sha256 {one['sha256'][:16]}"] for name, one in document["engines"].items()),
        ["Commit", document["commit"]], ["Scale, seed", f"{document['scale']['name']}, {document['seed']}"],
        ["Time taken", f"{document['seconds'] / 60:.1f} minutes"],
    ])  # fmt: skip
    if document["builds_differ"]:
        lines += [f"**{document['builds_differ']}**", ""]
    lines += list(_decision(document))
    for name, probe in document["probes"].items():
        lines += list(_probe(name, probe, document["seed"]))
    lines += ["## Coverage", "", *table(["Asked for", "Probe", "State"], [list(row) for row in facts.COVERAGE])]
    lines += ["## Limits", "", "See the Limits of `bench/engines/PROTOCOL.md`. The raw samples are in the JSON file beside this one.", ""]
    return "\n".join(lines)


def agreement(documents: Sequence[dict]) -> str:
    """Whether several quiet runs say the same, which one run alone cannot show."""
    lines, apart = [], []
    if len(documents) < 3:
        apart.append(f"{len(documents)} runs, not 3")
    if any(one["label"] != "quiet" for one in documents):
        apart.append("not every run was quiet")
    if len({json.dumps([one["engines"], one["scale"], one["machine"]], sort_keys=True) for one in documents}) > 1:
        apart.append("the runs differ in engine, scale or machine")
    rows = []
    for endpoint in endpoints.PRIMARY:
        for arm in (endpoint.candidate, endpoint.baseline):
            columns = [one["probes"].get(endpoint.probe, {}).get("samples", {}).get(endpoint.metric, {}).get(arm, []) for one in documents]
            medians = [stats.describe(column)["median"] for column in columns]
            wide = stats.spread(medians)
            rows.append([f"`{endpoint.name}` of `{arm}`", *map(number, medians), UNKNOWN if wide is None else f"{wide:.1%}"])
            if wide is None or wide > MOST_SPREAD:
                apart.append(f"{endpoint.name} of {arm} is {'unknown' if wide is None else f'{wide:.1%} apart'}")
    lines += table(["Median of each run", *(f"Run {n + 1}" for n in range(len(documents))), "Apart"], rows)
    lines += ["Publishable: yes"] if not apart else ["Publishable: no", "", *(f"- {why}" for why in apart)]
    return "\n".join(lines) + "\n"


MOST_SPREAD = 0.02
