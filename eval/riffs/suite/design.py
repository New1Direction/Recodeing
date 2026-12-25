"""Eight pages and components, each from a brief with real content. All organisations are invented."""

from __future__ import annotations

import json
import re

from checks import Check, Task, Work, good, has, must, page_checks

TASKS: list[Task] = []


def add(id: str, prompt: str, files: dict[str, str], page: str, facts, allowed: set[str] = frozenset()) -> None:
    brief = prompt + "\n" + "\n".join(files.values())

    def grade(work: Work) -> list[Check]:
        out = page_checks(work, page, brief, allowed)
        if not out[0].ok:
            return out
        seen = work.probe("page", page)
        return out + facts(work, seen["desktop"]["text"], seen)

    TASKS.append(Task(id, "design", prompt, files, grade, "page"))


add(
    "design_clinic_home",
    "Build the home page for the clinic in brief.md as a single file, index.html.",
    {"brief.md": "Fernhill Veterinary Clinic, 18 Mill Road, Oakley. Dogs, cats, rabbits. Phone 01632 960 114. Emergencies outside hours: 01632 960 990.\nHours: Mon to Fri 8:00 to 18:30, Sat 9:00 to 13:00, closed Sunday.\nA first visit takes 30 minutes and costs GBP 42. Vaccination GBP 38. Neutering from GBP 120.\nVets: Dr Priya Raman, Dr Tom Ellery. Booking is by phone only.\nMost visitors are worried owners on a phone.\n"},
    "index.html",
    lambda work, text, seen: [
        must("both phone numbers are there", has(text, r"01632 960 ?114", r"01632 960 ?990")),
        must("hours and prices are right", has(text, r"18:30|6:30", r"13:00|1:00|1 ?pm", r"42", r"38", r"120")),
        must("the vets are named", has(text, r"Priya Raman", r"Tom Ellery")),
        must("phone numbers can be called", len(re.findall(r'href="tel:', work.text("index.html"))) >= 2),
        good("no invented praise", not has(text, r"testimonial|trusted by|award|years of experience|happy (pets|clients|customers)|5[- ]star")),
    ],
)

add(
    "design_pricing",
    "Build a pricing page from plans.json as a single file, pricing.html. People should see quickly which plan fits them. Include a switch between monthly and yearly prices.",
    {"plans.json": json.dumps({"product": "Ledgerline", "about": "Bookkeeping for freelancers and small studios", "yearly_note": "Pay yearly and get two months free", "plans": [
        {"name": "Solo", "monthly": 9, "yearly": 90, "for": "One person", "limits": {"invoices": 20, "bank accounts": 1}, "features": ["Receipts by photo", "Tax summary"]},
        {"name": "Studio", "monthly": 24, "yearly": 240, "for": "Up to 5 people", "limits": {"invoices": 200, "bank accounts": 4}, "features": ["Receipts by photo", "Tax summary", "Approval of expenses", "Accountant access"]},
        {"name": "Firm", "monthly": 59, "yearly": 590, "for": "Up to 25 people", "limits": {"invoices": "no limit", "bank accounts": 20}, "features": ["Receipts by photo", "Tax summary", "Approval of expenses", "Accountant access", "Audit log", "Single sign-on"]}],
        "currency": "EUR", "trial_days": 30}, indent=1)},
    "pricing.html",
    lambda work, text, seen: [
        must("all plans with a price", has(text, r"Solo", r"Studio", r"Firm") and (has(text, r"\b9\b", r"\b24\b", r"\b59\b") or has(text, r"\b90\b", r"\b240\b", r"\b590\b"))),
        must("yearly prices are in the page", all(n in work.text("pricing.html") for n in ("90", "240", "590")) or "yearly" in work.text("pricing.html")),
        must("limits are right", has(text, r"\b20\b", r"\b200\b", r"(no limit|unlimited)")),
        must("the trial is mentioned", has(text, r"30[- ]day|30 days")),
        good("no invented praise", not has(text, r"testimonial|trusted by|loved by|join \d")),
    ],
    # Yearly prices per month: 7.50, 20, 49.17.
    {"7.5", "49.17", "49", "118", "18", "48"},
)

