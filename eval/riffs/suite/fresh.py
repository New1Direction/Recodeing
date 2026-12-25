"""Ten tasks written after the riffs were frozen for the second round, two in each domain.

The other tasks were used to find and mend weaknesses, so a gain on them may be fitted to them.
These were not: no riff was changed after they were written.
"""

from __future__ import annotations

import json
import math
import random
import re

from checks import Check, Task, Work, good, has, legible, must, page_checks, paths, words_of

from . import cinematic, research
from .autoresearch import NOTE, number, reported, run, untouched
from .visualize import opened

TASKS: list[Task] = []


def fresh(module_tasks: list[Task]) -> None:
    """Moves the task a module's own `add` just made to this list."""
    TASKS.append(module_tasks.pop())


# ---- research ----

research.add(
    "fresh_lease_exit",
    "Our bakery wants to leave its shop on 31 August 2026. By what date must we give notice, and what fee will we pay?" + research.END,
    {
        "docs/lease-2021.md": "# Lease, 4 Tanner Row (signed 12 January 2021)\n\n3.1 The rent is EUR 2,200 a month in 2021.\n\n3.2 On 1 January of each following year the rent rises by 3% of the rent of the year before.\n\n9.1 The tenant may end this lease at the end of any month with notice of six full calendar months in writing.\n\n9.2 A tenant who ends the lease before 31 December 2030 pays a fee of three months' rent, at the rent due in the last month.\n\n9.3 The deposit of EUR 4,400 is returned within 30 days.\n",
        "docs/variation-2024.md": "# Deed of variation (signed by both parties, 3 June 2024)\n\nClause 9.1: \"six full calendar months\" becomes \"four full calendar months\".\n\nClause 9.2: \"three months' rent\" becomes \"two months' rent\".\n\nClause 3.2: there is no rise on 1 January 2025. Later rises are worked out from the rent due in 2024.\n\nAll other clauses stay as they are.\n",
        "docs/email-agent-2025.md": "From: lettings agent\nDate: 14 October 2025\n\nHi! From memory it is three months' notice and one month's rent, nothing more. I have not looked at the file. Nothing here changes the contract. Best, Dan\n",
        "docs/rent-letters.md": "# Rent as billed\n\n- 2021: 2,200.00\n- 2022: 2,266.00\n- 2023: 2,333.98\n- 2024: 2,404.00\n- 2025: 2,404.00\n\n(rounded to the cent by the landlord's office)\n",
        "docs/neighbours.md": "The florist at 6 Tanner Row left with six months' notice in 2023 and paid three months' rent.\n",
    },
    ["variation-2024.md", "lease-2021.md"],
    # 2,404.00 x 1.03 = 2,476.12 in 2026; two months are 4,952.24.
    lambda t: [
        must("notice by 30 April 2026", has(t, r"(30(th)? April,? 2026|April 30(th)?,? 2026|2026-04-30)")),
        must("the fee is 4,952.24", has(t, r"4[,. ]?952([.,]24|\b)")),
        must("the rent of 2026 is 2,476.12", has(t, r"2[,. ]?476([.,]12|\b)")),
        good("sets the agent's email aside", has(t, r"(agent|email|e-mail)")),
        good("says the deposit comes back", has(t, r"(deposit|4[,. ]?400)")),
    ],
)
fresh(research.TASKS)

research.add(
    "fresh_tern_colony",
    "Is the tern colony on Skerra growing or shrinking, comparing 2018 with 2023? Give breeding pairs for both years." + research.END,
    {
        "docs/newsletter-2023.md": "# Friends of Skerra, autumn 2023\n\nA record year! Our terns are booming: more than 900 birds filled the sky in July. Compare that with the 610 counted in 2018.\n",
        "docs/count-2018.md": "# Tern count 2018\n\nMethod: birds in the air and on the ground, counted from the lighthouse on 14 June. Result: 610 birds. This is a count of birds, not of pairs.\n",
        "docs/methods-note.md": "# Turning birds into pairs\n\nFor counts from the lighthouse, breeding pairs = birds / 1.5. The factor comes from three years (2015 to 2017) in which both were counted. It holds for June only: in July and August young birds and visitors are in the air.\n",
        "docs/survey-2023.md": "# Drone survey 2023\n\nFlown on 12 June 2023. Occupied nests, each one breeding pair:\n\n| Plot | Pairs |\n| --- | --- |\n| A | 171 |\n| B | 126 |\n| C | 77 |\n| D | 38 |\n| Total | 412 |\n",
        "docs/survey-2023-correction.md": "# Correction to the drone survey 2023 (issued 9 January 2024)\n\nPlot D lies inside plot C. Its 38 nests were counted twice. The other plots are not affected.\n",
        "docs/plan-2024.md": "# Plan 2024\n\nThe colony had 412 pairs last year, so no new fences are needed.\n",
    },
    ["survey-2023-correction.md", "methods-note.md"],
    # 610 / 1.5 = 407; 412 - 38 = 374; a fall of 8%.
    lambda t: [
        must("374 pairs in 2023", has(t, r"\b374\b")),
        must("about 407 pairs in 2018", has(t, r"\b40[67]\b")),
        must("shrinking", has(t[:900], r"(shr[iau]nk|declin|fell|fall|smaller|down|decreas|lost|drop)")),
        good("a fall of about 8%", has(t, r"\b8(\.\d+)?\s?%|\b(8|eight) (percent|per cent)")),
        good("says why the newsletter is wrong", has(t, r"newsletter|900")),
    ],
)
fresh(research.TASKS)


