#!/usr/bin/env python3
"""A small interactive console for Recode's local live JSON interface.

The child inherits this process's environment and stderr. This is not a sandbox or a remote
control service. The console uses Unix file descriptors and does not stream model token deltas.
"""

import argparse
import json
import os
from pathlib import Path
import selectors
import subprocess
import sys
import unicodedata

from consume_recode_json import MAX_LINE_BYTES, InvalidStream, invalid_number, unique_object
from live_session import (
    ClientError,
    InputWriter,
    MAX_EVENTS,
    safe_answer,
    safe_display,
    show_assistant,
)

MAX_COMMAND_BYTES = 16 * 1024
READ_BYTES = 8192
MAX_PROPOSAL_PREVIEW_BYTES = 8 * 1024
MAX_PROPOSAL_DIFF_BYTES = 32 * 1024
MAX_PROPOSAL_SUMMARY_BYTES = 16 * 1024
MAX_PROPOSAL_PATHS = 64
MAX_PROPOSAL_BATCH_BYTES = 256 * 1024
USAGE_FIELDS = ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "reasoning_tokens")


def safe_text(text, limit=MAX_COMMAND_BYTES):
    try:
        size = len(text.encode("utf-8"))
    except UnicodeEncodeError:
        return False
    return bool(text.strip()) and size <= limit and all(
        unicodedata.category(char)[0] != "C" and char not in "\u2028\u2029" for char in text
    )


def parse_event(raw):
    try:
        text = raw.decode("utf-8")
        if any(char in text for char in "\r\u0085\u2028\u2029"):
            raise ValueError("raw line break in JSON line")
        event = json.loads(text, object_pairs_hook=unique_object, parse_constant=invalid_number)
    except (UnicodeDecodeError, ValueError, RecursionError, InvalidStream) as exc:
        raise ClientError("The session returned invalid JSON.") from exc
    if not isinstance(event, dict) or not isinstance(event.get("type"), str):
        raise ClientError("The session returned an invalid message.")
    return event


def question_details(question):
    if not isinstance(question, dict):
        raise ClientError("The session returned an invalid question.")
    kind = question.get("kind", "permission")
    title = question.get("title")
    detail = question.get("detail")
    options = question.get("options")
    allow_other = question.get("allow_other", False)
    if (
        kind not in ("permission", "choice")
        or not isinstance(title, str)
        or (detail is not None and not isinstance(detail, str))
        or not isinstance(options, list)
        or not 2 <= len(options) <= 5
        or not all(isinstance(option, str) and safe_answer(option) for option in options)
        or not isinstance(allow_other, bool)
    ):
        raise ClientError("The session returned an unsupported question.")
    if kind == "permission" and (options != ["Allow once", "Deny"] or allow_other):
        raise ClientError("The session returned an unsupported permission request.")
    return kind, title, detail, options, allow_other


def bounded_string(value, maximum):
    if not isinstance(value, str):
        return False
    try:
        return len(value.encode("utf-8")) <= maximum
    except UnicodeEncodeError:
        return False


def nonnegative_integer(value):
    return not isinstance(value, bool) and isinstance(value, int) and 0 <= value <= 2**64 - 1