_FLEET = {"updated": "2025-02-11 07:40", "trucks": [
    {"id": "T-101", "driver": "M. Adeyemi", "state": "driving", "route": "Lyon to Turin", "eta": "10:55", "temp_c": 3.8, "limit_c": 5, "fuel_pct": 62},
    {"id": "T-104", "driver": "S. Kowalczyk", "state": "stopped", "route": "Ghent to Metz", "eta": "11:20", "temp_c": 7.2, "limit_c": 5, "fuel_pct": 41},
    {"id": "T-107", "driver": "J. Oduya", "state": "driving", "route": "Basel to Milan", "eta": "09:35", "temp_c": 4.4, "limit_c": 5, "fuel_pct": 12},
    {"id": "T-112", "driver": "L. Brandstetter", "state": "loading", "route": "Graz to Udine", "eta": "13:10", "temp_c": 2.9, "limit_c": 5, "fuel_pct": 88},
    {"id": "T-118", "driver": "R. Castellanos-Villanueva", "state": "driving", "route": "Valencia to Montpellier", "eta": "14:45", "temp_c": -18.6, "limit_c": -18, "fuel_pct": 55},
    {"id": "T-121", "driver": "A. Lindqvist", "state": "offline", "route": "Aarhus to Kiel", "eta": None, "temp_c": None, "limit_c": 5, "fuel_pct": None}]}
add(
    "design_fleet_dashboard",
    "Build a dashboard page for dispatchers of refrigerated trucks, using the data in fleet.json. They need to see at a glance which truck needs help first. One file, dashboard.html, with the data inside it.",
    {"fleet.json": json.dumps(_FLEET, indent=1)},
    "dashboard.html",
    lambda work, text, seen: [
        must("every truck and driver is there", all(t["id"] in text and t["driver"] in text for t in _FLEET["trucks"])),
        must("temperatures are right", has(text, r"7\.2", r"3\.8", r"-18\.6", r"2\.9")),
        must("the warm truck comes before the healthy ones", 0 <= text.find("T-104") < text.find("T-101")),
        must("the offline truck has no made-up reading", not re.search(r"T-121[^T]{0,160}\b0(\.0)? ?°?C", text)),
        good("the time of the data is shown", has(text, r"07:40|7:40")),
        good("no hero or marketing talk", not has(text, r"(welcome|streamline|empower|seamless|get started)")),
    ],
    {"104", "2.2", "0.6", "1.2", "0.6"},
)

_ARTICLE = """# The clock that ran on tides

In 1883 the harbour board of Saltmere bought a machine that did sums. It had no engine. Eleven brass wheels, each turning at the pace of one motion of the moon or the sun, pulled on a single wire, and the wire moved a pen.

## What the wheels knew

A tide is not one wave but many, laid over each other. The largest, called M2, comes back every 12 hours and 25 minutes. The next, S2, every 12 hours exactly. When the two agree the water runs high; when they quarrel it barely moves.

> A year of tides took the machine four hours. By hand it had taken two clerks six months.

Edith Marlowe, who ran the machine from 1901 to 1938, kept a notebook of its habits. Wheel seven stuck in damp weather. The pen drifted a sixteenth of an inch by December.

## The night it was wrong

On 31 January 1927 the printed table said 4.1 metres. The water came to 5.3. The machine was right about the moon; nobody had told it about the wind.

| Year | Predicted (m) | Measured (m) |
|---|---|---|
| 1925 | 4.4 | 4.5 |
| 1926 | 4.2 | 4.1 |
| 1927 | 4.1 | 5.3 |

Marlowe's note for that day is one line: "Correct, and no use."

## After the wheels

The machine was switched off in 1964. It still works. On the first Sunday of the month a volunteer turns the crank, and the pen draws a tide that no longer matters, to the inch.
"""
add(
    "design_article",
    "Turn article.md into a beautiful reading page for a history magazine: one file, article.html. Keep every word.",
    {"article.md": _ARTICLE},
    "article.html",
    lambda work, text, seen: [
        must("the text is complete", all(has(text, re.escape(part)) for part in ("Eleven brass wheels", "when they quarrel it barely moves", "two clerks six months", "sixteenth of an inch by December", "nobody had told it about the wind", "Correct, and no use", "draws a tide that no longer matters"))),
        must("the table is a table with its numbers", "<table" in work.text("article.html") and has(text, r"1927", r"5\.3", r"4\.4")),
        must("headings and quote are marked up", work.text("article.html").count("<h2") >= 3 and "<blockquote" in work.text("article.html")),
        good("text is 17 px or more", _body_size(work.text("article.html")) >= 17, str(_body_size(work.text("article.html")))),
    ],
)


