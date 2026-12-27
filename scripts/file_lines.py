#!/usr/bin/env python3
"""The 800-line ratchet: no tracked source file may pass 800 lines, and none already past it may grow.

Files over the limit when the check arrived are listed, with their line counts, in
scripts/file-lines-baseline.txt. A listed file may stay as it is or shrink; it may not grow. When
one shrinks, or drops under the limit, the check fails until `scripts/file_lines.py --update`
lowers its number, so the list always says what is there. `--update` only lowers numbers and
drops entries: it never raises one and never adds a file.

Limits: the baseline is a file in the repository, so a commit can still raise a number or add a
file to it by hand. The check makes that a visible line in the diff, not an impossibility.
Only files git tracks are checked, so a new file counts once it is added. Lines are counted
as written, comments, blank lines and tests included.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

LIMIT = 800
SOURCE_SUFFIXES = frozenset(
    {".rs", ".py", ".ts", ".tsx", ".js", ".mjs", ".cjs", ".c", ".h", ".cc", ".cpp", ".hpp", ".sh",
     ".swift", ".go", ".css", ".html"}
)
REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BASELINE = Path(__file__).resolve().parent / "file-lines-baseline.txt"
BASELINE_HEADER = (
    "# Source files already over 800 lines, with their line counts. Checked by\n"
    "# scripts/file_lines.py: a listed file may not grow; lower a number with --update.\n"
)


def count_lines(data: bytes) -> int:
    """Lines in `data`, counting a last line that has no newline."""
    return len(data.splitlines())


def tracked_source_counts(root: Path) -> dict[str, int]:
    """Line counts of the source files git tracks under `root`, by path relative to it."""
    listed = subprocess.run(
        ["git", "ls-files", "-z"], cwd=root, check=True, capture_output=True
    ).stdout.decode("utf-8")
    counts: dict[str, int] = {}
    for relative in filter(None, listed.split("\0")):
        path = root / relative
        if path.suffix not in SOURCE_SUFFIXES or path.is_symlink() or not path.is_file():
            continue
        counts[relative] = count_lines(path.read_bytes())
    return counts


def parse_baseline(text: str) -> dict[str, int]:
    """`COUNT PATH` per line; `#` starts a comment. A line that is neither is an error."""
    baseline: dict[str, int] = {}
    for number, line in enumerate(text.splitlines(), start=1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        count, _, path = line.partition(" ")
        if not count.isdigit() or not path.strip():
            raise ValueError(f"baseline line {number} is not `COUNT PATH`: {line!r}")
        path = path.strip()
        if path in baseline:
            raise ValueError(f"baseline line {number} lists `{path}` a second time")
        baseline[path] = int(count)
    return baseline


def render_baseline(baseline: dict[str, int]) -> str:
    rows = "".join(f"{count} {path}\n" for path, count in sorted(baseline.items()))
    return BASELINE_HEADER + rows


def check(counts: dict[str, int], baseline: dict[str, int]) -> list[str]:
    """Every way `counts` breaks the ratchet, one message each."""
    problems = []
    for path, count in sorted(counts.items()):
        allowed = baseline.get(path)
        if allowed is None and count > LIMIT:
            problems.append(
                f"`{path}` has {count} lines; the limit is {LIMIT}. Split it before it lands."
            )
        elif allowed is not None and count > allowed:
            problems.append(
                f"`{path}` grew from {allowed} to {count} lines. It is over the {LIMIT}-line "
                "limit, so it may not grow: move code out of it first."
            )
    for path, allowed in sorted(baseline.items()):
        count = counts.get(path, 0)
        if count < allowed:
            problems.append(
                f"`{path}` is listed at {allowed} lines and now has {count}. "
                "Run `scripts/file_lines.py --update` to lower its baseline."
            )
    return problems


def lowered(baseline: dict[str, int], counts: dict[str, int]) -> dict[str, int]:
    """`baseline` with each number lowered to the file's count, and files at or under the limit,
    or gone, dropped. Never raises a number and never adds a file."""
    return {
        path: min(allowed, counts[path])
        for path, allowed in baseline.items()
        if counts.get(path, 0) > LIMIT
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="The 800-line ratchet for source files.")
    parser.add_argument("--update", action="store_true", help="lower the baseline; never raises it")
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    parser.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE)
    args = parser.parse_args(argv)
    try:
        baseline = parse_baseline(args.baseline.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"file_lines: cannot read the baseline {args.baseline}: {error}")
        return 2
    counts = tracked_source_counts(args.root)
    if args.update:
        args.baseline.write_text(render_baseline(lowered(baseline, counts)), encoding="utf-8")
        return 0
    problems = check(counts, baseline)
    for problem in problems:
        print(f"file_lines: {problem}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
