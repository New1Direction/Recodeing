#!/usr/bin/env python3
"""Which crate may depend on which, and whether docs/ARCHITECTURE.md says what is true.

- Every crate of the workspace has a level in LEVELS, those of orbd/ too. A crate may depend on crates of the levels under its own, and
  parts may depend on each other. Two interfaces may not: a rule that both need belongs in a part.
- The parts of the program that can be left out of a build are optional dependencies (OPTIONAL).
- The runner of orbd is built for other systems without a C compiler, so nothing that it needs may build
  native/ or engine/ (PURE_RUST).
- No manifest or build script of a crate names solo/, which is a program of its own.
- The crate table in docs/ARCHITECTURE.md lists every crate with its real dependencies.
  `scripts/crate_deps.py --update` writes that column, and the diagram of the levels above it.

Limits: it reads the manifests. What a crate does with a dependency is not seen, nor is a program
that is started or a file that is read at run time. Dependencies used only by tests are not checked.
"""

from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TABLE = "docs/ARCHITECTURE.md"
# Where the crates are: the members of the workspace.
MEMBERS = ("crates/*", "orbd", "orbd/runner")

CONTRACTS, PARTS, RUNTIME, INTERFACES, PROGRAM = range(5)
NAMES = ("contract", "part", "runtime", "interface", "program")
LEVELS = {
    "recode-core": CONTRACTS, "recode-kernel": CONTRACTS,
    "recode-bots": PARTS, "recode-debugger": PARTS, "recode-decider": PARTS, "recode-ext": PARTS,
    "recode-ffi": PARTS, "recode-gate": PARTS, "recode-line": PARTS, "recode-llm": PARTS, "recode-mcp": PARTS,
    "recode-press": PARTS, "recode-store": PARTS, "recode-studio": PARTS, "recode-tape": PARTS,
    "recode-tools": PARTS, "orbd-runner": PARTS,
    "recode-agent": RUNTIME,
    "recode-acp": INTERFACES, "recode-server": INTERFACES, "recode-tui": INTERFACES,
    "recode": PROGRAM, "recode-wasm": PROGRAM, "xtask": PROGRAM, "orbd": PROGRAM,
}
OPTIONAL = {"recode": ("recode-acp", "recode-bots", "recode-server"), "recode-agent": ("recode-studio",)}
PURE_RUST, BUILDS_C = ("orbd-runner",), "recode-ffi"
DRAWN = ("<!-- drawn by scripts/crate_deps.py --update -->", "<!-- end of the drawing -->")
_DRAWN = re.compile(f"{re.escape(DRAWN[0])}.*?{re.escape(DRAWN[1])}", re.S)
_ROW = re.compile(r"^\| `((?:recode|orbd)(?:-\w+)?|xtask)` \| (.*) \| ([^|]*) \|$", re.M)


def files(root: Path, name: str) -> list[Path]:
    """The file of this name in the folder of each crate that has one."""
    return sorted(path for member in MEMBERS for path in root.glob(f"{member}/{name}"))


def member_problems(root: Path) -> list[str]:
    members = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["members"]
    return [] if set(members) == set(MEMBERS) else [
        f"Cargo.toml has the members {', '.join(members)}, and MEMBERS has {', '.join(MEMBERS)}"]


def manifests(root: Path) -> dict[str, dict]:
    read = (tomllib.loads(path.read_text(encoding="utf-8")) for path in files(root, "Cargo.toml"))
    return {manifest["package"]["name"]: manifest for manifest in read}


def needs(manifest: dict) -> dict[str, bool]:
    """The crates of this repository it depends on, and whether each is optional."""
    tables = [manifest, *manifest.get("target", {}).values()]
    found: dict[str, bool] = {}
    for table in tables:
        for kind in ("dependencies", "build-dependencies"):
            for key, value in table.get(kind, {}).items():
                name = value.get("package", key) if isinstance(value, dict) else key
                if name in LEVELS or name.startswith("recode"):
                    optional = isinstance(value, dict) and value.get("optional", False)
                    found[name] = found.get(name, True) and optional
    return found


def direction_problems(crates: dict[str, dict]) -> list[str]:
    problems = [f"`{name}` has no level in LEVELS" for name in crates if name not in LEVELS]
    problems += [f"`{name}` is in LEVELS but is gone" for name in LEVELS if name not in crates]
    if problems:
        return problems
    for name, manifest in crates.items():
        own = LEVELS[name]
        for other in needs(manifest):
            level = LEVELS.get(other, PROGRAM)
            if level > own or (level == own and own != PARTS):
                problems.append(f"`{name}` ({NAMES[own]}) may not depend on `{other}` ({NAMES[level]})")
    return problems


