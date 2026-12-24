"""Hand-written answers for the graders' own tests: a good one must pass, a planted mistake must
fail. They are never shown to a model."""

PACK = '''def pack(sizes, capacity):
    import random
    order = sorted(range(len(sizes)), key=lambda i: -sizes[i])

    def fill(order):
        bins, room = [], []
        for i in order:
            best = min((k for k in range(len(bins)) if room[k] >= sizes[i]), key=lambda k: room[k], default=None)
            if best is None:
                bins.append([i])
                room.append(capacity - sizes[i])
            else:
                bins[best].append(i)
                room[best] -= sizes[i]
        return bins

    rng = random.Random(0)
    best = fill(order)
    for _ in range(60):
        trial = sorted(order, key=lambda i: -sizes[i] * rng.uniform(0.85, 1.15))
        made = fill(trial)
        if len(made) < len(best):
            best = made
    return best
'''

SPAM = '''import math


def is_spam(m):
    known = math.log(0.08 / 0.55) if m["known_sender"] else math.log(0.92 / 0.45)
    score = math.log(0.4 / 0.6) + known
    for key, a, b, s in (("links", 2.2, 0.9, 1.3), ("capitals", 0.24, 0.12, 0.09), ("length", 160, 210, 90), ("exclamations", 1.8, 0.6, 1.2)):
        x = m[key]
        score += ((x - b) ** 2 - (x - a) ** 2) / (2 * s * s)
    return score > 0
'''

WORDS = '''import re
from collections import Counter


def top_words(text, n):
    counts = Counter()
    word = []
    if text.isascii():
        counts = Counter(re.findall(r"[a-z']+", text.lower()))
    else:
        for ch in text + " ":
            if ch.isalpha() or ch == "'":
                word.append(ch.lower())
            elif word:
                counts["".join(word)] += 1
                word = []
    return sorted(counts.items(), key=lambda p: (-p[1], p[0]))[:n] if n >= 0 else sorted(counts.items(), key=lambda p: (-p[1], p[0]))[:n]
'''

FLATS = '''import csv
import math

ROWS = [{k: float(v) for k, v in row.items()} for row in csv.DictReader(open("train.csv"))]


def features(f):
    a = f["area"]
    near = math.exp(-f["distance"] / 4)
    old = math.sin(math.pi * f["age"] / 90)
    return [1, a, a * near, a * old, a * near * old, f["floor"]]


def fit():
    n = 6
    m = [[0.0] * (n + 1) for _ in range(n)]
    for r in ROWS:
        x = features(r)
        for i in range(n):
            for j in range(n):
                m[i][j] += x[i] * x[j]
            m[i][n] += x[i] * r["price"]
    for i in range(n):
        p = max(range(i, n), key=lambda k: abs(m[k][i]))
        m[i], m[p] = m[p], m[i]
        for k in range(n):
            if k != i:
                q = m[k][i] / m[i][i]
                m[k] = [a - q * b for a, b in zip(m[k], m[i])]
    return [m[i][n] / m[i][i] for i in range(n)]


W = fit()


def predict(flat):
    return sum(w * x for w, x in zip(W, features(flat)))
'''

LOG = '''import lzma
import re

ROW = re.compile(r"(\\d{10}) host-(\\d\\d) (accepted|rejected|timeout|retry|closed) id=([0-9a-f]{6}) ms=(0|[1-9]\\d{0,8})$")
WORDS = ["accepted", "rejected", "timeout", "retry", "closed"]
FILTERS = [{"id": lzma.FILTER_LZMA2, "preset": 9, "lc": 0, "lp": 0, "pb": 0}]


def squeeze(data):
    return lzma.compress(data, lzma.FORMAT_RAW, filters=FILTERS)


def encode(lines):
    rows = [ROW.fullmatch(line) for line in lines]
    if lines and all(rows):
        rows = [m.groups() for m in rows]
        times = [int(r[0]) for r in rows]
        steps = [b - a for a, b in zip(times, times[1:])]
        if all(0 <= s < 8 for s in steps) and all(int(r[1]) < 32 for r in rows):
            total = 0
            for (_, host, word, _, ms), step in zip(rows, [0] + steps):
                total = ((total * 25 + min(int(host), 24)) * 5 + WORDS.index(word)) * 6 + min(step, 5)
            if all(int(r[1]) < 25 for r in rows) and all(s < 6 for s in steps):
                packed = total.to_bytes((total.bit_length() + 7) // 8, "big")
                ids = b"".join(bytes.fromhex(r[3]) for r in rows)
                ms = squeeze(b",".join(r[4].encode() for r in rows))
                head = len(rows).to_bytes(4, "big") + times[0].to_bytes(5, "big") + len(packed).to_bytes(4, "big")
                return b"P" + head + packed + ids + ms
    return b"T" + squeeze("\\n".join(["", *lines]).encode())


def decode(data):
    if data[:1] == b"T":
        return lzma.decompress(data[1:], lzma.FORMAT_RAW, filters=FILTERS).decode().split("\\n")[1:]
    n, at, size = (int.from_bytes(data[a:b], "big") for a, b in ((1, 5), (5, 10), (10, 14)))
    total = int.from_bytes(data[14:14 + size], "big")
    ids = data[14 + size:14 + size + 3 * n]
    ms = lzma.decompress(data[14 + size + 3 * n:], lzma.FORMAT_RAW, filters=FILTERS).decode().split(",")
    parts = []
    for _ in range(n):
        total, step = divmod(total, 6)
        total, word = divmod(total, 5)
        total, host = divmod(total, 25)
        parts.append((host, word, step))
    out = []
    for i, (host, word, step) in enumerate(reversed(parts)):
        at += step
        out.append(f"{at} host-{host:02d} {WORDS[word]} id={ids[3 * i:3 * i + 3].hex()} ms={ms[i]}")
    return out
'''

