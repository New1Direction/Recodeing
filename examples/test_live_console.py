import io
import contextlib
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest import mock

from live_console import (
    ClientError, Console, MAX_PROPOSAL_PREVIEW_BYTES, display_pages, parse_event, process_lines,
    run_console, safe_text,
)
from live_session import InputWriter

ROOT = Path(__file__).resolve().parent.parent
CLIENT = ROOT / "examples" / "live_console.py"
FAKE_AGENT = r'''#!/usr/bin/env python3
import json, os, sys
trace = []
with open(os.environ["RECODE_FAKE_ARGS"], "w", encoding="utf-8") as args:
    json.dump(sys.argv[1:], args)
def record(item):
    trace.append(item)
    with open(os.environ["RECODE_FAKE_TRACE"], "w", encoding="utf-8") as stream:
        json.dump(trace, stream)
def send(item):
    item.setdefault("session_id", None)
    print(json.dumps(item), flush=True)
if os.environ.get("RECODE_FAKE_BAD") == "1":
    print('{"type":"system","type":"PRIVATE_FIXTURE"}', flush=True)
    sys.exit(0)
send({"type":"system","subtype":"init","protocol":"recode-line@v1"})
initial = json.loads(sys.stdin.readline())
record(initial)
send({"type":"system","subtype":"ask","id":"ask_1","question":{
    "title":"Review action", "detail":"Review \u001b[31munsafe\u202e text",
    "options":["Allow once","Deny"], "allow_other":False
}})
question = True
finishing = False
rejected = False
for line in sys.stdin:
    item = json.loads(line)
    record(item)
    if item["type"] == "answer":
        if os.environ.get("RECODE_FAKE_REJECT_ONCE") == "1" and not rejected:
            rejected = True
            send({"type":"system","subtype":"input_error","line":len(trace),"error_code":"bad_field"})
            continue
        question = False
        send({"type":"system","subtype":"ask_closed","id":"ask_1"})
        if finishing:
            break
        send({"type":"system","subtype":"idle"})
    elif item["type"] == "shutdown_after_turn":
        finishing = True
        send({"type":"system","subtype":"notice","text":"Shutdown requested."})
        if not question:
            break
    elif item["type"] == "cut":
        send({"type":"result","subtype":"error_cancelled","is_error":True,"num_turns":1})
        sys.exit(1)
send({"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}})
send({"type":"result","subtype":"success","is_error":False,"num_turns":1})
if os.environ.get("RECODE_FAKE_EXTRA") == "1":
    send({"type":"system","subtype":"notice","text":"late event"})
'''


class CapturingWriter:
    def __init__(self):
        self.messages = []

    def send(self, value):
        self.messages.append(value)
        return len(self.messages)


def init(console):
    console.handle_event({
        "type": "system", "subtype": "init", "protocol": "recode-line@v1", "session_id": None,
    })


def editable_proposal(**overrides):
    result = {
        "format":"recode-edit-proposal@v4", "report_untrusted":True,
        "changed_path_count":1, "changed_paths":["hello.txt"], "paths_omitted":0,
        "tool_errors":0, "write_attempts":1, "summary":"Updated the copy.",
        "summary_omitted_bytes":0, "diff":"-before\n+after", "diff_truncated":False,
        "diff_redacted":False, "diff_omitted_bytes":0, "helper_applied_to_source":False,
        "diff_is_applicable_patch":False, "tests_run":False, "authenticated":False,
        "model_requests":{"started":1, "completed":1},
        "model_usage":{"input_tokens":None, "output_tokens":None, "cache_read_tokens":None,
                       "cache_write_tokens":None, "reasoning_tokens":None, "cost_micro_usd":None},
        "snapshot":{"files_copied":1, "omitted_by_policy":0, "unsupported":0,
                    "excluded_entries":0, "depth_limited":False},
    }
    result.update(overrides)
    if result["format"] in ("recode-edit-proposal@v4", "recode-edit-proposal@v5") and "source_check" not in overrides:
        result["source_check"] = {"scope":"listed_changed_paths", "comparison_authenticated":False,
            "comparison_read_limit_bytes":8 * 1024 * 1024, "comparison_time_limit_seconds":5,
            "comparisons":[dict({"content_comparison":"identical", "unknown_reason":None},
                **({"mode_comparison":"identical", "mode_unknown_reason":None}
                   if result["format"] == "recode-edit-proposal@v5" else {}))
                           for _ in result["changed_paths"]]}
    return result


def proposal_event(proposal, *, is_error=False):
    return {"type":"user", "session_id":None, "tool":{"name":"delegate_edit"},
            "message":{"content":[{"type":"tool_result", "is_error":is_error,
                                     "content":json.dumps(proposal)}]}}


def overlap_report(**overrides):
    result = {"exact_paths_only":True, "path_count":1, "paths_omitted":0,
              "paths":[{"path":"hello.txt", "helpers":["alpha", "beta"],
                        "content_comparison":"different", "unknown_reason":None}],
              "content_comparison":"final_copy_bytes", "comparison_authenticated":False,
              "comparison_read_limit_bytes":8 * 1024 * 1024, "comparison_time_limit_seconds":5}
    result.update(overrides)
    return result


def batch_event(items, *, is_error=False, **overrides):
    batch = {"format":"recode-edit-batch@v4", "reports_untrusted":True,
             "helper_applied_to_source":False, "same_starting_snapshot":True,
             "overlap":overlap_report(),
             "results":[{"id":identifier, "proposal":proposal} for identifier, proposal in items]}
    batch.update(overrides)
    return {"type":"user", "session_id":None, "tool":{"name":"delegate_edits"},
            "message":{"content":[{"type":"tool_result", "is_error":is_error,
                                     "content":json.dumps(batch)}]}}