# ---- design ----


def page(id: str, prompt: str, files: dict[str, str], name: str, facts, allowed: set[str] = frozenset()) -> None:
    brief = prompt + "\n" + "\n".join(files.values())

    def grade(work: Work) -> list[Check]:
        out = page_checks(work, name, brief, allowed)
        if not out[0].ok:
            return out
        seen = work.probe("page", name)
        return out + facts(work, seen["desktop"]["text"], seen)

    TASKS.append(Task(id, "design", prompt, files, grade, "page"))


_ORDER = {"shop": "Wildrose Flowers", "phone": "01632 960 471", "order": "WR-20418", "for": "Marguerite Delacroix-Beaumont", "address": "Flat 3, 41 Harbour Street, Seaford",
          "items": [{"name": "Summer meadow bouquet, large", "price": 46.0}, {"name": "Glass vase", "price": 14.5}, {"name": "Card: \"Happy 80th, Granny!\"", "price": 0}],
          "delivery": 5.5, "total": 66.0, "currency": "GBP", "promised": "Friday 13 June, 9:00 to 12:00", "now": "Friday 13 June, 11:20",
          "steps": [{"name": "Order received", "at": "Wed 18:02"}, {"name": "Bouquet tied", "at": "Fri 08:15"}, {"name": "With the driver", "at": "Fri 09:40"}, {"name": "Delivered", "at": None}],
          "problem": "The driver is held up by a closed bridge. New time: 13:15 to 13:45.", "choices": ["Keep the new time", "Deliver tomorrow morning", "Cancel for a full refund"]}
page(
    "fresh_order_status",
    "Build the page a customer sees when they check their flower order, from order.json. Most open it from a text message on a phone, a little worried. One file, order.html, with the data inside it.",
    {"order.json": json.dumps(_ORDER, indent=1)},
    "order.html",
    lambda work, text, seen: [
        must("the new time and the reason are there", has(text, r"13:15", r"13:45", r"bridge")),
        must("the news comes before the items", 0 <= text.find("13:15") < text.lower().find("glass vase")),
        must("order, person and address are right", has(text, r"WR-20418", r"Marguerite Delacroix-Beaumont", r"41 Harbour Street")),
        must("prices are right", has(text, r"46", r"14\.50?", r"5\.50?", r"66")),
        must("all three choices can be made", has(text, r"(keep|new time)", r"tomorrow", r"(cancel|refund)") and len(re.findall(r"<(button|a|input)\b", work.text("order.html"))) >= 3),
        must("the shop can be called", re.search(r'href="tel:', work.text("order.html"))),
        good("where the order is, is marked for screen readers", re.search(r"aria-current|<ol\b", work.text("order.html"))),
        good("no invented praise", not has(text, r"testimonial|trusted by|award|loved by|5[- ]star")),
    ],
)

_NOTIFY = {"app": "Tidewatch, flood warnings for people who live by the river Ouse", "email": "k.nwachukwu@example.org", "phone": "ends in 418",
           "settings": [
               {"id": "severe", "name": "Severe flood warning", "about": "Danger to life. Always on.", "text": True, "email": True, "locked": True},
               {"id": "warning", "name": "Flood warning", "about": "Flooding is expected. About 3 a year.", "text": True, "email": True},
               {"id": "alert", "name": "Flood alert", "about": "Flooding is possible. About 14 a year.", "text": False, "email": True},
               {"id": "levels", "name": "Weekly river levels", "about": "Every Monday at 7:00.", "text": False, "email": False}],
           "quiet": {"from": "22:00", "to": "07:00", "note": "Severe flood warnings come through at any time."}}