def parse_edit_proposal(event):
    message = event.get("message")
    blocks = message.get("content") if isinstance(message, dict) else None
    if not isinstance(blocks, list) or len(blocks) != 1 or not isinstance(blocks[0], dict):
        raise ClientError("The session returned an invalid editable helper result.")
    block = blocks[0]
    if block.get("type") != "tool_result" or not isinstance(block.get("is_error"), bool):
        raise ClientError("The session returned an invalid editable helper result.")
    if block["is_error"]:
        return None
    content = block.get("content")
    if not isinstance(content, str):
        raise ClientError("The session returned an invalid editable helper result.")
    try:
        proposal = json.loads(content, object_pairs_hook=unique_object, parse_constant=invalid_number)
    except (ValueError, RecursionError, InvalidStream) as exc:
        raise ClientError("The editable helper result is invalid JSON.") from exc
    if not isinstance(proposal, dict) or proposal.get("format") not in (
        "recode-edit-proposal@v1", "recode-edit-proposal@v2", "recode-edit-proposal@v3", "recode-edit-proposal@v4", "recode-edit-proposal@v5"
    ):
        raise ClientError("The editable helper result has an unsupported format.")
    count = proposal.get("changed_path_count")
    errors = proposal.get("tool_errors")
    diff = proposal.get("diff")
    paths = proposal.get("changed_paths")
    omitted_paths = proposal.get("paths_omitted")
    omitted_diff = proposal.get("diff_omitted_bytes")
    snapshot = proposal.get("snapshot")
    requests = proposal.get("model_requests")
    usage = proposal.get("model_usage")
    if (
        not nonnegative_integer(count) or count > 200
        or not nonnegative_integer(errors) or not nonnegative_integer(proposal.get("write_attempts"))
        or not bounded_string(diff, MAX_PROPOSAL_DIFF_BYTES)
        or not bounded_string(proposal.get("summary"), MAX_PROPOSAL_SUMMARY_BYTES)
        or not nonnegative_integer(proposal.get("summary_omitted_bytes"))
        or not isinstance(paths, list) or len(paths) > MAX_PROPOSAL_PATHS
        or not all(bounded_string(path, 1024) and path and not any(
            unicodedata.category(char) == "Cc" for char in path
        ) for path in paths)
        or len(set(paths)) != len(paths)
        or not nonnegative_integer(omitted_paths) or count != len(paths) + omitted_paths
        or not isinstance(proposal.get("diff_truncated"), bool)
        or not isinstance(proposal.get("diff_redacted"), bool)
        or "diff_omitted_bytes" not in proposal
        or (omitted_diff is not None and not nonnegative_integer(omitted_diff))
        or ((omitted_diff is None or omitted_diff > 0) and not proposal["diff_truncated"])
        or (omitted_diff == 0 and proposal["diff_truncated"])
        or not isinstance(snapshot, dict)
        or not all(nonnegative_integer(snapshot.get(field)) for field in (
            "files_copied", "omitted_by_policy", "unsupported", "excluded_entries"
        ))
        or not isinstance(snapshot.get("depth_limited"), bool)
        or proposal.get("report_untrusted") is not True
        or proposal.get("helper_applied_to_source") is not False
        or proposal.get("diff_is_applicable_patch") is not False
        or proposal.get("tests_run") is not False
        or proposal.get("authenticated") is not False
        or (proposal["format"] in ("recode-edit-proposal@v2", "recode-edit-proposal@v3", "recode-edit-proposal@v4", "recode-edit-proposal@v5") and (
            not isinstance(requests, dict) or not nonnegative_integer(requests.get("started"))
            or not 1 <= requests["started"] <= 8
            or not nonnegative_integer(requests.get("completed"))
            or requests["completed"] != requests["started"]
        ))
        or (proposal["format"] in ("recode-edit-proposal@v3", "recode-edit-proposal@v4", "recode-edit-proposal@v5") and (
            not isinstance(usage, dict) or not all(field in usage and (
                usage[field] is None or nonnegative_integer(usage[field])
            ) for field in USAGE_FIELDS)
            or "cost_micro_usd" not in usage or usage["cost_micro_usd"] is not None
        ))
    ):
        raise ClientError("The editable helper result is incomplete.")
    checked_source = None
    checked_modes = None
    if proposal["format"] in ("recode-edit-proposal@v4", "recode-edit-proposal@v5"):
        source_check = proposal.get("source_check")
        comparisons = source_check.get("comparisons") if isinstance(source_check, dict) else None
        if (
            not isinstance(source_check, dict)
            or source_check.get("scope") != "listed_changed_paths"
            or source_check.get("comparison_authenticated") is not False
            or not nonnegative_integer(source_check.get("comparison_read_limit_bytes"))
            or source_check.get("comparison_read_limit_bytes") != 8 * 1024 * 1024
            or not nonnegative_integer(source_check.get("comparison_time_limit_seconds"))
            or source_check.get("comparison_time_limit_seconds") != 5
            or not isinstance(comparisons, list) or len(comparisons) != len(paths)
        ):
            raise ClientError("The editable helper result has an invalid source comparison.")
        checked_source = []
        if proposal["format"] == "recode-edit-proposal@v5":
            checked_modes = []
        for comparison in comparisons:
            if not isinstance(comparison, dict):
                raise ClientError("The editable helper result has an invalid source comparison.")
            state, reason = comparison.get("content_comparison"), comparison.get("unknown_reason")
            if (
                state not in ("identical", "different", "unknown") or "unknown_reason" not in comparison
                or (state == "unknown" and reason not in ("byte_limit", "time_limit", "unavailable"))
                or (state != "unknown" and reason is not None)
            ):
                raise ClientError("The editable helper result has an invalid source comparison.")
            checked_source.append((state, reason))
            if checked_modes is not None:
                mode, mode_reason = comparison.get("mode_comparison"), comparison.get("mode_unknown_reason")
                if (
                    mode not in ("identical", "different", "not_applicable", "unknown")
                    or "mode_unknown_reason" not in comparison
                    or (mode == "unknown" and mode_reason not in ("time_limit", "unavailable", "unsupported"))
                    or (mode != "unknown" and mode_reason is not None)
                ):
                    raise ClientError("The editable helper result has an invalid mode comparison.")
                checked_modes.append((mode, mode_reason))
    # Keep only the bounded fields used for display, not arbitrary extra child data.
    return {
        "changed_path_count":count, "changed_paths":paths, "paths_omitted":omitted_paths,
        "tool_errors":errors, "write_attempts":proposal["write_attempts"], "diff":diff,
        "diff_truncated":proposal["diff_truncated"], "diff_redacted":proposal["diff_redacted"],
        "summary":proposal["summary"], "summary_omitted_bytes":proposal["summary_omitted_bytes"],
        "model_requests":None if proposal["format"] == "recode-edit-proposal@v1" else {
            "started":requests["started"], "completed":requests["completed"]
        },
        "model_usage":None if proposal["format"] not in ("recode-edit-proposal@v3", "recode-edit-proposal@v4", "recode-edit-proposal@v5") else {
            field:usage[field] for field in USAGE_FIELDS
        },
        "source_check":checked_source,
        "source_modes":checked_modes,
        "snapshot":{field:snapshot[field] for field in (
            "files_copied", "omitted_by_policy", "unsupported", "excluded_entries", "depth_limited"
        )},
    }


def display_pages(text):
    """Split terminal-safe text into bounded pages without losing a UTF-8 character."""
    raw = safe_display(text).encode("utf-8")
    pages = []
    start = 0
    while start < len(raw):
        end = min(start + MAX_PROPOSAL_PREVIEW_BYTES, len(raw))
        while end < len(raw) and raw[end] & 0xC0 == 0x80:
            end -= 1
        pages.append(raw[start:end].decode("utf-8"))
        start = end
    return pages or [""]