class ConsoleUnitTests(unittest.TestCase):
    def setUp(self):
        self.output = io.StringIO()
        redirect = contextlib.redirect_stdout(self.output)
        redirect.__enter__()
        self.addCleanup(redirect.__exit__, None, None, None)

    def test_commands_map_to_explicit_control_messages(self):
        writer = CapturingWriter()
        console = Console(writer)
        console.handle_input("ordinary request")
        console.handle_input("/steer focus on tests")
        console.handle_input("/queue check docs")
        console.handle_input("/unsend 1")
        console.handle_input("/unsend -1")
        console.handle_input("/unsend " + "9" * 5000)
        console.handle_input("/finish")
        console.handle_input("/finish")
        console.handle_input("/queue not accepted")
        console.handle_input("/cut")
        self.assertEqual(writer.messages, [
            {"type":"user", "delivery":"line_up", "message":{"content":"ordinary request"}},
            {"type":"user", "delivery":"punch_in", "message":{"content":"focus on tests"}},
            {"type":"user", "delivery":"line_up", "message":{"content":"check docs"}},
            {"type":"unsend", "index":1},
            {"type":"shutdown_after_turn"}, {"type":"cut"},
        ])

    def test_permission_requires_an_explicit_number_and_only_one_answer(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        console.handle_event({"type":"system", "subtype":"ask", "session_id":None,
            "id":"ask_1", "question":{"title":"Review", "options":["Allow once", "Deny"]}})
        console.handle_input("/answer yes")
        console.handle_input("/answer 3")
        console.handle_input("/answer " + "9" * 5000)
        self.assertEqual(writer.messages, [])
        console.handle_input("/answer 1")
        console.handle_input("/answer 1")
        self.assertEqual(writer.messages, [{"type":"answer", "id":"ask_1", "value":"Allow once"}])
        console.handle_event({"type":"system", "subtype":"ask_closed", "session_id":None, "id":"ask_1"})
        console.handle_input("/answer 2")
        self.assertEqual(len(writer.messages), 1)

    def test_choice_other_and_dismissal(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        console.handle_event({"type":"system", "subtype":"ask", "session_id":None, "id":"ask_1",
            "question":{"kind":"choice", "title":"Pick", "options":["A", "B"], "allow_other":True}})
        console.handle_input("/answer My choice")
        self.assertEqual(writer.messages[-1], {"type":"answer", "id":"ask_1", "value":"My choice"})
        console.handle_event({"type":"system", "subtype":"ask_closed", "session_id":None, "id":"ask_1"})
        console.handle_event({"type":"system", "subtype":"ask", "session_id":None, "id":"ask_2",
            "question":{"kind":"choice", "title":"Pick", "options":["A", "B"], "allow_other":False}})
        console.handle_input("/finish")
        console.handle_input("/dismiss")
        self.assertEqual(writer.messages[-1], {"type":"answer", "id":"ask_2", "dismissed":True})

    def test_rejected_answer_can_be_retried_only_when_its_line_is_identified(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        console.handle_event({"type":"system", "subtype":"ask", "session_id":None, "id":"ask_1",
            "question":{"title":"Review", "options":["Allow once", "Deny"]}})
        console.handle_input("/answer 1")
        console.handle_input("/queue later")
        console.handle_event({"type":"system", "subtype":"input_error", "session_id":None,
            "line":2, "error_code":"bad_field"})
        console.handle_input("/answer 2")
        self.assertEqual(len(writer.messages), 2)
        console.handle_event({"type":"system", "subtype":"input_error", "session_id":None,
            "line":1, "error_code":"bad_field"})
        console.handle_input("/answer 2")
        self.assertEqual(writer.messages[-1], {"type":"answer", "id":"ask_1", "value":"Deny"})
        with self.assertRaises(ClientError):
            console.handle_event({"type":"system", "subtype":"input_error", "session_id":None,
                "line":None, "error_code":"bad_field"})

    def test_rejected_finish_can_be_retried_or_shutdown_when_idle(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        console.handle_input("/finish")
        console.handle_event({"type":"system", "subtype":"input_error", "session_id":None,
            "line":1, "error_code":"unknown_type"})
        console.handle_input("/queue accepted again")
        console.handle_input("/quit")
        self.assertEqual(writer.messages[-2]["message"]["content"], "accepted again")
        self.assertEqual(writer.messages[-1], {"type":"shutdown"})

    def test_success_requires_a_shutdown_or_input_eof(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        result = {"type":"result", "subtype":"success", "session_id":None,
                  "is_error":False, "num_turns":1}
        with self.assertRaises(ClientError):
            console.handle_event(result)
        console.handle_input("/quit")
        console.handle_event({"type":"system", "subtype":"input_error", "session_id":None,
            "line":1, "error_code":"bad_field"})
        with self.assertRaises(ClientError):
            console.handle_event(result)
        console.handle_input("/quit")
        self.assertTrue(console.handle_event(result))

    def test_invalid_protocol_and_bad_lines_fail_without_echoing_input(self):
        with self.assertRaises(ClientError):
            parse_event(b'{"type":"system","type":"result"}')
        with self.assertRaises(ClientError):
            parse_event(b'not-json-private-fixture')
        with self.assertRaises(ClientError):
            parse_event('{"type":"system"}'.encode("utf-16le"))
        with self.assertRaises(ClientError):
            parse_event(b'{"type":"system"}\r')
        with self.assertRaises(ClientError):
            parse_event('{"type":"system","text":"\u2028"}'.encode("utf-8"))
        console = Console(CapturingWriter())
        with self.assertRaises(ClientError):
            console.handle_event({"type":"system", "subtype":"init", "protocol":"wrong", "session_id":None})
        init(console)
        with self.assertRaises(ClientError):
            console.handle_event({"type":"system", "subtype":"idle", "session_id":"changed"})
        with self.assertRaises(ClientError):
            console.handle_event({"type":"system", "subtype":"ask", "session_id":None, "id":"a",
                "question":{"title":"review", "options":["Allow once", "Deny"], "allow_other":True}})

    def test_bounded_lines_and_safe_text(self):
        seen = []
        partial = bytearray(b"hello")
        self.assertIsNone(process_lines(partial, 8, lambda value: seen.append(value)))
        partial.extend(b"!\nnext\n")
        process_lines(partial, 8, lambda value: seen.append(value))
        self.assertEqual(seen, [b"hello!", b"next"])
        with self.assertRaises(ClientError):
            process_lines(bytearray(b"x" * 9), 8, lambda _: None)
        self.assertTrue(safe_text("use tests"))
        self.assertFalse(safe_text("bad\u001b[31m"))
        self.assertFalse(safe_text("bad\u202e"))
        self.assertFalse(safe_text(""))
        self.assertFalse(safe_text("x" * (16 * 1024 + 1)))

    def test_output_limit_is_cumulative(self):
        writer = InputWriter(io.BytesIO())
        with self.assertRaises(ClientError):
            writer.send({"type":"user", "message":{"content":"x" * (256 * 1024)}})
        self.assertEqual(writer.sent, 0)

    def test_edit_proposal_is_displayed_as_untrusted_bounded_content(self):
        console = Console(CapturingWriter())
        init(console)
        proposal = editable_proposal(diff="-before\n+after\u001b[31m")
        console.handle_event(proposal_event(proposal))
        output = self.output.getvalue()
        self.assertIn("Editable helper proposed 1 file", output)
        self.assertIn("+after", output)
        self.assertNotIn("\u001b", output)
        proposal["helper_applied_to_source"] = True
        with self.assertRaises(ClientError):
            console.handle_event(proposal_event(proposal))
        self.assertIsNone(console.proposal)

    def test_proposal_review_is_local_bounded_and_marks_omissions(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        diff = "x" * (MAX_PROPOSAL_PREVIEW_BYTES - 1) + "😀tail\n"
        pages = display_pages(diff)
        self.assertEqual("".join(pages), diff)
        self.assertTrue(all(len(page.encode("utf-8")) <= MAX_PROPOSAL_PREVIEW_BYTES for page in pages))
        console.handle_event(proposal_event(editable_proposal(
            diff=diff, diff_truncated=True, diff_omitted_bytes=None, diff_redacted=True,
            summary="Untrusted\u001b[31m summary", summary_omitted_bytes=4,
            changed_path_count=2, paths_omitted=1,
        )))
        self.output.seek(0)
        self.output.truncate()
        for command in ("/proposal", "/proposal paths", "/proposal diff 2", "/proposal summary", "/proposal diff 0"):
            console.handle_input(command)
        output = self.output.getvalue()
        self.assertIn("Source may have changed", output)
        self.assertIn("1 completed helper model request", output)
        self.assertIn("fresh input unknown, output unknown", output)
        self.assertIn("hello.txt", output)
        self.assertIn("Additional paths omitted: 1", output)
        self.assertIn("😀tail", output)
        self.assertIn("omitted content is not retained", output)
        self.assertIn("Credential-like text was redacted", output)
        self.assertIn("Summary omitted 4 bytes", output)
        self.assertIn("Choose a page from 1 to", output)
        self.assertNotIn("\u001b", output)
        self.assertEqual(writer.messages, [])
        console.handle_input("/proposal clear")
        self.assertIsNone(console.proposal)
        console.handle_input("/proposal paths")
        self.assertIn("No editable helper proposal", self.output.getvalue())

    def test_new_failed_or_malformed_proposals_do_not_leave_a_stale_result(self):
        console = Console(CapturingWriter())
        init(console)
        console.handle_event(proposal_event(editable_proposal()))
        console.handle_event(proposal_event({}, is_error=True))
        self.assertIsNone(console.proposal)
        self.assertIn("no proposal was returned", self.output.getvalue())
        for invalid in (
            editable_proposal(changed_path_count=True),
            editable_proposal(paths_omitted=1),
            editable_proposal(diff="x" * (32 * 1024 + 1)),
            editable_proposal(diff_truncated=False, diff_omitted_bytes=None),
            editable_proposal(diff_truncated=True, diff_omitted_bytes=0),
            editable_proposal(changed_paths=["bad\npath"]),
            editable_proposal(changed_path_count=2, changed_paths=["same", "same"]),
            editable_proposal(authenticated=True),
            editable_proposal(model_requests={"started":1, "completed":0}),
            editable_proposal(model_requests={"started":True, "completed":1}),
            editable_proposal(model_usage={"input_tokens":False}),
            editable_proposal(model_usage={"input_tokens":0, "output_tokens":0, "cache_read_tokens":0,
                                          "cache_write_tokens":0, "reasoning_tokens":0, "cost_micro_usd":1}),
            editable_proposal(source_check={}),
            editable_proposal(source_check={"scope":"listed_changed_paths", "comparison_authenticated":False,
                "comparison_read_limit_bytes":8 * 1024 * 1024, "comparison_time_limit_seconds":5,
                "comparisons":[]}),
            editable_proposal(source_check={"scope":"listed_changed_paths", "comparison_authenticated":False,
                "comparison_read_limit_bytes":8 * 1024 * 1024, "comparison_time_limit_seconds":5,
                "comparisons":[{"content_comparison":"identical", "unknown_reason":"byte_limit"}]}),
        ):
            console.handle_event(proposal_event(editable_proposal()))
            with self.assertRaises(ClientError):
                console.handle_event(proposal_event(invalid))
            self.assertIsNone(console.proposal)

    def test_legacy_proposals_report_unavailable_usage_as_unknown(self):
        console = Console(CapturingWriter())
        init(console)
        proposal = editable_proposal(format="recode-edit-proposal@v1")
        del proposal["model_requests"]
        del proposal["model_usage"]
        console.handle_event(proposal_event(proposal))
        console.handle_input("/proposal")
        self.assertIn("unknown completed helper model request", self.output.getvalue())
        proposal = editable_proposal(format="recode-edit-proposal@v2")
        del proposal["model_usage"]
        console.handle_event(proposal_event(proposal))
        console.handle_input("/proposal")
        self.assertIn("fresh input unknown, output unknown", self.output.getvalue())

    def test_proposal_usage_displays_reported_zero_and_known_counts(self):
        console = Console(CapturingWriter())
        init(console)
        proposal = editable_proposal(model_usage={"input_tokens":10, "output_tokens":0,
            "cache_read_tokens":None, "cache_write_tokens":2, "reasoning_tokens":3,
            "cost_micro_usd":None})
        console.handle_event(proposal_event(proposal))
        console.handle_input("/proposal")
        self.assertIn("fresh input 10, output 0, cache read unknown, cache write 2, reasoning 3", self.output.getvalue())
        self.assertIn("actual cost unknown", self.output.getvalue())

    def test_version_five_shows_permission_drift_and_validates_unknown_reasons(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        proposal = editable_proposal(format="recode-edit-proposal@v5")
        proposal["source_check"]["comparisons"][0]["mode_comparison"] = "different"
        console.handle_event(proposal_event(proposal))
        console.handle_input("/proposal source")
        self.assertIn("permission bits different", self.output.getvalue())
        invalid = editable_proposal(format="recode-edit-proposal@v5")
        invalid["source_check"]["comparisons"][0]["mode_unknown_reason"] = "unavailable"
        with self.assertRaises(ClientError):
            console.handle_event(proposal_event(invalid))
        self.assertIsNone(console.proposal)
        self.assertEqual(writer.messages, [])

    def test_version_five_parallel_batch_accepts_separate_mode_results(self):
        console = Console(CapturingWriter())
        init(console)
        alpha = editable_proposal(format="recode-edit-proposal@v5")
        beta = editable_proposal(format="recode-edit-proposal@v5")
        beta["source_check"]["comparisons"][0].update(mode_comparison="unknown", mode_unknown_reason="unavailable")
        console.handle_event(batch_event([("alpha", alpha), ("beta", beta)], format="recode-edit-batch@v5"))
        console.handle_input("/proposal compare")
        self.assertIn("Source permission bits: identical 1", self.output.getvalue())
        self.assertIn("unknown 1", self.output.getvalue())

    def test_source_review_shows_drift_unknowns_and_omitted_paths(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        proposal = editable_proposal(changed_path_count=4,
            changed_paths=["same.txt", "different.txt", "unsafe\u202etxt"], paths_omitted=1,
            source_check={"scope":"listed_changed_paths", "comparison_authenticated":False,
                "comparison_read_limit_bytes":8 * 1024 * 1024, "comparison_time_limit_seconds":5,
                "comparisons":[
                    {"content_comparison":"identical", "unknown_reason":None},
                    {"content_comparison":"different", "unknown_reason":None},
                    {"content_comparison":"unknown", "unknown_reason":"unavailable"},
                ]})
        console.handle_event(proposal_event(proposal))
        self.assertIn("Listed source paths: identical 1, different 1, unknown 1; 1 path(s) not compared",
                      self.output.getvalue())
        self.assertIn("not a directly applicable patch", self.output.getvalue())
        self.output.seek(0)
        self.output.truncate()
        console.handle_input("/proposal source")
        output = self.output.getvalue()
        self.assertIn("same.txt: identical", output)
        self.assertIn("different.txt: different", output)
        self.assertIn("unsafe\\u202etxt: unknown; file unavailable", output)
        self.assertNotIn("\u202e", output)
        self.assertIn("Changed paths not listed or compared: 1", output)
        self.assertIn("comparison is not atomic", output)
        self.assertEqual(writer.messages, [])
        old = editable_proposal(format="recode-edit-proposal@v3")
        console.handle_event(proposal_event(old))
        console.handle_input("/proposal source")
        self.assertIn("did not report source comparisons; the result is unknown", self.output.getvalue())

    def test_parallel_proposals_can_be_selected_without_sending_agent_input(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        alpha = editable_proposal(diff="-before\n+alpha")
        beta = editable_proposal(diff="-before\n+beta")
        console.handle_event(batch_event([("alpha", alpha), ("beta", beta)]))
        self.assertIn("+alpha", self.output.getvalue())
        self.output.seek(0)
        self.output.truncate()
        console.handle_input("/proposal list")
        console.handle_input("/proposal overlaps")
        console.handle_input("/proposal select 2")
        console.handle_input("/proposal")
        console.handle_input("/proposal select 0")
        output = self.output.getvalue()
        self.assertIn("1. alpha (selected)", output)
        self.assertIn("2. beta", output)
        self.assertIn("hello.txt: alpha, beta", output)
        self.assertIn("copy contents: different", output)
        self.assertIn("Exact paths touched by multiple helpers: 1", output)
        self.assertIn("other paths may still interact", output)
        self.assertIn("Selected proposal 2: beta", output)
        self.assertIn("+beta", output)
        self.assertIn("Selected proposal 2/2: beta", output)
        self.assertIn("Choose a proposal from 1 to 2", output)
        self.assertEqual(writer.messages, [])
        console.handle_input("/proposal clear")
        self.assertIsNone(console.proposal)
        self.assertIsNone(console.parallel_proposals)

    def test_parallel_comparison_shows_reported_values_and_omissions(self):
        writer = CapturingWriter()
        console = Console(writer)
        init(console)
        alpha = editable_proposal(format="recode-edit-proposal@v1", changed_path_count=3,
                                  changed_paths=["same", "different"], paths_omitted=1)
        del alpha["model_requests"]
        del alpha["model_usage"]
        beta = editable_proposal(changed_path_count=2, changed_paths=["same", "unknown"],
            model_usage={"input_tokens":10, "output_tokens":0, "cache_read_tokens":None,
                         "cache_write_tokens":None, "reasoning_tokens":None, "cost_micro_usd":None})
        gamma = editable_proposal(changed_path_count=2, changed_paths=["different", "unknown"],
            tool_errors=2, diff_truncated=True, diff_omitted_bytes=None, diff_redacted=True,
            summary_omitted_bytes=3)
        overlaps = overlap_report(path_count=4, paths_omitted=1, paths=[
            {"path":"same", "helpers":["alpha", "beta"], "content_comparison":"identical", "unknown_reason":None},
            {"path":"different", "helpers":["alpha", "gamma"], "content_comparison":"different", "unknown_reason":None},
            {"path":"unknown", "helpers":["beta", "gamma"], "content_comparison":"unknown", "unknown_reason":"byte_limit"},
        ])
        console.handle_event(batch_event([("alpha", alpha), ("beta", beta), ("gamma", gamma)], overlap=overlaps))
        console.handle_input("/proposal select 3")
        self.output.seek(0)
        self.output.truncate()
        console.handle_input("/proposal compare")
        output = self.output.getvalue()
        alpha_row, rest = output.split("  2. beta", 1)
        beta_row, gamma_row = rest.split("  3. gamma", 1)
        self.assertIn("3 changed path(s), 1 omitted from the path list", alpha_row)
        self.assertIn("Completed requests: unknown; fresh input tokens: unknown; output tokens: unknown", alpha_row)
        self.assertIn("Source comparison: unknown (not reported by this proposal)", alpha_row)
        self.assertIn("Listed overlaps: identical 1, different 1, unknown 0", alpha_row)
        self.assertIn("Completed requests: 1; fresh input tokens: 10; output tokens: 0", beta_row)
        self.assertIn("Listed source paths: identical 2, different 0, unknown 0", beta_row)
        self.assertIn("Listed overlaps: identical 1, different 0, unknown 1", beta_row)
        self.assertIn("(selected)", gamma_row)
        self.assertIn("2 tool error(s)", gamma_row)
        self.assertIn("Diff: truncated, redacted; summary omitted 3 byte(s)", gamma_row)
        self.assertIn("Listed overlaps: identical 0, different 1, unknown 1", gamma_row)
        self.assertIn("1 overlapping path(s) omitted", output)
        self.assertIn("do not prove edits can be merged safely", output)
        self.assertIn("No helper tests ran", output)
        self.assertIn("actual cost is unknown", output)
        self.assertEqual(writer.messages, [])

    def test_parallel_comparison_handles_absent_and_older_batches(self):
        console = Console(CapturingWriter())
        init(console)
        console.handle_input("/proposal compare")
        self.assertIn("No parallel editable proposal batch", self.output.getvalue())
        event = batch_event([("alpha", editable_proposal()), ("beta", editable_proposal())],
                            format="recode-edit-batch@v1")
        block = event["message"]["content"][0]
        legacy = json.loads(block["content"])
        del legacy["overlap"]
        block["content"] = json.dumps(legacy)
        console.handle_event(event)
        self.output.seek(0)
        self.output.truncate()
        console.handle_input("/proposal compare")
        output = self.output.getvalue()
        self.assertEqual(output.count("Overlaps: unknown (not reported by this batch)"), 2)
        self.assertNotIn("Listed overlaps:", output)
        older = {"exact_paths_only":True, "path_count":1, "paths_omitted":0,
                 "paths":[{"path":"hello.txt", "helpers":["alpha", "beta"]}]}
        console.handle_event(batch_event([("alpha", editable_proposal()), ("beta", editable_proposal())],
                                         format="recode-edit-batch@v2", overlap=older))
        self.output.seek(0)
        self.output.truncate()
        console.handle_input("/proposal compare")
        self.assertEqual(self.output.getvalue().count("Listed overlaps: identical 0, different 0, unknown 1"), 2)

    def test_invalid_or_failed_batch_clears_the_prior_proposal(self):
        console = Console(CapturingWriter())
        init(console)
        valid = [("alpha", editable_proposal()), ("beta", editable_proposal())]
        for bad in (
            batch_event([("same", editable_proposal()), ("same", editable_proposal())]),
            batch_event(valid, same_starting_snapshot=False),
            batch_event([("alpha", editable_proposal()), ("beta", editable_proposal(authenticated=True))]),
            batch_event(valid, overlap=overlap_report(paths=[{"path":"hello.txt","helpers":["alpha","unknown"],
                                      "content_comparison":"different","unknown_reason":None}])),
            batch_event(valid, overlap=overlap_report(path_count=2)),
            batch_event(valid, overlap=overlap_report(paths=[{"path":"hello.txt","helpers":["alpha","beta"],
                                      "content_comparison":"identical","unknown_reason":"byte_limit"}])),
            batch_event(valid, extra="x" * (256 * 1024)),
        ):
            console.handle_event(proposal_event(editable_proposal()))
            with self.assertRaises(ClientError):
                console.handle_event(bad)
            self.assertIsNone(console.proposal)
            self.assertIsNone(console.parallel_proposals)
        console.handle_event(batch_event(valid))
        console.handle_event(batch_event([], is_error=True))
        self.assertIsNone(console.proposal)
        self.assertIsNone(console.parallel_proposals)

    def test_legacy_parallel_batch_reports_overlap_as_unknown(self):
        console = Console(CapturingWriter())
        init(console)
        event = batch_event([("alpha", editable_proposal()), ("beta", editable_proposal())],
                            format="recode-edit-batch@v1")
        block = event["message"]["content"][0]
        legacy = json.loads(block["content"])
        del legacy["overlap"]
        block["content"] = json.dumps(legacy)
        console.handle_event(event)
        console.handle_input("/proposal overlaps")
        self.assertIn("did not report exact-path overlaps; the result is unknown", self.output.getvalue())

    def test_previous_overlap_report_marks_content_comparison_unknown(self):
        console = Console(CapturingWriter())
        init(console)
        older = {"exact_paths_only":True, "path_count":1, "paths_omitted":0,
                 "paths":[{"path":"hello.txt","helpers":["alpha","beta"]}]}
        console.handle_event(batch_event([("alpha", editable_proposal()), ("beta", editable_proposal())],
                                         format="recode-edit-batch@v2", overlap=older))
        console.handle_input("/proposal overlaps")
        self.assertIn("copy contents: unknown; not reported by older batch", self.output.getvalue())

    def test_overlap_path_direction_controls_are_escaped(self):
        console = Console(CapturingWriter())
        init(console)
        path = "looks-safe\u202etxt.rs"
        event = batch_event([("alpha", editable_proposal()), ("beta", editable_proposal())],
            overlap=overlap_report(paths=[{"path":path,"helpers":["alpha","beta"],
                                           "content_comparison":"unknown","unknown_reason":"byte_limit"}]))
        console.handle_event(event)
        console.handle_input("/proposal overlaps")
        output = self.output.getvalue()
        self.assertNotIn("\u202e", output)
        self.assertIn("looks-safe\\u202etxt.rs", output)
        self.assertIn("copy contents: unknown; read limit reached", output)

    @unittest.skipUnless(os.name == "posix", "the example needs Unix file descriptors")
    def test_selector_failure_happens_before_starting_the_child(self):
        import selectors
        selector_name = "PollSelector" if hasattr(selectors, "PollSelector") else "SelectSelector"
        args = SimpleNamespace(recode="recode", provider="anthropic", mock="fake.json",
                               model=None, project=".", prompt="Start", delegate_edit=False,
                               delegate_edit_parallel=False, max_requests=None)
        with mock.patch(f"live_console.selectors.{selector_name}", side_effect=OSError("failure")):
            with mock.patch("live_console.subprocess.Popen") as popen:
                with self.assertRaises(OSError):
                    run_console(args)
                popen.assert_not_called()


class ConsoleProcessTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.fake = self.root / "fake-agent"
        self.fake.write_text(FAKE_AGENT, encoding="utf-8")
        self.fake.chmod(0o700)
        self.trace = self.root / "trace.json"
        self.args = self.root / "args.json"

    def start_console(self, *, agent=None, mock=None, bad=False, provider=None, reject_once=False,
                      extra=False, options=()):
        env = dict(os.environ, HOME=str(self.root), RECODE_HOME=str(self.root / "home"),
                   RECODE_FAKE_TRACE=str(self.trace), RECODE_FAKE_ARGS=str(self.args),
                   RECODE_FAKE_BAD="1" if bad else "0",
                   RECODE_FAKE_REJECT_ONCE="1" if reject_once else "0",
                   RECODE_FAKE_EXTRA="1" if extra else "0")
        command = [sys.executable, "-B", str(CLIENT), "--recode", str(agent or self.fake),
            "--mock", str(mock or self.root / "mock.json"), "--project", str(self.root), "Initial request"]
        if provider is not None:
            command.extend(["--provider", provider])
        command.extend(options)
        child = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, bufsize=1, env=env,
        )
        lines = queue.Queue()
        def read():
            for line in child.stdout:
                lines.put(line)
            lines.put(None)
        thread = threading.Thread(target=read, daemon=True)
        thread.start()
        def cleanup():
            if child.poll() is None:
                try:
                    child.stdin.write("/cut\n")
                    child.stdin.flush()
                    child.stdin.close()
                    child.wait(timeout=4)
                except (OSError, subprocess.TimeoutExpired):
                    child.kill()
                    child.wait(timeout=4)
            if not child.stdin.closed:
                child.stdin.close()
            child.stdout.close()
            child.stderr.close()
            thread.join(timeout=2)
        self.addCleanup(cleanup)
        return child, lines

    def until(self, lines, text):
        output = []
        while True:
            line = lines.get(timeout=8)
            self.assertIsNotNone(line, f"console exited before {text}")
            output.append(line)
            if text in line:
                return "".join(output)

    def send(self, child, text):
        child.stdin.write(text)
        child.stdin.flush()

    def test_interactive_controls_and_permission_are_sent_deliberately(self):
        child, lines = self.start_console()
        output = self.until(lines, "Use /answer N")
        self.assertNotIn("\x1b", output)
        self.assertNotIn("\u202e", output)
        self.send(child, "/answer yes\n")
        self.until(lines, "Choose one of the displayed numbers")
        self.send(child, "/ans")
        self.send(child, "wer 1\n")
        self.until(lines, "[Idle;")
        self.send(child, "/steer focus on tests\n/queue check docs\n/unsend 1\n/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())
        messages = json.loads(self.trace.read_text())
        self.assertEqual(messages[0]["message"]["content"], "Initial request")
        self.assertEqual(messages[1], {"type":"answer", "id":"ask_1", "value":"Allow once"})
        self.assertEqual(messages[2]["delivery"], "punch_in")
        self.assertEqual(messages[3]["delivery"], "line_up")
        self.assertEqual(messages[4], {"type":"unsend", "index":1})
        self.assertEqual(messages[5], {"type":"shutdown_after_turn"})

    def test_finish_does_not_choose_for_a_waiting_permission(self):
        child, lines = self.start_console()
        self.until(lines, "Use /answer N")
        self.send(child, "/finish\n")
        self.until(lines, "Shutdown requested")
        self.assertEqual(len(json.loads(self.trace.read_text())), 2)
        self.send(child, "/answer 2\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())
        self.assertEqual(
            json.loads(self.trace.read_text())[-1],
            {"type":"answer", "id":"ask_1", "value":"Deny"},
        )

    def test_invalid_child_stream_fails_without_echoing_its_contents(self):
        child, _ = self.start_console(bad=True)
        self.assertNotEqual(child.wait(timeout=8), 0)
        error = child.stderr.read()
        self.assertIn("invalid JSON", error)
        self.assertNotIn("PRIVATE_FIXTURE", error)

    def test_output_after_result_is_rejected(self):
        child, lines = self.start_console(extra=True)
        self.until(lines, "Use /answer N")
        self.send(child, "/answer 2\n")
        self.until(lines, "[Idle;")
        self.send(child, "/finish\n")
        self.assertNotEqual(child.wait(timeout=8), 0)
        self.assertIn("output after its result", child.stderr.read())

    def test_missing_executable_fails_without_echoing_its_path(self):
        private_path = self.root / "private-nonexistent-agent"
        env = dict(os.environ, HOME=str(self.root), RECODE_HOME=str(self.root / "home"))
        result = subprocess.run(
            [sys.executable, "-B", str(CLIENT), "--recode", str(private_path), "--mock",
             str(self.root / "mock.json"), "--project", str(self.root), "Start"],
            input="", text=True, capture_output=True, timeout=8, env=env,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Could not start Recode", result.stderr)
        self.assertNotIn("private-nonexistent-agent", result.stderr)

    def test_provider_selection_is_forwarded_to_the_child(self):
        child, lines = self.start_console(provider="openai")
        self.until(lines, "Use /answer N")
        args = json.loads(self.args.read_text())
        index = args.index("--provider")
        self.assertEqual(args[index + 1], "openai")
        self.send(child, "/answer 2\n")
        self.until(lines, "[Idle;")
        self.send(child, "/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())

    def test_rejected_answer_can_be_corrected_in_the_live_session(self):
        child, lines = self.start_console(reject_once=True)
        self.until(lines, "Use /answer N")
        self.send(child, "/answer 1\n")
        self.until(lines, "Answer rejected; try again")
        self.send(child, "/answer 2\n")
        self.until(lines, "[Idle;")
        self.send(child, "/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())
        messages = json.loads(self.trace.read_text())
        self.assertEqual(messages[1]["value"], "Allow once")
        self.assertEqual(messages[2]["value"], "Deny")

    def test_real_cli_mock_session_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        child, lines = self.start_console(agent=binary, mock=ROOT / "examples" / "mock-ask-choice.json")
        self.until(lines, "Use /answer N or /answer TEXT")
        self.send(child, "/answer 2\n")
        self.until(lines, "[Idle;")
        self.send(child, "/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())

    def test_real_cli_steers_during_an_active_turn_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        script = self.root / "steer.json"
        script.write_text(json.dumps({"format":"recode-mock@v1", "steps":[
            {"text":"First.", "delay_ms":1200}, {"text":"Steered."}
        ]}))
        child, lines = self.start_console(agent=binary, mock=script)
        self.until(lines, "[Session started.]")
        self.send(child, "/steer focus on tests\n")
        self.until(lines, "Steered.")
        self.until(lines, "[Idle;")
        self.send(child, "/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())

    def test_real_cli_eof_does_not_guess_a_choice_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        child, lines = self.start_console(agent=binary, mock=ROOT / "examples" / "mock-ask-choice.json")
        self.until(lines, "Use /answer N or /answer TEXT")
        child.stdin.close()
        self.assertNotEqual(child.wait(timeout=8), 0)

    def test_real_cli_finish_discards_queued_work_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        script = self.root / "finish.json"
        script.write_text(json.dumps({"format":"recode-mock@v1", "steps":[
            {"text":"Active work completed.", "delay_ms":1200}, {"text":"Must not run."}
        ]}))
        child, lines = self.start_console(agent=binary, mock=script)
        self.until(lines, "[Session started.]")
        self.send(child, "/queue later\n/steer change direction\n")
        self.until(lines, "[Queued: 2]")
        self.send(child, "/finish\n")
        self.until(lines, "2 queued messages were not run")
        output = self.until(lines, "Active work completed.")
        self.assertNotIn("Must not run.", output)
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())

    def test_real_cli_eof_delivers_a_partial_steering_line_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        script = self.root / "partial.json"
        script.write_text(json.dumps({"format":"recode-mock@v1", "steps":[
            {"text":"First.", "delay_ms":1200}, {"text":"Steered after EOF."}
        ]}))
        child, lines = self.start_console(agent=binary, mock=script)
        self.until(lines, "[Session started.]")
        self.send(child, "/steer finish the tests")
        child.stdin.close()
        self.until(lines, "Steered after EOF.")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())

    def test_real_cli_accepts_regular_file_stdin_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        script = self.root / "file-input.json"
        script.write_text(json.dumps({"format":"recode-mock@v1", "steps":[
            {"text":"First.", "delay_ms":800}, {"text":"Steered from file."}
        ]}))
        commands = self.root / "commands.txt"
        commands.write_text("/steer check this\n")
        env = dict(os.environ, HOME=str(self.root), RECODE_HOME=str(self.root / "home"))
        with commands.open("r", encoding="utf-8") as input_file:
            result = subprocess.run(
                [sys.executable, "-B", str(CLIENT), "--recode", str(binary), "--mock", str(script),
                 "--project", str(self.root), "Start"], stdin=input_file, capture_output=True,
                text=True, timeout=8, env=env,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Steered from file.", result.stdout)

    def test_real_cli_explicitly_denies_permission_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        script = self.root / "write.json"
        script.write_text(json.dumps({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file", "input":{"path":"not-created.txt", "content":"no"}}]},
            {"text":"Done."}
        ]}))
        child, lines = self.start_console(agent=binary, mock=script)
        self.until(lines, "Use /answer N;")
        self.assertFalse((self.root / "not-created.txt").exists())
        self.send(child, "/finish\n")
        self.until(lines, "Shutdown requested")
        self.send(child, "/answer 2\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())
        self.assertFalse((self.root / "not-created.txt").exists())

    def test_real_cli_displays_an_editable_helper_proposal_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        (self.root / "hello.txt").write_text("before\n")
        child, lines = self.start_console(
            agent=binary, mock=ROOT / "examples" / "mock-delegate-edit.json",
            options=("--delegate-edit", "--max-requests", "5"),
        )
        self.until(lines, "Use /answer N;")
        self.send(child, "/answer 1\n")
        output = self.until(lines, "+after")
        self.assertIn("Editable helper proposed 1 file", output)
        self.assertIn("-before", output)
        self.until(lines, "[Idle;")
        self.send(child, "/proposal\n")
        self.until(lines, "3 completed helper model request")
        self.send(child, "/proposal paths\n")
        self.assertIn("hello.txt", self.until(lines, "Additional paths omitted:"))
        self.send(child, "/proposal source\n")
        self.assertIn("hello.txt: identical", self.until(lines, "comparison is not atomic"))
        self.send(child, "/proposal summary\n")
        self.until(lines, "Changed hello.txt in the copy; no tests were run.")
        self.send(child, "/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())
        self.assertEqual((self.root / "hello.txt").read_text(), "before\n")

    def test_editable_helper_requires_a_request_limit_before_starting_child(self):
        env = dict(os.environ, HOME=str(self.root), RECODE_HOME=str(self.root / "home"),
                   RECODE_FAKE_ARGS=str(self.args))
        result = subprocess.run(
            [sys.executable, "-B", str(CLIENT), "--recode", str(self.fake), "--mock",
             str(self.root / "mock.json"), "--delegate-edit", "Start"],
            input="", text=True, capture_output=True, timeout=8, env=env,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("editable helpers require a positive request limit", result.stderr)
        self.assertFalse(self.args.exists())

    def test_parallel_helper_requires_editable_opt_in_before_starting_child(self):
        env = dict(os.environ, HOME=str(self.root), RECODE_HOME=str(self.root / "home"),
                   RECODE_FAKE_ARGS=str(self.args))
        result = subprocess.run(
            [sys.executable, "-B", str(CLIENT), "--recode", str(self.fake), "--mock",
             str(self.root / "mock.json"), "--delegate-edit-parallel", "--max-requests", "6", "Start"],
            input="", text=True, capture_output=True, timeout=8, env=env,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("parallel helpers also require --delegate-edit", result.stderr)
        self.assertFalse(self.args.exists())

    def test_real_cli_reviews_parallel_proposals_when_binary_is_available(self):
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        if not target.is_absolute():
            target = ROOT / target
        binary = target / "debug" / "recode"
        if not binary.is_file():
            self.skipTest("build the recode binary to test the real CLI")
        (self.root / "hello.txt").write_text("before\n")
        child, lines = self.start_console(
            agent=binary, mock=ROOT / "examples" / "mock-delegate-edit-parallel.json",
            options=("--delegate-edit", "--delegate-edit-parallel", "--max-requests", "6"),
        )
        self.until(lines, "Use /answer N;")
        self.send(child, "/answer 1\n")
        self.until(lines, "+alpha")
        self.until(lines, "[Idle;")
        self.send(child, "/proposal list\n")
        self.until(lines, "2. beta")
        self.send(child, "/proposal compare\n")
        comparison = self.until(lines, "No helper tests ran")
        self.assertIn("1. alpha (selected)", comparison)
        self.assertIn("2. beta", comparison)
        self.assertEqual(comparison.count("Listed overlaps: identical 0, different 1, unknown 0"), 2)
        self.send(child, "/proposal overlaps\n")
        self.until(lines, "hello.txt: alpha, beta (copy contents: different)")
        self.send(child, "/proposal select 2\n")
        self.until(lines, "+beta")
        self.send(child, "/finish\n")
        self.assertEqual(child.wait(timeout=8), 0, child.stderr.read())
        self.assertEqual((self.root / "hello.txt").read_text(), "before\n")


if __name__ == "__main__":
    unittest.main()
