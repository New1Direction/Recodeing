#!/usr/bin/env python3
"""Whether a change needs the macOS native tests (.github/workflows/macos-native.yml).

Reads the changed paths, one per line, on stdin, and prints `run=true` or `run=false` for
$GITHUB_OUTPUT, with the reasons on stderr. A change needs the macOS run when it touches native/,
engine/ or crates/recode-ffi/, the job's own workflow or this script, or a Rust or Cargo file that
holds macOS-only code (`target_os = "macos"`, as in `cfg(target_os = "macos")` or
`cfg(any(target_os = "macos", ...))`).

Limits: a file is read as it is after the change, so deleting a file, or the last macOS line in
one, does not count. Only `.rs` files and `Cargo.toml` are read for the marker; a doc that quotes it
does not count.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path
from typing import TextIO

WATCHED_PREFIXES = (
    "native/",
    "engine/",
    "crates/recode-ffi/",
    ".github/workflows/macos-native.yml",
    "scripts/macos_native_needed.py",
)
MACOS_CODE = re.compile(r'target_os\s*=\s*"macos"')
REPO_ROOT = Path(__file__).resolve().parent.parent


def holds_macos_code(path: Path) -> bool:
    if path.suffix != ".rs" and path.name != "Cargo.toml":
        return False
    try:
        return MACOS_CODE.search(path.read_text(encoding="utf-8", errors="replace")) is not None
    except OSError:
        return False


def reasons(paths: list[str], root: Path) -> list[str]:
    """Why these changed paths need the macOS run; empty when they do not."""
    found = []
    for path in paths:
        if path.startswith(WATCHED_PREFIXES):
            found.append(f"{path} is in a watched place")
        elif holds_macos_code(root / path):
            found.append(f"{path} holds macOS-only code")
    return found


def main(argv: list[str], stdin: TextIO = sys.stdin) -> int:
    parser = argparse.ArgumentParser(description="Whether a change needs the macOS native tests.")
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    args = parser.parse_args(argv)
    paths = [line.strip() for line in stdin if line.strip()]
    found = reasons(paths, args.root)
    for reason in found:
        print(f"macos-native: {reason}", file=sys.stderr)
    if not found:
        print(f"macos-native: none of {len(paths)} changed paths needs macOS", file=sys.stderr)
    print(f"run={'true' if found else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
