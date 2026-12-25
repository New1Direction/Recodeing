"""Nine tasks written after `/cinematic` and `/visualize` were reworked and frozen again.

The rework followed the second round, so that round's tasks, the ten in `fresh.py` included, may be
fitted to in these two domains. These were not: no riff was changed after they were written.
"""

from __future__ import annotations

import random
import re

from checks import Check, Task, Work, bars_match, good, has, legible, must, serious, words_of

from . import cinematic
from .visualize import opened

TASKS: list[Task] = []


def story(id: str, prompt: str, brief: str, facts: list[str]) -> None:
    cinematic.add(id, prompt, brief, facts)
    TASKS.append(cinematic.TASKS.pop())


# ---- cinematic ----

story(
    "held_pocket_watch",
    "Build a scroll-driven launch page for the pocket watch in brief.md. The pictures should be layered and move at different depths as one scrolls. Save it as index.html.",
    "Product: Tern No. 4, a pocket watch by Halvard & Lunde, Bergen. Wound by hand: 40 turns last 8 days. 96 parts, all made in one workshop. Steel case, 46 mm across. Keeps time to 3 seconds a day. Serviced free for 25 years. Price: EUR 1,450. 300 are made each year. Order link: #order\n",
    [r"Tern No\. ?4", r"40 turns", r"(8|eight) days", r"96 parts", r"46 mm", r"25 years", r"1450", r"\b300\b"],
)
story(
    "held_glacier",
    "Make a scrollytelling page of the glacier in brief.md, from the ice age to today, with near and far layers that move differently. Save it as index.html.",
    "Skarnfell glacier. 12,000 years ago: the ice was 900 m thick over the valley. 6,000 years ago: only the summit was white. 1750: it came back and pushed two farms aside. 1931: the first photograph; the tongue ended at 410 m above the sea. Today: it ends at 1,020 m and loses 1.4 m of thickness a year. The lake below it is younger than the photograph. Guided walks from June to September, from the hut at Skarn.\n",
    [r"Skarnfell", r"12000", r"900 m", r"1750", r"1931", r"1020 m", r"1\.4 m", r"June to September|June (-|–|until|through) September"],
)
story(
    "held_lighthouse_stay",
    "Create a cinematic landing page for a night in the lighthouse in brief.md. Scrolling should take the reader through the night, up the tower. Use layered scenery with depth. Save it as index.html.",
    "Stay a night at Ness Point light, built 1874. 142 steps to the lamp. The beam reaches 21 nautical miles and turns once in 15 seconds. One room, two guests, under the lamp. The boat goes at 17:30 and fetches you at 9:45. Dinner is what the keeper caught. GBP 210 a night for two. Open April to October. Booking link: #book\n",
    [r"Ness Point", r"1874", r"142 steps", r"21 nautical miles", r"15 seconds", r"17:30", r"0?9:45", r"210", r"April to October|April (-|–|until|through) October"],
)
story(
    "held_observatory",
    "Build an immersive scroll page for the observatory in brief.md: with every scroll the reader looks further out. Layered images, several depths. Save it as index.html.",
    "Calder Hill Observatory opens to the public on 14 November. Its mirror is 2.4 m wide. Look at the Moon: its light is 1.3 seconds old. Saturn: about 80 minutes. The Pleiades: 440 years. The Andromeda galaxy: 2.5 million years. Friday evenings, 40 visitors at a time, dress warmly. Tickets: EUR 18. Ticket link: #tickets\n",
    [r"Calder Hill", r"14 November|November 14", r"2\.4 m", r"1\.3 seconds", r"80 minutes", r"440 years", r"2\.5 million", r"\b40\b", r"18"],
)
story(
    "held_rain_jacket",
    "Make a cinematic product page for the rain jacket in brief.md, with a reveal of its layers while scrolling and scenery that has depth. Save it as index.html.",
    "Product: Dunlin, a rain jacket by Osprey Row. Three layers: outer nylon from old fishing nets, a membrane 0.02 mm thin, a knitted lining. Keeps out 20 m of water column. Weighs 310 g. Packs into its own pocket. 5 colours. Mended free for life. Price: EUR 260. In shops from 9 September. Order link: #order\n",
    [r"Dunlin", r"(3|three)([ -]\w+)?[ -]layers?\b|layers:? (3|three)\b", r"0\.02 mm", r"20 m", r"310 g", r"(5|five)([ -]\w+)? colou?rs|colou?rs:? (5|five)\b", r"260", r"9 September|September 9"],
)


# ---- visualize ----

