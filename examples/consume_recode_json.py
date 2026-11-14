#!/usr/bin/env python3
"""Summarize one `recode --stream-json` run from stdin without echoing message text.

This small standard-library example is a single-run consumer, not a general protocol validator.
It rejects truncated output and tool results that cannot be matched to an assistant call.
"""

import json
import sys

MAX_LINE_BYTES = 1024 * 1024
MAX_PENDING_TOOLS = 10_000
RESULT_SUBTYPES = {
    "success", "error_during_execution", "error_max_turns", "error_cancelled",
    "error_max_tokens", "error_refusal", "error_configuration",
}


class InvalidStream(Exception):
    pass


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise InvalidStream("duplicate JSON key")
        result[key] = value
    return result


def invalid_number(_):
    raise InvalidStream("non-JSON number")


def consume(stream):
    started = False
    finished = None
    session = None
    pending = set()
    assistant_messages = 0
    tool_results = 0
    input_errors = 0
    count = 0
    while True:
        raw = stream.readline(MAX_LINE_BYTES + 2)
        if not raw:
            break
        count += 1
        if len(raw) > MAX_LINE_BYTES + 1 or not raw.endswith(b"\n"):
            raise InvalidStream(f"line {count} is too long or incomplete")
        try:
            item = json.loads(raw, object_pairs_hook=unique_object, parse_constant=invalid_number)
        except (UnicodeDecodeError, ValueError, RecursionError) as exc:
            raise InvalidStream(f"line {count} is not valid JSON") from exc
        if not isinstance(item, dict) or not isinstance(item.get("type"), str):
            raise InvalidStream(f"line {count} is not a message object")
        kind = item["type"]
        if not started:
            if (
                kind != "system"
                or item.get("subtype") != "init"
                or item.get("protocol") != "recode-line@v1"
            ):
                raise InvalidStream("first line is not a supported init")
            if "session_id" not in item:
                raise InvalidStream("missing session ID")
            session = item["session_id"]
            if session is not None and not isinstance(session, str):
                raise InvalidStream("invalid session ID")
            started = True
            continue
        if finished is not None:
            raise InvalidStream("data follows the result")
        if kind == "system" and item.get("subtype") == "init":
            raise InvalidStream("multiple sessions are outside this example's scope")
        if "session_id" not in item or item["session_id"] != session:
            raise InvalidStream(f"line {count} has an inconsistent session ID")
        if item.get("parent_tool_use_id") is not None:
            raise InvalidStream("nested agent streams are outside this example's scope")
        if kind == "system" and item.get("subtype") == "input_error":
            input_errors += 1
        elif kind in ("assistant", "user"):
            message = item.get("message")
            if not isinstance(message, dict) or not isinstance(message.get("content"), list):
                raise InvalidStream(f"line {count} has no message content")
            if kind == "assistant":
                assistant_messages += 1
            for block in message["content"]:
                if not isinstance(block, dict):
                    raise InvalidStream(f"line {count} has an invalid content block")
                block_type = block.get("type")
                if kind == "assistant" and block_type == "tool_use":
                    tool_id = block.get("id")
                    if not isinstance(tool_id, str) or not tool_id:
                        raise InvalidStream("invalid tool call ID")
                    try:
                        size = len(tool_id.encode("utf-8"))
                    except UnicodeEncodeError as exc:
                        raise InvalidStream("invalid tool call ID") from exc
                    if size > 256:
                        raise InvalidStream("invalid tool call ID")
                    if tool_id in pending or len(pending) >= MAX_PENDING_TOOLS:
                        raise InvalidStream("duplicate or too many pending tool calls")
                    pending.add(tool_id)
                elif kind == "user" and block_type == "tool_result":
                    tool_id = block.get("tool_use_id")
                    if not isinstance(tool_id, str) or tool_id not in pending:
                        raise InvalidStream("tool result has no matching call")
                    pending.remove(tool_id)
                    tool_results += 1
        elif kind == "result":
            subtype = item.get("subtype")
            is_error = item.get("is_error")
            requests = item.get("num_turns")
            if not isinstance(subtype, str) or not isinstance(is_error, bool):
                raise InvalidStream("invalid result status")
            if (subtype == "success") == is_error:
                raise InvalidStream("inconsistent result status")
            if isinstance(requests, bool) or not isinstance(requests, int) or requests < 0:
                raise InvalidStream("invalid request count")
            if not is_error and pending:
                raise InvalidStream("successful result has unfinished tool calls")
            finished = {
                "format": "recode-line-client-summary@v1",
                "subtype": subtype if subtype in RESULT_SUBTYPES else "other_error",
                "is_error": is_error,
                "model_requests": requests,
                "assistant_messages": assistant_messages,
                "tool_results": tool_results,
                "unfinished_tool_calls": len(pending),
                "input_errors": input_errors,
            }
    if not started or finished is None:
        raise InvalidStream("stream ended before its result")
    return finished


def main():
    try:
        summary = consume(sys.stdin.buffer)
    except (InvalidStream, OSError):
        print("Invalid or incomplete Recode JSON stream.", file=sys.stderr)
        return 2
    print(json.dumps(summary, separators=(",", ":")))
    if not summary["is_error"] and not summary["input_errors"]:
        return 0
    return 2 if summary["subtype"] == "error_configuration" else 1


if __name__ == "__main__":
    raise SystemExit(main())
