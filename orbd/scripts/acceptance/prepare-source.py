#!/usr/bin/env python3
"""Prepare the disposable self-acceptance source, never a moving branch tip.

Usage: prepare-source.py CHECKOUT BARE_DESTINATION EXPECTED_SHA
Only the new bare repository is written. The input checkout and its refs stay intact.
"""
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib

source, destination = (Path(p).resolve() for p in sys.argv[1:3])
expected = sys.argv[3]


def git(path, *args):
    return subprocess.check_output(["git", "-C", str(path), *args], text=True).strip()


if not re.fullmatch(r"[0-9a-f]{40}", expected) or git(source, "rev-parse", "HEAD") != expected:
    sys.exit("source HEAD does not match the exact approved SHA")
# Read branch context from the pinned spec, not from detached HEAD or a remote tip.
spec = tomllib.loads(git(source, "show", f"{expected}:projects/imorb.toml"))
branch = spec["default_branch"]
ref = f"refs/heads/{branch}"
subprocess.run(["git", "check-ref-format", ref], check=True)
subprocess.run(["git", "clone", "-q", "--bare", str(source), str(destination)], check=True)
# A SHA checkout has no local branch; an existing branch may point elsewhere.
# Materialize the registered branch at the pin only in this disposable copy.
git(destination, "update-ref", ref, expected)
git(destination, "symbolic-ref", "HEAD", ref)
if git(destination, "rev-parse", "HEAD") != expected or git(destination, "rev-parse", ref) != expected:
    sys.exit("prepared source does not match the exact approved SHA")
print(json.dumps({"source_sha": expected, "registered_branch": branch,
                  "prepared_head": git(destination, "rev-parse", "HEAD")}, indent=2))