def optional_problems(crates: dict[str, dict]) -> list[str]:
    return [f"`{owner}` must keep `{name}` an optional dependency"
            for owner, names in OPTIONAL.items() if owner in crates
            for name in names if not needs(crates[owner]).get(name, True)]


def pure_problems(crates: dict[str, dict]) -> list[str]:
    problems = []
    for name in PURE_RUST:
        seen, left = set(), [name]
        while left:
            for other in needs(crates.get(left.pop(), {})):
                if other not in seen:
                    seen.add(other)
                    left.append(other)
        if BUILDS_C in seen:
            problems.append(f"`{name}` is built without a C compiler and may not need `{BUILDS_C}`")
    return problems


def solo_problems(root: Path) -> list[str]:
    read = [*files(root, "Cargo.toml"), *files(root, "build.rs")]
    return [f"{path.relative_to(root)} names solo/" for path in sorted(read)
            if re.search(r"\bsolo/", path.read_text(encoding="utf-8"))]


def described(manifest: dict) -> str:
    names = sorted(needs(manifest).items())
    return ", ".join(name.removeprefix("recode-") + (" (optional)" if optional else "")
                     for name, optional in names) or "nothing"


def diagram(crates: dict[str, dict]) -> str:
    """The levels, the crates of each, and an arrow where one of them needs a crate of another level."""
    optional = {name for manifest in crates.values() for name, held in needs(manifest).items() if held}
    lines = [DRAWN[0], "```mermaid", "flowchart TD"]
    levels = range(PROGRAM, CONTRACTS - 1, -1)
    for level in levels:
        names = ", ".join(name.removeprefix("recode-") + (" (optional)" if name in optional else "")
                          for name in sorted(crates) if LEVELS.get(name) == level)
        lines.append(f'    {NAMES[level]}["<b>{NAMES[level].capitalize()}s</b><br/>{names}"]')
    lines += ['    native["<b>native/</b> in C11, <b>engine/</b> in C++20"]',
              '    solo["<b>recode-solo</b>, an agent of its own in C++20"]']
    used = {(LEVELS[name], LEVELS[other]) for name, manifest in crates.items() for other in needs(manifest)
            if name in LEVELS and other in LEVELS}
    lines += [f"    {NAMES[upper]} --> {NAMES[lower]}" for upper in levels for lower in levels
              if upper > lower and (upper, lower) in used]
    return "\n".join([*lines, "    part -- recode-ffi --> native", "    solo --> native", "```", DRAWN[1]])


def diagram_problems(text: str, crates: dict[str, dict]) -> list[str]:
    drawn = _DRAWN.search(text)
    if not drawn:
        return [f"{TABLE} has no place for the crate diagram"]
    return [] if drawn[0] == diagram(crates) else [f"{TABLE} draws the crates as they were. Run --update"]


def corrected(text: str, crates: dict[str, dict]) -> str:
    def row(match: re.Match) -> str:
        name = match[1]
        return f"| `{name}` | {match[2]} | {described(crates[name])} |" if name in crates else match[0]
    return _DRAWN.sub(lambda _: diagram(crates), _ROW.sub(row, text))


def table_problems(text: str, crates: dict[str, dict]) -> list[str]:
    rows = [match[1] for match in _ROW.finditer(text)]
    problems = [f"{TABLE} has no row for `{name}`" for name in crates if name not in rows]
    problems += [f"{TABLE} has a row for `{name}`, which is gone" for name in rows if name not in crates]
    right = {match[1]: match[3] for match in _ROW.finditer(corrected(text, crates))}
    problems += [f"{TABLE} says `{match[1]}` depends on {match[3]}; it is {right[match[1]]}. Run --update"
                 for match in _ROW.finditer(text) if right[match[1]] != match[3]]
    return problems


def check(root: Path) -> list[str]:
    crates = manifests(root)
    problems = (member_problems(root) + direction_problems(crates) + optional_problems(crates)
                + pure_problems(crates) + solo_problems(root))
    if problems:
        return problems
    text = (root / TABLE).read_text(encoding="utf-8")
    return table_problems(text, crates) + diagram_problems(text, crates)


def main() -> int:
    if "--update" in sys.argv[1:]:
        path = ROOT / TABLE
        path.write_text(corrected(path.read_text(encoding="utf-8"), manifests(ROOT)), encoding="utf-8")
    problems = check(ROOT)
    for problem in problems:
        print(f"crate_deps: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