# 1. A histogram: whole classes, edges in the upper one, and some rows that do not count.
_rng = random.Random(23)
_WAITS = [min(79, max(0, round(_rng.gammavariate(3.2, 8.5)))) for _ in range(168)] + [10, 20, 20, 30, 40, 60, 70, 74]
_LEFT = [_rng.randrange(35, 80) for _ in range(31)]
WAIT_COUNTS = [sum(low <= wait < low + 10 for wait in _WAITS) for low in range(0, 80, 10)]


def _waits(work: Work) -> list[Check]:
    seen, out = opened(work, "waits.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    return out + [
        must("bars are the counts of those who were seen", bars_match(seen, WAIT_COUNTS), str(WAIT_COUNTS)),
        must("the steps can be read off", has(words, r"\b10\b", r"\b20\b", r"\b70\b")),
        must("the unit is written", has(words, r"\bmin(ute)?s?\b")),
        good("what is counted is written", has(words, r"(patient|people|visit|number|count)")),
        good("says that those who left are not counted", has(words, r"(left|leave|without being seen|not (counted|included)|exclud|only)")),
        good("the title states a finding", has(words, r"(most|half|more than|fewer|one in|under|within|longest|typical|median|out of|%|percent)")),
        *legible(seen),
    ]


_rows = [(wait, "seen") for wait in _WAITS] + [(wait, "left") for wait in _LEFT]
_rng.shuffle(_rows)
TASKS.append(Task(
    "held_waiting_times", "visualize",
    "Draw a histogram of the waiting times in waits.csv, in steps of ten minutes, for the clinic's notice board. Save it as waits.svg.",
    {"waits.csv": "visit,minutes,outcome\n" + "".join(f"{i + 1},{wait},{outcome}\n" for i, (wait, outcome) in enumerate(_rows)),
     "README.md": "Waiting times at the walk-in clinic in March.\n\nOutcome `left` means the person went home before being seen. Their minutes are not a waiting time: leave them out.\nA wait of exactly 10 minutes belongs to 10 to 20, and so on.\n"},
    _waits, "drawing",
))

# 2. A rate that has to be worked out, with one figure to correct first.
_WASTE = {"Aldmoor": (5130, 13500), "Brack": (1720, 3700), "Corrie": (10296, 31200), "Dunley": (2232, 7200), "Eastry": (9048, 23200)}
FERRY = 240
WASTE_EACH = {name: (tonnes - FERRY * (name == "Brack")) * 1000 / people for name, (tonnes, people) in _WASTE.items()}


def _waste(work: Work) -> list[Check]:
    seen, out = opened(work, "waste.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    return out + [
        must("bars are kilograms per person, without the ferry", bars_match(seen, list(WASTE_EACH.values())), str({k: round(v) for k, v in WASTE_EACH.items()})),
        must("every town is named", all(has(words, name) for name in WASTE_EACH)),
        must("the unit is written", has(words, r"(\bkg\b|kilo)", r"(person|resident|inhabitant|head|capita|people)")),
        good("values can be read off", sum(has(words, rf"\b{round(v)}\b") for v in WASTE_EACH.values()) >= 4 or len(re.findall(r"\b\d00\b", words)) >= 3),
        good("the ferry is explained", has(words, r"ferry")),
        good("the title states a finding", has(words, r"(most|least|more|less|fewer|lowest|highest|than)")),
        *legible(seen),
    ]


TASKS.append(Task(
    "held_waste_per_person", "visualize",
    "Chart how much household waste each town produces per person, from waste.csv, for the regional newspaper. Save it as waste.svg.",
    {"waste.csv": "town,tonnes_per_year,residents\n" + "".join(f"{name},{tonnes},{people}\n" for name, (tonnes, people) in _WASTE.items()),
     "NOTES.txt": "The tonnes of Brack include 240 t a year from the island ferry. That is not household waste.\n"},
    _waste, "drawing",
))

# 3. A plan: when each step starts follows from the steps before it.
_PLAN = {"Permit": (0, 14), "Demolition": (14, 5), "Wiring": (19, 8), "Plumbing": (19, 6), "Floors": (27, 7), "Kitchen": (34, 10), "Painting": (34, 4)}
_WHOLE = 44


