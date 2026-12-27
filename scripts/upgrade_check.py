#!/usr/bin/env python3
"""What an earlier release of Recodeing saved still opens, reads the same and goes on in this build.

    scripts/upgrade_check.py --new PROGRAM (--old PROGRAM | --release v1.28.0)...

For each earlier program, in a home and a project made for it, that program holds two conversations with a
scripted model: one that changes files and ends, and one that is killed in the middle of a turn. Then the new
program must
  - list both, and export the first one byte for byte as the old one did;
  - go on with both, in the settings the old one was used with;
  - leave every saved message, finished run, model call and tool call as it was (history is append-only);
  - undo the files of the old turn, if it has `recode undo`.
Afterwards the old program must either still work on the database or refuse it and leave it alone.

`--release` downloads that release for this system from GitHub and checks it against its SHA-256 file.

# Limits

- What the terminal program saves: conversations, undo, settings. What a person saves in the dashboard is looked at
  by `upgrade_dashboard.py`, which has limits of its own. Not the Mac app.
- One short conversation of each kind, with a scripted model.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import signal
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
from collections import Counter
from contextlib import closing
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import upgrade_dashboard  # noqa: E402

RELEASES = "https://github.com/New1Direction/Recodeing/releases/download"
TARGETS = {
    ("Darwin", "arm64"): "aarch64-apple-darwin",
    ("Darwin", "x86_64"): "x86_64-apple-darwin",
    ("Linux", "aarch64"): "aarch64-unknown-linux-musl",
    ("Linux", "x86_64"): "x86_64-unknown-linux-musl",
}
SETTINGS = {"limits": {"max_steps": 40}, "gate": {"mode": "free"}, "booth": {"mode": "off"}, "ui": {"check_updates": False}}
CHANGE = "printf 'two\\n' > a.txt; printf 'new\\n' > b.txt"
FIRST = [{"tool_calls": [{"name": "execute_command", "input": {"command": CHANGE}}]}, {"text": "Changed a.txt."}]
CUT_OFF = [{"tool_calls": [{"name": "read_file", "input": {"path": "a.txt"}}]}, {"text": "never", "delay_ms": 600_000}]
# Rows that are finished, and so may never change again.
FINISHED = {
    "messages": "",
    "model_calls": "WHERE ended_ms IS NOT NULL",
    "tool_calls": "WHERE ended_ms IS NOT NULL",
    "runs": "WHERE ended_ms IS NOT NULL",
    "bounces": "",
}
UNKNOWN_COMMAND = 2


Failed = upgrade_dashboard.Failed


def need(true: object, message: str) -> None:
    if not true:
        raise Failed(message)


class Home:
    """A home and a project of their own; nothing here sees the real ones."""

    def __init__(self, top: Path) -> None:
        self.top, self.project = top, top / "project"
        self.data = top / "recode-home" / "data"
        config = top / "recode-home" / "config"
        config.mkdir(parents=True)
        (config / "settings.json").write_text(json.dumps(SETTINGS))
        self.project.mkdir()
        (self.project / "a.txt").write_text("one\n")
        who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        for command in (["init", "-q"], ["add", "-A"], [*who, "commit", "-qm", "one"]):
            subprocess.run(["git", *command], cwd=self.project, check=True)

    def start(self, program: str, *args: str, more: dict[str, str] | None = None) -> subprocess.Popen:
        env = {"HOME": str(self.top), "RECODE_HOME": str(self.top / "recode-home"), "PATH": "/usr/bin:/bin", "TERM": "dumb",
               **(more or {})}  # fmt: skip
        return subprocess.Popen([program, *args], cwd=self.project, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, start_new_session=True)  # fmt: skip

    def run(self, program: str, *args: str) -> tuple[int, str, str]:
        process = self.start(program, *args)
        out, err = process.communicate(timeout=120)
        return process.returncode, out, err

    def must(self, program: str, *args: str) -> str:
        code, out, err = self.run(program, *args)
        need(code == 0, f"`{' '.join(args)[:80]}` ended with {code}: {err.strip()[-500:]}")
        return out

    def script(self, name: str, steps: list) -> list[str]:
        path = self.top / f"{name}.json"
        path.write_text(json.dumps({"format": "recode-mock@v1", "steps": steps}))
        return ["--mock", str(path)]

    def takes(self, program: str) -> list[str]:
        return re.findall(r"\btk_\w+", self.must(program, "--list-takes"))

    def rows(self) -> dict[str, list]:
        """The finished rows of each table, by the columns they have."""
        with closing(sqlite3.connect(f"file:{self.data / 'recode.db'}?mode=ro", uri=True)) as db:
            db.row_factory = sqlite3.Row
            return {table: [dict(row) for row in db.execute(f"SELECT * FROM {table} {only}")] for table, only in FINISHED.items()}


def kill_in_the_middle(home: Home, old: str) -> None:
    """Start a turn and kill the program once its first tool call is saved."""
    before = len(home.rows()["tool_calls"])
    process = home.start(old, *home.script("cut-off", CUT_OFF), "-x", "Read a")
    deadline = time.monotonic() + 60
    while len(home.rows()["tool_calls"]) <= before:
        need(process.poll() is None, f"the old program ended early: {process.returncode}")
        need(time.monotonic() < deadline, "the old program saved no tool call within a minute")
        time.sleep(0.05)
    os.killpg(process.pid, signal.SIGKILL)
    process.communicate()


def kept(before: dict[str, list], after: dict[str, list]) -> None:
    """Every row of `before` is still there, once for each time it was; a new column is no change."""
    for table, rows in before.items():
        columns = list(rows[0]) if rows else []

        def counted(all_rows: list[dict], columns: list[str] = columns) -> Counter:
            return Counter(repr([row.get(column) for column in columns]) for row in all_rows)

        missing = counted(rows) - counted(after[table])
        example = str(next(iter(missing), ""))[:300]
        need(not missing, f"{missing.total()} saved rows of `{table}` changed or went away, such as {example}")


def answer_of(home: Home, old: str) -> str:
    """What the old program does with the database now. It may refuse it, but not change it then."""
    saved = home.rows()
    code, _, err = home.run(old, "--list-takes")
    if code == 0:
        return "the old program still opens it"
    need(home.rows() == saved, "the old program refused the database and changed it")
    return f"the old program refuses it: {(err.strip().splitlines() or ['it says nothing'])[-1][:160]}"


def undone(home: Home, new: str) -> str:
    # Early versions kept no undo history. Anything called undo counts as one, so that a history which the
    # new program does not find is not taken for none.
    recorded = any("undo" in path.name for path in home.data.rglob("*"))
    code, out, err = home.run(new, "undo", "--json")
    if code == UNKNOWN_COMMAND and "unrecognized subcommand" in err:
        return "undo not checked: the new program has no `recode undo`"
    if not recorded:
        text = (home.project / "a.txt").read_text()
        need(code != 0 and "Nothing to undo" in err + out and text == "two\n", f"nothing was recorded, and `recode undo` ended with {code}, a.txt as {text!r}")
        return "the old program recorded nothing to undo, and the new one says so"
    need(code == 0, f"`recode undo` ended with {code}: {(err or out).strip()[-400:]}")
    text = (home.project / "a.txt").read_text()
    need(text == "one\n" and not (home.project / "b.txt").exists(), f"undo left a.txt as {text!r}, or b.txt in place")
    return "the old turn was undone"


def check(old: str, new: str) -> list[str]:
    with tempfile.TemporaryDirectory(prefix="recode-upgrade-") as top:
        home = Home(Path(top).resolve())
        home.must(old, *home.script("first", FIRST), "-x", "Change a")
        [finished] = home.takes(old)
        kill_in_the_middle(home, old)
        both = set(home.takes(old))
        need(len(both) == 2, f"the old program saved {len(both)} conversations")
        exported, before = home.must(old, "--export-take", finished), home.rows()

        need(set(home.takes(new)) == both, "the new program lists other conversations")
        need(home.must(new, "--export-take", finished) == exported, "the export reads differently")
        undo = undone(home, new)
        for take in sorted(both):
            said = home.must(new, *home.script("next", [{"text": "Still here."}]), "--resume", take, "-x", "And now?")
            need("Still here." in said, f"no answer after resuming: {said[-300:]!r}")
        after = home.rows()
        kept(before, after)
        need(len(after["messages"]) > len(before["messages"]), "the new turns were not saved")

        rows = f"{sum(map(len, before.values()))} saved rows kept"
        dashboard = upgrade_dashboard.check(home.start, old, new, home.script("dashboard", [{"text": "Hello."}]))
        return [rows, undo, answer_of(home, old), dashboard]


def target() -> str:
    system = (platform.system(), platform.machine())
    need(system in TARGETS, f"there is no release for {' '.join(system)}: use --old with a program of your own")
    return TARGETS[system]


def download(release: str, folder: Path) -> str:
    name = f"recode-{target()}"
    archive = folder / f"{release}.tar.gz"
    urllib.request.urlretrieve(f"{RELEASES}/{release}/{name}.tar.gz", archive)
    with urllib.request.urlopen(f"{RELEASES}/{release}/{name}.sha256") as reply:
        expected = re.search(r"\b[0-9a-f]{64}\b", reply.read().decode())
    found = hashlib.sha256(archive.read_bytes()).hexdigest()
    need(expected and expected[0] == found, f"{release}: the download does not match its SHA-256 file")
    with tarfile.open(archive) as files:
        member = next(one for one in files.getmembers() if one.isfile() and Path(one.name).name == "recode")
        program = folder / f"recode-{release}"
        program.write_bytes(files.extractfile(member).read())
    program.chmod(0o755)
    return str(program)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Open what earlier releases saved with a new build.")
    parser.add_argument("--new", required=True)
    parser.add_argument("--old", action="append", default=[])
    parser.add_argument("--release", action="append", default=[])
    chosen = parser.parse_args(argv)
    if not chosen.old and not chosen.release:
        parser.error("name at least one earlier program: --old or --release")
    bad = 0
    with tempfile.TemporaryDirectory(prefix="recode-releases-") as folder:
        new = str(Path(chosen.new).resolve())
        for kind, name in [("old", one) for one in chosen.old] + [("release", one) for one in chosen.release]:
            try:
                old = str(Path(name).resolve()) if kind == "old" else download(name, Path(folder))
                print(f"upgrade from {name}: " + "; ".join(check(old, new)))
            except (Failed, OSError, subprocess.SubprocessError) as error:
                bad += 1
                print(f"upgrade from {name}: FAILED: {error}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
