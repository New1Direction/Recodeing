#!/usr/bin/env python3
"""Refuse a change to the eval suite that its owner did not sign.

    eval_signatures.py BASE HEAD

Every commit in BASE..HEAD that changes a protected file must carry an SSH signature from a key
in `.github/allowed_signers` as BASE has it. The branch's own copy is never trusted, so a branch
cannot add a key and sign with it. The protected files are:

- the suite manifest, `eval/suite_manifest.sha256`, and every file it pins (as BASE lists them);
- `eval/tasks*.py` and everything under `eval/references/`;
- this check's own files: the allowed signers, its workflow and this script.

A merge commit needs no signature when each protected file it changes matches one of its other
parents: it adds nothing of its own, and the commits it brings in are checked themselves.

While no signers file has ever existed, BASE has none, and the first one is taken from the first
commit in the range that has it; that commit must be signed by a key it lists, like any other
change to it. Once a signers file has existed, BASE must have one: if it was removed, the check
cannot run.

Exit status: 0 when every such commit is signed, 1 when one is not, 2 when the check cannot run.
Nothing here needs a private key: verifying needs only the public keys in the signers file.
"""

from __future__ import annotations

import fnmatch
import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import TextIO

SIGNERS = ".github/allowed_signers"
MANIFEST = "eval/suite_manifest.sha256"
CHECK_FILES = (SIGNERS, ".github/workflows/eval-signatures.yml", "scripts/eval_signatures.py")
PROTECTED_PATTERNS = ("eval/tasks*.py", "eval/references/*")
# Git runs with no global or system settings, so a runner's or a person's config cannot change
# how a signature is checked. The settings the check needs are passed on each command.
ISOLATED_GIT_ENV = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
HOW_TO_SIGN = """\
These files decide what the eval suite measures, so each commit that changes them is signed by
a key in {signers}. To sign a branch's commits and push again:
  git rebase --exec 'git commit --amend --no-edit -S' {base}
with git set to sign with your SSH key (gpg.format=ssh, user.signingkey)."""


class CannotCheck(Exception):
    """The check cannot run: a commit is missing, or the signers file was removed."""


@dataclass(frozen=True)
class Refusal:
    commit: str
    paths: tuple[str, ...]
    reason: str


def git(root: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ("git", *args), cwd=root, env=ISOLATED_GIT_ENV, capture_output=True, text=True
    )


def git_out(root: Path, *args: str) -> str:
    done = git(root, *args)
    if done.returncode != 0:
        raise CannotCheck(f"git {' '.join(args)} failed: {done.stderr.strip()}")
    return done.stdout


def file_at(root: Path, commit: str, path: str) -> str | None:
    done = git(root, "show", f"{commit}:{path}")
    return done.stdout if done.returncode == 0 else None


def blob_at(root: Path, commit: str, path: str) -> str | None:
    done = git(root, "rev-parse", "--verify", "--quiet", f"{commit}:{path}")
    return done.stdout.strip() if done.returncode == 0 else None


def pinned_paths(manifest: str | None) -> frozenset[str]:
    """The paths the suite manifest lists, one `<sha256>  <path>` per line."""
    lines = (line.split(maxsplit=1) for line in (manifest or "").splitlines())
    return frozenset(fields[1].strip() for fields in lines if len(fields) == 2)


def is_protected(path: str, pinned: frozenset[str]) -> bool:
    if path in CHECK_FILES or path == MANIFEST or path in pinned:
        return True
    return any(fnmatch.fnmatchcase(path, pattern) for pattern in PROTECTED_PATTERNS)


def changed_paths(root: Path, commit: str, parents: list[str]) -> list[str]:
    """Every path the commit adds, changes or removes; a rename counts as both of its names."""
    if len(parents) <= 1:
        args = ["diff-tree", "--root", "--no-commit-id", "-r", "--no-renames", "--name-only", "-z"]
        out = git_out(root, *args, commit)
    else:
        out = git_out(root, "diff", "--no-renames", "--name-only", "-z", parents[0], commit)
    return [path for path in out.split("\0") if path]


def merge_adds_nothing(root: Path, commit: str, parents: list[str], paths: tuple[str, ...]) -> bool:
    return all(
        any(blob_at(root, parent, path) == blob_at(root, commit, path) for parent in parents[1:])
        for path in paths
    )


def is_signed(root: Path, commit: str, signers_file: Path) -> bool:
    """Whether a key in the signers file made a good signature on the commit (grade G)."""
    config = [
        "-c", "gpg.format=ssh",
        "-c", "gpg.ssh.program=ssh-keygen",
        "-c", f"gpg.ssh.allowedSignersFile={signers_file}",
    ]  # fmt: skip
    if git(root, *config, "verify-commit", commit).returncode != 0:
        return False
    return git(root, *config, "log", "-1", "--format=%G?", commit).stdout.strip() == "G"


def trusted_signers(root: Path, base: str, commits: list[str]) -> str | None:
    signers = file_at(root, base, SIGNERS)
    if signers is not None:
        return signers
    removed = git_out(root, "log", "-1", "--format=%h", base, "--", SIGNERS).strip()
    if removed:
        raise CannotCheck(f"{SIGNERS} was removed (last changed in {removed}); restore it on main")
    return next((text for c in commits if (text := file_at(root, c, SIGNERS)) is not None), None)


def check_commit(
    root: Path, commit: str, pinned: frozenset[str], signers_file: Path
) -> Refusal | None:
    parents = git_out(root, "rev-list", "--parents", "-n", "1", commit).split()[1:]
    paths = tuple(p for p in changed_paths(root, commit, parents) if is_protected(p, pinned))
    if not paths or is_signed(root, commit, signers_file):
        return None
    if len(parents) > 1:
        if merge_adds_nothing(root, commit, parents, paths):
            return None
        return Refusal(commit, paths, f"a merge that changes them itself, not signed by {SIGNERS}")
    return Refusal(commit, paths, f"not signed by a key in {SIGNERS}")


def check(base: str, head: str, root: Path) -> list[Refusal]:
    for name in (base, head):
        if git(root, "rev-parse", "--verify", "--quiet", f"{name}^{{commit}}").returncode != 0:
            raise CannotCheck(f"{name} is not a commit in this clone; fetch it first")
    commits = git_out(root, "rev-list", "--reverse", "--topo-order", f"{base}..{head}").split()
    pinned = pinned_paths(file_at(root, base, MANIFEST))
    signers = trusted_signers(root, base, commits)
    with tempfile.TemporaryDirectory() as folder:
        signers_file = Path(folder) / "allowed_signers"
        signers_file.write_text(signers or "")
        found = (check_commit(root, commit, pinned, signers_file) for commit in commits)
        return [refusal for refusal in found if refusal is not None]


def main(argv: list[str], out: TextIO = sys.stdout, root: Path | None = None) -> int:
    if len(argv) != 2:
        print("usage: eval_signatures.py BASE HEAD", file=out)
        return 2
    base, head = argv
    try:
        refusals = check(base, head, root or Path.cwd())
    except CannotCheck as error:
        print(f"eval-signatures: cannot check: {error}", file=out)
        return 2
    if not refusals:
        print(f"eval-signatures: ok, nothing in {base[:12]}..{head[:12]} needs a signature it lacks", file=out)
        return 0
    for refusal in refusals:
        paths = ", ".join(refusal.paths)
        print(f"eval-signatures: {refusal.commit[:12]} changes {paths}: {refusal.reason}", file=out)
    print(HOW_TO_SIGN.format(signers=SIGNERS, base=base[:12]), file=out)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
