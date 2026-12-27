#!/usr/bin/env python3
"""Fails when stable code begins to use an experimental part, going by the source and not by what a list says.

    scripts/experimental_uses.py            say what is out of step, and exit 1 when anything is
    scripts/experimental_uses.py --list     every use there is, with the file and the line
    scripts/experimental_uses.py --update   take uses that are gone out of the baseline

`docs/features.json` names the files of every feature and its tier. A file is experimental when every feature that
names it is, and so is one that only a build with the part `labs` has. A use is a path in Rust code (`crate::walkaway::...`, `recode_store::walkaway`) from any other file to
the module of such a file. The uses that are there today are in `scripts/experimental-uses-baseline.txt`, as
`from-file module`. That list may only get shorter: put what both need into a file of its own, or let the
experimental part register itself.

# Limits

- It reads text. A module that is used under another name (`use walkaway as race`) counts once, where it is renamed.
- Tests are not looked at, nor are the pages in `ui/`, where all scripts share one window.
- A file that no feature names counts as stable.
- A `use` right below `#[cfg(feature = "labs")]` or `"vm-room"` is not counted: no other build has it.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import feature_map  # noqa: E402

ROOT = feature_map.ROOT
BASELINE = "scripts/experimental-uses-baseline.txt"
_SOURCE = re.compile(r"crates/([\w-]+)/src/(.+)\.rs$")
_TEST_FILE = re.compile(r"(^|[/_])tests?\.rs$|/tests/|_tests/")
_TEST_MODULE = re.compile(r"^#\[cfg\((?:all\()?test[^\n]*\)\]\s*\n(?:#\[[^\n]*\]\s*\n)*(?:pub(?:\(\w+\))? )?mod \w+ *\{", re.M)
_NOISE = re.compile(r'//[^\n]*|/\*.*?\*/|r#"(?:.|\n)*?"#|"(?:\\.|[^"\\])*"', re.S)
_LABS_USE = re.compile(r'^#\[cfg\(feature = "(?:labs|vm-room)"\)\]\n(?:pub(?:\(\w+\))? )?use [^;]+;', re.M)
_USE = re.compile(r"\buse\s+([^;]+);")
_PATH = re.compile(r"\b(?:crate|super|self|recode_\w+)(?:::\w+)+")
_BARE = re.compile(r"(?<![\w:])([a-z]\w*)::")


def experimental_modules(features: list[dict], labs_only: set[str]) -> dict[str, tuple[str, str]]:
    """Each experimental Rust file, with its crate and its module: `webmcp`, or `jam::http` for one in a folder."""
    tiers: dict[str, set[str]] = {}
    for feature in features:
        for path in feature["files"]:
            tiers.setdefault(path, set()).add(feature["tier"])
    tiers |= {path: {"experimental"} for path in labs_only}
    found = {}
    for path, named in tiers.items():
        parts = _SOURCE.fullmatch(path)
        if parts and named == {"experimental"}:
            crate, module = parts.groups()
            found[path] = (crate, module.removesuffix("/mod").replace("/", "::"))
    return found


def code_of(source: str) -> str:
    """`source` without its test module, comments, texts and the names that only the labs build passes on. Lines keep
    their numbers."""
    tests = _TEST_MODULE.search(source)
    source = source[: tests.start()] if tests else source
    source = _LABS_USE.sub(lambda text: "\n" * text.group().count("\n"), source)
    return _NOISE.sub(lambda text: "\n" * text.group().count("\n"), source)


def paths_in(tree: str, before: str = "") -> list[str]:
    """`a::{b, c::d}` as `a::b` and `a::c::d`."""
    found, depth, start = [], 0, 0
    parts = []
    for at, char in enumerate(tree):
        depth += (char == "{") - (char == "}")
        if char == "," and depth == 0:
            parts.append(tree[start:at])
            start = at + 1
    parts.append(tree[start:])
    for part in (part.strip() for part in parts):
        if "{" in part:
            head, rest = part.split("{", 1)
            found += paths_in(rest.rsplit("}", 1)[0], before + head.strip())
        elif part:
            found.append(before + part.split(" as ")[0].strip())
    return found


def used_modules(code: str, own: str, folder: str) -> dict[tuple[str, str], int]:
    """`(crate, module)` of everything that the paths in `code` can name, with the first line that does. `own` is the
    crate of the code, and `folder` the module that its file is in, or nothing."""
    found: dict[tuple[str, str], int] = {}

    def note(path: str, at: int) -> None:
        names = path.split("::")
        crate, first = own, names[0]
        if first.startswith("recode_"):
            crate, names = first.replace("_", "-"), names[1:]
        elif first in ("crate", "super", "self"):
            while names and names[0] in ("crate", "super", "self"):
                names = names[1:]
        starts = [names] if first == "crate" or crate != own or not folder else [names, [*folder.split("::"), *names]]
        for start in starts:
            for end in range(1, len(start) + 1):
                found.setdefault((crate, "::".join(start[:end])), code.count("\n", 0, at) + 1)

    for use in _USE.finditer(code):
        for path in paths_in(use.group(1)):
            note(path, use.start())
    for path in _PATH.finditer(code):
        note(path.group(), path.start())
    for bare in _BARE.finditer(code):
        note(bare.group(1), bare.start())
    return found


def uses(root: Path) -> dict[tuple[str, str], int]:
    """`(from-file, crate/module)` of every use of an experimental module by a stable file, with its line."""
    features = json.loads((root / "docs/features.json").read_text("utf-8"))["features"]
    labs_only = {path for path, part in feature_map.optional_files(root).items() if part == "labs"}
    experimental = experimental_modules(features, labs_only)
    modules = {(crate, module) for crate, module in experimental.values()}
    found = {}
    for path in sorted((root / "crates").glob("*/src/**/*.rs")):
        name = path.relative_to(root).as_posix()
        if name in experimental or _TEST_FILE.search(name) or is_below(name, experimental):
            continue
        own, inside = _SOURCE.fullmatch(name).groups()  # type: ignore[union-attr]
        # A file can name its own children and, through `super`, those beside it.
        used: dict[tuple[str, str], int] = {}
        for folder in (inside.replace("/", "::").removesuffix("::mod"), "::".join(inside.split("/")[:-1])):
            used |= used_modules(code_of(path.read_text("utf-8")), own, folder)
        found |= {(name, f"{crate}/{module}"): line
                  for (crate, module), line in used.items() if (crate, module) in modules}
    return found


def is_below(name: str, experimental: dict[str, tuple[str, str]]) -> bool:
    """Whether the file is in the folder of an experimental module, and so a part of it."""
    folders = {path.removesuffix(".rs").removesuffix("/mod") + "/" for path in experimental}
    return any(name.startswith(folder) for folder in folders)


def baseline(root: Path) -> set[tuple[str, str]]:
    lines = (root / BASELINE).read_text("utf-8").splitlines()
    return {tuple(line.split()) for line in lines if line and not line.startswith("#")}  # type: ignore[misc]


def problems(found: dict[tuple[str, str], int], known: set[tuple[str, str]]) -> list[str]:
    new = [f"`{name}:{line}` uses the experimental `{module}`, which it did not before"
           for (name, module), line in found.items() if (name, module) not in known]
    gone = [f"`{name}` no longer uses `{module}`. Run `scripts/experimental_uses.py --update`"
            for name, module in sorted(known - set(found))]
    return new + gone


HEAD = "# What stable code uses of experimental parts: from-file crate/module. It may only get shorter.\n"


def main(argv: list[str]) -> int:
    found = uses(ROOT)
    if argv == ["--list"]:
        print("\n".join(f"{name}:{line} {module}" for (name, module), line in found.items()))
        return 0
    known = baseline(ROOT) if (ROOT / BASELINE).exists() else set(found)
    if argv == ["--update"]:
        kept = sorted(known & set(found))
        (ROOT / BASELINE).write_text(HEAD + "".join(f"{name} {module}\n" for name, module in kept), "utf-8")
        known = set(kept)
    wrong = problems(found, known)
    for problem in wrong:
        print(f"experimental_uses: {problem}", file=sys.stderr)
    return 1 if wrong else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