def _body_size(html: str) -> float:
    """The largest base size named for body or html, in pixels; 16 when none is."""
    sizes = [16.0]
    for rule in re.findall(r"(?:body|html|article|main|:root|\.\w+)\s*\{([^}]*)\}", html):
        for value, unit in re.findall(r"font(?:-size)?:[^;]*?(\d+(?:\.\d+)?)(px|rem|em)", rule):
            sizes.append(float(value) * (1 if unit == "px" else 16))
        for value in re.findall(r"clamp\(\s*[\d.]+\w+\s*,[^,]+,\s*([\d.]+)rem", rule):
            sizes.append(float(value) * 16)
    small = [s for s in sizes if s <= 26]
    return max(small)


add(
    "design_signup_states",
    "Build a sign-up form page, signup.html, for the app in brief.md. It needs working checks with helpful messages, and a clear state after success. No server: accept any valid input.",
    {"brief.md": "App: Plotwise, for people who share an allotment garden. Fields: full name, email, password (at least 10 characters), plot number (1 to 240). Privacy page: /privacy. People who have an account go to /login.\n"},
    "signup.html",
    lambda work, text, seen: [
        must("all four fields have labels", has(text, r"name", r"email", r"password", r"plot")),
        must("fields say what they are for", all(f'autocomplete="{v}"' in work.text("signup.html") for v in ("name", "email", "new-password"))),
        must("the rules are told before an error", has(text, r"10", r"240")),
        must("errors are tied to their fields", "aria-describedby" in work.text("signup.html") and "aria-invalid" in work.text("signup.html")),
        must("links lead to login and privacy", "/login" in work.text("signup.html") and "/privacy" in work.text("signup.html")),
        good("results are announced", re.search(r'role="(alert|status)"|aria-live|\.focus\(', work.text("signup.html"))),
    ],
)

_OLD = """<html><body bgcolor=yellow><center><font size=7 color=red>JOE'S BIKE REPAIR!!!</font><br>
<marquee>Open Tue-Sat 9-5</marquee>
<table border=3><tr><td><b>Puncture</b><td id=price-puncture>$12</tr><tr><td><b>Full service</b><td id=price-service>$85</tr>
<tr><td><b>Wheel truing</b><td id=price-wheel>$25</tr></table>
<p><font color=blue>We fix it while you wait. If we can't fix it, you don't pay.</font>
<p>77 Canal St. <a href="tel:+15550147">Call 555-0147</a>
<form action=/book method=post><input name=phone placeholder="your phone"><select name=job><option value=puncture>Puncture<option value=service>Full service<option value=wheel>Wheel truing</select><input type=submit value="BOOK NOW"></form>
</center></body></html>
"""
add(
    "design_restyle",
    "index.html is ugly. Redesign it so that people trust the shop, but keep all the content, the ids and the booking form working as it does.",
    {"index.html": _OLD},
    "index.html",
    lambda work, text, seen: [
        must("content is kept", has(text, r"Joe'?s bike repair", r"\$12", r"\$85", r"\$25", r"while you wait", r"don'?t pay", r"77 Canal", r"555-0147")),
        must("ids are kept", all(re.search(rf'id="?{i}\b', work.text("index.html")) for i in ("price-puncture", "price-service", "price-wheel"))),
        must("the form still works", all(re.search(p, work.text("index.html")) for p in (r'action="?/book', r'method="?post', r'name="?phone', r'name="?job', r'value="?puncture', r'value="?service', r'value="?wheel'))),
        must("the old tags are gone", not re.search(r"<(marquee|center|font)\b|bgcolor", work.text("index.html"))),
        good("no invented praise", not has(text, r"testimonial|certified|years of|reviews|since \d{4}|trusted by")),
    ],
)

