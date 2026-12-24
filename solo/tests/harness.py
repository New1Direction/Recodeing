"""Runs recode-solo for the end-to-end tests: a private home, a project, and a protocol client."""

import json
import os
import queue
import shutil
import socket
import subprocess
import tempfile
import threading
import time

BINARY = None


def wait_for(what, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = what()
        if value:
            return value
        time.sleep(0.01)
    raise AssertionError("timed out waiting")


class Place:
    """A home folder and a project, gone at the end."""

    def __init__(self, model=None, files=None, git=True, provider="anthropic"):
        self.top = tempfile.mkdtemp(prefix="solo-e2e-", dir="/var/tmp")
        self.project = os.path.join(self.top, "project")
        os.mkdir(self.project)
        self.env = {"PATH": os.environ["PATH"], "HOME": self.top, "RECODE_HOME": os.path.join(self.top, "home"), "LANG": "C.UTF-8"}
        for name, text in (files or {}).items():
            self.write(name, text)
        if git:
            self.sh("git init -q . && git add -A && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m first")
        if model:
            scheme = "https" if model.ssl else "http"
            base = f"{scheme}://127.0.0.1:{model.port}"
            self.env.update({"ANTHROPIC_BASE_URL": base, "OPENAI_BASE_URL": base, "RECODE_LOCAL_CHAT_URL": base + "/v1",
                             "ANTHROPIC_API_KEY": "sk-ant-test-0123456789abcdefghijklmnop", "OPENAI_API_KEY": "sk-test-0123456789abcdefghijkl"})
        self.settings = {"provider": provider, "model": "claude-haiku-5-5" if provider == "anthropic" else "gpt-6-luna" if provider == "openai" else "mock-1"}

    def __enter__(self):
        return self

    def __exit__(self, *_):
        shutil.rmtree(self.top, ignore_errors=True)

    def path(self, name):
        return os.path.join(self.project, name)

    def write(self, name, text):
        os.makedirs(os.path.dirname(self.path(name)), exist_ok=True)
        with open(self.path(name), "w") as f:
            f.write(text)

    def read(self, name):
        try:
            with open(self.path(name)) as f:
                return f.read()
        except FileNotFoundError:
            return None

    def config(self, name, value):
        folder = os.path.join(self.env["RECODE_HOME"], "config", "solo")
        os.makedirs(folder, exist_ok=True)
        with open(os.path.join(folder, name), "w") as f:
            json.dump(value, f)

    def sh(self, script):
        return subprocess.run(["/bin/sh", "-c", script], cwd=self.project, capture_output=True, text=True, check=True).stdout

    def run(self, *args, text=None, timeout=60):
        flags = [a for k, v in self.settings.items() for a in (f"--{k}", v)]
        return subprocess.run([BINARY, *args, *flags], cwd=self.project, env=self.env, input=text, capture_output=True, text=True, timeout=timeout)

    def serve(self):
        return Client(self)


class Client:
    """Speaks recode-solo@v1 to a `serve --stdio` process, or to a socket."""

    def __init__(self, place, path=None):
        self.place, self.events, self.answers, self.next = place, [], {}, 1
        self.new = threading.Condition()
        if path:
            self.process = None
            self.socket = socket.socket(socket.AF_UNIX)
            wait_for(lambda: os.path.exists(path))
            self.socket.connect(path)
            self.out = self.socket.makefile("r")
            self.write = lambda line: self.socket.sendall(line.encode())
        else:
            self.process = subprocess.Popen([BINARY, "serve", "--stdio"], cwd=place.project, env=place.env, stdin=subprocess.PIPE,
                                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            self.out = self.process.stdout

            def write(line):
                self.process.stdin.write(line)
                self.process.stdin.flush()
            self.write = write
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        try:
            for line in self.out:
                message = json.loads(line)
                with self.new:
                    if "event" in message:
                        self.events.append(message)
                    else:
                        self.answers[message["id"]] = message
                    self.new.notify_all()
        except (OSError, ValueError):
            pass

    def ask(self, method, /, seconds=30, **params):
        with self.new:
            id, self.next = self.next, self.next + 1
        self.write(json.dumps({"id": id, "method": method, "params": params}) + "\n")
        with self.new:
            if not self.new.wait_for(lambda: id in self.answers, seconds):
                raise AssertionError(f"no answer to {method}; events: {self.events[-5:]}")
            answer = self.answers.pop(id)
        if "error" in answer:
            raise Refused(answer["error"])
        return answer["result"]

    def open(self, **params):
        settings = {**self.place.settings, **params.pop("settings", {})}
        if "resume" in params:
            settings = params.pop("changes", {})
        return self.ask("session.open", workspace=self.place.project, settings=settings, **params)

    def write_wake(self, seconds, note=""):
        """`seconds` is also how long ask() waits, so this one goes by hand."""
        with self.new:
            id, self.next = self.next, self.next + 1
        self.write(json.dumps({"id": id, "method": "waiting.add", "params": {"event": "timer", "seconds": seconds, "note": note}}) + "\n")
        with self.new:
            assert self.new.wait_for(lambda: id in self.answers, 10)
            assert self.answers.pop(id).get("result") == {"ok": True}

    def turn(self, text, **params):
        self.ask("turn.send", text=text, **params)
        return self.ask("turn.wait", **{k: v for k, v in params.items() if k == "session"})

    def event(self, name, /, seconds=20, after=0, **having):
        def find():
            for event in self.events[after:]:
                if event["event"] == name and all(event.get(k) == v for k, v in having.items()):
                    return event
            return None
        with self.new:
            if not self.new.wait_for(lambda: find() is not None, seconds):
                raise AssertionError(f"no event {name} {having}; got {[e['event'] for e in self.events[after:]]}")
            return find()

    def close(self):
        if self.process:
            if self.process.poll() is None:
                self.process.stdin.close()
                try:
                    self.process.wait(20)
                except subprocess.TimeoutExpired:
                    self.process.kill()
                    raise AssertionError("serve did not end with its input")
            assert self.process.returncode in (0, -9), (self.process.returncode, self.process.stderr.read())
        else:
            self.socket.close()

    def kill(self):
        self.process.kill()
        self.process.wait()

    def __enter__(self):
        return self

    def __exit__(self, kind, *_):
        if kind is None or self.process is None:
            self.close()
        elif self.process.poll() is None:
            self.process.kill()


class Refused(Exception):
    def __init__(self, error):
        super().__init__(f"{error['code']}: {error['message']}")
        self.code, self.message = error["code"], error["message"]


def refused(code, action):
    try:
        action()
    except Refused as error:
        assert error.code == code, f"expected {code}, got {error}"
        return error
    raise AssertionError(f"expected {code}, but it was accepted")
