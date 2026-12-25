"""The terminal, on a real pseudo-terminal, and the command line around it."""

import os
import pty
import re
import select
import signal
import subprocess
import termios
import time

import harness
from harness import Place
from mock_model import Model, Say, call


class Screen:
    """Types into recode-solo and reads what it draws."""

    def __init__(self, place, *args):
        self.master, slave = pty.openpty()
        termios.tcsetwinsize(slave, (30, 90))
        self.before = termios.tcgetattr(slave)
        self.slave = slave
        flags = [a for k, v in place.settings.items() for a in (f"--{k}", v)]
        self.process = subprocess.Popen([harness.BINARY, *args, *flags], cwd=place.project, env={**place.env, "TERM": "xterm-256color"},
                                        stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
        self.seen = ""

    def type(self, text):
        os.write(self.master, text.encode())

    def expect(self, pattern, seconds=15):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            clean = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", self.seen)
            if match := re.search(pattern, clean, re.S):
                return match
            if select.select([self.master], [], [], 0.05)[0]:
                try:
                    self.seen += os.read(self.master, 65536).decode(errors="replace")
                except OSError:
                    break
        raise AssertionError(f"never saw {pattern!r} in:\n{clean[-3000:]}")

    def forget(self):
        self.seen = ""

    def end(self):
        # Somebody has to read what it still writes, as a terminal would.
        end = time.monotonic() + 15
        while self.process.poll() is None and time.monotonic() < end:
            if select.select([self.master], [], [], 0.05)[0]:
                try:
                    os.read(self.master, 65536)
                except OSError:
                    break
        code = self.process.wait(5)
        after = termios.tcgetattr(self.slave)
        os.close(self.slave)
        os.close(self.master)
        assert after[3] == self.before[3], "the terminal was left in raw mode"
        return code


def test_talking_in_the_terminal():
    def answer(body, n):
        if n == 0:
            return Say("Let me \x1b[2J\x1b]0;evil\x07look.", [call("execute_command", command="echo from the command; exit 2")])
        return Say("All\ndone.", chunk=3)

    with Model(answer) as model, Place(model, {"a.txt": "a\n"}) as place:
        screen = Screen(place)
        screen.expect("session solo_")
        screen.type("helo\x7flo \x1b[D\x1b[Cthere\r")
        screen.expect("allow execute_command\\? echo from the command")
        assert "\x1b[2J" not in screen.seen and "\x1b]0" not in screen.seen  # a model's text does not drive the terminal
        screen.type("y")
        screen.expect(r"from the command.*exit code 2.*All.*done\..*1 command, 1 failed.*tokens")
        assert model.requests[0]["body"]["messages"][0]["content"][0]["text"] == "hello there"
        screen.forget()
        screen.type("\x1b[200~two\nlines\x1b[201~")
        screen.type("\r")
        screen.expect("done · ")
        assert model.requests[2]["body"]["messages"][-1]["content"][0]["text"] == "two\nlines"
        screen.forget()
        screen.type("/turns\r")
        screen.expect(r"1  done.*2  done")
        screen.type("/nonsense\r")
        screen.expect("there is no command /nonsense")
        screen.type("/rewind 2\r")
        screen.expect("> two")  # what was said is back to be changed
        screen.type("\x15/quit\r")
        screen.expect("to go on: recode-solo --resume solo_")
        assert screen.end() == 0


def test_interrupting_in_the_terminal():
    with Model(lambda body, n: Say("slow words " * 200, chunk=2, gap=0.05)) as model, Place(model) as place:
        screen = Screen(place, "begin at once")
        screen.expect("slow words")
        screen.type("\x03")
        screen.expect("cancelled")
        screen.type("\x03")
        screen.expect("again to leave")
        screen.type("\x03")
        assert screen.end() == 0


def test_terminal_on_another_process():
    with Model(lambda body, n: Say("from afar")) as model, Place(model) as place:
        path = os.path.join(place.top, "s.sock")
        server = subprocess.Popen([harness.BINARY, "serve", "--socket", path], cwd=place.project, env=place.env, stderr=subprocess.DEVNULL)
        harness.wait_for(lambda: os.path.exists(path))
        screen = Screen(place, "attach", path)
        screen.expect("session solo_")
        screen.type("hi\r")
        screen.expect("from afar")
        screen.type("/quit\r")  # leaves; the engine and its session go on
        assert screen.end() == 0
        with harness.Client(place, path) as client:
            assert len(client.ask("turn.list")) == 1
        server.send_signal(signal.SIGTERM)
        assert server.wait(10) == 0


def test_command_line():
    with Model(lambda body, n: Say(f"answer {n}")) as model, Place(model) as place:
        first = place.run("-x", "-", text="from stdin")
        assert first.stdout == "answer 0\n" and first.returncode == 0
        again = place.run("--continue", "-x", "more")
        assert again.stdout == "answer 1\n", again.stderr
        assert [m["role"] for m in model.requests[1]["body"]["messages"]] == ["user", "assistant", "user"]
        events = place.run("-x", "x", "--json").stdout.splitlines()
        assert '"event":"turn.end"' in events[-2] or '"event":"turn.end"' in events[-1]
        assert place.run("--nope").returncode == 2
        assert place.run("-x", "x", "--gate", "sometimes").returncode == 1
        listed = place.run("call", "session.list")
        assert listed.returncode == 0 and listed.stdout.count('"id":"solo_') == 2
        plain = subprocess.run([harness.BINARY, "--version"], env={}, capture_output=True, text=True)
        assert plain.returncode == 0 and plain.stdout.startswith("recode-solo 1.")


def test_one_task_waits_for_what_it_started():
    def answer(body, n):
        return Say(calls=[call("execute_command", command="sleep 0.5; echo late", background=True)]) if n == 0 else Say("waiting" if n == 1 else "it came")

    with Model(answer) as model, Place(model) as place:
        done = place.run("-x", "go", "--full-auto")
        assert done.stdout == "it came\n" and len(model.requests) == 3


def test_tls():
    import ssl
    with Place() as place:
        place.sh("openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout ../key.pem -out ../cert.pem -days 2 -subj /CN=localhost "
                 "-addext subjectAltName=IP:127.0.0.1,DNS:localhost 2>/dev/null")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(os.path.join(place.top, "cert.pem"), os.path.join(place.top, "key.pem"))
        with Model(lambda body, n: Say("over tls " * 500, chunk=7) if n == 0 else Say("cut", cut=1) if n == 1 else Say("again"), ssl=context) as model:
            with Place(model) as other:
                other.env["SSL_CERT_FILE"] = os.path.join(place.top, "cert.pem")
                done = other.run("-x", "go")
                assert done.stdout.strip() == ("over tls " * 500).strip(), done.stderr
                broken = other.run("-x", "go")  # a broken stream is noticed here too
                assert broken.returncode != 0 and len(model.requests) == 2, broken
                assert other.run("-x", "go").stdout == "again\n"
                del other.env["SSL_CERT_FILE"]  # and a certificate nobody vouches for is refused
                with other.serve() as solo:
                    solo.open()
                    solo.ask("turn.send", text="go")
                    notice = solo.event("notice")["text"]
                    assert "ertificate" in notice or "SSL" in notice, notice
                    solo.ask("turn.cancel")
                assert len(model.requests) == 3
