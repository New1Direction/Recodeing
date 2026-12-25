#!/usr/bin/env python3
"""Measures recode-solo, microcodex and the Rust recode on the same tasks against the same scripted model.

    bench/bench.py --solo build/recode-solo [--microcodex PATH] [--recode PATH] [--out FILE.json] [--only NAME,...]

Every program gets the same project, the same model replies, and permission to run everything. What
the model says is fixed, so this measures the program around a model and says nothing about how
well a task is solved. Each figure is a median; the spread is in the JSON. Runs of different
programs alternate, so that a slow moment of the machine does not fall on one of them.

Limits: the scripted model runs on the same machine and its time is part of every wall time, equally.
Memory of several processes is added up as proportional set size (shared pages divided among
their users) on Linux and as resident size on macOS, where the sum counts shared pages repeatedly.
"""

import argparse
import json
import os
import platform
import random
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "tests"))
from mock_model import Model, Say, call, prepared  # noqa: E402

RUN = None
LINUX = sys.platform.startswith("linux")


def shell_tool(body):
    names = [t.get("name") or t.get("function", {}).get("name") for t in body.get("tools", [])]
    return "bash" if "bash" in names else "execute_command"


def shell_say(body, command):
    return Say(calls=[call(shell_tool(body), command=command)])


def outputs(body):
    """How many tool results the conversation holds."""
    return sum(i.get("type") == "function_call_output" for i in body["input"])


class Program:
    name = path = None

    def env(self, home, port):
        return {"PATH": os.environ["PATH"], "HOME": home, "LANG": "C.UTF-8", "OPENAI_API_KEY": "sk-test-0123456789abcdefghijkl",
                "OPENAI_BASE_URL": f"http://127.0.0.1:{port}", "RECODE_HOME": home + "/recode", "SHELL": "/bin/sh"}

    def prepare(self, home):
        pass

    def once(self, text):
        raise NotImplementedError


class Solo(Program):
    name = "recode-solo"
    extra = ()

    def once(self, text):
        return [self.path, "-x", text, "--provider", "openai", "--model", "gpt-6-luna", "--gate", "free", "--set", "max_rounds=1000", *self.extra]

    def resume(self, home, text):
        return [self.path, "--continue", "-x", text]

    def serve(self):
        return [self.path, "serve", "--stdio"]

    def open_line(self, project):
        return json.dumps({"id": 1, "method": "session.open", "params": {"workspace": project, "settings": {"provider": "openai", "model": "gpt-6-luna", "gate": "free"}}})

    def turn_line(self, text):
        return json.dumps({"id": 2, "method": "turn.send", "params": {"text": text}})

    ended = '"event":"idle"'


class SoloOpen(Solo):
    name = "recode-solo, no sandbox"
    extra = ("--booth", "off")


class MicroCodex(Program):
    name = "microcodex"

    def env(self, home, port):
        return {**super().env(home, port), "CODEX_HOME": home + "/codex", "MICROCODEX_API_ENDPOINT": f"http://127.0.0.1:{port}/v1/responses"}

    def prepare(self, home):
        os.makedirs(home + "/codex", exist_ok=True)
        with open(home + "/codex/auth.json", "w") as f:
            json.dump({"auth_mode": "chatgpt", "tokens": {"id_token": "t", "access_token": "t", "refresh_token": "t", "account_id": "a"}}, f)

    def once(self, text):
        return [self.path, text]

    def resume(self, home, text):
        ids = sorted((e.stat().st_mtime, e.name) for e in os.scandir(home + "/codex/conversations") if e.name.endswith(".jsonl"))
        return [self.path, "resume", ids[-1][1][:-6], text]

    def serve(self):
        return [self.path, "serve"]

    def open_line(self, project):
        return None

    def turn_line(self, text):
        return json.dumps({"op": "send", "text": text})

    ended = '"event":"turn_completed"'


