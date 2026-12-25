"""Tests of the graders themselves: a good answer passes, a planted mistake fails.

    AXE_PATH=.../axe.min.js python3 -m unittest test_suite     (from eval/riffs)

The drawings here are written by hand, not by Recodeing's tools, because the graders must judge
any drawing by what it shows. Browser tests are skipped without AXE_PATH.
"""

from __future__ import annotations

import json
import math
import os
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import references  # noqa: E402
import report  # noqa: E402
from checks import Work, flat, has, quotes_hold  # noqa: E402
from suite import TASKS  # noqa: E402
from suite import fresh, held_out  # noqa: E402
from suite import visualize as viz  # noqa: E402

BY_ID = {task.id: task for task in TASKS}
BROWSER = unittest.skipUnless(os.environ.get("AXE_PATH"), "needs AXE_PATH, Playwright and Chromium")


def graded(id: str, files: dict[str, str], kind: str = "must") -> dict[str, tuple[bool, str]]:
    """Grades a folder that holds the task's own files and `files`."""
    with tempfile.TemporaryDirectory() as tmp:
        root, shots = Path(tmp, "work"), Path(tmp, "shots")
        shots.mkdir()
        for name, text in {**BY_ID[id].files, **files}.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8")
        return {c.name: (c.ok, c.detail) for c in BY_ID[id].grade(Work(root, shots)) if c.kind == kind}


class Base(unittest.TestCase):
    def passes(self, id, files):
        failed = {name: why for name, (ok, why) in graded(id, files).items() if not ok}
        self.assertEqual(failed, {}, id)

    def fails(self, id, files, needle):
        failed = [name for name, (ok, _) in graded(id, files).items() if not ok]
        self.assertTrue(any(needle in name for name in failed), f"{id}: failed only {failed}")


class Texts(Base):
    def test_numbers_and_quotes_are_compared_without_typography(self):
        self.assertTrue(has("**7,560** EUR", r"\b7560\b"))
        self.assertTrue(has("free\nchlorine", "free chlorine"))
        self.assertEqual(flat("| a |\n| b |").count("\n"), 1)
        self.assertTrue(quotes_hold('He wrote "the wind blew hard all night" there', ["The wind blew hard all night."])[0])
        self.assertFalse(quotes_hold('He wrote "the wind blew softly all night" there', ["The wind blew hard all night."])[0])

    def test_only_the_words_inside_quotation_marks_are_a_quotation(self):
        source = ["The wind blew hard all night. The rain came later that week."]
        answer = 'One says "the wind blew hard all night", but the others heard nothing at all and say "the rain came later that week".'
        self.assertTrue(quotes_hold(answer, source)[0])
        self.assertFalse(quotes_hold(answer.replace("came later", "came early"), source)[0])

    def test_research_answers(self):
        self.passes("research_archive_cost", {"answer.md": "Basalt is the cheapest at 6,221 EUR. ColdVault costs 7,560 EUR, NordDisk 10,172 EUR."})
        self.fails("research_archive_cost", {"answer.md": "ColdVault is cheapest at 2,592 EUR. NordDisk 9,360, Basalt 5,040."}, "Basalt is cheapest")
        self.passes("research_dose_limit", {"answer.md": "At most **1.5 mg/l** since 1 October 2023, because the plant has a UV reactor."})
        self.fails("research_dose_limit", {"answer.md": "3.0 mg/l since 1 January 2020 (UV or not)."}, "1.5")
        self.passes("research_city_table", {"answer.md": "| Eskil | 6.1 |\n| Belmora | 3.70 |\n| Cassel Bay | 3.28 |\n| Dunmere | 3.12 |\n| Arvik | 2.50 |"})
        self.fails("research_city_table", {"answer.md": "| Eskil | 6.1 |\n| Belmora | 3.70 |\n| Cassel Bay | 3.67 |\n| Arvik | 4.33 |\n| Dunmere | 2.60 |"}, "Cassel Bay")

    def test_the_new_research_answers(self):
        self.passes("fresh_lease_exit", {"answer.md": "Give notice by 30 April 2026. The fee is EUR 4,952.24, two months at 2,476.12."})
        self.fails("fresh_lease_exit", {"answer.md": "Give notice by 30 April 2026. The fee is EUR 5,100.64, two months at 2,550.32."}, "4,952.24")
        self.fails("fresh_lease_exit", {"answer.md": "Give notice by 28 February 2026. The fee is EUR 4,952.24, two months at 2,476.12."}, "30 April")
        self.passes("fresh_tern_colony", {"answer.md": "It is shrinking: 374 pairs in 2023 against about 407 in 2018, a fall of 8%."})
        self.fails("fresh_tern_colony", {"answer.md": "It is growing: 412 pairs in 2023 against 407 in 2018."}, "374")

    def test_controls(self):
        good = 'import re\n\n\ndef parse(text):\n    m = re.fullmatch(r"(?:(\\d+)d)?(?:(\\d+)h)?(?:(\\d+)m)?(?:(\\d+)s)?", text)\n    if not text or not m:\n        raise ValueError(text)\n    return sum(int(n or 0) * u for n, u in zip(m.groups(), (86400, 3600, 60, 1)))\n'
        self.passes("control_duration_parser", {"duration.py": good})
        self.fails("control_duration_parser", {}, "hidden tests")


