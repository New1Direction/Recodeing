import io
import json
import subprocess
import sys
import unittest
from pathlib import Path

import consume_recode_json as client


def stream(*items):
    return io.BytesIO(b"".join(json.dumps(item).encode() + b"\n" for item in items))


def init():
    return {"type": "system", "subtype": "init", "protocol": "recode-line@v1", "session_id": None}


def assistant(tool_id="one"):
    return {"type": "assistant", "session_id": None, "message": {"content": [
        {"type": "text", "text": "PRIVATE_FIXTURE"}, {"type": "tool_use", "id": tool_id}
    ]}}


def result(subtype="success", is_error=False):
    return {"type": "result", "session_id": None, "subtype": subtype,
            "is_error": is_error, "num_turns": 1}


class ConsumerTests(unittest.TestCase):
    def test_matches_tool_calls_and_reports_counts(self):
        tool = {"type": "user", "session_id": None, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "one", "content": "PRIVATE_FIXTURE"}
        ]}}
        summary = client.consume(stream(init(), assistant(), tool, result()))
        self.assertEqual(summary["assistant_messages"], 1)
        self.assertEqual(summary["tool_results"], 1)
        self.assertEqual(summary["unfinished_tool_calls"], 0)
        self.assertFalse(summary["is_error"])

    def test_refuses_missing_result_and_unmatched_tool(self):
        with self.assertRaises(client.InvalidStream):
            client.consume(stream(init(), assistant()))
        tool = {"type": "user", "session_id": None, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "missing"}
        ]}}
        with self.assertRaises(client.InvalidStream):
            client.consume(stream(init(), tool, result()))

    def test_failure_can_leave_a_tool_unfinished(self):
        summary = client.consume(stream(init(), assistant(), result("error_cancelled", True)))
        self.assertEqual(summary["unfinished_tool_calls"], 1)
        self.assertTrue(summary["is_error"])

    def test_rejects_duplicate_keys_and_data_after_result(self):
        with self.assertRaises(client.InvalidStream):
            client.consume(io.BytesIO(b'{"type":"system","type":"result"}\n'))
        with self.assertRaises(client.InvalidStream):
            client.consume(stream(init(), result(), init()))

    def test_rejects_bad_encoding_nonfinite_numbers_and_oversized_lines(self):
        for raw in (b"\xff\n", b'{"type":"system","value":NaN}\n',
                    b"x" * (client.MAX_LINE_BYTES + 1) + b"\n"):
            with self.subTest(length=len(raw)):
                with self.assertRaises(client.InvalidStream):
                    client.consume(io.BytesIO(raw))

    def test_rejects_wrong_session_and_nested_events(self):
        wrong = assistant()
        wrong["session_id"] = "other"
        nested = assistant()
        nested["parent_tool_use_id"] = "outer"
        for item in (wrong, nested):
            with self.assertRaises(client.InvalidStream):
                client.consume(stream(init(), item, result()))

    def test_command_does_not_echo_private_content_or_unknown_subtypes(self):
        source = stream(init(), assistant(), result("PRIVATE_FIXTURE", True)).getvalue()
        output = subprocess.run([sys.executable, str(Path(client.__file__))], input=source,
                                capture_output=True, check=False)
        self.assertEqual(output.returncode, 1)
        self.assertNotIn(b"PRIVATE_FIXTURE", output.stdout + output.stderr)
        self.assertEqual(json.loads(output.stdout)["subtype"], "other_error")

    def test_incomplete_command_fails_without_echoing_input(self):
        source = stream(init(), assistant()).getvalue()
        output = subprocess.run([sys.executable, str(Path(client.__file__))], input=source,
                                capture_output=True, check=False)
        self.assertEqual(output.returncode, 2)
        self.assertEqual(output.stdout, b"")
        self.assertNotIn(b"PRIVATE_FIXTURE", output.stderr)

    def test_rejected_input_is_not_reported_as_complete_success(self):
        rejected = {"type": "system", "subtype": "input_error", "session_id": None,
                    "error": "PRIVATE_FIXTURE"}
        output = subprocess.run([sys.executable, str(Path(client.__file__))],
                                input=stream(init(), rejected, result()).getvalue(),
                                capture_output=True, check=False)
        self.assertEqual(output.returncode, 1)
        self.assertEqual(json.loads(output.stdout)["input_errors"], 1)
        self.assertNotIn(b"PRIVATE_FIXTURE", output.stdout + output.stderr)


if __name__ == "__main__":
    unittest.main()
