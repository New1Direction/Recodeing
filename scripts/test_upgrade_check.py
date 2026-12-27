"""scripts/upgrade_check.py finds a build that loses or rewrites what an earlier release saved."""

import io
import json
import os
import sys
import tarfile
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
import upgrade_check  # noqa: E402

# A stand-in for `recode` that saves to the same tables. FAULT says what it does wrong.
PROGRAM = '''#!%s
import json, os, sqlite3, sys, time
FAULT, args = %r, sys.argv[1:]
if args[:1] == ["dashboard"]: sys.exit(print("no dashboard", file=sys.stderr) or 2)
data = os.path.join(os.environ["RECODE_HOME"], "data")
os.makedirs(data, exist_ok=True)
db = sqlite3.connect(os.path.join(data, "recode.db"))
for table in ("messages", "model_calls", "tool_calls", "runs", "bounces"):
    db.execute(f"CREATE TABLE IF NOT EXISTS {table} (take_id, body, ended_ms)")
if FAULT == "migrates" and "--resume" in args: db.execute("CREATE TABLE IF NOT EXISTS newer (id)")
if FAULT != "migrates" and db.execute("SELECT 1 FROM sqlite_master WHERE name = 'newer'").fetchone():
    sys.exit(print("a newer Recodeing made this", file=sys.stderr) or 1)
def takes():
    return [row[0] for row in db.execute("SELECT DISTINCT take_id FROM messages ORDER BY rowid")]
def value(flag):
    return args[args.index(flag) + 1] if flag in args else None
if args[:1] == ["undo"]:
    if FAULT == "no undo":
        sys.exit(print("error: unrecognized subcommand", file=sys.stderr) or 2)
    if FAULT == "undoes what nobody recorded":
        open("a.txt", "w").write("one\\n")
    if not os.path.exists(os.path.join(data, "undo")) or FAULT == "finds no undo":
        sys.exit(print("Error: Nothing to undo in this project yet.", file=sys.stderr) or 1)
    open("a.txt", "w").write("one\\n" if FAULT != "undo does nothing" else "two\\n")
    if os.path.exists("b.txt"): os.remove("b.txt")
elif "--list-takes" in args:
    print("\\n".join(takes()[1:] if FAULT == "hides one" else takes()))
elif "--export-take" in args:
    print("export", FAULT == "exports differently")
else:
    take = value("--resume") or f"tk_{len(takes())}"
    if FAULT == "cannot go on" and "--resume" in args: sys.exit(print("damaged", file=sys.stderr) or 1)
    if FAULT == "rewrites" and "--resume" in args: db.execute("UPDATE messages SET body = 'x' WHERE rowid = 1")
    if FAULT == "deletes" and "--resume" in args: db.execute("DELETE FROM tool_calls WHERE rowid = 1")
    if FAULT != "saves nothing" or "--resume" not in args:
        db.execute("INSERT INTO messages VALUES (?, ?, NULL)", (take, value("-x")))
    db.commit()
    for step in json.load(open(value("--mock")))["steps"]:
        time.sleep(step.get("delay_ms", 0) / 1000)
        for call in step.get("tool_calls", []):
            if call["name"] == "execute_command": os.system(call["input"]["command"])
            if FAULT != "records no undo": os.makedirs(os.path.join(data, "undo"), exist_ok=True)
            db.execute("INSERT INTO tool_calls VALUES (?, 'call', 1)", (take,))
        db.commit()
        print(step.get("text", ""), flush=True)
'''


