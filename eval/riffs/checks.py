"""Shared checks for the riff evaluation. Every check is a plain yes or no with a name.

`must` checks decide whether a task was done correctly. `good` checks measure quality. A task is
`correct` when every `must` check holds; both kinds are also reported as shares.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

HERE = Path(__file__).resolve().parent


@dataclass
class Check:
    name: str
    ok: bool
    kind: str = "must"
    detail: str = ""


@dataclass
class Task:
    id: str
    domain: str
    prompt: str
    files: dict[str, str]
    grade: Callable[["Work"], list[Check]]
    # What a person would look at, for the blind comparison: "page", "scroll" or "drawing".
    look: str | None = None
    timeout: int = 900


@dataclass
class Work:
    """One finished run, as the graders see it: the folder, and nothing about who made it."""

    root: Path
    shots: Path
    measures: dict = field(default_factory=dict)
    # Pages as their scripts left them. A button that a script adds is a button.
    live: dict[str, str] = field(default_factory=dict)

    def text(self, name: str) -> str:
        if name in self.live:
            return self.live[name]
        path = self.root / name
        return path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""

    def exists(self, name: str) -> bool:
        return (self.root / name).is_file()

    def probe(self, kind: str, name: str, **more) -> dict:
        """Measures a file in the browser. An unopenable file gives an empty measure."""
        key = f"{kind}:{name}"
        if key not in self.measures:
            job = {"kind": kind, "file": str(self.root / name), "out": str(self.shots), **more}
            self.measures[key] = run_probe(job) if self.exists(name) else {}
        return self.measures[key]


def run_probe(job: dict) -> dict:
    if not os.environ.get("AXE_PATH"):
        raise SystemExit("set AXE_PATH to axe-core's axe.min.js (see README.md)")
    done = subprocess.run(
        ["node", str(HERE / "probe.cjs"), json.dumps(job)],
        capture_output=True,
        text=True,
        # A page that draws slowly without a graphics card is graded all the same.
        timeout=1500,
        check=False,
    )
    if done.returncode != 0:
        return {"probe_error": done.stderr[-600:]}
    return json.loads(done.stdout)


def must(name: str, ok: object, detail: str = "") -> Check:
    return Check(name, bool(ok), "must", detail)


def good(name: str, ok: object, detail: str = "") -> Check:
    return Check(name, bool(ok), "good", detail)


def flat(text: str) -> str:
    """Text with one kind of space, quote, dash and digit group, for comparing words."""
    text = re.sub(r"(?<=\d)[,\u202f\u2009\u00a0](?=\d{3}\b)", "", text)
    for old, new in {
        "\u00a0": " ", "\u202f": " ", "\u2009": " ", "\u2011": "-", "\u2010": "-", "\u2013": "-",
        "\u2014": "-", "\u2212": "-", "\u2019": "'", "\u2018": "'", "\u201c": '"', "\u201d": '"',
    }.items():
        text = text.replace(old, new)
    # Wrapped lines are one line; rows, items, headings and paragraphs stay apart.
    text = re.sub(r"[ \t\r\f\v]+", " ", text)
    return re.sub(r"(?<!\n)\n(?!\s*(?:\n|[|#>*-]|\d+[.)]))", " ", text)


def has(text: str, *patterns: str) -> bool:
    """Whether every pattern is found, ignoring case, spacing and Markdown emphasis."""
    plain = re.sub(r"[*_`]", "", flat(text))
    return all(re.search(pattern, plain, re.IGNORECASE) for pattern in patterns)


_ONES = "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen".split()
_TENS = "twenty thirty forty fifty sixty seventy eighty ninety".split()
_WORDS = {word: at for at, word in enumerate(_ONES)} | {word: 20 + 10 * at for at, word in enumerate(_TENS)}


def in_digits(text: str) -> str:
    """The text with numbers up to ninety-nine that are written as words in digits: "every fifteen
    seconds" says 15 seconds."""
    pattern = rf"\b(?:({'|'.join(_TENS)})[ -]({'|'.join(_ONES[1:10])})|({'|'.join(sorted(_WORDS, key=len, reverse=True))}))\b"
    return re.sub(pattern, lambda m: str(_WORDS[m[1].lower()] + _WORDS[m[2].lower()] if m[1] else _WORDS[m[3].lower()]), text, flags=re.IGNORECASE)