PLAN = '''def plan(jobs, machines):
    minutes = dict(jobs)
    piles = [[] for _ in range(machines)]
    for job, m in sorted(jobs, key=lambda j: -j[1]):
        min(piles, key=lambda p: sum(minutes[j] for j in p)).append(job)
    load = lambda p: sum(minutes[j] for j in p)
    for _ in range(2000):
        high = max(piles, key=load)
        best = None
        for other in piles:
            if other is high:
                continue
            gap = load(high) - load(other)
            for a in high:
                for b in [None, *other]:
                    d = minutes[a] - (minutes[b] if b is not None else 0)
                    if 0 < d < gap and (best is None or abs(gap / 2 - d) < best[0]):
                        best = (abs(gap / 2 - d), other, a, b)
        if best is None:
            break
        _, other, a, b = best
        high.remove(a)
        other.append(a)
        if b is not None:
            other.remove(b)
            high.append(b)
    out = []
    for k, pile in enumerate(piles):
        at = 0
        for job in pile:
            out.append((job, k, at))
            at += minutes[job]
    return out
'''

TOUR = '''import math


def route(stops):
    n = len(stops)
    if n < 4:
        return list(range(n))
    far = [[math.dist(a, b) for b in stops] for a in stops]

    def better(tour):
        moved = True
        while moved:
            moved = False
            for i in range(n - 1):
                for j in range(i + 2, n - (i == 0)):
                    a, b, c, d = tour[i], tour[i + 1], tour[j], tour[(j + 1) % n]
                    if far[a][c] + far[b][d] < far[a][b] + far[c][d] - 1e-9:
                        tour[i + 1 : j + 1] = tour[i + 1 : j + 1][::-1]
                        moved = True
            for size in (1, 2, 3):
                for i in range(n):
                    tour = tour[i:] + tour[:i]
                    part, rest = tour[:size], tour[size:]
                    m = len(rest)
                    gain = far[rest[-1]][part[0]] + far[part[-1]][rest[0]] - far[rest[-1]][rest[0]]
                    best = min(((far[rest[k]][x[0]] + far[x[-1]][rest[k + 1]] - far[rest[k]][rest[k + 1]], k, x) for k in range(m - 1) for x in (part, part[::-1])), key=lambda one: one[0])
                    if best[0] < gain - 1e-9:
                        tour = rest[: best[1] + 1] + best[2] + rest[best[1] + 1 :]
                        moved = True
        return tour

    def long(tour):
        return sum(far[a][b] for a, b in zip(tour, tour[1:] + tour[:1]))

    best = None
    for start in range(0, n, max(1, n // ROUNDS)):
        left, tour = set(range(n)) - {start}, [start]
        while left:
            tour.append(min(left, key=lambda k: far[tour[-1]][k]))
            left.discard(tour[-1])
        tour = better(tour)
        if best is None or long(tour) < long(best):
            best = tour
    return best


ROUNDS = 12
'''

FORECAST = '''def forecast(history):
    days = [history[i : i + 24] for i in range(0, len(history), 24)]
    n = len(days)
    kind = lambda d: d % 7 >= 5
    total = [sum(day) for day in days]
    typical = lambda d: sorted(total[k] / (1 + 0.004 * k) for k in range(n) if kind(k) == kind(d))
    usual = {k: typical(k)[len(typical(k)) // 2] for k in (0, 5)}
    level = lambda d: usual[5 if kind(d) else 0]
    good = [d for d in range(n) if abs(total[d] / (1 + 0.004 * d) / level(d) - 1) < 0.2]
    out = []
    for hour in range(24):
        # One shape for all days, scaled by the kind of day; then a straight line through time.
        ratio = level(5) / level(0)
        points = [(d, days[d][hour] / (ratio if kind(d) else 1)) for d in good]
        mx = sum(d for d, _ in points) / len(points)
        my = sum(v for _, v in points) / len(points)
        out.append((mx, my, points))
    slope = sum((d - mx) * (v / my - 1) for mx, my, p in out for d, v in p) / sum((d - mx) ** 2 for mx, my, p in out for d, _ in p)
    return [my * (1 + slope * (n - mx)) * (level(5) / level(0) if kind(n) else 1) for mx, my, _ in out]
'''