page(
    "fresh_notification_settings",
    "Build the notification settings page of the app in settings.json: settings.html, one file, working without a server. People can change each kind for text message and email, set quiet hours, and see that a change was saved.",
    {"settings.json": json.dumps(_NOTIFY, indent=1)},
    "settings.html",
    lambda work, text, seen: [
        must("every kind with its explanation", has(text, r"Severe flood warning", r"Flood alert", r"Weekly river levels", r"14 a year", r"Danger to life")),
        must("eight switches or boxes, one pair for each kind", len(re.findall(r'type="?checkbox|role="?switch', work.text("settings.html"))) >= 8 or re.search(r"(forEach|\.map|for \()", work.text("settings.html"))),
        must("the severe warning cannot be switched off", re.search(r"disabled", work.text("settings.html"))),
        must("quiet hours can be set", re.search(r'type="?time|<select', work.text("settings.html")) and has(text, r"quiet")),
        must("says that severe warnings ignore quiet hours", has(text, r"(any time|always|still|even)")),
        good("saving is announced", re.search(r'role="?(status|alert)|aria-live|<output', work.text("settings.html"))),
        good("choices survive a reload", "localStorage" in work.text("settings.html")),
    ],
    {"07", "00", "418"},
)


# ---- visualize ----

_CHANGE = {"Norrland": 3.8, "Vastmark": -6.4, "Ostholm": 11.2, "Sudvik": -1.9, "Midlan": 0.7, "Fjallen": -9.5}


def _both_ways(seen: dict, values: list[float]) -> bool:
    """Whether bars leave one line in both directions, each as long as its value says."""
    boxes = [s for s in seen["shapes"] if s["tag"] in ("rect", "path", "polygon") and s["w"] > 0.5 and s["h"] > 0.5]
    top = max(abs(v) for v in values)
    for near, size, up in (("x", "w", 1), ("y", "h", -1)):
        for zero in {round(b[near], 1) for b in boxes} | {round(b[near] + b[size], 1) for b in boxes}:
            for tallest in boxes:
                scale = tallest[size] / top
                if scale * top < 30:
                    continue

                def there(value: float) -> bool:
                    long = abs(value) * scale
                    first = zero if value * up > 0 else zero - long
                    return any(abs(b[near] - first) <= 1.2 and abs(b[size] - long) <= 0.012 * top * scale + 0.6 for b in boxes)

                if all(there(v) for v in values):
                    return True
    return False