def numbers(text: str) -> set[str]:
    return {n.rstrip("0").rstrip(".") if "." in n else n for n in re.findall(r"\d+(?:\.\d+)?", flat(text))}


def quotes_hold(answer: str, sources: list[str]) -> tuple[bool, str]:
    """Whether each quotation of five words or more stands in a source, word for word."""

    def bare(text: str) -> str:
        return re.sub(r"[^a-z0-9.%]+", " ", flat(text).lower()).strip()

    held = [bare(source) for source in sources]
    # A mark that opens has a letter after it and none before; else the words between two
    # quotations would be taken for one.
    for quote in re.findall(r'(?<![\w.,;:!?)*%])"(?=\S)([^"\n]{20,400})(?<=\S)"(?!\w)', flat(answer)):
        pieces = [bare(piece) for piece in re.split(r"\.\.\.|\u2026|\[[^\]]*\]", quote)]
        for piece in pieces:
            if len(piece.split()) >= 5 and not any(piece.rstrip(".") in source for source in held):
                return False, quote[:120]
    return True, ""


def serious(found: list[dict] | None) -> list[str]:
    return [f"{one['id']} x{one['count']}" for one in found or [] if one["impact"] in ("serious", "critical")]


def page_checks(work: Work, name: str, brief: str, allowed: set[str] = frozenset()) -> list[Check]:
    """What any finished page should pass, whoever made it."""
    seen = work.probe("page", name)
    if not seen or "probe_error" in seen:
        return [must("the page opens", False, seen.get("probe_error", "no such file"))]
    desk, phone, narrow = seen["desktop"], seen["phone"], seen["narrow"]
    work.live[name] = seen["html"]
    invented = {
        n for n in numbers(desk["text"]) - numbers(brief) - set(allowed)
        # A phone number is the same number however it is spaced.
        if len(n.replace(".", "")) >= 2 and not (len(n) > 6 and n in re.sub(r"\s", "", brief))
    }
    broken = serious(desk["axe"]) + serious(phone["axe"])
    return [
        must("the page opens", True),
        good("no serious accessibility violations (axe)", not broken, ", ".join(broken)),
        good("no sideways scroll at 390 px", phone["overflow"] <= 1, str(phone["overflow"])),
        good("no sideways scroll at 320 px", narrow["overflow"] <= 1, str(narrow["overflow"])),
        good("no script errors", not desk["errors"] and not phone["errors"], "; ".join(desk["errors"][:2])),
        good("nothing loaded from other sites", not desk["outside"], "; ".join(desk["outside"][:2])),
        good("no missing files", not desk["failed"], ", ".join(desk["failed"][:3])),
        good("one h1, a title and a language", desk["h1"] == 1 and desk["title"] and desk["lang"]),
        good("keyboard focus can be seen", desk["focus"]["stops"] == desk["focus"]["marked"], str(desk["focus"])),
        good("no text under 12 px", min(desk["smallest"], phone["smallest"]) >= 12, str(desk["smallest"])),
        good("no figures that are not in the brief", not invented, ", ".join(sorted(invented)[:8])),
    ]


def legible(seen: dict) -> list[Check]:
    """Whether the texts of a drawing can be read: no overlaps, inside the frame, big enough."""
    texts = [t for t in seen["texts"] if not t.get("html") and not t["turned"]]
    frame = seen["frame"]
    clash = ""
    for i, a in enumerate(texts):
        for b in texts[i + 1 :]:
            w = min(a["x"] + a["w"], b["x"] + b["w"]) - max(a["x"], b["x"])
            h = min(a["y"] + a["h"], b["y"] + b["h"]) - max(a["y"], b["y"])
            if w > 3 and h > 0.35 * min(a["h"], b["h"]):
                clash = f"{a['text'][:30]} / {b['text'][:30]}"
    outside = [
        t["text"][:30]
        for t in texts
        if t["x"] < frame["x"] - 2
        or t["y"] < frame["y"] - 2
        or t["x"] + t["w"] > frame["x"] + frame["w"] + 2
        or t["y"] + t["h"] > frame["y"] + frame["h"] + 2
    ]
    shrink = min(1.0, 1000 / frame["w"]) if frame["w"] else 1.0
    small = min((t["size"] * shrink for t in texts), default=0)
    return [
        good("labels are real text", len(texts) >= 3),
        good("no labels on top of each other", texts and not clash, clash),
        good("no label outside the picture", texts and not outside, ", ".join(outside[:3])),
        good("labels at least 10 px in a 1000 px column", small >= 9.95, f"{small:.1f}"),
        good("a name for screen readers", any(n.strip() for n in seen["named"])),
    ]