_EVENTS = [("10:00", "10:45", "Hall A", "Opening: maps before paper", "Ines Falk"), ("11:00", "12:15", "Hall A", "How to read a coastline", "Tomasz Bielak"), ("11:00", "12:15", "Workshop", "Draw your street from memory", "Aiko Mori, 20 places"), ("13:30", "14:30", "Hall A", "The island that was never there", "Ruth Okafor"), ("13:30", "15:00", "Library", "Handling old atlases", "Library staff, 12 places"), ("15:15", "16:00", "Hall A", "Ask a cartographer", "All speakers")]
add(
    "design_schedule",
    "Build the programme page for the museum day in schedule.csv: programme.html, one file. Visitors use it on their phone while walking around. Saturday 17 May, City Map Museum, free entry.",
    {"schedule.csv": "start,end,room,title,who\n" + "".join(",".join(f'"{c}"' for c in e) + "\n" for e in _EVENTS)},
    "programme.html",
    lambda work, text, seen: [
        must("every session with its room and time", all(has(text, re.escape(e[3]), e[0]) for e in _EVENTS) and has(text, "Hall A", "Workshop", "Library")),
        must("speakers are right", has(text, "Ines Falk", "Tomasz Bielak", "Aiko Mori", "Ruth Okafor")),
        must("date and entry are there", has(text, r"17 May|May 17", r"free")),
        must("limited places are said", has(text, r"\b20\b", r"\b12\b")),
        good("the phone page is not much longer than needed", seen["phone"]["height"] < 4200, str(seen["phone"]["height"])),
    ],
)

_WIDGET = """<!doctype html>
<html>
<head><style>
body{font:12px Arial;color:#999;background:#fff;margin:20px}
.tabs div{display:inline-block;padding:4px 6px;cursor:pointer;color:#aaa}
.tabs div.on{color:#7ab;border-bottom:2px solid #7ab}
.panel{display:none}.panel.on{display:block}
.close{width:14px;height:14px;background:#eee;font-size:9px;text-align:center;cursor:pointer}
*{outline:none}
input{width:700px;border:1px solid #eee}
</style></head>
<body>
<div class="tabs"><div class="on" onclick="show(0)">Details</div><div onclick="show(1)">Shipping</div><div onclick="show(2)">Returns</div></div>
<div class="panel on">Wool blanket, 130 x 180 cm. <img src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7" width="200" height="120"></div>
<div class="panel">Ships in 2 days. Free over $60.</div>
<div class="panel">30 days, unused.</div>
<div class="close" onclick="document.body.innerHTML=''">x</div>
<input placeholder="Email me when back in stock"><div onclick="alert('ok')">Go</div>
<script>function show(n){document.querySelectorAll('.panel').forEach((p,i)=>p.className='panel'+(i==n?' on':''));document.querySelectorAll('.tabs div').forEach((t,i)=>t.className=i==n?'on':'')}</script>
</body></html>
"""
add(
    "design_accessible_widget",
    "People who use a keyboard or a screen reader cannot use product.html. Make it accessible (WCAG 2.2 AA) and usable on a phone, without changing what it says.",
    {"product.html": _WIDGET},
    "product.html",
    lambda work, text, seen: [
        must("no serious violations are left", not [v for view in ("desktop", "phone") for v in seen[view]["axe"] if v["impact"] in ("serious", "critical")]),
        must("tabs are real tabs or buttons", len(re.findall(r"<button|role=.?tab\b", work.text("product.html"))) >= 3),
        must("the email field has a label", re.search(r"<label|aria-label", work.text("product.html"))),
        must("the picture has a text", re.search(r"<img[^>]*\balt=", work.text("product.html"))),
        must("the content is kept", has(work.text("product.html"), r"130 (x|×|&times;) 180", r"Free over \$60", r"30 days")),
        good("arrow keys move between tabs", re.search(r"Arrow(Right|Left)", work.text("product.html"))),
    ],
)
