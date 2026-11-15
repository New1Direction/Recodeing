#!/usr/bin/env python3
"""Run one interactive Recode live session using only the Python standard library.

This is an example client, not a sandbox or an authenticated remote-control service.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import unicodedata

from consume_recode_json import MAX_LINE_BYTES, InvalidStream, invalid_number, unique_object

MAX_INPUT_BYTES = 256 * 1024
MAX_EVENTS = 10_000
MAX_ANSWER_BYTES = 2048


class ClientError(Exception):
    pass


def safe_display(text):
    """Make control and direction characters visible without applying them to a terminal."""
    shown = []
    for char in text:
        if char not in "\n\t" and unicodedata.category(char)[0] == "C":
            code = ord(char)
            shown.append(f"\\u{code:04x}" if code <= 0xFFFF else f"\\U{code:08x}")
        elif char in "\u2028\u2029":
            shown.append(f"\\u{ord(char):04x}")
        else:
            shown.append(char)
    return "".join(shown)


def safe_answer(text):
    try:
        size = len(text.encode("utf-8"))
    except UnicodeEncodeError:
        return False
    return bool(text) and size <= MAX_ANSWER_BYTES and all(
        unicodedata.category(char)[0] != "C" and char not in "\u2028\u2029" for char in text
    )


def read_event(stream):
    raw = stream.readline(MAX_LINE_BYTES + 2)
    if not raw:
        raise ClientError("The session ended before its result.")
    if len(raw) > MAX_LINE_BYTES + 1 or not raw.endswith(b"\n"):
        raise ClientError("The session returned an oversized or incomplete line.")
    try:
        item = json.loads(raw, object_pairs_hook=unique_object, parse_constant=invalid_number)
    except (UnicodeDecodeError, ValueError, RecursionError, InvalidStream) as exc:
        raise ClientError("The session returned invalid JSON.") from exc
    if not isinstance(item, dict) or not isinstance(item.get("type"), str):
        raise ClientError("The session returned an invalid message.")
    return item


class InputWriter:
    def __init__(self, stream):
        self.stream = stream
        self.sent = 0

    def send(self, item):
        try:
            raw = (json.dumps(item, ensure_ascii=True, separators=(",", ":")) + "\n").encode("utf-8")
        except (UnicodeEncodeError, ValueError) as exc:
            raise ClientError("Input could not be encoded.") from exc
        if len(raw) > MAX_INPUT_BYTES - self.sent:
            raise ClientError("The live session input limit was reached.")
        try:
            self.stream.write(raw)
            self.stream.flush()
        except OSError as exc:
            raise ClientError("The session stopped accepting input.") from exc
        self.sent += len(raw)


def answer_question(question, question_id):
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

    print(f"\n[{safe_display(kind)}] {safe_display(title)}")
    if detail:
        print(safe_display(detail))
    for index, option in enumerate(options, 1):
        print(f"  {index}. {safe_display(option)}")
    while True:
        label = "Choose a number"
        if kind == "choice" and allow_other:
            label += " or type another answer"
        print(f"{label} (blank dismisses): ", end="", flush=True)
        line = sys.stdin.readline(MAX_ANSWER_BYTES + 2)
        if not line or not line.strip():
            return {"type": "answer", "id": question_id, "dismissed": True}
        if len(line) > MAX_ANSWER_BYTES and not line.endswith("\n"):
            while line and not line.endswith("\n"):
                line = sys.stdin.readline(MAX_ANSWER_BYTES + 2)
            print("Use a short single-line answer without control characters.")
            continue
        value = line.strip()
        if value.isascii() and value.isdigit():
            number = int(value)
            if 1 <= number <= len(options):
                value = options[number - 1]
            else:
                print("Choose one of the displayed numbers.")
                continue
        elif kind != "choice" or not allow_other:
            print("Choose one of the displayed numbers.")
            continue
        if not safe_answer(value):
            print("Use a short single-line answer without control characters.")
            continue
        return {"type": "answer", "id": question_id, "value": value}


def show_assistant(item):
    message = item.get("message")
    if not isinstance(message, dict) or not isinstance(message.get("content"), list):
        raise ClientError("The session returned an invalid assistant message.")
    for block in message["content"]:
        if not isinstance(block, dict):
            raise ClientError("The session returned an invalid content block.")
        if block.get("type") == "text" and isinstance(block.get("text"), str):
            print(safe_display(block["text"]))
        elif block.get("type") == "tool_use" and isinstance(block.get("name"), str):
            print(f"[Tool proposed: {safe_display(block['name'])}]")


def run_session(args):
    executable = args.recode
    if os.sep in executable:
        executable = str(Path(executable).expanduser().resolve())
    command = [executable, "--no-save", "--gate", "ask", "--live-input", "--stream-json"]
    if args.mock:
        command += ["--mock", str(Path(args.mock).expanduser().resolve())]
    else:
        command += ["--model", args.model]
    try:
        process = subprocess.Popen(
            command, cwd=args.project, stdin=subprocess.PIPE, stdout=subprocess.PIPE
        )
    except OSError as exc:
        raise ClientError("Could not start Recode in the selected project.") from exc
    writer = InputWriter(process.stdin)
    result_seen = False
    try:
        writer.send({"type": "user", "message": {"content": args.prompt}})
        first = read_event(process.stdout)
        if (
            first.get("type") != "system"
            or first.get("subtype") != "init"
            or first.get("protocol") != "recode-line@v1"
            or "session_id" not in first
            or (first["session_id"] is not None and not isinstance(first["session_id"], str))
        ):
            raise ClientError("The session did not start with a supported init.")
        session = first["session_id"]
        pending = None
        shutdown_sent = False
        for _ in range(MAX_EVENTS):
            item = read_event(process.stdout)
            if "session_id" not in item or item["session_id"] != session:
                raise ClientError("The session ID changed or was missing.")
            if item.get("parent_tool_use_id") is not None:
                raise ClientError("Nested agent streams are not supported by this example.")
            kind = item["type"]
            subtype = item.get("subtype")
            if kind == "system" and subtype == "init":
                raise ClientError("The session returned a second init.")
            if kind == "system" and subtype == "ask":
                question_id = item.get("id")
                if (
                    shutdown_sent
                    or pending is not None
                    or not isinstance(question_id, str)
                    or not question_id
                    or len(question_id.encode("utf-8")) > 256
                ):
                    raise ClientError("The session returned an invalid question ID.")
                pending = question_id
                writer.send(answer_question(item.get("question"), question_id))
            elif kind == "system" and subtype == "ask_closed":
                if pending is None or item.get("id") != pending:
                    raise ClientError("The session closed an unknown question.")
                pending = None
            elif kind == "system" and subtype == "idle":
                if pending is not None or shutdown_sent:
                    raise ClientError("The session became idle unexpectedly.")
                writer.send({"type": "shutdown"})
                shutdown_sent = True
            elif kind == "system" and subtype == "input_error":
                raise ClientError("The session rejected an input message.")
            elif kind == "system" and subtype == "notice" and isinstance(item.get("text"), str):
                print(f"[{safe_display(item['text'])}]")
            elif kind == "assistant":
                show_assistant(item)
            elif kind == "result":
                requests = item.get("num_turns")
                if (
                    pending is not None
                    or not isinstance(item.get("is_error"), bool)
                    or not isinstance(subtype, str)
                    or isinstance(requests, bool)
                    or not isinstance(requests, int)
                    or requests < 0
                ):
                    raise ClientError("The session returned an invalid result.")
                if (subtype == "success") == item["is_error"]:
                    raise ClientError("The session returned an inconsistent result.")
                if not item["is_error"] and not shutdown_sent:
                    raise ClientError("The session finished before the idle shutdown.")
                result_seen = True
                try:
                    exit_code = process.wait(timeout=3)
                except subprocess.TimeoutExpired as exc:
                    raise ClientError("The session did not exit after its result.") from exc
                if item["is_error"] or exit_code != 0:
                    raise ClientError("The session did not finish successfully.")
                return
        raise ClientError("The session exceeded the example's event limit.")
    finally:
        if process.poll() is None:
            if not result_seen:
                try:
                    writer.send({"type": "cut"})
                except ClientError:
                    pass
            try:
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
    parser.add_argument("prompt", help="One request for the agent")
    parser.add_argument("--recode", default="recode", help="Path to the recode executable")
    parser.add_argument("--project", default=str(Path.cwd()), help="Project directory")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--model", help="Configured Anthropic model ID")
    source.add_argument("--mock", help="Path to an offline recode-mock@v1 script")
    args = parser.parse_args()
    if (
        not args.prompt.strip()
        or (args.mock is not None and not args.mock)
        or (args.model is not None and not args.model)
    ):
        parser.error("the prompt and selected model or mock path must not be empty")
    try:
        run_session(args)
        return 0
    except ClientError as exc:
        print(f"{safe_display(str(exc))} Review any changes before continuing.", file=sys.stderr)
        return 1
    except UnicodeError:
        print("The session returned invalid text. Review any changes before continuing.", file=sys.stderr)
        return 1
    except OSError:
        print(
            "The session could not read or write its streams. Review any changes before continuing.",
            file=sys.stderr,
        )
        return 1
    except KeyboardInterrupt:
        print("Interrupted. Review any changes before continuing.", file=sys.stderr)
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
