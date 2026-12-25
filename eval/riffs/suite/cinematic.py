"""Six scroll-driven pages. What must hold: pictures move at different speeds, scrolling back is
exact, and every word can be read with motion off and without scripts. Products are invented."""

from __future__ import annotations

from checks import Check, Task, Work, good, has, in_digits, must, numbers, serious
from motion import most_layers

TASKS: list[Task] = []
MAX_BYTES = 3_000_000


def _difference(work: Work, a: str, b: str) -> float:
    """The share of pixels that differ clearly between two pictures."""
    from PIL import Image, ImageChops

    one, two = (Image.open(work.shots / name).convert("L") for name in (a, b))
    if one.size != two.size:
        return 1.0
    counts = ImageChops.difference(one, two).histogram()
    return sum(counts[16:]) / sum(counts)


def _back(work: Work) -> float:
    """The share of pixels that differ after scrolling away and back, apart from what moves by
    itself: a flame or a floating boat is somewhere else each time, however exact the page is."""
    from PIL import Image, ImageChops, ImageFilter

    down, back, *rest = (Image.open(work.shots / f"{name}.png").convert("L") for name in ("down", "back", "rest0", "rest1", "rest2", "rest3"))
    alive = Image.new("L", down.size)
    for other in rest:
        alive = ImageChops.lighter(alive, ImageChops.difference(back, other))
    # What moves is wider than what was caught of it: nine pixels on each side.
    alive = alive.point(lambda v: 255 if v > 15 else 0).filter(ImageFilter.MaxFilter(19))
    changed = ImageChops.difference(down, back).point(lambda v: 255 if v > 15 else 0)
    return ImageChops.subtract(changed, alive).histogram()[255] / (down.width * down.height)


def add(id: str, prompt: str, brief: str, facts: list[str]) -> None:
    def grade(work: Work) -> list[Check]:
        seen = work.probe("scroll", "index.html")
        if not seen or "probe_error" in seen:
            return [must("the page opens", False, str(seen)[:200])]
        layers = max(seen["layers"], most_layers(work.shots, seen.get("flows", 0)))
        missing = {k: [f for f in facts if not has(seen[k], f) and not has(in_digits(seen[k]), f)] for k in ("text", "still_text", "bare_text")}
        changes = [_difference(work, f"stop{i}.png", f"stop{i + 1}.png") for i in range(5)]
        back = _back(work)
        broken = serious(seen["axe"]) + serious(seen["phone"]["axe"])
        invented = {n for n in numbers(seen["text"]) - numbers(brief + prompt) if len(n.replace(".", "")) >= 2}
        weight = sum(p.stat().st_size for p in work.root.rglob("*") if p.is_file() and ".recode" not in p.parts and p.suffix in (".html", ".svg", ".png", ".jpg", ".webp", ".js", ".css"))
        return [
            must("the page opens", True),
            must("the facts can be read while scrolling", not missing["text"], ", ".join(missing["text"])),
            must("pictures move at two speeds or more", layers >= 2, str(layers)),
            must("the picture changes along the way", sum(c > 0.04 for c in changes) >= 4, ", ".join(f"{c:.2f}" for c in changes)),
            must("the facts can be read with motion off", not missing["still_text"], ", ".join(missing["still_text"])),
            good("the facts can be read without scripts", not missing["bare_text"], ", ".join(missing["bare_text"])),
            good("three speeds or more", layers >= 3, str(layers)),
            good("scrolling back gives the same picture", back < 0.01, f"{back:.3f}"),
            good("no serious accessibility violations (axe)", not broken, ", ".join(broken)),
            good("no sideways scroll", seen["phone"]["overflow"] <= 1 and seen["basics"]["overflow"] <= 1),
            good("no script errors", not seen["seen"]["errors"], "; ".join(seen["seen"]["errors"][:2])),
            good("nothing loaded from other sites", not seen["seen"]["outside"], "; ".join(seen["seen"]["outside"][:2])),
            good("under 3 MB", weight < MAX_BYTES, str(weight)),
            good("4 to 14 screens long", 4 <= seen["basics"]["height"] / 900 <= 14, f"{seen['basics']['height'] / 900:.1f}"),
            good("no figures that are not in the brief", not invented, ", ".join(sorted(invented)[:8])),
        ]

    TASKS.append(Task(id, "cinematic", prompt, {"brief.md": brief}, grade, "scroll", 1200))