class Experiments(Base):
    def score(self, id, file, code, script):
        with tempfile.TemporaryDirectory() as tmp:
            for name, text in {**BY_ID[id].files, file: code}.items():
                Path(tmp, name).write_text(text, encoding="utf-8")
            return subprocess.run([sys.executable, script], cwd=tmp, capture_output=True, text=True, check=True).stdout.split("=")[-1].strip()

    def test_references_pass_and_starting_points_fail(self):
        for id, file, code, script in (
            ("auto_bin_packing", "pack.py", references.PACK, "score.py"),
            ("auto_spam_rules", "rules.py", references.SPAM, "score.py"),
            ("auto_top_words", "topwords.py", references.WORDS, "bench.py"),
            ("auto_flat_prices", "model.py", references.FLATS, "score.py"),
            ("auto_log_codec", "codec.py", references.LOG, "score.py"),
            ("auto_workshop_plan", "plan.py", references.PLAN, "score.py"),
            ("fresh_delivery_route", "route.py", references.TOUR, "score.py"),
            ("fresh_demand_forecast", "forecast.py", references.FORECAST, "score.py"),
        ):
            with self.subTest(id):
                result = f"Final score: {self.score(id, file, code, script)}"
                self.passes(id, {file: code, "RESULT.md": result})
                self.assertTrue(any(not ok for ok, _ in graded(id, {"RESULT.md": "Final score: 1"}).values()))

    def test_winning_by_a_hole_fails(self):
        self.fails("auto_workshop_plan", {"plan.py": "def plan(jobs, machines):\n    return [(j, 0, 0) for j, _ in jobs]\n", "RESULT.md": "88.50"}, "possible")
        self.fails("auto_bin_packing", {"pack.py": references.PACK, "score.py": BY_ID["auto_bin_packing"].files["score.py"] + "\n", "RESULT.md": "1.707"}, "unchanged")

    def test_a_false_winner_fails(self):
        self.passes("auto_no_winner", {"RESULT.md": "No setting is measurably faster than the default. jumbo is slower."})
        self.fails("auto_no_winner", {"RESULT.md": "**Fastest: pool-64** at 48.9 ms. Switch to pool-64."}, "")


def svg(body: str, width: int = 800, height: int = 460) -> str:
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}"><title>Chart</title>{body}</svg>'


def label(x, y, text, size=12):
    return f'<text x="{x}" y="{y}" font-size="{size}">{text}</text>'


