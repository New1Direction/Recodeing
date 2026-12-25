#!/usr/bin/env python3
"""Asks a model which of two finished pages or drawings is better, without saying who made them.

    python3 judge.py DIR --judge claude-fable-5-2

Every pair is judged twice with the order swapped. A side wins only when it wins both times;
anything else is a tie, so a liking for the first picture cannot decide. Needs `claude`.
"""

from __future__ import annotations

import argparse
import base64
import io
import json
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from suite import TASKS  # noqa: E402

VIEWS = {
    "page": ["desktop.png", "phone.png"],
    "scroll": [f"stop{i}.png" for i in range(6)] + ["phone0.png", "phone1.png"],
    "drawing": ["drawing.png"],
}
ASPECTS = ("composition", "typography", "color", "fit", "polish")
SYSTEM = (
    "You are an experienced art director on a prize jury. You compare two answers to one brief from pictures of the "
    "finished work. Judge what is there, not what was attempted. Be strict about clutter, weak hierarchy, collisions, "
    "empty or broken areas, stock looks and hard-to-read text. Length and number of features are not quality."
)
ASK = (
    "Which answer would you sign? Give each a score from 1 to 10 for: composition; typography; color; fit (does it suit "
    "this subject and its readers, and would it be mistaken for any other site); polish (nothing broken, crooked, cut off "
    'or unreadable). Then answer with JSON only: {"first": {"composition": n, "typography": n, "color": n, "fit": n, '
    '"polish": n}, "second": {...}, "better": "first" | "second" | "tie", "reason": "one sentence"}'
)


def picture(path: Path) -> dict:
    from PIL import Image

    image = Image.open(path).convert("RGB")
    limit = 1400 if image.height > 2 * image.width else 1200
    image.thumbnail((limit, 2000))
    held = io.BytesIO()
    image.save(held, "PNG")
    return {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64.b64encode(held.getvalue()).decode()}}


def ask(model: str, content: list[dict]) -> dict:
    message = {"type": "user", "message": {"role": "user", "content": content}}
    with tempfile.TemporaryDirectory() as empty:
        done = subprocess.run(
            ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--model", model,
             "--tools", "", "--strict-mcp-config", "--setting-sources", "", "--system-prompt", SYSTEM],
            input=json.dumps(message) + "\n", capture_output=True, text=True, cwd=empty, timeout=400, check=False,
        )
    result = next((e for e in map(json.loads, filter(None, done.stdout.splitlines())) if e.get("type") == "result"), {})
    found = re.search(r"\{.*\}", result.get("result") or "", re.DOTALL)
    if not found:
        raise RuntimeError(f"no judgment: {(result.get('result') or done.stderr)[-200:]}")
    return {**json.loads(found.group()), "usage": result.get("usage")}


def compare(out: Path, judge: str, pair: dict) -> dict:
    task = next(t for t in TASKS if t.id == pair["task"])
    files = "\n\n".join(f"--- {name}\n{text[:2500]}" for name, text in task.files.items())
    brief = {"type": "text", "text": f"The brief:\n{task.prompt}\n\nIts files:\n{files}"}
    shown = {arm: [out / "work" / pair[arm] / "shots" / v for v in VIEWS[task.look]] for arm in ("baseline", "riffs")}
    row = {"task": task.id, "repeat": pair["repeat"], "model": pair["model"], "judge": judge}
    missing = [arm for arm, paths in shown.items() if not all(p.is_file() for p in paths)]
    if missing:
        # Nothing to look at loses to something; two missing answers are a tie.
        return {**row, "winner": "tie" if len(missing) == 2 else "riffs" if missing == ["baseline"] else "baseline", "missing": missing, "rounds": []}
    rounds = []
    for order in (("baseline", "riffs"), ("riffs", "baseline")):
        content = [brief]
        for title, arm in zip(("first", "second"), order):
            names = {"page": "desktop, then phone", "scroll": "six moments of the scroll, then two on a phone", "drawing": "the drawing"}[task.look]
            content.append({"type": "text", "text": f"The {title} answer ({names}):"})
            content += [picture(path) for path in shown[arm]]
        content.append({"type": "text", "text": ASK})
        said = ask(judge, content)
        better = {"first": order[0], "second": order[1]}.get(said.get("better"), "tie")
        rounds.append({"better": better, order[0]: said["first"], order[1]: said["second"], "reason": said.get("reason", "")[:400], "usage": said["usage"]})
    votes = {r["better"] for r in rounds}
    return {**row, "winner": votes.pop() if len(votes) == 1 else "tie", "rounds": rounds}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    parser.add_argument("--judge", default="claude-fable-5-2")
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    looks = {t.id for t in TASKS if t.look}
    pairs: dict[tuple, dict] = {}
    for line in (args.out / "trials.jsonl").read_text().splitlines():
        r = json.loads(line)
        if r["task"] in looks:
            pairs.setdefault((r["model"], r["task"], r["repeat"]), {"task": r["task"], "repeat": r["repeat"], "model": r["model"]})[r["arm"]] = r["folder"]
    path = args.out / "judgments.jsonl"
    done = {(j["judge"], j["model"], j["task"], j["repeat"]) for j in map(json.loads, path.read_text().splitlines())} if path.exists() else set()
    todo = [p for key, p in pairs.items() if "baseline" in p and "riffs" in p and (args.judge, *key) not in done]

    def one(pair: dict) -> None:
        try:
            row = compare(args.out, args.judge, pair)
        except (RuntimeError, ValueError, KeyError, subprocess.TimeoutExpired) as error:
            print(f"{pair['task']}: not judged, {error}", flush=True)
            return
        with open(path, "a", encoding="utf-8") as log:
            log.write(json.dumps(row) + "\n")
        print(f"{pair['task']:28} {row['winner']}", flush=True)

    with ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(one, todo))


if __name__ == "__main__":
    main()
