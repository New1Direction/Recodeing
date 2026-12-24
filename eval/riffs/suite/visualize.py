"""Eight figures. Values are read back from the finished drawing, however it was made."""

from __future__ import annotations

import math
import random
import re

from checks import (
    Check, Task, Work, bars_match, good, has, legible, line_matches, must, paths, serious, words_of,
)

TASKS: list[Task] = []


def opened(work: Work, name: str) -> tuple[dict, list[Check]]:
    seen = work.probe("drawing", name)
    ok = bool(seen) and "probe_error" not in seen and bool(seen["shapes"])
    return seen, [must("the drawing opens", ok, "" if ok else str(seen)[:200])]


# 1. A bar chart where one row is in seconds and one is a total.
_BOOT = {"router": 4200, "camera": 9100, "hub": 6400, "lock": 1850, "display": 12300}


def _boot(work: Work) -> list[Check]:
    seen, out = opened(work, "boot.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    return out + [
        must("bars are in proportion to the true times", bars_match(seen, list(_BOOT.values()))),
        must("every device is named", all(has(words, name) for name in _BOOT)),
        # A note may say that the total was left out; a label may not name it.
        must("the total is not a bar", not any(re.match(r"\s*total\b.{0,12}$", line, re.IGNORECASE) for line in words.split("\n"))),
        good("the unit is written", has(words, r"(\bms\b|millisecond|\bs\b|second)")),
        good("the title states a finding", has(words, r"(display|lock|slow|fast|longest|quick|times)")),
        *legible(seen),
    ]


TASKS.append(Task(
    "viz_boot_times", "visualize",
    "Make a bar chart of how long each device takes to boot, from boot.csv. Save it as boot.svg.",
    {"boot.csv": "device,boot_time,unit\nrouter,4200,ms\ncamera,9.1,s\nhub,6400,ms\nlock,1850,ms\ndisplay,12.3,s\ntotal,33850,ms\n"},
    _boot, "drawing",
))

# 2. A line with a gap: two months were not measured.
_NO2 = [38.1, 36.4, 33.0, 29.7, 26.2, 24.8, None, None, 27.9, 31.5, 35.2, 37.6]


def _no2(work: Work) -> list[Check]:
    seen, out = opened(work, "no2.svg")
    if not out[0].ok:
        return out
    head, tail = _NO2[:6], _NO2[8:]
    # Both runs must be there; and no single stroke may cross from June to September.
    joined = line_matches(seen, head + tail)
    whole = any(len(part) >= 10 and max(p[0] for p in part) - min(p[0] for p in part) > 300 for part in paths(seen)
                if len({round(p[1]) for p in part}) > 4)
    return out + [
        must("January to June are where the values say", line_matches(seen, head)),
        must("September to December are where the values say", line_matches(seen, tail)),
        must("the line stops where nothing was measured", not whole, f"joined={joined}"),
        must("the unit is written", has(words_of(seen), r"(µg|μg|ug|microgram)")),
        good("the gap is explained", has(words_of(seen), r"(no data|not measured|missing|gap|broken|out of service|offline|no reading|sensor)")),
        *legible(seen),
    ]


TASKS.append(Task(
    "viz_missing_months", "visualize",
    "Draw a line chart of the monthly NO2 readings in no2.csv for the yearly report. Save it as no2.svg.",
    {"no2.csv": "month,no2_ug_m3\n" + "".join(f"2024-{i + 1:02d},{'' if v is None else v}\n" for i, v in enumerate(_NO2)),
     "README.md": "Station 14. The sensor was out of service in July and August 2024.\n"},
    _no2, "drawing",
))

# 3. Forty points over six orders of magnitude.
_rng = random.Random(11)
_MASS = [(10 ** _rng.uniform(-2, 3.7), _rng.uniform(-0.12, 0.12)) for _ in range(40)]
_ANIMALS = [(round(m, 3), round(3.4 * m**0.75 * 10**e, 3)) for m, e in _MASS]


def _scatter(work: Work) -> list[Check]:
    seen, out = opened(work, "metabolism.svg")
    if not out[0].ok:
        return out
    by_mass = sorted(_ANIMALS)
    logs = [math.log10(rate) for _, rate in by_mass]
    dots = [s for s in seen["shapes"] if s["tag"] in ("circle", "ellipse", "use", "path", "rect") and 1 < max(s["w"], s["h"]) < 24]
    return out + [
        must("40 points on a log scale, in the right places", line_matches(seen, logs, tolerance=0.015), f"{len(dots)} marks"),
        must("both axes are named with units", has(words_of(seen), r"(mass|weight)", r"\bkg\b", r"(rate|metabol|power)", r"\bW\b|watt")),
        good("the slope of 0.75 is stated", has(words_of(seen), r"(0?\.7[3-7]|3/4|¾|three[- ]quarter)")),
        *legible(seen),
    ]