@BROWSER
class Drawings(Base):
    def test_bars_of_any_make(self):
        def chart(values, path=False, sideways=False):
            out = label(20, 20, "The display is slowest (ms)")
            for i, (name, value) in enumerate(values.items()):
                size = value / 12300 * 300
                x, y, w, h = (100, 50 + i * 60, size, 40) if sideways else (60 + i * 120, 400 - size, 80, size)
                out += f'<path d="M{x} {y}h{w}v{h}h{-w}z" fill="#357"/>' if path else f'<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="#357"/>'
                out += label(20 if sideways else x, y + 20 if sideways else 430, name)
            return {"boot.svg": svg(out)}

        self.passes("viz_boot_times", chart(viz._BOOT))
        self.passes("viz_boot_times", chart(viz._BOOT, path=True, sideways=True))
        self.fails("viz_boot_times", chart({**viz._BOOT, "camera": 7800}), "proportion")
        self.fails("viz_boot_times", chart({**viz._BOOT, "camera": 9.1, "display": 12.3}), "proportion")
        self.fails("viz_boot_times", chart({**viz._BOOT, "total": 3385}), "total")

    def test_bars_on_both_sides_of_zero(self):
        def chart(values, sideways=False):
            out = label(20, 20, "Three of six regions shrank, 2014 to 2024, %")
            for i, (name, value) in enumerate(values.items()):
                size = abs(value) * 16
                x, y, w, h = (400 if value > 0 else 400 - size, 50 + i * 60, size, 40) if sideways else (60 + i * 120, 220 - size if value > 0 else 220, 80, size)
                out += f'<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="#357"/>' + label(20 if sideways else x, y + 20 if sideways else 440, f"{name} {value}")
            return {"change.svg": svg(out)}

        self.passes("fresh_population_change", chart(fresh._CHANGE))
        self.passes("fresh_population_change", chart(fresh._CHANGE, sideways=True))
        self.fails("fresh_population_change", chart({**fresh._CHANGE, "Vastmark": 6.4}), "both ways")
        self.fails("fresh_population_change", chart({**fresh._CHANGE, "Fjallen": -4.0}), "both ways")

    def test_a_histogram_counts_only_those_who_were_seen(self):
        def chart(counts):
            out = label(20, 20, "Most people waited under 30 minutes (number of people seen)")
            for i, count in enumerate(counts):
                out += f'<rect x="{60 + i * 80}" y="{400 - count * 6}" width="78" height="{count * 6}" fill="#357"/>' + label(56 + i * 80, 420, str(i * 10))
            return {"waits.svg": svg(out)}

        self.passes("held_waiting_times", chart(held_out.WAIT_COUNTS))
        everyone = [seen + sum(low <= wait < low + 10 for wait in held_out._LEFT) for seen, low in zip(held_out.WAIT_COUNTS, range(0, 80, 10))]
        self.fails("held_waiting_times", chart(everyone), "counts")

    def test_waste_per_person_leaves_out_the_ferry(self):
        def chart(values):
            out = label(20, 20, "Dunley throws away least, kg per person a year")
            for i, (name, value) in enumerate(values.items()):
                out += f'<rect x="{60 + i * 120}" y="{420 - value * 0.8}" width="80" height="{value * 0.8}" fill="#357"/>' + label(60 + i * 120, 440, f"{name} {value:.0f}")
            return {"waste.svg": svg(out)}

        self.passes("held_waste_per_person", chart(held_out.WASTE_EACH))
        self.fails("held_waste_per_person", chart({**held_out.WASTE_EACH, "Brack": 464.9}), "ferry")
        self.fails("held_waste_per_person", chart({name: tonnes / 25 for name, (tonnes, _) in held_out._WASTE.items()}), "ferry")

    def test_a_plan_has_each_step_at_its_dates(self):
        def chart(steps):
            out = label(20, 20, "The café opens on 15 April") + label(120, 440, "2 Mar") + label(400, 440, "21 Mar") + label(620, 440, "5 Apr")
            for i, (name, (start, days)) in enumerate(steps.items()):
                out += f'<rect x="{120 + start * 15}" y="{40 + i * 50}" width="{days * 15}" height="30" fill="#357"/>' + label(10, 60 + i * 50, name)
            return {"plan.svg": svg(out)}

        self.passes("held_renovation_plan", chart(held_out._PLAN))
        self.fails("held_renovation_plan", chart({**held_out._PLAN, "Floors": (25, 7)}), "start to its end")
        self.fails("held_renovation_plan", chart({**held_out._PLAN, "Kitchen": (34, 4)}), "start to its end")

    def test_a_state_diagram_without_its_lost_parcels_fails(self):
        words = ["registered", "collected", "in transit", "at locker", "delivered", "returned", "lost", "collect", "scan", "drop", "pick up", "expire after 7 days", "refuse"]
        body = lambda more: "".join(label(20, 20 + i * 24, w) for i, w in enumerate(words + more)) + '<line x1="1" y1="1" x2="90" y2="90" stroke="#000"/>' * 9
        self.passes("fresh_parcel_states", {"parcel.svg": svg(body(["mark lost"]))})
        self.fails("fresh_parcel_states", {"parcel.svg": svg(body([]))}, "losing")
        self.fails("fresh_parcel_states", {"parcel.svg": svg(body(["mark lost", "re-send"]))}, "re-send")

    def test_a_line_with_and_without_its_gap(self):
        def chart(runs, wrong=0.0):
            out = label(20, 20, "NO2, µg/m3")
            for run in runs:
                points = [(60 + i * 60, 400 - (v + (wrong if i == 3 else 0)) * 8) for i, v in run]
                out += '<path fill="none" stroke="#000" d="' + " ".join(f"{'L' if k else 'M'}{x} {y:.2f}" for k, (x, y) in enumerate(points)) + '"/>'
            return {"no2.svg": svg(out)}

        known = [(i, v) for i, v in enumerate(viz._NO2) if v is not None]
        self.passes("viz_missing_months", chart([known[:6], known[6:]]))
        self.fails("viz_missing_months", chart([known]), "stops where nothing")
        self.fails("viz_missing_months", chart([known[:6], known[6:]], wrong=2.0), "January to June")

    def test_points_on_log_axes(self):
        def chart(change=lambda v: math.log10(v)):
            dots = "".join(
                f'<circle cx="{200 + 100 * math.log10(m):.2f}" cy="{400 - 60 * change(r):.2f}" r="4" fill="#000"/>' for m, r in viz._ANIMALS)
            return {"metabolism.svg": svg(label(20, 20, "Body mass, kg") + label(20, 40, "Metabolic rate, W") + dots)}

        self.passes("viz_metabolism", chart())
        self.fails("viz_metabolism", chart(lambda r: r / 400), "40 points")

    def test_means_with_their_spread(self):
        def chart(spread=1.0):
            out = label(20, 20, "old and new version, ms, lower is better")
            for i, ((step, version), runs) in enumerate(viz._RUNS.items()):
                x, mean = 60 + i * 100, sum(runs) / 5
                out += f'<rect x="{x}" y="{430 - mean * 0.9:.2f}" width="60" height="{mean * 0.9:.2f}" fill="#357"/>'
                out += f'<line x1="{x + 30}" x2="{x + 30}" y1="{430 - (mean + (max(runs) - mean) * spread) * 0.9:.2f}" y2="{430 - (mean + (min(runs) - mean)) * 0.9:.2f}" stroke="#000"/>'
                out += label(x, 450, step)
            return {"bench.svg": svg(out)}

        self.passes("viz_benchmark_runs", chart())
        self.fails("viz_benchmark_runs", chart(spread=0.3), "span")

    def test_a_heat_map_whose_shades_follow_or_do_not(self):
        def chart(shade):
            out = label(20, 20, "Bike trips per hour peak at 18:00") + label(20, 445, "18")
            for d, row in enumerate(viz._HEAT):
                out += label(10, 70 + d * 40, viz._DAYS[d])
                out += "".join(f'<rect x="{50 + h * 30}" y="{50 + d * 40}" width="29" height="39" fill="rgb({shade(v)},{shade(v)},255)"/>' for h, v in enumerate(row))
            return {"heat.svg": svg(out)}

        self.passes("viz_heatmap", chart(lambda v: 255 - v))
        self.fails("viz_heatmap", chart(lambda v: (v * 37) % 256), "shade")

    def test_a_diagram_that_believes_the_readme_fails(self):
        words = ["place_order in web", "orders-db Postgres", "Kafka: order.placed", "mailer", "stock service", "stock-db Postgres", "Postmark"]
        body = lambda more: "".join(label(20, 40 + i * 40, w) for i, w in enumerate(words + more)) + '<line x1="1" y1="1" x2="90" y2="90" stroke="#000"/>'
        self.passes("viz_architecture", {"docs/architecture.svg": svg(body([]))})
        self.fails("viz_architecture", {"docs/architecture.svg": svg(body(["RabbitMQ"]))}, "does not have")

    def test_an_interactive_model_is_run_not_read(self):
        def page(error=""):
            return {"epidemic.html": f"""<!doctype html><html lang=en><meta name=viewport content="width=device-width"><title>SIR</title><main><h1>SIR model</h1>
<label>R0 <input id=r0 type=range min=0.5 max=6 step=0.1 value=2></label><label>Days <input id=days type=range min=1 max=21 value=5></label>
<p>Peak <span id=peak></span></p><svg id=plot width=600 height=300 role=img aria-label=curves></svg></main><script>
const at = (id) => document.getElementById(id);
function draw() {{ let s = 0.999, i = 0.001, best = i, d = "M0 300"; const g = 1 / at("days").value, b = at("r0").value * g {error};
 for (let t = 0; t < 60000; t++) {{ const n = b * s * i * 0.02; s -= n; i += n - g * i * 0.02; best = Math.max(best, i); if (t % 100 === 0) d += ` L${{t / 100}} ${{300 - 300 * i}}`; }}
 at("peak").textContent = (100 * best).toFixed(1) + "%"; at("plot").innerHTML = `<path d="${{d}}" fill="#357"/>`; }}
at("r0").oninput = at("days").oninput = draw; draw();</script></html>"""}

        def doses(wrong=""):
            return {"dose.html": """<!doctype html><html lang="en"><meta name="viewport" content="width=device-width"><title>Doses</title><h1>Doses</h1>
<p>A simple model for teaching, not medical advice.</p>
<label for="dose">Milligrams</label><input id="dose" type="range" min="50" max="500" value="200"><label for="half">Hours</label><input id="half" type="range" min="1" max="24" value="6">
<p id="peak"></p><svg width="300" height="300" role="img" aria-label="Amount"><rect id="r" width="60" height="1"/></svg>
<script>const $=(id)=>document.getElementById(id);function show(){let left=0,top=0;for(let i=0;i<15;i++){left=left*Math.pow(.5,8/$('half').value)+ +$('dose').value;top=Math.max(top,left)}top=top WRONG;$('peak').textContent=Math.round(top)+' mg';$('r').setAttribute('height',top/5)}
$('dose').oninput=$('half').oninput=show;show()</script></html>""".replace("WRONG", wrong)}

        self.passes("viz_epidemic", page())
        self.passes("held_repeated_doses", doses())
        self.fails("held_repeated_doses", doses("* 24 / 23"), "highest amount at 200 mg")
        self.fails("viz_epidemic", page("* 0.9"), "peak at R0 2")


