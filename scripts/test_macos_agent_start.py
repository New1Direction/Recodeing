"""What the Mac app's menu bar sends to start a remote agent, and what it says about the answer.

Only a Mac with the Swift compiler can run this. It opens no window and connects to nothing.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCES = ("packaging/macos/RecodeingAgentStart.swift", "tests/macos/AgentStartTests.swift")


@unittest.skipUnless(sys.platform == "darwin" and shutil.which("swiftc"), "needs a Mac and Swift")
class AgentStartTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        with tempfile.TemporaryDirectory() as folder:
            program = Path(folder) / "agent-start"
            subprocess.run(["swiftc", "-parse-as-library", "-module-cache-path", f"{folder}/cache",
                            "-o", str(program), *(str(ROOT / name) for name in SOURCES)], check=True)
            cls.found = json.loads(subprocess.run([str(program)], check=True, capture_output=True).stdout)

    def test_the_request_is_one_the_dashboard_accepts(self) -> None:
        self.assertEqual((self.found["method"], self.found["url"]),
                         ("POST", "http://127.0.0.1:4100/api/orbs/launch"))
        # The dashboard answers 403 to a change without its own origin (`origin_matches`).
        self.assertEqual(self.found["headers"], {
            "Origin": "http://127.0.0.1:4100", "Authorization": "Bearer t",
            "Content-Type": "application/json"})
        self.assertEqual(self.found["body"], {"prompt": "Fix it", "driver": "local_orb"})

    def test_a_refusal_is_told_apart_from_no_answer(self) -> None:
        self.assertEqual(self.found["started"], {})
        self.assertEqual(self.found["refused"],
                         {"title": "The remote agent did not start", "detail": "No room left."})
        self.assertIn("status 403", self.found["empty"]["detail"])
        self.assertEqual(self.found["silent"]["title"], "The remote agent may not have started")


if __name__ == "__main__":
    unittest.main()