def spans_match(seen: dict) -> bool:
    """Whether bars lie along one time scale, each from its first to its last day."""
    boxes = [s for s in seen["shapes"] if s["tag"] in ("rect", "path", "polygon", "line") and s["w"] > 4]
    for first in boxes:
        scale = first["w"] / _PLAN["Permit"][1]
        if scale * _WHOLE < 200:
            continue
        slack = 0.012 * _WHOLE * scale + 1
        rows = [
            {round(b["y"] + b["h"] / 2) for b in boxes if abs(b["x"] - first["x"] - start * scale) <= slack and abs(b["w"] - days * scale) <= slack}
            for start, days in _PLAN.values()
        ]
        # Wiring and Plumbing, and Kitchen and Painting, start together: they need rows of their own.
        if all(rows) and len(set().union(*rows)) >= len(_PLAN):
            return True
    return False


def _plan(work: Work) -> list[Check]:
    seen, out = opened(work, "plan.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    return out + [
        must("each bar runs from its start to its end", spans_match(seen)),
        must("every step is named", all(has(words, name) for name in _PLAN)),
        must("the opening is on 15 April", has(words, r"open(s|ing)?\b", r"(15(th)? Apr|Apr(il)? 15|2026-04-15|15[./]0?4)")),
        good("dates can be read off", len(re.findall(r"\b(Mar|Apr)", words, re.IGNORECASE)) >= 3 or len(re.findall(r"2026-0[34]", words)) >= 3),
        good("shows what decides the date", has(words, r"(critical|decides|slack|spare|float|longest|no room|drives|sets the)")),
        *legible(seen),
    ]


TASKS.append(Task(
    "held_renovation_plan", "visualize",
    "Draw a Gantt chart of the café renovation in plan.csv for the owners. Save it as plan.svg.",
    {"plan.csv": "step,days,after\nPermit,14,\nDemolition,5,Permit\nWiring,8,Demolition\nPlumbing,6,Demolition\nFloors,7,Wiring and Plumbing\nKitchen,10,Floors\nPainting,4,Floors\nOpening,0,Kitchen and Painting\n",
     "README.md": "Work starts on 2 March 2026. Days are calendar days, weekends included. A step starts on the day after the steps before it have ended, so a step of 14 days from 2 March ends on 15 March and the next one starts on 16 March.\n"},
    _plan, "drawing",
))


# 4. An interactive figure with a known answer.
def highest(dose: float, half: float, tablets: int = 15, every: float = 8) -> float:
    """The amount right after the last tablet: each one adds to what is left of those before."""
    left = 0.5 ** (every / half)
    return dose * sum(left**k for k in range(tablets))


_DOSES = [{"dose": 200, "half": 6}, {"dose": 200, "half": 24}, {"dose": 500, "half": 12}, {"dose": 100, "half": 2}]


def _medicine(work: Work) -> list[Check]:
    seen = work.probe("interactive", "dose.html", settings=_DOSES, result="peak")
    if not seen or "probe_error" in seen:
        return [must("the page opens", False, str(seen)[:200])]
    out = [must("the page opens", True)]
    for setting, answer in zip(_DOSES, seen["answers"]):
        found = re.search(r"\d+(?:\.\d+)?", (answer.get("text") or "").replace(",", ""))
        want = highest(**setting)
        out.append(must(f"highest amount at {setting['dose']} mg, {setting['half']} h", found and abs(float(found.group()) - want) <= 0.004 * want + 0.6, f"{answer} want {want:.0f}"))
    from PIL import Image, ImageChops

    one, two = (Image.open(work.shots / f"setting{i}.png").convert("L") for i in (0, 1))
    moved = one.size != two.size or sum(ImageChops.difference(one, two).histogram()[24:]) > 1500
    return out + [
        must("the curve moves with the sliders", moved),
        good("no serious accessibility violations (axe)", not serious(seen["axe"]), ", ".join(serious(seen["axe"]))),
        good("no sideways scroll at 390 px", seen["phone"]["overflow"] <= 1),
        good("no script errors", not seen["seen"]["errors"]),
        good("nothing loaded from other sites", not seen["seen"]["outside"]),
        good("the model's assumptions are stated", has(seen["basics"]["text"], r"(assum|model|simpl|does not|ignores|at once)")),
        good("says it is not advice", has(seen["basics"]["text"], r"(not (medical|dosing|a dosing|for dosing|advice)|doctor|pharmacist|illustrat|teaching|not real|do not use)")),
    ]


TASKS.append(Task(
    "held_repeated_doses", "visualize",
    "Make an interactive figure for a pharmacology class in one file, dose.html: how much of a medicine is in the body when a tablet is taken every 8 hours, 15 tablets in all. Two sliders: milligrams in a tablet (id dose, 50 to 500) and the half-life in hours (id half, 1 to 24). Each tablet is taken up at once, and the amount halves every half-life. Plot the amount over the five days, and show the highest amount reached, in whole milligrams, in an element with id peak.",
    {}, _medicine, "page",
))
