#!/usr/bin/env python3
"""Find requests of the pages and the Mac app that the dashboard has no answer for.

The pages, the phone page and the Mac app name the dashboard's addresses in text, so nothing noticed
when one asked at an address that is not there, or with a method it does not take. This compares
every address written in them with the routes in the Rust code (`feature_map.py` reads those) and,
for the pages that also run without a dashboard, with the addresses `ui/src/*.ts` answers itself.

    python3 scripts/page_calls.py        # list the requests without an answer; exit 1 if there is one

Limits: only `/api/` and `/remote-api/` addresses that stand in the code as one piece are checked. One
that is put together with `+` is skipped, and a method that cannot be read from the call is not
compared. What is sent and what comes back is not looked at.
"""

from __future__ import annotations

import re
import sys
from collections.abc import Iterable
from pathlib import Path
from typing import NamedTuple

import feature_map

ROOT = Path(__file__).resolve().parents[1]
UI = "crates/recode-server/ui"
METHOD = "GET|POST|PUT|PATCH|DELETE"
ADDRESS = re.compile(r"""["'`](/(?:api|remote-api)/[^"'`\s]*)["'`]""")
METHOD_BEFORE = re.compile(rf"""["']({METHOD})["'],\s*$""")
METHOD_AFTER = re.compile(rf"""\bmethod:\s*["']({METHOD})["']|httpMethod = "({METHOD})\"""")
ANSWERED_IN_PAGE = re.compile(r"""pathname === ["'](/api/[^"']*)["']""")
# How far around an address its method is looked for.
BEFORE, AFTER = 60, 260


class Call(NamedTuple):
    file: str
    line: int
    method: str | None
    address: str


def calls_in(name: str, text: str) -> list[Call]:
    """Every request written in one file. The method is `None` when it is not clear."""
    found = []
    for match in ADDRESS.finditer(text):
        before = text[max(0, match.start() - BEFORE) : match.start()]
        after = text[match.end() : match.end() + AFTER]
        address = match.group(1)
        joined = address.endswith("/") or re.match(r"\s*\+", after)
        if joined or re.search(r"placeholder:\s*$|pathname === $", before):
            continue
        sent = name.endswith(".swift") or "fetch(" in before
        named = METHOD_BEFORE.search(before) or (METHOD_AFTER.search(after) if sent else None)
        method = next(filter(None, named.groups())) if named else ("GET" if "fetch(" in before else None)
        found.append(Call(name, text.count("\n", 0, match.start()) + 1, method, address))
    return found


def segments(address: str) -> list[str]:
    """The parts of an address, with `*` for a part that is only known when the page runs."""
    known = re.sub(r"\$\{[^}]*\}|\\\([^)]*\)", "*", address).split("?")[0]
    return ["*" if "*" in part else part for part in known.strip("/").split("/")]


def fits(asked: list[str], route: list[str]) -> bool:
    if route[-1].startswith("{*"):
        route = route[:-1]
        asked = asked[: len(route)]
    pairs = zip(asked, route, strict=False)
    return len(asked) == len(route) and all(a == b or a == "*" or b.startswith("{") for a, b in pairs)


def unanswered(calls: Iterable[Call], routes: dict[str, set[str]], in_page: set[str]) -> list[str]:
    problems = []
    for call in calls:
        asked = segments(call.address)
        methods = [taken for route, taken in routes.items() if fits(asked, route.strip("/").split("/"))]
        where = f"{call.file}:{call.line}: {call.method or 'a request'} {call.address}"
        if not methods:
            if call.file.endswith(".swift") or "/" + "/".join(asked) not in in_page:
                problems.append(f"{where}: the dashboard has no such address")
        elif call.method and not any(call.method in taken for taken in methods):
            problems.append(f"{where}: the dashboard takes only {', '.join(sorted(set().union(*methods)))} there")
    return problems


def served(root: Path) -> dict[str, set[str]]:
    routes: dict[str, set[str]] = {}
    phone = [line.split("] ", 1)[1] for line in feature_map.phone_routes(root)]
    for line in [*feature_map.dashboard_routes(root), *phone]:
        methods, address = line.split(" ", 1)
        routes.setdefault(address, set()).update(methods.split("|"))
    return routes


def files(root: Path) -> list[Path]:
    ui = root / UI
    # `browser_*.js` is built from `src/*.ts`, which is read instead.
    pages = [*ui.glob("*.js"), *(ui / "dashboard").glob("*.js")]
    written = [path for path in pages if not path.name.startswith("browser_") and ".min." not in path.name]
    return sorted([*written, *ui.glob("*.html"), *(ui / "src").glob("*.ts"), *(root / "packaging/macos").glob("*.swift")])


def check(root: Path) -> tuple[int, list[str]]:
    texts = {path.name: path.read_text(encoding="utf-8") for path in files(root)}
    calls = [call for name, text in texts.items() for call in calls_in(name, text)]
    in_page = {address for text in texts.values() for address in ANSWERED_IN_PAGE.findall(text)}
    return len(calls), unanswered(calls, served(root), in_page)


def main() -> int:
    count, problems = check(ROOT)
    for problem in problems:
        print(f"page_calls: {problem}", file=sys.stderr)
    if not problems:
        print(f"page_calls: all {count} requests have an answer")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
