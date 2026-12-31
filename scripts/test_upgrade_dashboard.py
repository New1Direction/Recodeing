"""scripts/upgrade_dashboard.py finds a build whose dashboard loses what an earlier one saved."""

import os
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import Mock, patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import upgrade_dashboard  # noqa: E402

# A stand-in for `recode dashboard`: it keeps a list, a setting and a note, all in one file. FAULT says what it does wrong.
PROGRAM = '''#!%s
import json, os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
FAULT, kept = %r, os.environ["KEPT"]
if FAULT == "has none": sys.exit(print("unrecognized subcommand", file=sys.stderr) or 2)
if FAULT == "is not built": sys.exit(print("[feature_not_built] this build has no dashboard", file=sys.stderr) or 2)
if FAULT == "cannot start": sys.exit(print("damaged", file=sys.stderr) or 1)
def read():
    return json.load(open(kept)) if os.path.exists(kept) else {"lessons": [], "bounce": {}, "content": "", "config": {"fly_region": "iad"}}
class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def answer(self, code, reply):
        self.send_response(code); self.end_headers(); self.wfile.write(json.dumps(reply).encode())
    def do_GET(self):
        saved = read()
        if self.path not in PATHS: return self.answer(404, {})
        if FAULT == "refuses to read": return self.answer(500, {"error": "damaged"})
        if FAULT == "has no lessons" and "lessons" in self.path: return self.answer(404, {"error": "feature_not_built"})
        if FAULT == "changes a value" and saved["bounce"]: saved["bounce"]["threshold_percent"] = 1
        if FAULT == "shows more": saved["bounce"]["new"] = saved["lessons"].insert(0, {"topic": "new"})
        self.answer(200, saved)
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path not in PATHS: return self.answer(404, {})
        if self.headers["Authorization"] != "Bearer secret": return self.answer(403, {})
        if FAULT == "refuses to save": return self.answer(500, {"error": "read-only"})
        saved = read()
        if "lessons" in self.path: saved["lessons"] = ([] if FAULT == "keeps only the last" else saved["lessons"]) + [body]
        elif "bounce" in self.path: saved["bounce"] = body
        elif "config" in self.path: saved["config"] = ({} if FAULT == "keeps only what is new" else saved["config"]) | body
        else: saved["content"] += body["content"]
        json.dump(saved, open(kept, "w"))
        self.answer(200, {"ok": True})
PATHS = ("/api/memory/lessons", "/api/memory/bounce", "/api/field/memory", "/api/orbs/config", "/api/orbs")
server = HTTPServer(("127.0.0.1", 0), Handler)
print("Open this private link:"); print(f"http://127.0.0.1:{server.server_port}/#secret", flush=True)
server.serve_forever()
'''


class UpgradeDashboard(unittest.TestCase):
    def check(self, fault: str = "", old: str = "") -> str:
        with tempfile.TemporaryDirectory() as folder:
            top = Path(folder)
            for name, wrong in (("old", old), ("new", fault)):
                (top / name).write_text(PROGRAM % (sys.executable, wrong))
                (top / name).chmod(0o755)

            def start(program: str, *args: str, more: dict[str, str]) -> subprocess.Popen:
                env = {**os.environ, **more, "KEPT": str(top / "kept.json")}
                return subprocess.Popen([program, *args], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, text=True, start_new_session=True)  # fmt: skip

            return upgrade_dashboard.check(start, str(top / "old"), str(top / "new"), [])

    def test_exit_between_poll_and_signal_preserves_dashboard_result(self) -> None:
        for error in (ProcessLookupError, PermissionError):
            with self.subTest(error=error.__name__):
                child = Mock(pid=1234, stdout=[])
                child.stderr.read.return_value = "no dashboard\n"
                child.poll.side_effect = [None, 0]
                with patch.object(upgrade_dashboard.os, "killpg", side_effect=error):
                    with upgrade_dashboard.running(Mock(return_value=child), "old", []) as result:
                        self.assertEqual(result, "no dashboard")
                child.communicate.assert_called_once_with(timeout=60)

    def test_a_child_on_its_way_out_is_waited_for(self) -> None:
        """macOS refuses to signal one some milliseconds before `poll` says that it has ended."""
        ends = ["/bin/sh", "-c", "echo no dashboard >&2; exec >&- 2>&-; sleep 0.3; exit 2"]
        child = subprocess.Popen(ends, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        with patch.object(upgrade_dashboard.os, "killpg", side_effect=PermissionError):
            with upgrade_dashboard.running(Mock(return_value=child), "old", []) as result:
                self.assertEqual(result, "no dashboard")
        self.assertEqual(child.returncode, 2)

    def test_a_live_child_still_reports_a_denied_signal(self) -> None:
        child = Mock(pid=1234, stdout=[])
        child.stderr.read.return_value = "no dashboard\n"
        child.poll.return_value = None
        with patch.object(upgrade_dashboard.os, "killpg", side_effect=PermissionError):
            with self.assertRaises(PermissionError):
                with upgrade_dashboard.running(Mock(return_value=child), "old", []):
                    pass

    def test_what_is_kept_is_named(self) -> None:
        # The second entry of the remote agents sets a value that the first look has as well. That is no loss.
        good = "dashboard: lessons, handoffs, browser notes, remote agents kept; the old one still reads them"
        self.assertEqual(self.check(), good)
        self.assertEqual(self.check("shows more"), good)

    def test_each_loss_is_found(self) -> None:
        faults = {
            "cannot start": "the new dashboard does not start: damaged",
            "refuses to read": "lessons: reading ended with 500",
            "refuses to save": "lessons: saving ended with 500",
            "changes a value": "handoffs.threshold_percent: 70 became 1",
            "keeps only the last": 'lessons: no .*"lesson": "Run them first."',
            "keeps only what is new": "remote agents.default_driver: 'ssh_docker' became None",
        }

        def found(fault: str) -> str:
            try:
                return self.check(fault)
            except upgrade_dashboard.Failed as failure:
                return f"found: {failure}"

        with ThreadPoolExecutor(4) as pool:
            for (fault, message), answer in zip(faults.items(), pool.map(found, faults)):
                with self.subTest(fault):
                    self.assertRegex(answer, f"^found: .*{message}")

    def test_what_a_version_or_a_build_does_not_have_is_said(self) -> None:
        self.assertIn("the old program has none (unrecognized subcommand)", self.check(old="has none"))
        self.assertEqual(self.check("is not built"), "dashboard not checked: this build has none")
        self.assertIn("handoffs, browser notes, remote agents kept, lessons not in this build", self.check("has no lessons"))

    def test_an_old_dashboard_that_saves_nothing_checks_nothing(self) -> None:
        with self.assertRaisesRegex(upgrade_dashboard.Failed, "saving ended with 500"):
            self.check(old="refuses to save")


if __name__ == "__main__":
    unittest.main()