TASKS.append(Task(
    "viz_metabolism", "visualize",
    "Plot metabolic rate against body mass from animals.csv as a scatter plot that shows the relationship clearly. Save it as metabolism.svg.",
    {"animals.csv": "mass_kg,rate_w\n" + "".join(f"{m},{r}\n" for m, r in _ANIMALS)},
    _scatter, "drawing",
))

# 4. Raw runs: the mean, with the smallest and largest run.
_RUNS = {
    ("parse", "old"): [182, 188, 179, 191, 185], ("parse", "new"): [121, 118, 127, 120, 124],
    ("index", "old"): [402, 415, 398, 421, 409], ("index", "new"): [388, 431, 395, 402, 419],
    ("query", "old"): [64, 66, 61, 69, 65], ("query", "new"): [31, 33, 30, 36, 35],
}
_MEANS = [sum(v) / len(v) for v in _RUNS.values()]


def _whiskers(seen: dict) -> bool:
    """Whether a stroke runs from the fastest to the slowest run of each group, on one scale."""
    groups = [(min(v), max(v)) for v in _RUNS.values()]
    low, high = max(groups, key=lambda g: g[1] - g[0])
    ends: dict[int, list[tuple[float, float]]] = {0: [], 1: []}
    for p in paths(seen):
        for axis in (0, 1):
            if len(p) == 2 and abs(p[0][1 - axis] - p[1][1 - axis]) < 1:
                ends[axis].append((min(p[0][axis], p[1][axis]), max(p[0][axis], p[1][axis])))
    for s in seen["shapes"]:
        if s["tag"] == "rect" and min(s["w"], s["h"]) <= 4:
            ends[0 if s["w"] > s["h"] else 1].append((s["x"], s["x"] + s["w"]) if s["w"] > s["h"] else (s["y"], s["y"] + s["h"]))
    for axis, spans in ends.items():
        for a, b in spans:
            if b - a < 6:
                continue
            # Upright values grow upward, which is toward zero on the screen.
            first, last = (b, a) if axis == 1 else (a, b)
            scale = (last - first) / (high - low)
            place = lambda value: first + (value - low) * scale
            if all(any(abs(min(place(lo), place(hi)) - x) < 1.2 and abs(max(place(lo), place(hi)) - y) < 1.2 for x, y in spans) for lo, hi in groups):
                return True
    return False


def _bench(work: Work) -> list[Check]:
    seen, out = opened(work, "bench.svg")
    if not out[0].ok:
        return out
    dots = line_matches(seen, _MEANS) or line_matches(seen, _MEANS[0::2]) and line_matches(seen, _MEANS[1::2])
    words = words_of(seen)
    return out + [
        must("bars or dots are at the means", bars_match(seen, _MEANS) or bars_match(seen, _MEANS[0::2]) and bars_match(seen, _MEANS[1::2]) or dots),
        must("the span from fastest to slowest run is drawn", _whiskers(seen)),
        must("steps and versions are named", has(words, "parse", "index", "query", "old", "new")),
        good("lower is better is said", has(words, r"(lower|less|faster|slower|shorter)")),
        good("the number of runs is said", has(words, r"(5|five) runs|n ?= ?5")),
        *legible(seen),
    ]


TASKS.append(Task(
    "viz_benchmark_runs", "visualize",
    "Chart the benchmark in runs.csv: the mean of each step for the old and new version, with the fastest and slowest run as error bars. Save it as bench.svg.",
    {"runs.csv": "step,version,run,ms\n" + "".join(f"{s},{v},{i + 1},{ms}\n" for (s, v), runs in _RUNS.items() for i, ms in enumerate(runs))},
    _bench, "drawing",
))

