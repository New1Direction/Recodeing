"""A model provider for tests: speaks the three wire formats solo uses, over plain HTTP on this machine.

What it answers is decided by a Python function given to it, so every test says exactly what the
"model" does. It keeps each request for the test to look at. One thread, asyncio, keep-alive, and
no limit on connections that a thousand agents would reach.
"""

import asyncio
import json
import threading
import logging
import traceback


logging.getLogger("asyncio").setLevel(logging.CRITICAL)  # a client that hangs up is part of the tests


class Say:
    """One reply: text, tool calls, or a misbehaviour."""

    def __init__(self, text="", calls=(), usage=None, status=200, headers=None, body=None, cut=None,
                 delay=0.0, chunk=None, gap=0.0, stop=None, thinking=None, raw=None):
        self.text, self.calls, self.usage = text, list(calls), usage or {}
        self.status, self.headers, self.body = status, headers or {}, body
        self.cut = cut          # close the connection after this many events
        self.delay = delay      # before the first byte
        self.chunk = chunk      # characters per text event
        self.gap = gap          # seconds between events
        self.stop = stop
        self.thinking = thinking
        self.raw = raw          # the whole chunked body, made beforehand


def call(name, /, **args):
    return {"id": None, "name": name, "args": args}


def _arguments(one):
    """`args` can be the text itself, for what `json.dumps` would never write."""
    return one["args"] if isinstance(one["args"], str) else json.dumps(one["args"])


def _pieces(text, size):
    return [text[i:i + size] for i in range(0, len(text), size)] if size else [text]


def _ids(say, number):
    for at, one in enumerate(say.calls):
        one["id"] = one["id"] or f"call_{number}_{at}"


def anthropic_events(say):
    use = {"input_tokens": 100, "output_tokens": 20, **say.usage}
    yield {"type": "message_start", "message": {"id": "m", "role": "assistant", "content": [], "usage": {**use, "output_tokens": 1}}}
    at = 0
    if say.thinking:
        yield {"type": "content_block_start", "index": at, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}
        yield {"type": "content_block_delta", "index": at, "delta": {"type": "thinking_delta", "thinking": say.thinking}}
        yield {"type": "content_block_delta", "index": at, "delta": {"type": "signature_delta", "signature": "sig-" + say.thinking}}
        yield {"type": "content_block_stop", "index": at}
        at += 1
    if say.text:
        yield {"type": "content_block_start", "index": at, "content_block": {"type": "text", "text": ""}}
        for piece in _pieces(say.text, say.chunk):
            yield {"type": "content_block_delta", "index": at, "delta": {"type": "text_delta", "text": piece}}
        yield {"type": "content_block_stop", "index": at}
        at += 1
    for one in say.calls:
        yield {"type": "content_block_start", "index": at, "content_block": {"type": "tool_use", "id": one["id"], "name": one["name"], "input": {}}}
        text = _arguments(one)
        for piece in _pieces(text, max(1, len(text) // 3)):
            yield {"type": "content_block_delta", "index": at, "delta": {"type": "input_json_delta", "partial_json": piece}}
        yield {"type": "content_block_stop", "index": at}
        at += 1
    stop = say.stop or ("tool_use" if say.calls else "end_turn")
    yield {"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": use["output_tokens"]}}
    yield {"type": "message_stop"}


def responses_events(say):
    for piece in _pieces(say.text, say.chunk) if say.text else []:
        yield {"type": "response.output_text.delta", "delta": piece}
    if say.text:
        yield {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": say.text}]}}
    for one in say.calls:
        yield {"type": "response.output_item.done", "item": {"type": "function_call", "call_id": one["id"], "name": one["name"], "arguments": _arguments(one)}}
    use = {"input_tokens": 100, "output_tokens": 20, **say.usage}
    yield {"type": "response.completed", "response": {"usage": use}}


def chat_events(say):
    for piece in _pieces(say.text, say.chunk) if say.text else []:
        yield {"choices": [{"index": 0, "delta": {"content": piece}}]}
    for at, one in enumerate(say.calls):
        text = _arguments(one)
        yield {"choices": [{"index": 0, "delta": {"tool_calls": [{"index": at, "id": one["id"], "function": {"name": one["name"], "arguments": ""}}]}}]}
        yield {"choices": [{"index": 0, "delta": {"tool_calls": [{"index": at, "function": {"arguments": text}}]}}]}
    yield {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if say.calls else "stop"}]}
    use = {"prompt_tokens": 100, "completion_tokens": 20, **say.usage}
    yield {"choices": [], "usage": use}


FORMATS = {"/v1/messages": anthropic_events, "/v1/responses": responses_events, "/v1/chat/completions": chat_events}


