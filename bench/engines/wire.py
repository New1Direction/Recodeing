"""The scripted model, with a clock on every request.

`solo/tests/mock_model.py` is a model for tests. This adds what a measurement needs: when each request had
arrived whole, when each reply had left, and how much of that time was this server's own. A long reply is
made beforehand, and a request is not parsed unless a probe asks. Replies carry all the fields that the
real service sends (`encode`): the test model leaves most out, among them `output_index`, without which
`recode` takes two calls in one reply for one, and pieces that are a third as long are cheaper to read.

The time from the end of a reply to the arrival of the next request is the engine's: reading the reply,
running the tool, saving, building the next request and sending it. Nothing the engine reports about
itself is used for a timing.

# Limits

- The server runs in this Python process, on the same machine as the engines. Its share is equal for all
  of them and in every wall time. `server_cpu_ms` says how much it was; a crowd probe marks a figure
  that this server, and not the engine, may have decided.
- OpenAI's Responses format only, over plain HTTP. Another format or TLS could shift the numbers.
"""

from __future__ import annotations

import asyncio
import json
import sys
import time
import traceback
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "solo" / "bench"), str(ROOT / "solo" / "tests")]
from mock_model import Model, Say, call  # noqa: E402

__all__ = ["Exchange", "Say", "Script", "TimedModel", "call", "encode", "outputs"]

PATH = "/v1/responses"
# The whole of a request of several megabytes, so that reading it is not cut into thousands of steps.
READ_LIMIT = 32 << 20
_HEAD = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"
_RESULT = b'"function_call_output"'


@dataclass
class Exchange:
    """One request and its reply, by `time.perf_counter()`."""

    bytes: int
    arrived: float  # its head was there
    complete: float  # the whole of it was there
    first_sent: float = 0.0  # the first piece of text was handed to the system
    replied: float = 0.0  # so was the last byte


@dataclass
class Script:
    """What a model says in one conversation, step after step. Past the end it says it is done."""

    steps: list[Say] = field(default_factory=list)
    last: str = "done"

    def __call__(self, body: bytes, number: int) -> Say:
        return self.steps[number] if number < len(self.steps) else Say(self.last)


def outputs(body: bytes) -> int:
    """How many tool results a request carries, without parsing it. Files used here never hold the word."""
    return body.count(_RESULT)


def _items(say: Say) -> Iterator[dict]:
    if say.text:
        part = {"type": "output_text", "annotations": [], "logprobs": [], "text": say.text}
        yield {"id": "msg_0", "type": "message", "status": "completed", "content": [part], "role": "assistant"}
    for at, one in enumerate(say.calls):
        yield {"id": f"fc_{at}", "type": "function_call", "status": "completed", "arguments": json.dumps(one["args"]),
               "call_id": one["id"], "name": one["name"]}  # fmt: skip


def _stream(say: Say) -> Iterator[dict]:
    """The events of one reply, as the Responses API documents them."""
    response = {"id": "resp_0", "object": "response", "status": "in_progress", "model": "gpt-6-luna", "output": []}
    yield {"type": "response.created", "response": response}
    items = list(_items(say))
    for at, item in enumerate(items):
        where = {"item_id": item["id"], "output_index": at}
        if item["type"] == "message":
            part = item["content"][0]
            yield {"type": "response.output_item.added", "output_index": at, "item": {**item, "status": "in_progress", "content": []}}
            yield {"type": "response.content_part.added", **where, "content_index": 0, "part": {**part, "text": ""}}
            size = say.chunk or len(say.text)
            for begin in range(0, len(say.text), size):
                piece = say.text[begin : begin + size]
                yield {"type": "response.output_text.delta", **where, "content_index": 0, "delta": piece, "logprobs": []}
            yield {"type": "response.output_text.done", **where, "content_index": 0, "text": say.text, "logprobs": []}
            yield {"type": "response.content_part.done", **where, "content_index": 0, "part": part}
        else:
            yield {"type": "response.output_item.added", "output_index": at, "item": {**item, "status": "in_progress", "arguments": ""}}
            yield {"type": "response.function_call_arguments.delta", **where, "delta": item["arguments"]}
            yield {"type": "response.function_call_arguments.done", **where, "arguments": item["arguments"]}
        yield {"type": "response.output_item.done", "output_index": at, "item": item}
    usage = {"input_tokens": 100, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 20,
             "output_tokens_details": {"reasoning_tokens": 0}, "total_tokens": 120}  # fmt: skip
    yield {"type": "response.completed", "response": {**response, "status": "completed", "output": items, "usage": usage}}


def _chunks(say: Say) -> list[bytes]:
    """Each event as one chunk of a chunked body; the end goes with the last, as text and done go together."""
    out = []
    for number, event in enumerate(_stream(say)):
        text = json.dumps({**event, "sequence_number": number}, separators=(",", ":"))
        data = f"event: {event['type']}\ndata: {text}\n\n".encode()
        out.append(b"%x\r\n" % len(data) + data + b"\r\n")
    out[-1] += b"0\r\n\r\n"
    return out