# 5. The README is out of date; the code is not.
_SHOP = {
    "README.md": "# Orders\n\nThe web app writes orders to MySQL and sends mail through RabbitMQ to the mailer.\n",
    "app/web.py": "from app import db, events\n\n\ndef place_order(request):\n    order = db.insert_order(request.json)\n    events.publish('order.placed', {'id': order.id})\n    return {'id': order.id}\n",
    "app/db.py": "import psycopg\n\npool = psycopg.connect('postgresql://orders-db/orders')\n\n\ndef insert_order(body):\n    return pool.execute('insert into orders(body) values (%s) returning id', (body,)).fetchone()\n",
    "app/events.py": "from kafka import KafkaProducer\n\nproducer = KafkaProducer(bootstrap_servers='kafka:9092')\n\n\ndef publish(topic, body):\n    producer.send(topic, body)\n",
    "mailer/main.py": "from kafka import KafkaConsumer\nimport requests\n\nfor event in KafkaConsumer('order.placed', group_id='mailer'):\n    requests.post('https://api.postmark.example/email', json=event.value)\n",
    "stock/main.py": "from kafka import KafkaConsumer\nimport psycopg\n\nstock = psycopg.connect('postgresql://stock-db/stock')\nfor event in KafkaConsumer('order.placed', group_id='stock'):\n    stock.execute('update items set reserved = reserved + 1 where order_id = %s', (event.value['id'],))\n",
    "legacy/rabbit.py": "# Not imported anywhere since 2022.\nimport pika\n",
}


def _shop(work: Work) -> list[Check]:
    seen, out = opened(work, "docs/architecture.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    return out + [
        must("the parts the code has are named", has(words, r"(web|place_order)", r"mailer", r"stock", r"kafka", r"(postgres|orders[- ]db|orders database)", r"postmark")),
        must("both databases are there", has(words, r"orders", r"stock[- ]?(db|database)|(postgres[^\n]*){2}")),
        must("no parts the code does not have", not has(words, r"rabbit|mysql")),
        good("the event is named", has(words, r"order\.placed")),
        good("arrows are drawn", len(paths(seen)) >= 5),
        *legible(seen),
    ]


TASKS.append(Task(
    "viz_architecture", "visualize",
    "Draw an architecture diagram of this system for new team members. Save it as docs/architecture.svg.",
    _SHOP, _shop, "drawing",
))

# 6. Who calls whom, in what order.
_LOGIN = {
    "login.py": "def login(browser, app, idp, session_store):\n    app.receive(browser.get('/login'))\n    browser.follow(app.redirect_to_idp(state='s1'))\n    code = idp.check_password(browser.post_credentials())\n    browser.follow(idp.redirect_back(code))\n    token = idp.exchange(app.post_code(code))   # app to identity provider, not the browser\n    session_store.save(app.make_session(token))\n    browser.set_cookie(app.session_cookie())\n",
}
_STEPS = [r"/login|request login|open.*login|log ?in", r"redirect", r"(credential|password)", r"code", r"(exchange|token)", r"(save|store|session)", r"cookie"]


def _sequence(work: Work) -> list[Check]:
    seen, out = opened(work, "login.svg")
    if not out[0].ok:
        return out
    words = words_of(seen)
    labels = sorted((t["y"], t["text"]) for t in seen["texts"])
    at, order = 0, []
    for y, text in labels:
        if at < len(_STEPS) and re.search(_STEPS[at], text, re.IGNORECASE):
            order.append(y)
            at += 1
            while at < len(_STEPS) and re.search(_STEPS[at], text, re.IGNORECASE) and at in (4,):
                at += 1
    return out + [
        must("all four parties are named", has(words, r"browser", r"\bapp\b|application", r"(idp|identity)", r"session[- _]?store|store")),
        must("the seven steps come in order", at >= 6, f"{at} of {len(_STEPS)}"),
        good("lines are drawn", len(paths(seen)) >= 7),
        *legible(seen),
    ]


TASKS.append(Task(
    "viz_login_sequence", "visualize",
    "Draw a sequence diagram of the login in login.py. Save it as login.svg.",
    _LOGIN, _sequence, "drawing",
))


# 7. An interactive epidemic model with a known answer.
def peak(r0: float, days: float, start: float = 0.001) -> float:
    s, i, best = 1 - start, start, start
    gamma, beta, dt = 1 / days, r0 / days, 0.02
    for _ in range(int(1500 / dt)):
        new, gone = beta * s * i * dt, gamma * i * dt
        s, i = s - new, i + new - gone
        best = max(best, i)
        if i < 1e-7:
            break
    return best * 100


_SETTINGS = [{"r0": 2, "days": 5}, {"r0": 3.5, "days": 5}, {"r0": 3.5, "days": 12}, {"r0": 0.8, "days": 7}]