class UpgradeCheck(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def program(self, fault=""):
        """Put there whole: the checks run side by side, and another one may be starting this same program."""
        path = self.folder / f"recode-{fault.replace(' ', '-') or 'good'}"
        with tempfile.NamedTemporaryFile("w", dir=self.folder, delete=False) as file:
            file.write(PROGRAM % (sys.executable, fault))
        os.chmod(file.name, 0o755)
        os.replace(file.name, path)
        return str(path)

    def check(self, fault="", old=""):
        return upgrade_check.check(self.program(old), self.program(fault))

    def test_a_good_build_passes(self):
        self.assertEqual(self.check(), ["4 saved rows kept", "the old turn was undone", "the old program still opens it",
                                        "dashboard not checked: the old program has none (no dashboard)"])  # fmt: skip

    def test_an_old_program_that_refuses_a_newer_database_is_named(self):
        self.assertEqual(self.check("migrates")[2], "the old program refuses it: a newer Recodeing made this")

    def test_each_fault_is_found(self):
        faults = {
            "hides one": "lists other conversations",
            "exports differently": "export reads differently",
            "cannot go on": "damaged",
            "rewrites": "1 saved rows of `messages` changed",
            "deletes": "1 saved rows of `tool_calls` changed",
            "saves nothing": "new turns were not saved",
            "undo does nothing": "undo left a.txt as 'two",
            "finds no undo": "`recode undo` ended with 1: Error: Nothing to undo",
        }

        def found(fault):
            try:
                return str(self.check(fault))
            except upgrade_check.Failed as failure:
                return f"found: {failure}"

        with ThreadPoolExecutor(4) as pool:
            for (fault, message), answer in zip(faults.items(), pool.map(found, faults)):
                with self.subTest(fault):
                    self.assertRegex(answer, f"^found: .*{message}")

    def test_a_build_without_undo_is_said_to_be_unchecked(self):
        self.assertIn("undo not checked", self.check("no undo")[1])

    def test_a_release_that_kept_no_undo_history_is_said_to_have_none(self):
        self.assertIn("recorded nothing to undo", self.check(old="records no undo")[1])
        with self.assertRaisesRegex(upgrade_check.Failed, "nothing was recorded, and `recode undo` ended with 1, a.txt as 'one"):
            self.check("undoes what nobody recorded", old="records no undo")

    def test_a_new_column_is_no_change(self):
        upgrade_check.kept({"messages": [{"id": 1}]}, {"messages": [{"id": 1, "added": None}]})

    def test_two_equal_rows_are_two_rows(self):
        with self.assertRaisesRegex(upgrade_check.Failed, "1 saved rows"):
            upgrade_check.kept({"messages": [{"id": 1}, {"id": 1}]}, {"messages": [{"id": 1}]})

    def test_a_download_that_does_not_match_its_sum_is_not_run(self):
        packed = io.BytesIO()
        with tarfile.open(fileobj=packed, mode="w:gz") as files:
            files.addfile(tarfile.TarInfo("recode"), io.BytesIO())

        def fetch(_url, path):
            Path(path).write_bytes(packed.getvalue())

        reply = mock.MagicMock()
        reply.__enter__.return_value.read.return_value = b"0" * 64 + b"  recode.tar.gz\n"
        with (
            mock.patch("urllib.request.urlretrieve", fetch),
            mock.patch("urllib.request.urlopen", return_value=reply),
            mock.patch.object(upgrade_check, "target", return_value="any"),
            self.assertRaisesRegex(upgrade_check.Failed, "does not match"),
        ):
            upgrade_check.download("v1.28.0", self.folder)
        self.assertEqual([path.name for path in self.folder.iterdir()], ["v1.28.0.tar.gz"])

    def test_a_system_without_releases_is_named(self):
        with mock.patch("platform.system", return_value="Plan9"), self.assertRaisesRegex(upgrade_check.Failed, "Plan9"):
            upgrade_check.target()

    def test_one_bad_upgrade_does_not_hide_the_others(self):
        out = io.StringIO()
        with mock.patch("sys.stdout", out):
            code = upgrade_check.main(["--new", self.program(), "--old", str(self.folder / "missing"), "--old", self.program()])
        self.assertEqual(code, 1)
        lines = out.getvalue().splitlines()
        self.assertIn("FAILED", lines[0])
        self.assertIn("4 saved rows kept", lines[1])


if __name__ == "__main__":
    unittest.main()
