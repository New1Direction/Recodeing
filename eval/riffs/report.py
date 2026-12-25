#!/usr/bin/env python3
"""Turns trials, grades and judgments into numbers: `python3 report.py DIR [--name TEXT]`.

Writes DIR/report.json and prints Markdown. Every comparison is paired by task. Intervals are
95% bootstrap intervals over tasks; repeats of a task are averaged first, so they do not count
as more evidence than they are. Costs are list prices, not a bill.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path
from statistics import mean, median

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from stats_v2 import bootstrap_mean_ci, paired_bootstrap_delta_ci  # noqa: E402

# US dollars per million tokens: input, output, cache read, cache write (5 minutes).
PRICES = {
    "claude-opus-5-6": (4.00, 20.00, 0.20, 5.00),
    "claude-sonnet-5-6": (2.00, 10.00, 0.10, 2.50),
    "claude-haiku-5-5": (0.10, 0.50, 0.01, 0.125),
}
# Tasks written after the riffs they test were frozen (suite/fresh.py, suite/held_out.py).
NEW = ("fresh_", "held_")
DOMAINS = ("research", "design", "visualize", "cinematic", "autoresearch", "control")
ASPECTS = ("composition", "typography", "color", "fit", "polish")


def cost(model: str, usage: dict | None) -> float | None:
    if not usage or usage.get("input_tokens") is None:
        return None
    into, out, read, write = PRICES[model]
    return (usage["input_tokens"] * into + usage["output_tokens"] * out + (usage.get("cache_read_input_tokens") or 0) * read
            + (usage.get("cache_creation_input_tokens") or 0) * write) / 1e6


def rows(out: Path) -> list[dict]:
    grades = {g["folder"]: g["checks"] for g in map(json.loads, (out / "grades.jsonl").read_text().splitlines())}
    # Good checks a task has when its result opens. A result that does not open meets none of them,
    # and leaving it out of the average would flatter the arm that failed.
    has_good = {g["task"] for g in map(json.loads, (out / "grades.jsonl").read_text().splitlines()) if any(c["kind"] == "good" for c in g["checks"])}
    made = []
    for t in map(json.loads, (out / "trials.jsonl").read_text().splitlines()):
        checks = grades[t["folder"]]
        need = [c["ok"] for c in checks if c["kind"] == "must"]
        nice = [c["ok"] for c in checks if c["kind"] == "good"]
        usage = t["usage"] or {}
        tokens_in = None if usage.get("input_tokens") is None else sum(usage.get(k) or 0 for k in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"))
        made.append({
            **{k: t[k] for k in ("task", "domain", "arm", "repeat", "model", "folder", "timed_out", "finished", "tools", "riffs", "requests")},
            "correct": float(all(need)), "facts": mean(need), "quality": mean(nice) if nice else 0.0 if t["task"] in has_good else None,
            "failed": [c["name"] for c in checks if not c["ok"]],
            "seconds": t["wall_s"], "output": usage.get("output_tokens"), "input": tokens_in,
            "helpers": len(t["riffs"]["helper_usage"]), "cost": cost(t["model"], usage),
        })
    return made


def known_mean(values) -> float | None:
    """The mean of what is known. A run that was stopped has no cost, which is not a cost of 0."""
    known = [v for v in values if v is not None]
    return mean(known) if known else None


def by_task(found: list[dict], key: str) -> dict[str, dict[str, float]]:
    """task -> arm -> mean over repeats, for tasks where both arms have the value."""
    held: dict[str, dict[str, list[float]]] = {}
    for r in found:
        if r[key] is not None:
            held.setdefault(r["task"], {}).setdefault(r["arm"], []).append(r[key])
    return {t: {a: mean(v) for a, v in arms.items()} for t, arms in held.items() if len(arms) == 2}


def compare(found: list[dict], key: str) -> dict | None:
    tasks = by_task(found, key)
    if not tasks:
        return None
    pairs = [(a["riffs"], a["baseline"]) for a in tasks.values()]
    delta, low, high = paired_bootstrap_delta_ci(pairs)
    out = {"tasks": len(pairs), "baseline": mean(p[1] for p in pairs), "riffs": mean(p[0] for p in pairs), "delta": delta, "ci": [low, high],
           "better": sum(a > b for a, b in pairs), "worse": sum(a < b for a, b in pairs), "equal": sum(a == b for a, b in pairs)}
    if key in ("seconds", "cost", "output", "input") and all(a > 0 and b > 0 for a, b in pairs):
        # The usual ratio, so that one long task does not decide.
        middle, lo, hi = bootstrap_mean_ci([math.log(a / b) for a, b in pairs])
        out["ratio"] = math.exp(middle)
        out["ratio_ci"] = [math.exp(lo), math.exp(hi)]
        out["median_baseline"], out["median_riffs"] = median(p[1] for p in pairs), median(p[0] for p in pairs)
    return out


def sign_test(wins: int, losses: int) -> float:
    n, k = wins + losses, max(wins, losses)
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(k, n + 1)) / 2**n) if n else 1.0


def judged(out: Path, model: str, domain_of: dict[str, str]) -> dict:
    path = out / "judgments.jsonl"
    result: dict = {}
    for j in map(json.loads, path.read_text().splitlines()) if path.exists() else []:
        if j["model"] != model:
            continue
        for scope in ("all", domain_of[j["task"]], *(["new tasks"] if j["task"].startswith(NEW) else [])):
            box = result.setdefault(j["judge"], {}).setdefault(scope, {"riffs": 0, "baseline": 0, "tie": 0, "same_twice": 0, "scores": {}})
            box[j["winner"]] += 1
            if len(j["rounds"]) == 2:
                box["same_twice"] += j["rounds"][0]["better"] == j["rounds"][1]["better"]
            for r in j["rounds"]:
                for arm in ("baseline", "riffs"):
                    for aspect in ASPECTS:
                        box["scores"].setdefault(aspect, {}).setdefault(arm, []).append(r[arm][aspect])
    for scopes in result.values():
        for box in scopes.values():
            box["sign_test_p"] = sign_test(box["riffs"], box["baseline"])
            box["scores"] = {a: {arm: round(mean(v), 2) for arm, v in arms.items()} for a, arms in box["scores"].items()}
    return result


def build(out: Path) -> dict:
    found = rows(out)
    report: dict = {}
    for model in sorted({r["model"] for r in found}):
        mine = [r for r in found if r["model"] == model]
        domain_of = {r["task"]: r["domain"] for r in mine}
        scopes = {"five domains": [r for r in mine if r["domain"] != "control"], "new tasks": [r for r in mine if r["task"].startswith(NEW)], **{d: [r for r in mine if r["domain"] == d] for d in DOMAINS}}
        keys = ("correct", "facts", "quality", "seconds", "output", "input", "cost")
        with_riffs = [r for r in mine if r["arm"] == "riffs"]
        # A riff whose name was typed was not found by the model.
        to_find = [r for r in with_riffs if r["domain"] != "control" and not r.get("typed")]
        report[model] = {
            "trials": len(mine), "not_finished": [f"{r['task']} {r['arm']}" for r in mine if not r["finished"] or r["timed_out"]],
            "measures": {scope: {k: compare(part, k) for k in keys} for scope, part in scopes.items() if part},
            "judged": judged(out, model, domain_of),
            "discovery": {
                "right": sum(r["domain"] in {p.split("/")[0] for p in r["riffs"]["loaded"]} for r in to_find),
                "suggested": sum(r["domain"] in r["riffs"]["matched"] for r in to_find),
                "of": len(to_find),
                "control_loaded": sum(bool(r["riffs"]["loaded"]) for r in with_riffs if r["domain"] == "control"),
                "control_of": sum(r["domain"] == "control" for r in with_riffs),
                "mean_bytes_loaded": known_mean(r["riffs"]["bytes"] for r in with_riffs if r["riffs"]["loaded"]),
            },
            "tasks": [{"task": t, "domain": domain_of[t], **{arm: {
                "correct": mean(r["correct"] for r in mine if r["task"] == t and r["arm"] == arm),
                "quality": known_mean(r["quality"] for r in mine if r["task"] == t and r["arm"] == arm),
                "seconds": mean(r["seconds"] for r in mine if r["task"] == t and r["arm"] == arm),
                "cost": known_mean(r["cost"] for r in mine if r["task"] == t and r["arm"] == arm),
                "failed": sorted({f for r in mine if r["task"] == t and r["arm"] == arm for f in r["failed"]}),
            } for arm in ("baseline", "riffs") if any(r["task"] == t and r["arm"] == arm for r in mine)}} for t in sorted(domain_of, key=lambda t: (DOMAINS.index(domain_of[t]), t))],
        }
    return report


def percent(v: float) -> str:
    return f"{100 * v:.0f}%"


def markdown(report: dict) -> str:
    lines = []
    for model, r in report.items():
        lines += [f"## {model}", "", f"{r['trials']} trials. Not finished: {', '.join(r['not_finished']) or 'none'}.", "",
                  "| Tasks | n | Correct, baseline | Correct, riffs | Quality checks, baseline | Quality checks, riffs | Difference (95% CI) | Time | Cost |", "|---|---|---|---|---|---|---|---|---|"]
        for scope, m in r["measures"].items():
            c, q, s, k = m["correct"], m["quality"], m["seconds"], m["cost"]
            quality = f"{percent(q['baseline'])} | {percent(q['riffs'])} | {100 * q['delta']:+.0f} points ({100 * q['ci'][0]:+.0f} to {100 * q['ci'][1]:+.0f})" if q else " | | "
            lines.append(f"| {scope} | {c['tasks']} | {percent(c['baseline'])} | {percent(c['riffs'])} | {quality} | {s['ratio']:.2f}x ({s['ratio_ci'][0]:.2f} to {s['ratio_ci'][1]:.2f}) | {k['ratio']:.2f}x ({k['ratio_ci'][0]:.2f} to {k['ratio_ci'][1]:.2f}) |")
        lines += ["", "The mean task, baseline and riffs. Input tokens include cached ones, which cost a tenth or less. A stopped run has no known tokens or cost and is left out.", "",
                  "| Tasks | Seconds | Input tokens | Output tokens | Dollars |", "|---|---|---|---|---|"]
        for scope, m in r["measures"].items():
            pairs = [(m[key], shape) for key, shape in (("seconds", "{:.0f}"), ("input", "{:,.0f}"), ("output", "{:,.0f}"), ("cost", "{:.3f}"))]
            lines.append(f"| {scope} | " + " | ".join(f"{shape.format(v['baseline'])}, {shape.format(v['riffs'])}" if v else "" for v, shape in pairs) + " |")
        for judge, scopes in r["judged"].items():
            lines += ["", f"Blind comparison by {judge}:", "", "| Tasks | Riffs better | Baseline better | Tie | Sign test |", "|---|---|---|---|---|"]
            lines += [f"| {scope} | {b['riffs']} | {b['baseline']} | {b['tie']} | p = {b['sign_test_p']:.3f} |" for scope, b in scopes.items()]
        d = r["discovery"]
        lines += ["", f"Right riff loaded without being named: {d['right']} of {d['of']} (suggested in {d['suggested']}). Riffs loaded in ordinary coding tasks: {d['control_loaded']} of {d['control_of']}. Mean riff text loaded: {d['mean_bytes_loaded'] or 0:.0f} bytes.", ""]
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    report = build(args.out)
    (args.out / "report.json").write_text(json.dumps(report, indent=1) + "\n")
    print(markdown(report))


if __name__ == "__main__":
    main()