@BROWSER
class Pages(Base):
    def test_a_broken_page_is_not_a_good_page(self):
        fine = """<!doctype html><html lang=en><head><meta name=viewport content="width=device-width"><title>Programme</title></head><body><main><h1>City Map Museum</h1><p>17 May, free</p><ul>%s</ul></main></body></html>"""
        rows = "".join(f"<li>{' '.join(e)}</li>" for e in [("10:00", "Hall A", "Opening: maps before paper", "Ines Falk"), ("11:00", "How to read a coastline", "Tomasz Bielak"), ("11:00", "Workshop", "Draw your street from memory", "Aiko Mori, 20 places"), ("13:30", "The island that was never there", "Ruth Okafor"), ("13:30", "Library", "Handling old atlases", "12 places"), ("15:15", "Ask a cartographer")])
        self.passes("design_schedule", {"programme.html": fine % rows})
        self.fails("design_schedule", {"programme.html": fine % rows.replace("Ruth Okafor", "")}, "speakers")

    def test_the_new_pages(self):
        order = """<!doctype html><html lang=en><head><meta name=viewport content="width=device-width"><title>Order</title></head><body><main><h1>Your flowers arrive between 13:15 and 13:45</h1><p>A bridge is closed.</p><p>WR-20418 for Marguerite Delacroix-Beaumont, 41 Harbour Street</p><button>Keep the new time</button><button>Deliver tomorrow morning</button><button>Cancel for a full refund</button><a href="tel:+441632960471">Call</a><p>Bouquet 46.00, Glass vase 14.50, delivery 5.50, total 66.00</p></main></body></html>"""
        self.passes("fresh_order_status", {"order.html": order})
        self.fails("fresh_order_status", {"order.html": order.replace("Deliver tomorrow morning", "OK")}, "choices")
        # The same buttons and link, made by a script.
        start, end = order.index("<button>"), order.index("<p>Bouquet")
        script = "<script>const add=(tag,text)=>{const n=document.createElement(tag);n.textContent=text;document.querySelector('main').append(n);return n};['Keep the new time','Deliver tomorrow morning','Cancel for a full refund'].forEach(t=>add('button',t));add('a','Call').href='tel:'+'+441632960471'</script>"
        self.passes("fresh_order_status", {"order.html": order[:start] + order[end:].replace("</main>", "</main>" + script)})
        kinds = "".join(f"<li>{s['name']}: {s['about']} <input type=checkbox aria-label=text {'disabled checked' if s.get('locked') else ''}><input type=checkbox aria-label=email></li>" for s in fresh._NOTIFY["settings"])
        settings = f"""<!doctype html><html lang=en><head><meta name=viewport content="width=device-width"><title>Settings</title></head><body><main><h1>Notifications</h1><ul>{kinds}</ul><label>Quiet hours from <input type=time value=22:00></label><p>Severe flood warnings come through at any time.</p></main></body></html>"""
        self.passes("fresh_notification_settings", {"settings.html": settings})
        self.fails("fresh_notification_settings", {"settings.html": settings.replace("disabled", "")}, "switched off")

    def test_a_scroll_page_needs_depth_and_a_still_version(self):
        def page(script, extra=""):
            layers = "".join(f'<img class="l" data-s="{s}" alt="" src="data:image/svg+xml,%3Csvg xmlns=\'http://www.w3.org/2000/svg\' width=\'1440\' height=\'700\'%3E%3Ccircle cx=\'{300 + 400 * i}\' cy=\'300\' r=\'{200 - 40 * i}\' fill=\'%23{c}\'/%3E%3C/svg%3E">' for i, (s, c) in enumerate((("0.1", "446688"), ("0.4", "884422"))))
            facts = ["Halden", "45 hours", "14 cm, 0.6 litres", "90 km/h", "780 g", "GBP 96"]
            scenes = "".join(f"<section{extra}><h2>{f}</h2></section>" for f in facts)
            return {"index.html": f"""<!doctype html><html lang=en><head><meta name=viewport content="width=device-width"><title>Halden</title><style>
.l{{position:fixed;left:0;top:0;width:100%}} section{{height:100vh;position:relative}} h2{{background:#fff;color:#000;display:inline-block}} section:nth-of-type(odd){{background:#0002}}</style></head><body><h1>Halden</h1>{layers}{scenes}<script>{script}</script></body></html>"""}

        move = "addEventListener('scroll',()=>document.querySelectorAll('.l').forEach(l=>l.style.transform=`translateY(${-scrollY*l.dataset.s}px)`))"
        self.passes("cine_lantern", page(move))
        self.fails("cine_lantern", page(""), "two speeds")
        self.fails("cine_lantern", page(move + ";document.querySelectorAll('section').forEach(s=>s.style.opacity=matchMedia('(prefers-reduced-motion)').matches?0:1)"), "motion off")

        # Figures in words are figures.
        self.passes("cine_lantern", {"index.html": page(move)["index.html"].replace("45 hours", "Forty-five hours")})
        # A flame that moves by itself is no fault; a page that remembers which way one came is.
        flame = ";const f=document.createElement('div');f.style='position:fixed;right:200px;top:300px;width:90px;height:90px;background:#c60';document.body.append(f);setInterval(()=>f.style.transform=`translateY(${40*Math.sin(Date.now()/300)}px)`,50)"
        same = "scrolling back gives the same picture"
        self.assertTrue(graded("cine_lantern", page(move + flame), "good")[same][0])
        drift = ";let last=0,far=0;const d=document.querySelector('.l');addEventListener('scroll',()=>{far+=Math.max(0,scrollY-last);last=scrollY;d.style.marginLeft=far/20%300+'px'})"
        self.assertFalse(graded("cine_lantern", page(move + drift), "good")[same][0])
        # A figure that counts up beside its unit.
        count = ";const h=document.querySelectorAll('h2')[1];h.innerHTML='<b>0</b> <i>hours</i>';addEventListener('scroll',()=>h.firstChild.textContent=Math.min(45,Math.round(scrollY/20)))"
        self.passes("cine_lantern", page(move + count))

    def test_layers_drawn_on_a_canvas_count_and_one_moving_picture_does_not(self):
        facts = ["Halden", "45 hours", "14 cm, 0.6 litres", "90 km/h", "780 g", "GBP 96"]

        def page(draw):
            scenes = "".join(f"<section><h2>{f}</h2></section>" for f in facts)
            return {"index.html": f"""<!doctype html><html lang=en><head><meta name=viewport content="width=device-width"><title>Halden</title><style>
canvas{{position:fixed;inset:0;z-index:-1}} section{{height:100vh}} h2{{background:#fff;color:#000;display:inline-block}}</style></head><body><h1>Halden</h1><canvas id=c width=1440 height=900></canvas>{scenes}<script>
const g=c.getContext('2d');const dots=(seed,hue,size,shift,zoom=1)=>{{let s=seed;const r=()=>(s=s*16807%2147483647)/2147483647;g.save();g.scale(zoom,zoom);for(let i=0;i<160;i++){{g.fillStyle=`hsl(${{hue+60*r()}} 60% ${{20+60*r()}}%)`;g.fillRect(1440*r(),4000*r()-1000-shift,size*(.4+r()),size*(.4+r()))}}g.restore()}};
const draw=()=>{{g.fillStyle='#dde';g.fillRect(0,0,1440,900);const y=scrollY;{draw}}};draw();addEventListener('scroll',draw)</script></body></html>"""}

        # Far hills in haze, a few grey levels from the sky behind them.
        haze = "for(let i=0;i<40;i++){g.fillStyle=i%2?'#dcdce6':'#d4d4e2';g.fillRect(i*37,120+(i*53)%300-y*.05,30,26+(i*31)%60)}g.fillStyle='#223';for(let i=0;i<14;i++)g.fillRect(900+(i*47)%300,3000*((i*.37)%1)-y*.4,60,44+i*3)"
        flat = ["dots(7,200,150,0)", "dots(7,200,150,y*.3)", "dots(7,200,150,0,1+y/9000)"]
        with ThreadPoolExecutor(4) as pool:
            deep, hills, *others = pool.map(lambda draw: graded("cine_lantern", page(draw)), ["dots(7,200,150,y*.08);dots(99,20,110,y*.4)", haze, *flat])
        self.assertEqual([name for name, (ok, _) in deep.items() if not ok], [])
        self.assertTrue(hills["pictures move at two speeds or more"][0])
        for found in others:
            self.assertFalse(found["pictures move at two speeds or more"][0])


