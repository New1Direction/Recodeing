import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
CLIENT = ROOT / "examples" / "live_session.py"
FAKE_AGENT = r'''#!/usr/bin/env python3
import json, os, sys
def send(item):
    print(json.dumps(item), flush=True)
if os.environ.get("RECODE_FAKE_MODE") == "bad":
    print('{"type":"system","type":"system","subtype":"init","protocol":"recode-line@v1","session_id":null}', flush=True)
    sys.exit(0)
send({"type":"system", "subtype":"init", "protocol":"recode-line@v1", "session_id":None})
user = json.loads(sys.stdin.readline())
question = {
    "title":"Review action", "detail":"Review \u001b[31munsafe\u202e text", "options":["Allow once", "Deny"], "allow_other":False
}
if os.environ.get("RECODE_FAKE_MODE") == "choice":
    question.update({"kind":"choice", "options":["SQLite", "Postgres"], "allow_other":True})
send({"type":"system", "subtype":"ask", "session_id":None, "id":"ask_1", "question":question})
answer = json.loads(sys.stdin.readline())
send({"type":"system", "subtype":"ask_closed", "session_id":None, "id":"ask_1"})
send({"type":"system", "subtype":"idle", "session_id":None})
shutdown = json.loads(sys.stdin.readline())
with open(os.environ["RECODE_FAKE_TRACE"], "w", encoding="utf-8") as trace:
    json.dump([user, answer, shutdown], trace)
send({"type":"result", "subtype":"success", "session_id":None, "is_error":False, "num_turns":1})
'''


class LiveClientTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.fake = self.root / "fake-agent"
        self.fake.write_text(FAKE_AGENT, encoding="utf-8")
        self.fake.chmod(0o700)
        self.trace = self.root / "trace.json"

    def run_client(self, answer, *, mode="normal", agent=None, mock=None):
        env = dict(os.environ, HOME=str(self.root), RECODE_HOME=str(self.root / "home"),
                   RECODE_FAKE_TRACE=str(self.trace), RECODE_FAKE_MODE=mode)
        return subprocess.run(
            [sys.executable, "-B", str(CLIENT), "--recode", str(agent or self.fake),
             "--mock", str(mock or self.root / "mock.json"), "--project", str(self.root), "Do it"],
            input=answer, text=True, capture_output=True, timeout=15, env=env,
        )

    def test_choice_is_sent_only_after_the_person_selects_it(self):
        result = self.run_client("1\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        user, answer, shutdown = json.loads(self.trace.read_text())
        self.assertEqual(user["message"]["content"], "Do it")
        self.assertEqual(answer, {"type":"answer", "id":"ask_1", "value":"Allow once"})
        self.assertEqual(shutdown, {"type":"shutdown"})
        self.assertNotIn("\x1b", result.stdout)
        self.assertNotIn("\u202e", result.stdout)

    def test_eof_dismisses_instead_of_approving(self):
        result = self.run_client("")
        self.assertEqual(result.returncode, 0, result.stderr)
        _, answer, _ = json.loads(self.trace.read_text())
        self.assertEqual(answer, {"type":"answer", "id":"ask_1", "dismissed":True})

    def test_other_choice_text_is_sent_when_offered(self):
        result = self.run_client("MongoDB\n", mode="choice")
        self.assertEqual(result.returncode, 0, result.stderr)
        _, answer, _ = json.loads(self.trace.read_text())
        self.assertEqual(answer, {"type":"answer", "id":"ask_1", "value":"MongoDB"})

    def test_oversized_input_is_discarded_before_a_later_selection(self):
        result = self.run_client("2" * 3000 + "\n1\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        _, answer, _ = json.loads(self.trace.read_text())
        self.assertEqual(answer, {"type":"answer", "id":"ask_1", "value":"Allow once"})

    def test_permission_requires_a_displayed_number(self):
        result = self.run_client("yes\n2\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        _, answer, _ = json.loads(self.trace.read_text())
        self.assertEqual(answer, {"type":"answer", "id":"ask_1", "value":"Deny"})

    def test_invalid_protocol_is_rejected(self):
        result = self.run_client("", mode="bad")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.trace.exists())

    def test_real_mock_choice_and_permission_flow_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        choice = self.run_client("2\n", agent=binary, mock=ROOT / "examples" / "mock-ask-choice.json")
        self.assertEqual(choice.returncode, 0, choice.stderr)
        self.assertIn("Thanks", choice.stdout)
        # A blank answer dismisses the question: the turn ends without a choice made for the
        # person, so the model does not go on, and the session finishes cleanly at idle.
        dismissed = self.run_client("", agent=binary, mock=ROOT / "examples" / "mock-ask-choice.json")
        self.assertEqual(dismissed.returncode, 0, dismissed.stderr)
        self.assertNotIn("Thanks", dismissed.stdout)
        script = self.root / "write.json"
        script.write_text(json.dumps({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file", "input":{"path":"approved.txt", "content":"ok"}}]},
            {"text":"Done."}
        ]}))
        denied = self.run_client("2\n", agent=binary, mock=script)
        self.assertEqual(denied.returncode, 0, denied.stderr)
        self.assertFalse((self.root / "approved.txt").exists())
        allowed = self.run_client("1\n", agent=binary, mock=script)
        self.assertEqual(allowed.returncode, 0, allowed.stderr)
        self.assertEqual((self.root / "approved.txt").read_text(), "ok")


if __name__ == "__main__":
    unittest.main()