def parse_edit_batch(event):
    message = event.get("message")
    blocks = message.get("content") if isinstance(message, dict) else None
    if not isinstance(blocks, list) or len(blocks) != 1 or not isinstance(blocks[0], dict):
        raise ClientError("The session returned an invalid editable helper batch.")
    block = blocks[0]
    if block.get("type") != "tool_result" or not isinstance(block.get("is_error"), bool):
        raise ClientError("The session returned an invalid editable helper batch.")
    if block["is_error"]:
        return None
    content = block.get("content")
    if not bounded_string(content, MAX_PROPOSAL_BATCH_BYTES):
        raise ClientError("The editable helper batch is invalid or too large.")
    try:
        batch = json.loads(content, object_pairs_hook=unique_object, parse_constant=invalid_number)
    except (ValueError, RecursionError, InvalidStream) as exc:
        raise ClientError("The editable helper batch is invalid JSON.") from exc
    if (
        not isinstance(batch, dict) or batch.get("format") not in (
            "recode-edit-batch@v1", "recode-edit-batch@v2", "recode-edit-batch@v3", "recode-edit-batch@v4", "recode-edit-batch@v5"
        )
        or batch.get("reports_untrusted") is not True
        or batch.get("helper_applied_to_source") is not False
        or batch.get("same_starting_snapshot") is not True
        or not isinstance(batch.get("results"), list) or not 2 <= len(batch["results"]) <= 3
    ):
        raise ClientError("The editable helper batch has an unsupported format.")
    items = []
    seen = set()
    for item in batch["results"]:
        if not isinstance(item, dict):
            raise ClientError("The editable helper batch has an invalid proposal.")
        identifier = item.get("id")
        proposal = item.get("proposal")
        if (
            not isinstance(identifier, str) or not identifier.isascii()
            or not 1 <= len(identifier) <= 64
            or not all(char.isalnum() or char in "_-" for char in identifier)
            or identifier in seen or not isinstance(proposal, dict)
        ):
            raise ClientError("The editable helper batch has an invalid proposal.")
        seen.add(identifier)
        wrapped = {"message":{"content":[{"type":"tool_result", "is_error":False,
                                            "content":json.dumps(proposal)}]}}
        items.append((identifier, parse_edit_proposal(wrapped)))
    if batch["format"] == "recode-edit-batch@v1":
        return items, None
    overlap = batch.get("overlap")
    if not isinstance(overlap, dict):
        raise ClientError("The editable helper batch has an invalid overlap report.")
    count = overlap.get("path_count")
    omitted = overlap.get("paths_omitted")
    paths = overlap.get("paths")
    if (
        overlap.get("exact_paths_only") is not True
        or not nonnegative_integer(count) or count > 300
        or not nonnegative_integer(omitted)
        or not isinstance(paths, list) or len(paths) > 64 or count != len(paths) + omitted
    ):
        raise ClientError("The editable helper batch has an invalid overlap report.")
    if batch["format"] in ("recode-edit-batch@v3", "recode-edit-batch@v4", "recode-edit-batch@v5") and (
        overlap.get("content_comparison") != "final_copy_bytes"
        or overlap.get("comparison_authenticated") is not False
        or not nonnegative_integer(overlap.get("comparison_read_limit_bytes"))
        or not nonnegative_integer(overlap.get("comparison_time_limit_seconds"))
        or overlap.get("comparison_read_limit_bytes") != 8 * 1024 * 1024
        or overlap.get("comparison_time_limit_seconds") != 5
    ):
        raise ClientError("The editable helper batch has an invalid content comparison.")
    checked = []
    seen_paths = set()
    for entry in paths:
        if not isinstance(entry, dict):
            raise ClientError("The editable helper batch has an invalid overlap report.")
        path = entry.get("path")
        helpers = entry.get("helpers")
        if (
            not bounded_string(path, 1024) or not path
            or any(unicodedata.category(char) == "Cc" for char in path)
            or path in seen_paths or not isinstance(helpers, list) or not 2 <= len(helpers) <= len(items)
            or not all(isinstance(helper, str) and helper in seen for helper in helpers)
            or len(set(helpers)) != len(helpers)
        ):
            raise ClientError("The editable helper batch has an invalid overlap report.")
        seen_paths.add(path)
        if batch["format"] in ("recode-edit-batch@v3", "recode-edit-batch@v4", "recode-edit-batch@v5"):
            comparison = entry.get("content_comparison")
            reason = entry.get("unknown_reason")
            if (
                comparison not in ("identical", "different", "unknown")
                or "unknown_reason" not in entry
                or (comparison == "unknown" and reason not in ("byte_limit", "time_limit", "unavailable"))
                or (comparison != "unknown" and reason is not None)
            ):
                raise ClientError("The editable helper batch has an invalid content comparison.")
        else:
            comparison, reason = "unknown", "not_reported"
        checked.append((path, list(helpers), comparison, reason))
    return items, {"path_count":count, "paths_omitted":omitted, "paths":checked}


def show_help():
    print("Type a message to queue it. Commands: /steer TEXT, /queue TEXT, /unsend N,", flush=True)
    print("/answer N, /answer TEXT (when offered), /dismiss, /cut, /finish, /quit, /help.", flush=True)
    print("/proposal shows the latest editable helper report; /proposal help lists review commands.", flush=True)