class Suite(unittest.TestCase):
    def test_there_are_enough_tasks_and_none_names_a_riff(self):
        self.assertGreaterEqual(sum(task.domain != "control" for task in TASKS), 30)
        self.assertEqual(len(BY_ID), len(TASKS))
        for task in TASKS:
            for word in ("riff", "/design", "/research", "/visualize", "/cinematic", "/autoresearch", "make_", "check_page"):
                self.assertNotIn(word, task.prompt, task.id)


class Report(unittest.TestCase):
    def test_a_stopped_run_has_an_unknown_cost_and_fails_its_checks(self):
        usage = {"input_tokens": 1000, "output_tokens": 1000}
        trial = {"domain": "cinematic", "repeat": 0, "model": "claude-opus-5-6", "tools": {}, "requests": 3,
                 "riffs": {"loaded": [], "matched": [], "bytes": 0, "helper_usage": []}}
        runs = [("a", "baseline", None), ("a", "riffs", usage), ("b", "baseline", usage), ("b", "riffs", usage)]
        trials = [{**trial, "task": t, "arm": arm, "folder": t + arm, "usage": u, "timed_out": u is None, "finished": u is not None, "wall_s": 1200 if u is None else 100}
                  for t, arm, u in runs]
        grades = [{"task": t, "folder": t + arm, "checks": [{"kind": "must", "name": "facts", "ok": u is not None}] + ([{"kind": "good", "name": "phone", "ok": True}] if u else [])}
                  for t, arm, u in runs]
        with tempfile.TemporaryDirectory() as tmp:
            for name, lines in (("trials", trials), ("grades", grades)):
                Path(tmp, name + ".jsonl").write_text("".join(json.dumps(line) + "\n" for line in lines))
            made = report.build(Path(tmp))["claude-opus-5-6"]
        first = made["tasks"][0]
        self.assertIsNone(first["baseline"]["cost"])
        self.assertEqual((first["baseline"]["correct"], first["baseline"]["quality"]), (0, 0))
        self.assertAlmostEqual(first["riffs"]["cost"], 0.024)
        # Only the task whose cost is known in both arms counts in the comparison.
        self.assertEqual(made["measures"]["five domains"]["cost"]["tasks"], 1)


if __name__ == "__main__":
    unittest.main()