class Model:
    def __init__(self, answer, ssl=None):
        self.answer = answer    # (request body, its number from 0) -> Say
        self.errors = []        # of `answer`
        self.requests = []      # {"path", "headers", "body"}
        self.live = self.peak = 0
        self.ssl = ssl
        self.loop = asyncio.new_event_loop()
        ready = threading.Event()
        self.thread = threading.Thread(target=self._run, args=(ready,), daemon=True)
        self.thread.start()
        ready.wait()

    def _run(self, ready):
        asyncio.set_event_loop(self.loop)
        server = self.loop.run_until_complete(asyncio.start_server(self._serve, "127.0.0.1", 0, backlog=4096, ssl=self.ssl))
        self.port = server.sockets[0].getsockname()[1]
        ready.set()
        self.loop.run_forever()
        for task in asyncio.all_tasks(self.loop):
            task.cancel()
        self.loop.run_until_complete(asyncio.sleep(0))

    def close(self):
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(5)
        if self.errors:
            raise AssertionError("the model met something it did not expect:\n" + self.errors[0])

    def __enter__(self):
        return self

    def __exit__(self, kind, *_):
        if kind is None or self.errors:
            self.close()

    async def _serve(self, reader, writer):
        try:
            while True:
                line = await reader.readline()
                if not line:
                    break
                path = line.decode().split(" ")[1]
                headers = {}
                while (line := (await reader.readline()).decode().strip()):
                    name, _, value = line.partition(":")
                    headers[name.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                if not await self._reply(writer, path, headers, body):
                    break
        except (ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            if not self.loop.is_closed():
                writer.close()

    async def _reply(self, writer, path, headers, body):
        if path.split("?")[0] in ("/v1/models",):
            data = json.dumps({"data": [{"id": "mock-1"}, {"id": "claude-haiku-5-5"}]}).encode()
            writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(data) + data)
            await writer.drain()
            return True
        if path.split("?")[0] not in FORMATS:
            writer.write(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\n\r\n")
            await writer.drain()
            return True
        try:
            request = json.loads(body.decode())
            json.dumps(request, ensure_ascii=False).encode()  # an escape such as \ud83d alone is no character
        except ValueError as error:  # refused as a real provider refuses it, and so is each later request with it
            data = json.dumps({"error": {"message": f"the request body is not valid JSON in UTF-8: {getattr(error, 'reason', error)}"}}).encode()
            writer.write(b"HTTP/1.1 400 X\r\nContent-Length: %d\r\n\r\n" % len(data) + data)
            await writer.drain()
            return True
        number = len(self.requests)
        self.requests.append({"path": path, "headers": headers, "body": request})
        try:
            say = self.answer(request, number)
        except Exception:  # noqa: BLE001 - raised again by close()
            self.errors.append(traceback.format_exc())
            say = Say(status=400, body={"error": {"message": "the test's model failed"}})
        _ids(say, number)
        self.live += 1
        self.peak = max(self.peak, self.live)
        try:
            if say.delay:
                await asyncio.sleep(say.delay)
            extra = "".join(f"{k}: {v}\r\n" for k, v in say.headers.items())
            if say.status != 200:
                data = json.dumps(say.body or {"error": {"message": f"mock says {say.status}"}}).encode()
                writer.write(f"HTTP/1.1 {say.status} X\r\nContent-Length: {len(data)}\r\n{extra}\r\n".encode() + data)
                await writer.drain()
                return True
            writer.write(f"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n{extra}\r\n".encode())
            if say.raw is not None:
                writer.write(say.raw)
                await writer.drain()
                return True
            sent = 0
            for event in FORMATS[path](say):
                if say.cut is not None and sent >= say.cut:
                    await writer.drain()
                    return False
                data = b"data: " + json.dumps(event).encode() + b"\n\n"
                writer.write(b"%x\r\n" % len(data) + data + b"\r\n")
                sent += 1
                if say.gap:
                    await writer.drain()
                    await asyncio.sleep(say.gap)
            writer.write(b"0\r\n\r\n")
            await writer.drain()
            return True
        finally:
            self.live -= 1


def prepared(path, say, change=None):
    """The body of a reply as bytes, so that making it does not count when it is measured. `change` gets the
    events as a list of bytes, each of them JSON, and gives the ones to send."""
    _ids(say, 0)
    events = [json.dumps(event).encode() for event in FORMATS[path](say)]
    parts = []
    for event in change(events) if change else events:
        data = b"data: " + event + b"\n\n"
        parts.append(b"%x\r\n" % len(data) + data + b"\r\n")
    return b"".join(parts) + b"0\r\n\r\n"


def last_text(body):
    """The last message of a request as text, whichever format it is in."""
    items = body.get("messages") or body.get("input") or []
    item = items[-1]
    content = item.get("content") or item.get("output") or ""
    if isinstance(content, str):
        return content
    return "\n".join(str(part.get("text") or part.get("content") or "") for part in content)