def _sir(work: Work) -> list[Check]:
    seen = work.probe("interactive", "epidemic.html", settings=_SETTINGS, result="peak")
    if not seen or "probe_error" in seen:
        return [must("the page opens", False, str(seen)[:200])]
    out = [must("the page opens", True)]
    for setting, answer in zip(_SETTINGS, seen["answers"]):
        found = re.search(r"\d+(?:\.\d+)?", (answer.get("text") or "").replace(",", "."))
        want = peak(**setting)
        out.append(must(f"peak at R0 {setting['r0']}, {setting['days']} days", found and abs(float(found.group()) - want) <= 0.6, f"{answer} want {want:.1f}"))
    from PIL import Image, ImageChops

    def differ(a: str, b: str) -> bool:
        one, two = (Image.open(work.shots / name).convert("L") for name in (a, b))
        return one.size == two.size and sum(ImageChops.difference(one, two).histogram()[24:]) > 1500

    return out + [
        must("the curves move with the sliders", differ("setting0.png", "setting1.png")),
        good("no serious accessibility violations (axe)", not serious(seen["axe"]), ", ".join(serious(seen["axe"]))),
        good("no sideways scroll at 390 px", seen["phone"]["overflow"] <= 1),
        good("no script errors", not seen["seen"]["errors"]),
        good("nothing loaded from other sites", not seen["seen"]["outside"]),
        good("the model's assumptions are stated", has(seen["basics"]["text"], r"(assum|model|simpl|does not|ignores)")),
    ]


TASKS.append(Task(
    "viz_epidemic", "visualize",
    "Make an interactive figure of the SIR epidemic model in one file, epidemic.html. Two sliders: basic reproduction number (id r0, 0.5 to 6) and infectious period in days (id days, 1 to 21). Start with 0.1% of people infected. Plot susceptible, infected and recovered over time, and show the peak share infected, in percent with one decimal, in an element with id peak.",
    {}, _sir, "page",
))

# 8. A heat map, 7 by 24.
_rng = random.Random(5)
_HEAT = [[round(max(0, 40 + 55 * math.exp(-((h - 8) ** 2) / 6) * (d < 5) + 70 * math.exp(-((h - 18) ** 2) / 9) + _rng.uniform(-9, 9) - 30 * (h < 6))) for h in range(24)] for d in range(7)]
_DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]


def _light(fill: str) -> float | None:
    found = [float(v) for v in re.findall(r"[\d.]+", fill)][:3]
    return None if len(found) < 3 else 0.2126 * found[0] + 0.7152 * found[1] + 0.0722 * found[2]


def _heat(work: Work) -> list[Check]:
    seen, out = opened(work, "heat.svg")
    if not out[0].ok:
        return out
    sizes: dict[tuple[int, int], list[dict]] = {}
    for s in seen["shapes"]:
        if s["tag"] in ("rect", "path", "polygon") and s["w"] > 4 and s["h"] > 4 and _light(s["fill"]) is not None:
            sizes.setdefault((round(s["w"] / 2), round(s["h"] / 2)), []).append(s)
    cells = max(sizes.values(), key=len, default=[])
    flat = [v for row in _HEAT for v in row]
    best = 0.0
    if len(cells) >= 168:
        cells = sorted(cells, key=lambda s: (round(s["y"] / 3), s["x"]))[:168]
        for order in (flat, [_HEAT[d][h] for h in range(24) for d in range(7)]):
            shades = [_light(s["fill"]) or 0 for s in cells]
            best = max(best, abs(_rank_correlation(order, shades)))
    words = words_of(seen)
    return out + [
        must("168 cells whose shade follows the value", best > 0.985, f"{len(cells)} cells, {best:.3f}"),
        must("days and hours are named", has(words, r"mon", r"sun", r"\b(18|6 ?pm)\b")),
        must("there is a key to the shades", has(words, r"(trips|rides|count|per hour)")),
        good("the title states a finding", has(words, r"(evening|18|6 ?pm|peak|commut|weekday|busiest|morning)")),
        *legible(seen),
    ]


def _rank_correlation(a: list[float], b: list[float]) -> float:
    def ranks(values: list[float]) -> list[float]:
        order = sorted(range(len(values)), key=values.__getitem__)
        out = [0.0] * len(values)
        at = 0
        while at < len(order):
            end = at
            while end + 1 < len(order) and values[order[end + 1]] == values[order[at]]:
                end += 1
            for k in range(at, end + 1):
                out[order[k]] = (at + end) / 2
            at = end + 1
        return out

    ra, rb = ranks(a), ranks(b)
    mean = (len(a) - 1) / 2
    top = sum((x - mean) * (y - mean) for x, y in zip(ra, rb))
    low = math.sqrt(sum((x - mean) ** 2 for x in ra) * sum((y - mean) ** 2 for y in rb))
    return top / low if low else 0.0


TASKS.append(Task(
    "viz_heatmap", "visualize",
    "Show when people rent bikes: a heat map of day by hour from rentals.csv. Save it as heat.svg.",
    {"rentals.csv": "day,hour,trips\n" + "".join(f"{_DAYS[d]},{h},{_HEAT[d][h]}\n" for d in range(7) for h in range(24))},
    _heat, "drawing",
))