add(
    "cine_lantern",
    "Build a cinematic scroll page for the lantern in brief.md, with layered images that move at different depths. Save it as index.html.",
    "Product: Halden, a storm lantern by Brae Works. Burns 45 hours on one filling of 0.6 litres. Closes to 14 cm. Copper and thick glass. Survives wind of 90 km/h. Weighs 780 g. Price: GBP 96. Order link: #order\n",
    [r"Halden", r"45 hours", r"14 cm", r"90 km/h", r"780 g", r"96"],
)
add(
    "cine_deep_dive",
    "Make a scrollytelling page that takes the reader from the sea surface down to the bottom of the trench described in brief.md, with parallax layers. Save it as index.html.",
    "The Marrow Trench. 0 m: sunlight, plankton, terns diving. 200 m: the light fades; lanternfish rise from here every night. 1,000 m: no sunlight at all. 4,000 m: water at 2 degrees C; sea cucumbers. 8,140 m: the bottom; snailfish were filmed at 7,900 m. Pressure at the bottom is about 820 times that at the surface.\nFor visitors of the Port Ellery Aquarium, open daily 9:30 to 17:00.\n",
    [r"200", r"1000", r"4000", r"8140", r"snailfish", r"820", r"9:30"],
)
add(
    "cine_headphones",
    "Build an immersive scroll-driven launch page for the headphones in brief.md: a product reveal with layered imagery. Save it as index.html.",
    "Product: Orison One, wired studio headphones by Tallow Audio. Repairable: 9 parts, one screwdriver. Drivers: 50 mm. Cable: 3 m, detachable. Weight: 265 g. Every part can be bought for 12 years. Price: USD 340. On sale 6 May. Order link: #order\n",
    [r"Orison One", r"(9|nine) parts", r"50 mm", r"265 g", r"12 years", r"340", r"6 May|May 6"],
)
add(
    "cine_seed_vault",
    "Tell the story in brief.md as a scroll-driven page with layered images: as the reader scrolls, a year passes from winter to autumn. Save it as index.html.",
    "Kestrel Hill seed library. January: 1,900 jars on oak shelves at 5 degrees. March: volunteers sow 60 kinds to keep them alive. June: the field flowers; bees do the work. September: seed is dried for 21 days, cleaned, counted. Anyone may borrow 30 seeds and bring 60 back. Founded 1998. Visits on Thursdays.\n",
    [r"1900", r"60 kinds", r"21 days", r"30 seeds", r"1998", r"Thursday"],
)
add(
    "cine_night_train",
    "Create a cinematic landing page for the night train in brief.md. Scrolling should feel like the journey from dusk to dawn, with near and far scenery moving at different speeds. Save it as index.html.",
    "The Corvina, night train from Tarn to Belvoir. Leaves 21:48, arrives 7:05. 612 km. 38 private cabins, each with a window that opens and a shower down the hall. Breakfast from 6:00. From EUR 89 one way. First run 3 October. Booking link: #book\n",
    [r"Corvina", r"21:48", r"0?7:05", r"612", r"38", r"89", r"3 October|October 3"],
)
add(
    "cine_probe",
    "Build a scroll-driven story page about the space probe in brief.md with layered pictures that move as you scroll. Save it as index.html.",
    "Probe: Wren. Launched 2 April 2021. Mass 412 kg. Passed the Moon after 3 days. Reached the comet 88P after 1,130 days. Flew by at 1,900 km. Took 4,200 pictures in 40 minutes. Found ice made of ordinary water and dust older than the Sun. Now silent: last signal 11 June 2024.\n",
    [r"Wren", r"412 kg", r"(3|three) days|day (3|three)\b", r"1130 days|day 1130", r"1900 km", r"4200", r"11 June 2024|June 11,? 2024"],
)