class Recode(Program):
    name = "recode (Rust)"

    def once(self, text):
        return [self.path, "--provider", "openai", "--model", "gpt-6-luna", "--gate", "free", "-x", text]

    def resume(self, home, text):
        listed = subprocess.run([self.path, "--list-takes"], env=self.env(home, 1), capture_output=True, text=True).stdout
        take = next(w for w in listed.split() if w.startswith("tk_"))
        return [self.path, "--provider", "openai", "--model", "gpt-6-luna", "--gate", "free", "--resume", take, "-x", text]

    def serve(self):
        return [self.path, "--provider", "openai", "--model", "gpt-6-luna", "--gate", "free", "--stream-json", "--live-input"]

    def open_line(self, project):
        return None

    def turn_line(self, text):
        return json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})

    ended = '"subtype":"idle"'


class Place:
    def __init__(self, program, files=20, size=2000):
        self.top = tempfile.mkdtemp(prefix="solo-bench-", dir=os.environ.get("BENCH_DIR", "/var/tmp"))
        self.home, self.project = self.top + "/home", self.top + "/project"
        os.mkdir(self.home)
        os.mkdir(self.project)
        for i in range(files):
            folder = f"{self.project}/d{i // 100}"
            os.makedirs(folder, exist_ok=True)
            with open(f"{folder}/f{i}.txt", "w") as f:
                f.write((f"line of file {i}\n" * (size // 16 + 1))[:size])
        subprocess.run("git init -q . && git add -A && git -c user.name=b -c user.email=b@b commit -qm x", shell=True, cwd=self.project, check=True)
        program.prepare(self.home)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        shutil.rmtree(self.top, ignore_errors=True)


def cost(argv, env, cwd):
    out = subprocess.run([RUN, *argv], env=env, cwd=cwd, capture_output=True, text=True, timeout=300).stdout
    return json.loads(out)


def memory_kib(pids):
    total = 0
    for pid in pids:
        try:
            if LINUX:
                with open(f"/proc/{pid}/smaps_rollup") as f:
                    total += next(int(line.split()[1]) for line in f if line.startswith("Pss:"))
            else:
                total += int(subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout or 0)
        except (OSError, StopIteration, ValueError):
            pass
    return total


def rss_kib(pid):
    if LINUX:
        with open(f"/proc/{pid}/status") as f:
            return next(int(line.split()[1]) for line in f if line.startswith("VmRSS:"))
    return int(subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout)


def own_kib(pid):
    """Memory that is the process's alone and cannot be dropped: not program and library pages."""
    if not LINUX:
        return None
    with open(f"/proc/{pid}/status") as f:
        return next(int(line.split()[1]) for line in f if line.startswith("RssAnon:"))


def switches(pid):
    with open(f"/proc/{pid}/status") as f:
        return sum(int(line.split()[1]) for line in f if "ctxt_switches" in line)


def summary(values):
    values = sorted(values)
    return {"median": round(statistics.median(values), 3), "min": round(values[0], 3), "max": round(values[-1], 3), "n": len(values)}


class Session:
    """A long-lived process that is sent one turn after another."""

    def __init__(self, program, place, port):
        self.program = program
        self.process = subprocess.Popen(program.serve(), cwd=place.project, env=program.env(place.home, port), stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        if line := program.open_line(place.project):
            self.send(line)
            while '"id":1' not in self.process.stdout.readline():
                pass

    def send(self, line):
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()

    def turn(self, text):
        self.send(self.program.turn_line(text))
        for line in self.process.stdout:
            if self.program.ended in line:
                return
        raise RuntimeError(f"{self.program.name} ended early")

    def close(self):
        self.process.kill()
        self.process.wait()


# --- what is measured ------------------------------------------------------------------------------


def size(programs):
    return {p.name: {"bytes": os.path.getsize(p.path)} for p in programs}


def startup(programs, runs=40):
    found = {p.name: [] for p in programs}
    cold = {p.name: [] for p in programs}
    for _ in range(runs):
        for p in programs:
            found[p.name].append(cost([p.path, "--version"], {"PATH": os.environ["PATH"], "HOME": "/nonexistent"}, "/")["ms"])
    can_drop = LINUX and os.geteuid() == 0
    for _ in range(5 if can_drop else 0):
        for p in programs:
            os.sync()
            with open("/proc/sys/vm/drop_caches", "w") as f:
                f.write("3")
            cost(["/bin/true"], {}, "/")  # the C library is in use on any running system
            cold[p.name].append(cost([p.path, "--version"], {"PATH": os.environ["PATH"], "HOME": "/nonexistent"}, "/")["ms"])
    return {p.name: {"warm_ms": summary(found[p.name]), **({"cold_ms": summary(cold[p.name])} if can_drop else {})} for p in programs}


def one_turn(programs, runs=9):
    """A question and an answer: from starting the program to its end."""
    result = {}
    with Model(lambda body, n: Say("The answer.")) as model:
        for p in programs:
            result[p.name] = []
        places = {p.name: Place(p) for p in programs}
        for _ in range(runs):
            for p in programs:
                place = places[p.name]
                result[p.name].append(cost(p.once("question"), p.env(place.home, model.port), place.project))
        for place in places.values():
            place.__exit__()
    return {name: {"ms": summary([r["ms"] for r in rows]), "cpu_ms": summary([r["cpu_ms"] for r in rows]), "peak_kib": summary([r["peak_kib"] for r in rows]),
                   "failed": sum(r["exit"] != 0 for r in rows)} for name, rows in result.items()}


def commands(programs, count=60, runs=3):
    """`true`, run by the model sixty times one after the other in one turn."""
    result = {p.name: [] for p in programs}
    with Model(lambda body, n: shell_say(body, f"true {outputs(body)}") if outputs(body) < count else Say("done")) as model:
        for _ in range(runs):
            for p in programs:
                with Place(p) as place:
                    row = cost(p.once("go"), p.env(place.home, model.port), place.project)
                    assert row["exit"] == 0, (p.name, row)
                    result[p.name].append(row)
    return {name: {"ms_per_command": summary([r["ms"] / count for r in rows]), "cpu_ms_per_command": summary([r["cpu_ms"] / count for r in rows]),
                   "peak_kib": summary([r["peak_kib"] for r in rows])} for name, rows in result.items()}


def streaming(programs, deltas=50000, runs=5):
    """One reply of fifty thousand pieces: the CPU time a program needs to take it in."""
    body = prepared("/v1/responses", Say("word " * deltas, chunk=5))
    small = prepared("/v1/responses", Say("word"))
    result = {}
    for p in programs:
        rows = {}
        for kind, raw in (("small", small), ("large", body)):
            with Model(lambda request, n, raw=raw: Say(raw=raw)) as model, Place(p) as place:
                rows[kind] = [cost(p.once("go"), p.env(place.home, model.port), place.project) for _ in range(runs)]
        extra = statistics.median(r["cpu_ms"] for r in rows["large"]) - statistics.median(r["cpu_ms"] for r in rows["small"])
        result[p.name] = {"cpu_us_per_delta": round(extra * 1000 / deltas, 3), "ms": summary([r["ms"] for r in rows["large"]]),
                          "peak_kib": summary([r["peak_kib"] for r in rows["large"]]), "bytes": len(body)}
    return result


def idle(programs, seconds=5):
    """A session that has answered once and now waits."""
    result = {}
    with Model(lambda body, n: Say("ready")) as model:
        for p in programs:
            with Place(p) as place:
                session = Session(p, place, model.port)
                session.turn("hello")
                time.sleep(3)
                pid = session.process.pid
                row = {"rss_kib": rss_kib(pid), "own_kib": own_kib(pid)}
                if LINUX:
                    before, ticks = switches(pid), sum(map(int, open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[11:13]))
                    time.sleep(seconds)
                    row["wakeups_per_s"] = round((switches(pid) - before) / seconds, 2)
                    row["cpu_ms_per_s"] = round((sum(map(int, open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[11:13])) - ticks) * 10 / seconds, 2)
                    row["threads"] = len(os.listdir(f"/proc/{pid}/task"))
                session.close()
                result[p.name] = row
    return result


def growth(programs, turns=150, text=8000):
    """Resident memory while one session goes on for a hundred and fifty turns of eight kilobytes."""
    result = {}
    with Model(lambda body, n: Say(("some words %06d " % n) * (text // 18))) as model:
        for p in programs:
            with Place(p) as place:
                session, points = Session(p, place, model.port), {}
                started = time.monotonic()
                for turn in range(1, turns + 1):
                    session.turn(f"question {turn}")
                    if turn in (10, 50, 100, turns):
                        points[turn] = rss_kib(session.process.pid)
                session.close()
                result[p.name] = {"rss_kib_at_turn": points, "grown_kib": points[turns] - points[10], "ms_per_turn": round((time.monotonic() - started) * 1000 / turns, 2)}
    return result


def snapshots(programs, files=10000):
    """A project of ten thousand files: the first look, a look at nothing new, and putting back."""
    result = {}
    solo = next((p for p in programs if type(p) is Solo), None)
    if solo:
        with Model(lambda body, n: Say("ok")) as model, Place(solo, files=files) as place:
            session = Session(solo, place, model.port)

            def ask(method, **params):
                started = time.monotonic()
                session.send(json.dumps({"id": 9, "method": method, "params": params}))
                for line in session.process.stdout:
                    if '"id":9' in line:
                        answer = json.loads(line)
                        assert "error" not in answer, answer
                        return answer["result"], (time.monotonic() - started) * 1000
            first, first_ms = ask("snapshot")
            again = [ask("snapshot")[1] for _ in range(7)]
            for i in range(0, 1000):
                with open(f"{place.project}/d{i // 100}/f{i}.txt", "a") as f:
                    f.write("changed\n")
            changed = ask("snapshot")[1]
            restored, restore_ms = ask("restore", snapshot=first["id"])
            assert len(restored["written"]) == 1000, len(restored["written"])
            session.close()
            result[solo.name] = {"first_ms": round(first_ms, 1), "unchanged_ms": summary(again), "thousand_changed_ms": round(changed, 1), "restore_thousand_ms": round(restore_ms, 1)}
    micro = next((p for p in programs if isinstance(p, MicroCodex)), None)
    if micro:
        # microcodex has no command for this alone. These are the git commands its
        # workspace-snapshot.cpp runs, in its order, timed from a shell.
        capture = "cp .git/index .git/mc && export GIT_INDEX_FILE=$PWD/.git/mc && git add --all && t=$(git write-tree) && git update-ref refs/microcodex/x $t && rm .git/mc && echo $t"
        with Place(micro, files=files) as place:
            def run(script):
                started = time.monotonic()
                out = subprocess.run(["/bin/sh", "-c", script], cwd=place.project, capture_output=True, text=True, check=True).stdout.strip()
                return out, (time.monotonic() - started) * 1000
            first, first_ms = run(capture)
            again = [run(capture)[1] for _ in range(7)]
            for i in range(0, 1000):
                with open(f"{place.project}/d{i // 100}/f{i}.txt", "a") as f:
                    f.write("changed\n")
            changed = run(capture)[1]
            _, restore_ms = run(f"cp .git/index .git/mc && export GIT_INDEX_FILE=$PWD/.git/mc && git add --all && t=$(git write-tree) && git read-tree -m -u $t {first} && rm .git/mc")
            result["microcodex (its git commands)"] = {"first_ms": round(first_ms, 1), "unchanged_ms": summary(again), "thousand_changed_ms": round(changed, 1), "restore_thousand_ms": round(restore_ms, 1)}
    return result


def recovery(programs, rounds=20):
    """Killed with SIGKILL at a random moment of a turn that appends to a file five times. Then: does the
    conversation open again and answer, and was any command run twice?"""
    result = {}
    chance = random.Random(7)
    moments = [chance.uniform(0.02, 0.6) for _ in range(rounds)]
    again_text = "carry on, number 7421"  # words that no program puts there itself
    for p in programs:
        good = repeated = started = 0
        reasons = {}

        def answer(body, n):
            # Anywhere, not only in the last item: a program may add its own after the person's.
            if again_text in json.dumps(body["input"]):
                return Say("resumed")
            done = outputs(body)
            return shell_say(body, f"echo {done} >> log.txt; sleep 0.05") if done < 5 else Say("finished")
        with Model(answer) as model:
            for moment in moments:
                with Place(p, files=3) as place:
                    env = p.env(place.home, model.port)
                    model.requests.clear()
                    process = subprocess.Popen(p.once("work"), cwd=place.project, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
                    end = time.monotonic() + 10
                    while not model.requests and time.monotonic() < end:
                        time.sleep(0.001)
                    time.sleep(moment)
                    if process.poll() is None:
                        started += 1
                    process.kill()
                    process.wait()
                    try:
                        again = subprocess.run(p.resume(place.home, again_text), cwd=place.project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
                        ok = again.returncode == 0 and "resumed" in again.stdout
                        why = (again.stderr.strip().splitlines() or ["no output"])[-1][:120]
                    except (StopIteration, IndexError, OSError):
                        ok, why = False, "no saved conversation to resume"
                    good += ok
                    if not ok:
                        reasons[why] = reasons.get(why, 0) + 1
                    try:
                        lines = open(place.project + "/log.txt").read().split()
                    except FileNotFoundError:
                        lines = []
                    repeated += len(lines) != len(set(lines))
        result[p.name] = {"rounds": rounds, "killed_while_working": started, "resumed": good, "with_a_repeated_command": repeated, "why_not": reasons}
    return result


def crowd(programs, counts=(1, 8, 32, 128, 1024), think=0.05):
    """N agents at once, each: think, read a file, think, answer. One process for solo's; for the others,
    which have no more than a process per agent, N processes."""
    result = {}

    def answer(body, n):
        if outputs(body) == 0:
            tools = [t.get("name") for t in body["tools"]]
            return Say(calls=[call("read" if "read" in tools else "read_file", path="d0/f0.txt")], delay=think)
        return Say("done", delay=think)
    for p in programs:
        if type(p) is SoloOpen:
            continue
        rows = {}
        for count in counts:
            if type(p) is not Solo and count > (128 if isinstance(p, MicroCodex) else 32):
                rows[count] = None  # not tried: a process each
                continue
            with Model(answer) as model, Place(p) as place:
                env = p.env(place.home, model.port)
                if type(p) is Solo:
                    os.makedirs(place.home + "/recode/config/solo", exist_ok=True)
                    with open(place.home + "/recode/config/solo/solo.json", "w") as f:
                        json.dump({"max_in_flight": 4096}, f)
                    with open(place.top + "/spec.json", "w") as f:
                        json.dump({"task": "look", "agents": count, "checks": ["true"], "settings": {"provider": "openai", "model": "gpt-6-luna"}, "budget": {"max_requests": 9999}}, f)
                    argvs = [[p.path, "swarm", place.top + "/spec.json"]]
                else:
                    argvs = [p.once("look")] * count
                started = time.monotonic()
                running = [subprocess.Popen(a, cwd=place.project, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) for a in argvs]
                peak = [0]
                stop = threading.Event()

                def watch():
                    while not stop.is_set():
                        peak[0] = max(peak[0], memory_kib([r.pid for r in running if r.returncode is None]))
                        stop.wait(0.03)
                watcher = threading.Thread(target=watch)
                watcher.start()
                codes = [r.wait() for r in running]
                took = time.monotonic() - started
                stop.set()
                watcher.join()
                # A swarm that changed nothing has no winner and says so with 1.
                finished = len(model.requests) == 2 * count and all(c in (0, 1) for c in codes)
                rows[count] = {"s": round(took, 3), "peak_kib": peak[0], "kib_per_agent": round(peak[0] / count, 1), "all_finished": finished}
        result[p.name] = rows
    return result


def tls(programs):
    """What the first https request adds to memory: the system's TLS library."""
    import ssl
    result = {}
    with tempfile.TemporaryDirectory() as top:
        subprocess.run("openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout k.pem -out c.pem -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost",
                       shell=True, cwd=top, check=True, capture_output=True)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(top + "/c.pem", top + "/k.pem")
        with Model(lambda body, n: Say("ok"), ssl=context) as model:
            for p in programs:
                if type(p) is SoloOpen or isinstance(p, Recode):
                    continue  # the Rust program takes its roots from its own bundle
                with Place(p) as place:
                    env = {k: v.replace("http://127.0.0.1", "https://localhost") for k, v in p.env(place.home, model.port).items()}
                    env["SSL_CERT_FILE"] = top + "/c.pem"
                    rows = [cost(p.once("go"), env, place.project) for _ in range(5)]
                    result[p.name] = {"peak_kib": summary([r["peak_kib"] for r in rows]), "ms": summary([r["ms"] for r in rows]), "failed": sum(r["exit"] != 0 for r in rows)}
                    p.env = lambda home, port, env=env: env
                    session = Session(p, place, model.port)
                    session.turn("hello")
                    time.sleep(3)
                    result[p.name].update(idle_rss_kib=rss_kib(session.process.pid), idle_own_kib=own_kib(session.process.pid))
                    session.close()
                    del p.env
    return result


TESTS = {f.__name__: f for f in (size, startup, one_turn, commands, streaming, idle, growth, snapshots, recovery, crowd, tls)}


def machine():
    name = platform.processor() or platform.machine()
    if LINUX:
        with open("/proc/cpuinfo") as f:
            name = next((line.split(":", 1)[1].strip() for line in f if line.startswith("model name")), name)
    elif sys.platform == "darwin":
        name = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
    return {"cpu": name, "cores": os.cpu_count(), "system": platform.platform(), "date": time.strftime("%Y-%m-%d")}


def main():
    global RUN
    parser = argparse.ArgumentParser()
    parser.add_argument("--solo", required=True)
    parser.add_argument("--microcodex")
    parser.add_argument("--recode")
    parser.add_argument("--out")
    parser.add_argument("--only", default="")
    args = parser.parse_args()
    signal.signal(signal.SIGINT, signal.default_int_handler)
    with tempfile.TemporaryDirectory() as tools:
        RUN = tools + "/run"
        subprocess.run([os.environ.get("CC", "cc"), "-O2", "-o", RUN, HERE + "/run.c"], check=True)
        programs = []
        for kind, path in ((Solo, args.solo), (SoloOpen, args.solo), (MicroCodex, args.microcodex), (Recode, args.recode)):
            if path:
                program = kind()
                program.path = os.path.abspath(path)
                programs.append(program)
        report = {"machine": machine(), "results": {}}
        for name, test in TESTS.items():
            if args.only and name not in args.only.split(","):
                continue
            started = time.monotonic()
            report["results"][name] = test(programs if name in ("commands", "one_turn") else [p for p in programs if type(p) is not SoloOpen])
            print(f"{name} ({time.monotonic() - started:.0f} s)", file=sys.stderr)
            for who, row in report["results"][name].items():
                print(f"  {who:32} {json.dumps(row)}", file=sys.stderr)
    text = json.dumps(report, indent=1)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text + "\n")
    else:
        print(text)


if __name__ == "__main__":
    main()