def encode(say: Say) -> bytes:
    """The body of a reply. Made beforehand for a long one, so that making it is not measured."""
    return b"".join(_chunks(say))


TOGETHER_S = 60.0  # then the connection is closed and the agent fails, so that nothing hangs


class TimedModel(Model):
    """`Model`, whose `answer` gets the raw body and the number of the request."""

    def __init__(self, answer: Callable[[bytes, int], Say]) -> None:
        self.exchanges: list[Exchange] = []
        self.first_body = self.last_body = b""
        self.connections = 0
        self._crowd, self._together = 0, asyncio.Event()
        super().__init__(answer)

    def _run(self, ready) -> None:  # noqa: ANN001 - the base class's signature
        asyncio.set_event_loop(self.loop)
        serving = asyncio.start_server(self._serve, "127.0.0.1", 0, backlog=4096, limit=READ_LIMIT)
        server = self.loop.run_until_complete(serving)
        self.port = server.sockets[0].getsockname()[1]
        ready.set()
        self.loop.run_forever()
        for task in asyncio.all_tasks(self.loop):
            task.cancel()
        self.loop.run_until_complete(asyncio.sleep(0))

    def restart(self, answer: Callable[[bytes, int], Say] | None = None) -> None:
        """Forget all requests, and answer the next ones from the start of a script."""
        self.answer = answer or self.answer
        self.exchanges, self.first_body, self.last_body = [], b"", b""

    def wait_for(self, agents: int) -> None:
        """Hold back all replies until so many requests are here. Without it the first processes of a crowd
        are done before the last ones have started, and "32 at once" never happens."""
        self._crowd = agents

    def cpu_ms(self) -> float:
        """CPU time this server's thread has used so far."""

        async def read() -> float:
            return time.thread_time() * 1000

        return asyncio.run_coroutine_threadsafe(read(), self.loop).result(30)

    async def _serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.connections += 1
        try:
            while True:
                head = await reader.readuntil(b"\r\n\r\n")
                arrived = time.perf_counter()
                lines = head.split(b"\r\n")
                fields = dict(line.lower().split(b":", 1) for line in lines[1:] if b":" in line)
                body = await reader.readexactly(int(fields.get(b"content-length", 0)))
                exchange = Exchange(len(body), arrived, time.perf_counter())
                path = lines[0].split(b" ")[1].split(b"?")[0].decode()
                if path != PATH:
                    # An engine may ask what models there are. That is not part of the conversation.
                    writer.write(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\n\r\n")
                    await writer.drain()
                    continue
                await self._say(writer, body, exchange)
        except (ConnectionError, asyncio.IncompleteReadError, TimeoutError):
            pass
        finally:
            if not self.loop.is_closed():
                writer.close()

    async def _say(self, writer: asyncio.StreamWriter, body: bytes, exchange: Exchange) -> None:
        number = len(self.exchanges)
        self.exchanges.append(exchange)
        self.first_body = self.first_body or body
        self.last_body = body
        try:
            say = self.answer(body, number)
        except Exception:  # noqa: BLE001 - raised again by close()
            self.errors.append(traceback.format_exc())
            say = Say("the test's model failed")
        for at, one in enumerate(say.calls):
            one["id"] = one["id"] or f"call_{number}_{at}"
        self.live += 1
        self.peak = max(self.peak, self.live)
        try:
            if self._crowd:
                if self.live >= self._crowd:
                    self._together.set()
                await asyncio.wait_for(self._together.wait(), TOGETHER_S)
            if say.delay:
                await asyncio.sleep(say.delay)
            if say.gap:
                await self._drip(writer, say, exchange)
                return
            raw = say.raw if say.raw is not None else encode(say)
            exchange.first_sent = time.perf_counter()
            writer.write(_HEAD + raw)
            await writer.drain()
            exchange.replied = time.perf_counter()
        finally:
            self.live -= 1

    async def _drip(self, writer: asyncio.StreamWriter, say: Say, exchange: Exchange) -> None:
        """Piece by piece, with a wait after each, as a model writes."""
        writer.write(_HEAD)
        for part in _chunks(say):
            if not exchange.first_sent and b"output_text.delta" in part:
                exchange.first_sent = time.perf_counter()
            writer.write(part)
            await writer.drain()
            await asyncio.sleep(say.gap)
        exchange.replied = time.perf_counter()

    def own_times(self) -> list[tuple[int, float]]:
        """For each request but the first: its size, and the milliseconds the engine took to send it."""
        return [
            (now.bytes, (now.complete - before.replied) * 1000)
            for before, now in zip(self.exchanges, self.exchanges[1:])
        ]

    def results(self) -> list[str]:
        """The tool results in the last request, in order. Parses it, so only after a measurement."""
        items = json.loads(self.last_body or b"{}").get("input", [])
        return [str(item.get("output")) for item in items if item.get("type") == "function_call_output"]
