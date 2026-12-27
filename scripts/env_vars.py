#!/usr/bin/env python3
"""Every RECODE_* environment variable is explained in docs/SETTINGS.md.

A name is written there in one of three tables: a person may set it, Recodeing sets it for a person's own
program, or it is internal, with the reason. Reads the programs, the pages, the installers and the GitHub
Action for names, and the tables for theirs. Prints what is in one and not in the other, and exits 1.

Limits: this reads text and not what a program does. A name that code puts together at run time is not
seen, and neither is a variable without RECODE_ in front, such as a provider's key. Tests, benchmarks,
examples and the scripts of this repository are not read. That a line says the truth, nobody checks.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PAGE = "docs/SETTINGS.md"
READ = ("crates", "solo", "engine", "native", "packages", "packaging", "integrations",
        "install.sh", "install.ps1", "action.yml")
KINDS = {".rs", ".cpp", ".hpp", ".c", ".h", ".js", ".mjs", ".cjs", ".ts", ".html", ".sh", ".ps1",
         ".swift", ".yml", ".toml", ".lua", ".rb", ".py", ".plist", ""}
SKIPPED = re.compile(r"(^|[/_.-])(tests?|bench|node_modules|dist|target|vendor)([/_.-]|$)")
# With something in front, as in __RECODE_KEY__, it is a name of a page or a mark in some output.
NAME = re.compile(r"(?<![A-Za-z0-9_])RECODE_[A-Z0-9_]+")
# Names in capitals that are no environment variables.
NOT_VARIABLES = {
    "RECODE_KV": "the name of a store in a Cloudflare worker",
    "RECODE_DIR_GITIGNORE": "a constant",
    "RECODE_ENGINE_H": "the include guard of a header",
    "RECODE_NATIVE_H": "the include guard of a header",
    "RECODE_TEST_EOF": "the end mark of a here-document",
    "RECODE_VM_RESULT_": "a mark in the output of a virtual machine",
    "RECODE_WINDOW_TESTS": "a condition for the Swift compiler",
}


def files(root: Path):
    for name in READ:
        start = root / name
        for path in [start] if start.is_file() else sorted(start.rglob("*")):
            inside = path.relative_to(root).as_posix()
            if path.is_file() and path.suffix in KINDS and not SKIPPED.search(inside):
                yield inside, path


def used(root: Path) -> dict[str, str]:
    """Each name in the source, with the first file that has it."""
    found = {}
    for inside, path in files(root):
        text = path.read_text(encoding="utf-8", errors="replace")
        if path.suffix == ".rs":
            text = re.split(r"\n#\[cfg\(test\)\]\n(?:#\[[^\n]*\n)*mod \w+", text)[0]
        for name in NAME.findall(text):
            found.setdefault(name, inside)
    return found


def explained(page: str) -> list[tuple[str, str]]:
    """The names in the tables of environment variables, each with the text of its row."""
    rows = []
    for line in page.partition("\n## Environment variables\n")[2].splitlines():
        cells = [cell.strip() for cell in line.strip().strip("|").split(" | ")]
        if line.startswith("| `RECODE_"):
            rows += [(name, cells[-1] if len(cells) > 1 else "") for name in NAME.findall(cells[0])]
    return rows


def problems(root: Path = ROOT, not_variables=NOT_VARIABLES) -> list[str]:
    source = used(root)
    rows = explained((root / PAGE).read_text(encoding="utf-8"))
    names = [name for name, _ in rows]
    found = [f"{name} ({source[name]}): no table of {PAGE} has it"
             for name in sorted(set(source) - set(names) - set(not_variables))]
    found += [f"{name}: {PAGE} has it and no program does" for name in sorted(set(names) - set(source))]
    found += [f"{name}: two rows of {PAGE} have it" for name in sorted(set(names)) if names.count(name) > 1]
    found += [f"{name}: its row in {PAGE} says nothing" for name, text in rows if not text]
    found += [f"{name}: NOT_VARIABLES has it and the source does not, or {PAGE} explains it"
              for name in sorted(not_variables) if name not in source or name in names]
    return found


if __name__ == "__main__":
    wrong = problems()
    print("\n".join(wrong), end="\n" if wrong else "")
    sys.exit(bool(wrong))