class TrackedWriter(InputWriter):
    def __init__(self, stream):
        super().__init__(stream)
        self.lines = 0

    def send(self, item):
        super().send(item)
        self.lines += 1
        return self.lines


class Console:
    def __init__(self, writer):
        self.writer = writer
        self.initialized = False
        self.session = None
        self.question = None
        self.answer_sent = False
        self.answer_line = None
        self.finishing = False
        self.finish_line = None
        self.quitting = False
        self.quit_line = None
        self.input_closed = False
        self.events = 0
        self.proposal = None
        self.parallel_proposals = None
        self.parallel_overlaps = None
        self.selected_proposal = None

    def handle_input(self, line):
        text = line.strip()
        if not text:
            return
        command, _, argument = text.partition(" ")
        argument = argument.strip()
        if command == "/help" and not argument:
            show_help()
        elif command == "/proposal":
            self.review_proposal(argument)
        elif command == "/cut" and not argument:
            self.writer.send({"type": "cut"})
        elif command == "/finish" and not argument:
            if not self.finishing:
                self.finish_line = self.writer.send({"type": "shutdown_after_turn"})
                self.finishing = True
                print("[Finish requested; queued messages may be discarded once accepted.]", flush=True)
        elif command == "/quit" and not argument:
            if not self.quitting:
                self.quit_line = self.writer.send({"type": "shutdown"})
                self.quitting = True
        elif command == "/unsend":
            if self.finishing:
                print("[Shutdown requested; no queued messages can be removed.]", flush=True)
            elif (
                not argument.isascii() or not argument.isdigit()
                or len(argument) > 10 or int(argument) > 2**32 - 1
            ):
                print("[Use /unsend with a zero-based queue index.]", flush=True)
            else:
                self.writer.send({"type": "unsend", "index": int(argument)})
        elif command == "/dismiss" and not argument:
            self.answer(None)
        elif command == "/answer":
            self.answer(argument)
        elif command in ("/steer", "/queue"):
            self.send_message(argument, "punch_in" if command == "/steer" else "line_up")
        elif command.startswith("/"):
            print("[Unknown command; use /help.]", flush=True)
        else:
            self.send_message(text, "line_up")

    def review_proposal(self, argument):
        parts = argument.split()
        if parts == ["help"]:
            print("[Use /proposal, /proposal paths, /proposal source, /proposal diff [PAGE],", flush=True)
            print(" /proposal summary [PAGE], /proposal list, /proposal compare, /proposal overlaps,", flush=True)
            print(" /proposal select N, or /proposal clear.]", flush=True)
            return
        if parts == ["clear"]:
            self.proposal = None
            self.parallel_proposals = None
            self.parallel_overlaps = None
            self.selected_proposal = None
            print("[Last proposal cleared from console memory.]", flush=True)
            return
        if parts == ["overlaps"]:
            if self.parallel_proposals is None:
                print("[No parallel editable proposal batch is available.]", flush=True)
            elif self.parallel_overlaps is None:
                print("[This batch did not report exact-path overlaps; the result is unknown.]", flush=True)
            else:
                overlap = self.parallel_overlaps
                print(f"[Exact paths touched by multiple helpers: {overlap['path_count']}; other paths may still interact.]", flush=True)
                for path, helpers, comparison, reason in overlap["paths"]:
                    reason_text = {"byte_limit":"read limit reached", "time_limit":"time limit reached",
                                   "unavailable":"file unavailable", "not_reported":"not reported by older batch"}.get(reason)
                    detail = f"; {reason_text}" if reason_text else ""
                    print(f"  {safe_display(path)}: {', '.join(safe_display(helper) for helper in helpers)} "
                          f"(copy contents: {comparison}{detail})", flush=True)
                print(f"[Additional overlapping paths omitted: {overlap['paths_omitted']}.]", flush=True)
            return
        if parts == ["list"]:
            if self.parallel_proposals is None:
                print("[No parallel editable proposal batch is available.]", flush=True)
            else:
                print("[Separate proposals from the latest batch:]", flush=True)
                for index, (identifier, _) in enumerate(self.parallel_proposals, 1):
                    selected = " (selected)" if index == self.selected_proposal else ""
                    print(f"  {index}. {safe_display(identifier)}{selected}", flush=True)
            return
        if parts == ["compare"]:
            self.compare_proposals()
            return
        if parts and parts[0] == "select":
            if self.parallel_proposals is None:
                print("[No parallel editable proposal batch is available.]", flush=True)
                return
            if (len(parts) != 2 or not parts[1].isascii() or not parts[1].isdigit()
                or len(parts[1]) > 9 or not 1 <= int(parts[1]) <= len(self.parallel_proposals)):
                print(f"[Choose a proposal from 1 to {len(self.parallel_proposals)}.]", flush=True)
                return
            self.selected_proposal = int(parts[1])
            identifier, self.proposal = self.parallel_proposals[self.selected_proposal - 1]
            print(f"[Selected proposal {self.selected_proposal}: {safe_display(identifier)}.]", flush=True)
            self.show_source_overview(self.proposal)
            self.review_proposal("diff 1")
            return
        proposal = self.proposal
        if proposal is None:
            print("[No editable helper proposal is available in this console.]", flush=True)
            return
        if not parts:
            snapshot = proposal["snapshot"]
            if self.parallel_proposals is not None:
                identifier = self.parallel_proposals[self.selected_proposal - 1][0]
                print(f"[Selected proposal {self.selected_proposal}/{len(self.parallel_proposals)}: {safe_display(identifier)}.]", flush=True)
            requests = proposal["model_requests"]
            completed = "unknown" if requests is None else str(requests["completed"])
            print(f"[Last proposal: {proposal['changed_path_count']} changed file(s); "
                  f"{proposal['tool_errors']} tool error(s); {proposal['write_attempts']} write attempt(s); "
                  f"{completed} completed helper model request(s).]", flush=True)
            usage = proposal["model_usage"]
            def shown(field):
                value = None if usage is None else usage[field]
                return "unknown" if value is None else str(value)
            print(f"[Provider-reported helper tokens: fresh input {shown('input_tokens')}, output {shown('output_tokens')}, "
                  f"cache read {shown('cache_read_tokens')}, cache write {shown('cache_write_tokens')}, "
                  f"reasoning {shown('reasoning_tokens')}; actual cost unknown.]", flush=True)
            print(f"[Snapshot: {snapshot['files_copied']} copied; {snapshot['omitted_by_policy']} "
                  f"protected or secret, {snapshot['unsupported']} unsupported, "
                  f"{snapshot['excluded_entries']} excluded; depth limited: {snapshot['depth_limited']}.]", flush=True)
            print("[Untrusted report; no tests ran. Source may have changed since the copy was made.]", flush=True)
            self.show_source_overview(proposal)
            print("[Use /proposal paths, /proposal source, /proposal diff [PAGE], or /proposal summary [PAGE].]", flush=True)
        elif parts == ["paths"]:
            print("[Changed paths in the bounded report:]", flush=True)
            for path in proposal["changed_paths"]:
                print(f"  {safe_display(path)}", flush=True)
            print(f"[Additional paths omitted: {proposal['paths_omitted']}.]", flush=True)
        elif parts == ["source"]:
            checks = proposal["source_check"]
            if checks is None:
                print("[This proposal did not report source comparisons; the result is unknown.]", flush=True)
            else:
                print("[Listed paths compared with the starting snapshot and source at comparison time:]", flush=True)
                for index, (path, (state, reason)) in enumerate(zip(proposal["changed_paths"], checks)):
                    reason_text = {"byte_limit":"read limit reached", "time_limit":"time limit reached",
                                   "unavailable":"file unavailable"}.get(reason)
                    detail = f"; {reason_text}" if reason_text else ""
                    modes = proposal["source_modes"]
                    if modes is None:
                        mode_detail = "; permission bits unknown (not reported)"
                    else:
                        mode, mode_reason = modes[index]
                        mode_text = {"time_limit":"time limit reached", "unavailable":"file unavailable",
                                     "unsupported":"platform unsupported"}.get(mode_reason)
                        mode_detail = f"; permission bits {mode}" + (f" ({mode_text})" if mode_text else "")
                    print(f"  {safe_display(path)}: {state}{detail}{mode_detail}", flush=True)
                print(f"[Changed paths not listed or compared: {proposal['paths_omitted']}. "
                      "The comparison is not atomic; source may have changed since.]", flush=True)
        elif parts[0] in ("diff", "summary") and len(parts) <= 2:
            page_arg = parts[1] if len(parts) == 2 else "1"
            if not page_arg.isascii() or not page_arg.isdigit() or len(page_arg) > 9:
                print("[Use a one-based page number.]", flush=True)
                return
            page = int(page_arg)
            section = parts[0]
            pages = display_pages(proposal[section])
            if not 1 <= page <= len(pages):
                print(f"[Choose a page from 1 to {len(pages)}.]", flush=True)
                return
            print(f"[Untrusted proposal {section}, page {page}/{len(pages)}:]", flush=True)
            if pages[page - 1]:
                print(pages[page - 1], flush=True)
            if section == "diff" and proposal["diff_truncated"]:
                print("[The helper's diff was truncated; omitted content is not retained.]", flush=True)
            if section == "diff" and proposal["diff_redacted"]:
                print("[Credential-like text was redacted from the diff.]", flush=True)
            if section == "summary" and proposal["summary_omitted_bytes"]:
                print(f"[Summary omitted {proposal['summary_omitted_bytes']} bytes.]", flush=True)
        else:
            print("[Use /proposal help for review commands.]", flush=True)

    def show_source_overview(self, proposal):
        checks = proposal["source_check"]
        if checks is None:
            print("[Source comparison was not reported; the result is unknown.]", flush=True)
            return
        counts = {"identical": 0, "different": 0, "unknown": 0}
        for state, _ in checks:
            counts[state] += 1
        print(f"[Listed source paths: identical {counts['identical']}, different {counts['different']}, "
              f"unknown {counts['unknown']}; {proposal['paths_omitted']} path(s) not compared. "
              "Comparison is not atomic.]", flush=True)
        self.show_mode_overview(proposal)

    def show_mode_overview(self, proposal, prefix=""):
        modes = proposal["source_modes"]
        if modes is None:
            print(f"{prefix}[Permission-bit comparison was not reported; the result is unknown.]", flush=True)
            return
        counts = {"identical":0, "different":0, "not_applicable":0, "unknown":0}
        for state, _ in modes:
            counts[state] += 1
        print(f"{prefix}[Source permission bits: identical {counts['identical']}, different {counts['different']}, "
              f"not applicable {counts['not_applicable']}, unknown {counts['unknown']}; "
              "compared separately.]", flush=True)

    def compare_proposals(self):
        if self.parallel_proposals is None:
            print("[No parallel editable proposal batch is available.]", flush=True)
            return
        print("[Parallel proposal comparison; reports are untrusted:]", flush=True)
        for index, (identifier, proposal) in enumerate(self.parallel_proposals, 1):
            selected = " (selected)" if index == self.selected_proposal else ""
            print(f"  {index}. {safe_display(identifier)}{selected}: "
                  f"{proposal['changed_path_count']} changed path(s), "
                  f"{proposal['paths_omitted']} omitted from the path list, "
                  f"{proposal['write_attempts']} write attempt(s), "
                  f"{proposal['tool_errors']} tool error(s).", flush=True)
            truncated = "truncated" if proposal["diff_truncated"] else "not marked truncated"
            redacted = "redacted" if proposal["diff_redacted"] else "not marked redacted"
            print(f"    Diff: {truncated}, {redacted}; "
                  f"summary omitted {proposal['summary_omitted_bytes']} byte(s).", flush=True)
            requests = proposal["model_requests"]
            completed = "unknown" if requests is None else requests["completed"]
            usage = proposal["model_usage"]
            def shown(field):
                value = None if usage is None else usage[field]
                return "unknown" if value is None else str(value)
            print(f"    Completed requests: {completed}; fresh input tokens: {shown('input_tokens')}; "
                  f"output tokens: {shown('output_tokens')}.", flush=True)
            source = proposal["source_check"]
            if source is None:
                print("    Source comparison: unknown (not reported by this proposal).", flush=True)
            else:
                counts = {"identical": 0, "different": 0, "unknown": 0}
                for state, _ in source:
                    counts[state] += 1
                print(f"    Listed source paths: identical {counts['identical']}, "
                      f"different {counts['different']}, unknown {counts['unknown']}.", flush=True)
            self.show_mode_overview(proposal, "    ")
            if self.parallel_overlaps is None:
                print("    Overlaps: unknown (not reported by this batch).", flush=True)
            else:
                counts = {"identical": 0, "different": 0, "unknown": 0}
                for _, helpers, comparison, _ in self.parallel_overlaps["paths"]:
                    if identifier in helpers:
                        counts[comparison] += 1
                print(f"    Listed overlaps: identical {counts['identical']}, "
                      f"different {counts['different']}, unknown {counts['unknown']}.", flush=True)
        if self.parallel_overlaps is not None:
            omitted = self.parallel_overlaps["paths_omitted"]
            print(f"[Overlap counts cover listed exact paths only; {omitted} overlapping path(s) omitted.]", flush=True)
        print("[Matching or separate paths do not prove edits can be merged safely. "
              "No helper tests ran; source may have changed and actual cost is unknown.]", flush=True)

    def send_message(self, text, delivery):
        if self.finishing:
            print("[Shutdown requested; new messages are not accepted.]", flush=True)
        elif not safe_text(text):
            print("[Use a short, nonempty line without control characters.]", flush=True)
        else:
            self.writer.send({"type": "user", "delivery": delivery, "message": {"content": text}})

    def answer(self, value):
        if self.question is None or self.answer_sent:
            print("[There is no unanswered question.]", flush=True)
            return
        question_id, kind, options, allow_other = self.question
        if value is None:
            self.answer_line = self.writer.send({"type": "answer", "id": question_id, "dismissed": True})
        else:
            if value.isascii() and value.isdigit():
                number = int(value) if len(value) <= 9 else 0
                if not 1 <= number <= len(options):
                    print("[Choose one of the displayed numbers.]", flush=True)
                    return
                value = options[number - 1]
            elif kind != "choice" or not allow_other:
                print("[Choose one of the displayed numbers.]", flush=True)
                return
            if not safe_answer(value):
                print("[Use a short, nonempty answer without control characters.]", flush=True)
                return
            self.answer_line = self.writer.send({"type": "answer", "id": question_id, "value": value})
        self.answer_sent = True

    def handle_event(self, event):
        self.events += 1
        if self.events > MAX_EVENTS:
            raise ClientError("The session exceeded the example's event limit.")
        kind = event["type"]
        subtype = event.get("subtype")
        if not self.initialized:
            session = event.get("session_id")
            if (
                kind != "system" or subtype != "init" or event.get("protocol") != "recode-line@v1"
                or "session_id" not in event or (session is not None and not isinstance(session, str))
            ):
                raise ClientError("The session did not start with a supported init.")
            self.initialized = True
            self.session = session
            print("[Session started.]", flush=True)
            show_help()
            return None
        if "session_id" not in event or event["session_id"] != self.session:
            raise ClientError("The session ID changed or was missing.")
        if event.get("parent_tool_use_id") is not None:
            raise ClientError("Nested agent streams are not supported by this example.")
        if kind == "system" and subtype == "init":
            raise ClientError("The session returned a second init.")
        if kind == "system" and subtype == "ask":
            question_id = event.get("id")
            if self.question is not None or not isinstance(question_id, str) or not question_id:
                raise ClientError("The session returned an invalid question ID.")
            try:
                if len(question_id.encode("utf-8")) > 256:
                    raise ClientError("The session returned an invalid question ID.")
            except UnicodeEncodeError as exc:
                raise ClientError("The session returned an invalid question ID.") from exc
            qkind, title, detail, options, allow_other = question_details(event.get("question"))
            self.question = (question_id, qkind, options, allow_other)
            self.answer_sent = False
            print(f"\n[{safe_display(qkind)}] {safe_display(title)}", flush=True)
            if detail:
                print(safe_display(detail), flush=True)
            for index, option in enumerate(options, 1):
                print(f"  {index}. {safe_display(option)}", flush=True)
            if qkind == "choice" and allow_other:
                print("Use /answer N or /answer TEXT; /dismiss declines.", flush=True)
            else:
                print("Use /answer N; /dismiss declines.", flush=True)
        elif kind == "system" and subtype == "ask_closed":
            if self.question is None or event.get("id") != self.question[0]:
                raise ClientError("The session closed an unknown question.")
            self.question = None
            self.answer_sent = False
            self.answer_line = None
            print("[Question closed.]", flush=True)
        elif kind == "system" and subtype == "idle":
            if self.question is not None:
                raise ClientError("The session became idle while a question was open.")
            print("[Idle; enter a message or /finish.]", flush=True)
        elif kind == "system" and subtype == "notice":
            text = event.get("text")
            if not isinstance(text, str):
                raise ClientError("The session returned an invalid notice.")
            print(f"[{safe_display(text)}]", flush=True)
        elif kind == "system" and subtype == "pending":
            count = event.get("count")
            if isinstance(count, bool) or not isinstance(count, int) or count < 0:
                raise ClientError("The session returned an invalid queue count.")
            print(f"[Queued: {count}]", flush=True)
        elif kind == "system" and subtype == "input_error":
            code = event.get("error_code")
            line = event.get("line")
            if not isinstance(code, str) or (
                line is not None and (isinstance(line, bool) or not isinstance(line, int) or line < 1)
            ):
                raise ClientError("The session returned an invalid input error.")
            if line is None and (self.answer_sent or self.finishing or self.quitting):
                raise ClientError("The session rejected an input without identifying it.")
            if self.answer_sent and line == self.answer_line:
                self.answer_sent = False
                self.answer_line = None
                print("[Answer rejected; try again or use /dismiss.]", flush=True)
            if self.finishing and line == self.finish_line:
                self.finishing = False
                self.finish_line = None
                print("[Finish request rejected.]", flush=True)
            if self.quitting and line == self.quit_line:
                self.quitting = False
                self.quit_line = None
                print("[Idle shutdown request rejected.]", flush=True)
            print(f"[Input rejected: {safe_display(code)}]", flush=True)
        elif kind == "assistant":
            show_assistant(event)
            sys.stdout.flush()
        elif kind == "user" and isinstance(event.get("tool"), dict):
            tool = event["tool"]
            if tool.get("name") == "delegate_edit":
                self.proposal = None
                self.parallel_proposals = None
                self.parallel_overlaps = None
                self.selected_proposal = None
                self.proposal = parse_edit_proposal(event)
                if self.proposal is None:
                    print("[Editable helper failed; no proposal was returned.]", flush=True)
                else:
                    print(f"[Editable helper proposed {self.proposal['changed_path_count']} file(s); "
                          f"tool errors: {self.proposal['tool_errors']}. Source was not changed by the helper.]", flush=True)
                    self.show_source_overview(self.proposal)
                    print("[The bounded diff is a reading aid, not a directly applicable patch.]", flush=True)
                    self.review_proposal("diff 1")
                    print("[Use /proposal to review the last bounded report.]", flush=True)
            elif tool.get("name") == "delegate_edits":
                self.proposal = None
                self.parallel_proposals = None
                self.parallel_overlaps = None
                self.selected_proposal = None
                parsed = parse_edit_batch(event)
                if parsed is None:
                    print("[Parallel editable helpers failed; no proposals were returned.]", flush=True)
                else:
                    self.parallel_proposals, self.parallel_overlaps = parsed
                    print(f"[Parallel editable helpers returned {len(self.parallel_proposals)} separate proposals; review conflicts.]", flush=True)
                    if self.parallel_overlaps is None:
                        print("[Exact-path overlaps were not reported; the result is unknown.]", flush=True)
                    else:
                        print(f"[Exact paths touched by multiple helpers: {self.parallel_overlaps['path_count']}; other paths may still interact.]", flush=True)
                    print("[Use /proposal compare, /proposal overlaps, or /proposal select N to review them.]", flush=True)
                    self.review_proposal("select 1")
            elif isinstance(tool.get("name"), str):
                print(f"[Tool finished: {safe_display(tool['name'])}]", flush=True)
        elif kind == "result":
            requests = event.get("num_turns")
            if (
                self.question is not None or not isinstance(event.get("is_error"), bool)
                or not isinstance(subtype, str) or isinstance(requests, bool)
                or not isinstance(requests, int) or requests < 0
                or ((subtype == "success") == event["is_error"])
            ):
                raise ClientError("The session returned an invalid result.")
            if not event["is_error"] and not (self.finishing or self.quitting or self.input_closed):
                raise ClientError("The session finished without a shutdown request or input EOF.")
            return not event["is_error"]
        return None