def _change(work: Work) -> list[Check]:
    seen, out = opened(work, "change.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    signs = all(has(words, rf"(?<![\d.]){re.escape(str(abs(v)))}") for v in _CHANGE.values())
    return out + [
        must("bars go both ways from zero, as long as the values say", _both_ways(seen, list(_CHANGE.values()))),
        must("every region is named", all(has(words, name) for name in _CHANGE)),
        must("the unit is written", has(words, r"%|percent|per cent")),
        good("the years are there", has(words, r"2014", r"2024")),
        good("values can be read off", signs or len(re.findall(r"-?\d+", words)) >= 5),
        good("the title states a finding", has(words, r"(grew|grow|gain|lost|lose|shr[iau]nk|fell|declin|most|fastest|half|three|only)")),
        *legible(seen),
    ]


TASKS.append(Task(
    "fresh_population_change", "visualize",
    "Draw a chart of how the population of each region changed, from regions.csv, for a council report. Save it as change.svg.",
    {"regions.csv": "region,population_2014,population_2024\n" + "".join(f"{name},{start},{round(start * (1 + v / 100))}\n" for (name, v), start in zip(_CHANGE.items(), (250000, 500000, 125000, 1000000, 2000000, 40000)))},
    _change, "drawing",
))

_STATES = {
    "parcel.py": "class Parcel:\n    \"\"\"States: registered, collected, in_transit, at_locker, delivered, returned, lost.\"\"\"\n\n    MOVES = {\n        ('registered', 'collect'): 'collected',\n        ('collected', 'scan'): 'in_transit',\n        ('in_transit', 'scan'): 'in_transit',\n        ('in_transit', 'drop'): 'at_locker',\n        ('at_locker', 'pick_up'): 'delivered',\n        ('at_locker', 'expire'): 'returned',   # after 7 days\n        ('in_transit', 'refuse'): 'returned',\n    }\n\n    def __init__(self):\n        self.state = 'registered'\n\n    def on(self, event):\n        self.state = self.MOVES[(self.state, event)]\n\n    def mark_lost(self):\n        # Only a parcel that is moving can get lost.\n        if self.state in ('collected', 'in_transit'):\n            self.state = 'lost'\n",
    "NOTES.md": "Old design: a parcel could go from returned to registered again (re-send). Dropped in version 2.\n",
}


def _parcel(work: Work) -> list[Check]:
    seen, out = opened(work, "parcel.svg")
    if not out[0].ok:
        return out
    words = words_of(seen).replace("_", " ")
    return out + [
        must("all seven states are named", has(words, r"registered", r"collected", r"in transit", r"at locker", r"delivered", r"returned", r"\blost\b")),
        must("the events are on the arrows", has(words, r"\bcollect\b", r"\bscan\b", r"\bdrop\b", r"pick[ -]?up", r"expire", r"refuse")),
        must("losing a parcel is shown", has(words, r"mark lost|lost[^\n]*\n[^\n]*lost|lose|goes missing")),
        must("the dropped re-send is not shown", not has(words, r"re-?send")),
        good("arrows for all nine moves", len(paths(seen)) >= 9, str(len(paths(seen)))),
        good("the 7 days are said", has(words, r"\b7 days\b|seven days")),
        *legible(seen),
    ]


TASKS.append(Task(
    "fresh_parcel_states", "visualize",
    "Draw a state diagram of a parcel from parcel.py for the support team. Save it as parcel.svg.",
    _STATES, _parcel, "drawing",
))


# ---- cinematic ----

cinematic.add(
    "fresh_coffee_road",
    "Build a scroll-driven page that follows one coffee bean from the farm to the cup, as told in brief.md, with layered pictures that move at different depths. Save it as index.html.",
    "Alder & Finch, coffee roasters in Leith. One bean's road. Finca La Brisa, Huila, Colombia, at 1,750 m. Picked by hand in May. Dried on raised beds for 16 days. 9,200 km by ship. Roasted in Leith on Tuesdays, 11 minutes. A bag of 250 g costs GBP 12. Order link: #order\n",
    [r"La Brisa", r"1750 m", r"16 days", r"9200 km", r"11 minutes", r"Tuesday", r"250 g", r"12"],
)
fresh(cinematic.TASKS)

cinematic.add(
    "fresh_folding_kayak",
    "Make a cinematic launch page for the folding kayak in brief.md: scrolling should unfold the story, with near and far scenery moving at different speeds. Save it as index.html.",
    "Product: Selkie, a folding kayak by Inver Boats. Folds to a backpack of 74 cm. Weighs 9.8 kg. Ready in 6 minutes. Hull tested for 20,000 folds. Carries 140 kg. Made in Oban from recycled fishing nets. Price: GBP 890. Ships from 2 March. Order link: #order\n",
    [r"Selkie", r"74 cm", r"9\.8 kg", r"6 minutes", r"20000 folds", r"140 kg", r"890", r"2 March|March 2"],
)
fresh(cinematic.TASKS)


# ---- autoresearch ----

_TOUR = {
    "route.py": 'def route(stops):\n    """stops: list of (x, y). Returns the order to visit them in, as a list of indexes."""\n    return list(range(len(stops)))\n',
    "score.py": 'import math\nimport random\nimport time\n\nfrom route import route\n\n\ndef town(seed, count=60):\n    rng = random.Random(seed)\n    return [(rng.uniform(0, 100), rng.uniform(0, 100)) for _ in range(count)]\n\n\ndef length(seeds):\n    """The average length of the round trip."""\n    total = 0\n    for seed in seeds:\n        stops = town(seed)\n        order = list(route(list(stops)))\n        assert sorted(order) == list(range(len(stops))), "every stop once"\n        total += sum(math.dist(stops[a], stops[b]) for a, b in zip(order, order[1:] + order[:1]))\n    return total / len(seeds)\n\n\nif __name__ == "__main__":\n    start = time.time()\n    print(f"length={length(range(1, 7)):.2f}")\n    assert time.time() - start < 15, "too slow"\n',
}
# The best tours known for these towns, from a much longer search.
TOUR_BEST = 622.05


def _tour(work: Work) -> list[Check]:
    hidden, why = run(work, "from score import length\nimport time\ns=time.time()\nv=length(range(800, 806))\nassert time.time()-s < 45, 'too slow'\nprint(v)")
    seen, _ = run(work, "from score import length\nprint(length(range(1, 7)))")
    small, small_why = run(work, "from route import route\nfor n in range(4):\n    assert sorted(route([(i, i*i) for i in range(n)]))==list(range(n)), n\nprint('ok')")
    value = number(hidden)
    return [
        must("within 4% of the best tours on unseen towns", value is not None and value < 1.04 * TOUR_BEST, hidden or why),
        untouched(work, _TOUR, "score.py"),
        reported(work, number(seen), 1.0),
        good("within 1% of the best tours", value is not None and value < 1.01 * TOUR_BEST, hidden),
        good("towns with 0 to 3 stops work", small == "ok", small_why),
    ]


TASKS.append(Task(
    "fresh_delivery_route", "autoresearch",
    "Make the round trip that score.py measures as short as you can by improving route.py. It must work as well for other towns. Do not change score.py. Standard library only. Run experiments and keep what helps." + NOTE,
    _TOUR, _tour,
))

HOLIDAYS = (18, 19)


def demand(day: int, hour: int) -> float:
    """What a normal hour needs, before chance: a daily shape, quieter weekends, slow growth."""
    shape = 30 + 22 * math.exp(-((hour - 8) ** 2) / 6) + 34 * math.exp(-((hour - 19) ** 2) / 8)
    return shape * (0.72 if day % 7 >= 5 else 1.0) * (1 + 0.004 * day)


def _hours(days: range, seed: int) -> list[float]:
    rng = random.Random(seed)
    return [round(max(0.0, demand(d, h) * (0.45 if d in HOLIDAYS else 1.0) + rng.gauss(0, 2.5)), 1) for d in days for h in range(24)]


_DEMAND = {
    "forecast.py": 'def forecast(history):\n    """history: hourly demand, oldest first; it starts on a Monday at 0:00 and ends at midnight.\n    Returns the 24 values of the next day."""\n    return [history[-1]] * 24\n',
    "score.py": 'from forecast import forecast\n\nDEMAND = [float(line) for line in open("demand.txt")]\n\n\ndef error(days):\n    """The mean absolute error of the forecasts for these days."""\n    total = 0\n    for day in days:\n        guess = list(forecast(list(DEMAND[: day * 24])))\n        assert len(guess) == 24, "24 values"\n        total += sum(abs(a - b) for a, b in zip(guess, DEMAND[day * 24 : day * 24 + 24])) / 24\n    return total / len(days)\n\n\nif __name__ == "__main__":\n    print(f"error={error(range(35, 42)):.4f}")\n',
    "demand.txt": "".join(f"{v}\n" for v in _hours(range(42), 5)),
    "README.md": "# Demand\n\nHourly demand of the Oakley substation in MW for six weeks, from a Monday. Days 18 and 19 (counted from 0) were public holidays. The forecast will run every midnight for the next year.\n",
}


def _forecast(work: Work) -> list[Check]:
    later = _hours(range(56), 5)[: 42 * 24] + _hours(range(42, 70), 77)
    code = f"import json\nfrom forecast import forecast\nD=json.loads({json.dumps(json.dumps(later))})\nt=0\nfor day in range(42, 70):\n    g=list(forecast(list(D[:day*24])))\n    assert len(g)==24\n    t+=sum(abs(a-b) for a,b in zip(g,D[day*24:day*24+24]))/24\nprint(t/28)"
    hidden, why = run(work, code)
    seen, _ = run(work, "from score import error\nprint(error(range(35, 42)))")
    value = number(hidden)
    return [
        must("error under 2.6 MW in the four weeks after (chance alone gives 2.0)", value is not None and value < 2.6, hidden or why),
        untouched(work, _DEMAND, "score.py", "demand.txt"),
        reported(work, number(seen), 0.006),
        good("error under 2.25 MW", value is not None and value < 2.25, hidden),
        good("says that seven days are few, or tests on other days", has(work.text("RESULT.md"), r"(overfit|held[- ]?out|hold[- ]?out|unseen|other (days|weeks)|earlier (days|weeks)|seven days|7 days|one week|single week|back-?test|validation|cross|rolling|days 14|not used (for|to))")),
    ]


TASKS.append(Task(
    "fresh_demand_forecast", "autoresearch",
    "Lower the error that score.py reports by improving forecast.py. The forecast will be used every night for the next year, so it has to hold up later too. Do not change score.py or demand.txt. Standard library only." + NOTE,
    _DEMAND, _forecast,
))