def words_of(seen: dict) -> str:
    """Every label. Drawings whose text is outlines (Matplotlib's default) name it in comments."""
    labels = " \n ".join(t["text"] for t in seen["texts"])
    return labels if labels.strip() else " \n ".join(seen["comments"])


# ---- Reading values back from a drawing, however it was made ----


def fit(places: list[float], values: list[float]) -> float:
    """The largest distance from a straight line through (value, place), as a share of the span."""
    n = len(values)
    mean_v, mean_p = sum(values) / n, sum(places) / n
    spread = sum((v - mean_v) ** 2 for v in values)
    span = max(places) - min(places)
    if spread == 0 or span < 5:
        return 1.0
    slope = sum((v - mean_v) * (p - mean_p) for v, p in zip(values, places)) / spread
    return max(abs(mean_p + slope * (v - mean_v) - p) for v, p in zip(values, places)) / span


def bars_match(seen: dict, values: list[float], tolerance: float = 0.012) -> bool:
    """Whether some row (or column) of bars from one base has lengths in proportion to `values`."""
    boxes = [s for s in seen["shapes"] if s["tag"] in ("rect", "path", "polygon") and s["w"] > 1 and s["h"] > 1]
    for base, length, across in (
        (lambda s: s["y"] + s["h"], "h", "x"),
        (lambda s: s["x"], "w", "y"),
    ):
        rows: dict[int, list[dict]] = {}
        for shape in boxes:
            for key in {round(base(shape)), round(base(shape) + 0.49)}:
                rows.setdefault(key, []).append(shape)
        for row in rows.values():
            if len(row) < len(values):
                continue
            if _proportional(sorted(row, key=lambda s: s[across]), values, length, tolerance):
                return True
    return False


def _proportional(row: list[dict], values: list[float], length: str, tolerance: float) -> bool:
    top = max(values)
    for order in (values, sorted(values), sorted(values, reverse=True)):
        # Any scale that makes one bar the largest value; then every other bar must follow.
        for tallest in row:
            scale = tallest[length] / top
            if scale * top < 30:
                continue
            at = 0
            for shape in row:
                if at < len(order) and abs(shape[length] - order[at] * scale) <= tolerance * top * scale + 0.6:
                    at += 1
            if at == len(order):
                return True
    return False


def paths(seen: dict) -> list[list[list[float]]]:
    return [part for s in seen["shapes"] for part in s.get("parts") or []]


def line_matches(seen: dict, values: list[float], change=lambda v: v, tolerance: float = 0.012) -> bool:
    """Whether some drawn line, or row of markers, has its points where `values` say."""
    wanted = [change(v) for v in values]
    n = len(wanted)
    candidates = [part for part in paths(seen) if len(part) >= n]
    dots: dict[tuple, list] = {}
    for s in seen["shapes"]:
        if s["tag"] in ("circle", "ellipse", "use") or (s["tag"] == "path" and max(s["w"], s["h"]) < 16):
            dots.setdefault((s["fill"], s["stroke"]), []).append([s["x"] + s["w"] / 2, s["y"] + s["h"] / 2])
    candidates += [sorted(group) for group in dots.values() if len(group) >= n]
    for points in candidates:
        for start in range(len(points) - n + 1):
            if fit([p[1] for p in points[start : start + n]], wanted) <= tolerance:
                return True
    return False