def process_lines(buffer, limit, callback):
    while True:
        end = buffer.find(b"\n")
        if end < 0:
            if len(buffer) > limit:
                raise ClientError("A session or console input line is too long.")
            return None
        if end > limit:
            raise ClientError("A session or console input line is too long.")
        line = bytes(buffer[:end])
        del buffer[: end + 1]
        result = callback(line)
        if result is not None:
            return result


def run_console(args):
    if os.name != "posix":
        raise ClientError("This example needs a Unix terminal.")
    executable = args.recode
    if os.sep in executable:
        executable = str(Path(executable).expanduser().resolve())
    command = [
        executable, "--no-save", "--gate", "ask", "--live-input", "--stream-json",
        "--provider", args.provider,
    ]
    if args.mock:
        command += ["--mock", str(Path(args.mock).expanduser().resolve())]
    else:
        command += ["--model", args.model]
    if args.delegate_edit:
        command.append("--delegate-edit")
    if args.delegate_edit_parallel:
        command.append("--delegate-edit-parallel")
    if args.max_requests is not None:
        command += ["--max-requests", str(args.max_requests)]
    selector_type = getattr(selectors, "PollSelector", selectors.SelectSelector)
    selector = selector_type()
    try:
        process = subprocess.Popen(command, cwd=args.project, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    except (OSError, ValueError) as exc:
        selector.close()
        raise ClientError("Could not start Recode in the selected project.") from exc
    writer = TrackedWriter(process.stdin)
    console = Console(writer)
    result_seen = False
    stdout_buffer = bytearray()
    input_buffer = bytearray()
    try:
        writer.send({"type": "user", "message": {"content": args.prompt}})
        selector.register(process.stdout, selectors.EVENT_READ, "agent")
        selector.register(sys.stdin, selectors.EVENT_READ, "input")
        while True:
            for key, _ in selector.select():
                chunk = os.read(key.fileobj.fileno(), READ_BYTES)
                if key.data == "agent":
                    if not chunk:
                        raise ClientError("The session ended before its result.")
                    stdout_buffer.extend(chunk)
                    result = process_lines(
                        stdout_buffer, MAX_LINE_BYTES,
                        lambda line: console.handle_event(parse_event(line)),
                    )
                    if result is not None:
                        if stdout_buffer:
                            raise ClientError("The session wrote output after its result.")
                        try:
                            code = process.wait(timeout=3)
                        except subprocess.TimeoutExpired as exc:
                            raise ClientError("The session did not exit after its result.") from exc
                        os.set_blocking(process.stdout.fileno(), False)
                        try:
                            extra = os.read(process.stdout.fileno(), READ_BYTES)
                        except BlockingIOError:
                            extra = b""
                        if extra:
                            raise ClientError("The session wrote output after its result.")
                        result_seen = True
                        if not result or code != 0:
                            raise ClientError("The session did not finish successfully.")
                        return
                elif not chunk:
                    selector.unregister(sys.stdin)
                    if input_buffer:
                        try:
                            console.handle_input(input_buffer.decode("utf-8"))
                        except UnicodeDecodeError as exc:
                            raise ClientError("Console input must be UTF-8.") from exc
                        input_buffer.clear()
                    console.input_closed = True
                    process.stdin.close()
                else:
                    input_buffer.extend(chunk)
                    def handle_line(line):
                        try:
                            console.handle_input(line.decode("utf-8"))
                        except UnicodeDecodeError as exc:
                            raise ClientError("Console input must be UTF-8.") from exc
                    process_lines(input_buffer, MAX_COMMAND_BYTES, handle_line)
    finally:
        selector.close()
        if process.poll() is None:
            if not result_seen and not process.stdin.closed:
                try:
                    writer.send({"type": "cut"})
                except ClientError:
                    pass
            try:
                if not process.stdin.closed:
                    process.stdin.close()
                process.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                if process.poll() is None:
                    try:
                        process.terminate()
                        process.wait(timeout=2)
                    except ProcessLookupError:
                        process.wait()
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
        if not process.stdin.closed:
            try:
                process.stdin.close()
            except OSError:
                pass
        process.stdout.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prompt", help="Initial request for the agent")
    parser.add_argument("--recode", default="recode", help="Path to the recode executable")
    parser.add_argument("--project", default=str(Path.cwd()), help="Project directory")
    parser.add_argument(
        "--provider", choices=("anthropic", "openai"), default="anthropic",
        help="Provider for a real model",
    )
    parser.add_argument("--delegate-edit", action="store_true", help="Allow editable-copy proposals")
    parser.add_argument("--delegate-edit-parallel", action="store_true", help="Allow parallel editable-copy proposals")
    parser.add_argument("--max-requests", type=int, help="Maximum model requests for this session")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--model", help="Configured model ID for the selected provider")
    source.add_argument("--mock", help="Path to an offline recode-mock@v1 script")
    args = parser.parse_args()
    if (
        not safe_text(args.prompt)
        or (args.mock is not None and not args.mock)
        or (args.model is not None and not args.model)
        or (args.delegate_edit and args.max_requests is None)
        or (args.delegate_edit_parallel and not args.delegate_edit)
        or (args.max_requests is not None and not 1 <= args.max_requests <= 2**32 - 1)
    ):
        parser.error("use a valid prompt and model or mock; editable helpers require a positive request limit; parallel helpers also require --delegate-edit")
    try:
        run_console(args)
        return 0
    except KeyboardInterrupt:
        print("Interrupted. Review any changes before continuing.", file=sys.stderr)
        return 130
    except ClientError as exc:
        print(f"{safe_display(str(exc))} Review any changes before continuing.", file=sys.stderr)
        return 1
    except UnicodeError:
        print("The session returned invalid text. Review any changes before continuing.", file=sys.stderr)
        return 1
    except (OSError, ValueError):
        print(
            "The session could not read or write its streams. Review any changes before continuing.",
            file=sys.stderr,
        )
        return 1


if __name__ == "__main__":
    sys.exit(main())
