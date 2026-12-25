"""One agent: turns, tools, the sandbox, going back, waiting, crashes, budgets, hooks."""

import json
import os
import subprocess
import time

from harness import Place, refused, wait_for
from mock_model import Model, Say, call, last_text


def script(*steps):
    """Answers request n with step n; the last step repeats."""
    return lambda body, n: (lambda s: s(body) if callable(s) else s)(steps[min(n, len(steps) - 1)])


def results(body):
    """Tool results of the last message, by id."""
    out = {}
    for part in body["messages"][-1]["content"]:
        if part.get("type") == "tool_result":
            out[part["tool_use_id"]] = part
    return out


def text_of(body, at=-1):
    return "\n".join(p.get("text") or p.get("content") or "" for p in body["messages"][at]["content"])


def test_one_answer_in_each_wire_format():
    for provider, path in (("anthropic", "/v1/messages"), ("openai", "/v1/responses"), ("local", "/v1/chat/completions")):
        model = Model(script(Say("Hello " + "é✓" * 50, chunk=3)))
        with Place(model, provider=provider) as place:
            done = place.run("-x", "Say hello")
            assert done.returncode == 0, done.stderr
            assert done.stdout.strip() == "Hello " + "é✓" * 50
            request = model.requests[0]
            assert request["path"] == path
            assert "Say hello" in last_text(request["body"])
            assert "test-0123456789" in (request["headers"].get("x-api-key") or request["headers"].get("authorization") or "test-0123456789")
        model.close()


def test_tools_and_receipt():
    def answer(body, n):
        if n == 0:
            return Say("Looking.", [call("read_file", path="app.py"), call("search_code", pattern=r"def \w+"), call("find_files", glob="*.py")])
        if n == 1:
            got = results(body)
            assert "1\tdef add(a, b):" in got["call_0_0"]["content"], got
            assert "app.py:1: def add(a, b):" in got["call_0_1"]["content"]
            assert "app.py\n" in got["call_0_2"]["content"]
            return Say(calls=[call("patch", edits=[{"path": "app.py", "old_text": "return a - b", "new_text": "return a + b"}]),
                              call("write_file", path="pkg/new.txt", content="new\n"),
                              call("execute_command", command="python3 -c 'import app; assert app.add(2, 2) == 4' && echo '3 passed, 1 failed' && pytest --version >/dev/null 2>&1; echo ran; exit 0")])
        if n == 2:
            got = results(body)
            assert "changed app.py (+1 -1)" in got["call_1_0"]["content"], got
            assert "+    return a + b" in got["call_1_0"]["content"]
            assert "[exit code 0]" in got["call_1_2"]["content"]
            return Say("Fixed.")
        raise AssertionError(n)

    model = Model(answer)
    with Place(model, {"app.py": "def add(a, b):\n    return a - b\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        done = solo.turn("Fix add")
        assert (done["status"], done["text"]) == ("done", "Fixed.")
        assert place.read("app.py") == "def add(a, b):\n    return a + b\n"
        receipt = done["receipt"]
        assert receipt["v"] == "recode-receipt@v1"
        assert [(f["path"], f["status"], f["added"], f["removed"]) for f in receipt["files"] if "pycache" not in f["path"]] == [("app.py", "M", 1, 1), ("pkg/new.txt", "A", 1, 0)]
        assert receipt["requests"] == 3 and receipt["tokens"] == {"known": True, "input": 300, "output": 60, "cache_read": 0, "cache_write": 0}
        assert receipt["cost_micro_usd"] == 3 * (10 + 10)
        assert receipt["commands"][0]["exit"] == "0"
        assert receipt["snapshots"]["before"] and receipt["snapshots"]["after"] != receipt["snapshots"]["before"]
        assert receipt["memory"]["peak_rss_kib"] > 0 and receipt["model"] == "claude-haiku-5-5" and receipt["provider"] == "anthropic"
        assert receipt["tests"][0]["passed"] is True and receipt["tests"][0]["tests_passed"] == 3
        assert solo.ask("receipts") == [receipt]
        # Provider content goes back exactly as it came, tool ids and all.
        assert model.requests[2]["body"]["messages"][1]["content"][1]["id"] == "call_0_0"
    model.close()


def test_files_are_guarded():
    asks = [call("patch", edits=[{"path": "a.txt", "old_text": "one", "new_text": "two"}]),  # not read yet
            call("read_file", path="../outside.txt"), call("read_file", path=".env"), call("read_file", path="link"),
            call("write_file", path=".GIT/config", content="x"), call("read_file", path="/etc/passwd"),
            call("write_file", path="linked/x", content="x"), call("read_file", path="a.txt"),
            call("write_file", path="sub/.git/hooks/pre-commit", content="x"), call("read_file", path="sub/../.ENV")]

    def answer(body, n):
        if n == 0:
            return Say(calls=asks)
        if n == 1:
            got = results(body)
            for at in range(7):
                assert got[f"call_0_{at}"].get("is_error"), (at, got[f"call_0_{at}"])
            assert got["call_0_8"].get("is_error") and got["call_0_9"].get("is_error")
            assert "read a.txt before" in got["call_0_0"]["content"]
            assert "hunter2" not in json.dumps(body)
            place.write("a.txt", "one changed by the person\n")
            return Say(calls=[call("patch", edits=[{"path": "a.txt", "old_text": "one", "new_text": "two"}])])
        if n == 2:
            assert "changed since it was read" in results(body)["call_1_0"]["content"]
            return Say(calls=[call("read_file", path="a.txt"), call("patch", edits=[
                {"path": "a.txt", "old_text": "one", "new_text": "two"}, {"path": "b.txt", "content": "b\n"},
                {"path": "a.txt", "old_text": "nowhere to be found", "new_text": "x"}])])
        if n == 3:
            assert "was not found" in results(body)["call_2_1"]["content"]
            assert place.read("b.txt") is None  # all or nothing
            return Say(calls=[call("patch", edits=[{"path": "a.txt", "old_text": "one", "new_text": "two"}, {"path": "b.txt", "content": "b\n"}])])
        return Say("ok")

    model = Model(answer)
    with Place(model, {"a.txt": "one\n", ".env": "PASSWORD=hunter2\n"}) as place, place.serve() as solo:
        with open(os.path.join(place.top, "outside.txt"), "w") as f:
            f.write("hunter2")
        os.symlink("../outside.txt", place.path("link"))
        os.symlink("..", place.path("linked"))
        solo.open(settings={"gate": "free"})
        assert solo.turn("go")["status"] == "done"
        assert place.read("a.txt") == "two changed by the person\n" and place.read("b.txt") == "b\n"
        assert not os.path.exists(os.path.join(place.top, "x"))
    model.close()


def test_commands_run_in_the_sandbox():
    def answer(body, n):
        if n == 0:
            return Say(calls=[call("execute_command", command="echo in > inside.txt; echo out > ../outside.txt; echo done"),
                              call("execute_command", command=f"python3 -c \"import socket; socket.create_connection(('127.0.0.1', {model.port}), 2)\" 2>&1 | tail -1"),
                              call("execute_command", command="env"), call("execute_command", command="cd . && git  -C . push origin main"),
                              call("execute_command", command="sh -c 'git push'")])
        got = results(body)
        assert not os.path.exists(os.path.join(place.top, "outside.txt"))
        assert place.read("inside.txt") == "in\n"
        assert "ermission" in got["call_0_1"]["content"] or "not permitted" in got["call_0_1"]["content"], got["call_0_1"]
        assert "sk-ant" not in got["call_0_2"]["content"] and "API_KEY" not in got["call_0_2"]["content"]
        assert "push is blocked" in got["call_0_3"]["content"] and "push is blocked" in got["call_0_4"]["content"]
        return Say("ok")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        assert solo.turn("go")["status"] == "done"
    model.close()


def test_long_output_is_kept_and_secrets_are_not():
    secret = "ghp_" + "A" * 36

    def answer(body, n):
        if n == 0:
            return Say(calls=[call("execute_command", command=f"i=0; while [ $i -lt 20000 ]; do echo line $i; i=$((i+1)); done; printf ghp_; sleep 0.1; printf '{'A' * 36}\\n'; exit 3")])
        got = results(body)
        if n == 1:
            shown = got["call_0_0"]["content"]
            assert "line 0\n" in shown and "line 19999\n" in shown and "[exit code 3]" in shown and len(shown) < 45000
            id = shown.split("command_status, id ")[1].split("]")[0]
            return Say(calls=[call("command_status", id=id, offset=100000)])
        shown = got["call_1_0"]["content"]
        assert "line 10" in shown and "of 208" in shown.split("\n")[0], shown[:200]
        return Say("ok")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        done = solo.turn("go")
        assert done["status"] == "done", done
        assert done["receipt"]["commands"][0]["output_bytes"] > 200000, done
        assert secret not in json.dumps(model.requests) and "[REDACTED:github_token]" in json.dumps(model.requests)
        assert secret not in subprocess.run(["grep", "-r", "ghp_A", place.env["RECODE_HOME"]], capture_output=True, text=True).stdout
    model.close()


def test_rewind_keeps_the_persons_edits():
    def answer(body, n):
        last = text_of(body)
        if last.startswith("edit"):
            return Say(calls=[call("execute_command", command=f"echo agent-{last[-1]} > made.txt; echo agent-{last[-1]} >> both.txt")])
        return Say("ok")

    model = Model(answer)
    with Place(model, {"both.txt": "start\n", "mine.txt": "start\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        solo.turn("edit 1")
        place.write("mine.txt", "the person's work\n")
        solo.turn("edit 2")
        assert place.read("both.txt") == "start\nagent-1\nagent-2\n"
        diff = solo.ask("diff")
        assert "+agent-2" in diff["diff"] and [f["path"] for f in diff["files"]] == ["both.txt", "made.txt"]
        back = solo.ask("rewind", turn=1)
        assert back["dropped"] == "edit 1" and back["conflicts"] == []
        assert place.read("both.txt") == "start\n" and place.read("made.txt") is None
        assert place.read("mine.txt") == "the person's work\n"
        assert solo.ask("turn.list") == []
        solo.ask("restore", snapshot=back["safety"])  # a second thought
        assert place.read("both.txt") == "start\nagent-1\nagent-2\n"
        solo.turn("after")
        assert len(model.requests[-1]["body"]["messages"]) == 1  # the model does not see what was rewound
        refused("no_turn", lambda: solo.ask("rewind", turn=9))
    model.close()


def test_fork_is_a_separate_place():
    def answer(body, n):
        last = text_of(body)
        return Say(calls=[call("execute_command", command=f"echo '{last}' > file.txt; git log --format=%s")]) if last.startswith("write") else Say("ok")

    model = Model(answer)
    with Place(model, {"file.txt": "start\n"}) as place, place.serve() as solo:
        first = solo.open(settings={"gate": "free"})["session"]
        solo.turn("write one")
        solo.turn("write two")
        fork = solo.ask("fork", turn=2, session=first)
        solo.turn("write fork", session=fork["id"])
        assert place.read("file.txt") == "write two\n"
        with open(os.path.join(fork["workspace"], "file.txt")) as f:
            assert f.read() == "write fork\n"
        heard = [text_of(r["body"], 0) for r in model.requests]
        assert heard[-1] == "write one" and "write two" not in json.dumps(model.requests[-1]["body"])
        assert "first" in json.dumps(model.requests[-1]["body"])  # git works there
        assert len(solo.ask("turn.list", session=first)) == 2
        assert solo.ask("session.info", session=fork["id"])["parent"] == first
    model.close()


def test_steering_and_interrupting():
    def answer(body, n):
        if n == 0:
            return Say(calls=[call("execute_command", command="sleep 0.5; echo slept")])
        if n == 1:
            assert "slept" in text_of(body, -2) and text_of(body) == "also this"
            return Say("a long answer that nobody will read to its end", chunk=1, gap=0.2)
        if n == 2:
            assert text_of(body) == "stop that, do this"
            return Say("this")
        if n == 3:
            return Say(calls=[call("execute_command", command="sleep 60")])
        return Say("after")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        solo.ask("turn.send", text="begin")
        solo.event("call.start")
        assert solo.ask("turn.send", text="also this")["steering"] is True
        solo.event("text")
        solo.ask("turn.send", text="stop that, do this", now=True)
        assert solo.ask("turn.wait")["text"] == "this"
        started = time.monotonic()
        solo.ask("turn.send", text="sleep")
        wait_for(lambda: len([e for e in solo.events if e["event"] == "call.start"]) == 2)
        time.sleep(0.2)
        solo.ask("turn.cancel")
        assert solo.ask("turn.wait")["status"] == "cancelled" and time.monotonic() - started < 5
        # A turn that was stopped does not spoil the session: each call has its answer.
        assert solo.turn("go on")["text"] == "after"
        assert "stopped before it finished" in json.dumps(model.requests[-1]["body"])
    model.close()


def test_background_command_wakes_the_agent():
    def answer(body, n):
        if n == 0:
            return Say(calls=[call("execute_command", command="echo starting; sleep 0.4; echo LISTENING on 80; sleep 0.5; echo finished; exit 4", background=True, wake_on_output="LISTENING")])
        if n == 1:
            assert "started in the background as cmd_" in results(body)["call_0_0"]["content"]
            return Say("waiting")
        if n == 2:
            assert 'kind="output"' in text_of(body) and "LISTENING on 80" in text_of(body)
            return Say("seen")
        assert 'kind="command"' in text_of(body) and "exit code 4" in text_of(body) and "finished" in text_of(body)
        return Say("over")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        assert solo.turn("go")["text"] == "waiting"
        assert solo.ask("waiting")[0]["kind"] == "command"
        solo.event("command.end")
        wait_for(lambda: len(model.requests) == 4)
        assert solo.ask("turn.wait")["text"] == "over"
        assert [t["origin"] for t in solo.ask("turn.list")] == ["user", "wake", "wake"]
        assert solo.ask("waiting") == []
        # One that ignores its end is stopped by the group.
    model.close()


def test_timer_and_file_wake():
    def answer(body, n):
        if n == 0:
            return Say(calls=[call("wake_when", event="file", path="watched.txt", note="look at it"), call("wake_when", event="timer", seconds=1, note="tea")])
        return Say("ok " + str(n))

    model = Model(answer)
    with Place(model, {"watched.txt": "a"}) as place, place.serve() as solo:
        solo.open()
        solo.turn("go")
        assert sorted(w["kind"] for w in solo.ask("waiting")) == ["file", "timer"]
        place.write("other.txt", "not this one")
        place.write("watched.txt", "b")
        solo.event("wake", kind="file")
        solo.event("wake", kind="timer")
        wait_for(lambda: len(model.requests) == 4)
        said = json.dumps([r["body"]["messages"][-1] for r in model.requests[2:]])
        assert "watched.txt changed." in said and "look at it" in said and "tea" in said
        assert solo.ask("waiting") == []
        solo.write_wake(1000)
        solo.ask("waiting.stop", id=solo.ask("waiting")[0]["id"])
        assert solo.ask("waiting") == []
    model.close()


def test_idle_session_does_not_wake():
    model = Model(script(Say("ok")))
    with Place(model, {"f": "x"}) as place, place.serve() as solo:
        solo.open()
        solo.turn("hello")
        solo.write_wake(3600)
        solo.ask("waiting.add", event="file", path="f")
        time.sleep(2.5)  # worker threads leave after two seconds
        before = solo.ask("stats")["loop_wakeups"]
        time.sleep(0.2)  # and the answer is behind it
        # Nanoseconds the event loop has run. Read before the next question, whose answer costs some too.
        counter = f"/proc/{solo.process.pid}/schedstat"
        linux = os.path.exists(counter)

        def used():
            with open(counter) as f:
                return int(f.read().split()[0])
        cpu = used() if linux else None
        time.sleep(3)
        spent = used() - cpu if linux else 0
        assert solo.ask("stats")["loop_wakeups"] - before <= 2, "an idle session woke up"
        if linux:
            assert spent == 0, f"{spent} ns in 3 s of doing nothing"
            assert len(os.listdir(f"/proc/{solo.process.pid}/task")) == 1
    model.close()


def test_killed_in_the_middle_of_a_turn():
    def answer(body, n):
        if n == 0:
            return Say("Working.", [call("read_file", path="a.txt"), call("execute_command", command="echo once >> count.txt; sleep 30"), call("write_file", path="never.txt", content="x")])
        said = text_of(body)
        if n == 2:
            assert "still here" in said
            return Say("tea")
        assert "stopped in the middle" in said
        got = {p["tool_use_id"]: p for p in body["messages"][-2]["content"]}
        assert got["call_0_0"]["content"].startswith("1\t") and "is_error" not in got["call_0_0"]
        assert "unknown" in got["call_0_1"]["content"] and "not run" in got["call_0_2"]["content"]
        return Say("Recovered.")

    model = Model(answer)
    with Place(model, {"a.txt": "a\n"}) as place:
        solo = place.serve()
        session = solo.open(settings={"gate": "free"})["session"]
        solo.write_wake(2, "still here")
        solo.ask("turn.send", text="go")
        wait_for(lambda: place.read("count.txt"))
        solo.kill()
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.ask("turn.wait")["text"] == "Recovered."
            assert place.read("count.txt") == "once\n"  # an effect is never repeated
            assert [t["status"] for t in solo.ask("turn.list")][:2] == ["interrupted", "done"]
            solo.event("wake", kind="timer")  # and what it waited for is still waited for
            wait_for(lambda: len(model.requests) == 3)
    model.close()


def test_background_command_lost_in_a_crash_is_reported():
    model = Model(script(Say(calls=[call("execute_command", command="echo partial; for i in 1 2 3 4 5 6 7 8 9; do sleep 0.3; echo $i >> late.txt; done", background=True)]), Say("waiting"), Say("noted")))
    with Place(model) as place:
        solo = place.serve()
        session = solo.open(settings={"gate": "free"})["session"]
        solo.turn("go")
        time.sleep(0.2)
        solo.kill()
        with place.serve() as solo:
            solo.open(resume=session)
            wait_for(lambda: len(model.requests) == 3)
            assert "did not survive it" in text_of(model.requests[2]["body"])
            before = place.read("late.txt")
            time.sleep(0.8)
            assert place.read("late.txt") == before  # and that is true: nothing goes on behind its back
            solo.event("notice")
    model.close()


def test_command_cut_off_by_a_crash_does_not_go_on_writing():
    """The program is killed, its command is not. If that went on, its later writes would look like the
    person's own work to `rewind`."""
    model = Model(script(Say(calls=[call("execute_command", command="echo 1 >> log.txt; sleep 1; echo 2 >> log.txt")]), Say("done")))
    with Place(model, {"a.txt": "a\n"}) as place:
        solo = place.serve()
        session = solo.open(settings={"gate": "free"})["session"]
        solo.ask("turn.send", text="go")
        wait_for(lambda: os.path.exists(os.path.join(place.project, "log.txt")))
        solo.kill()
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.ask("turn.wait")["status"] == "done"
            time.sleep(1.2)
            assert place.read("log.txt") == "1\n"
            assert solo.ask("rewind", turn=1)["conflicts"] == []
            assert not os.path.exists(os.path.join(place.project, "log.txt"))
    model.close()


def test_a_killed_session_opens_although_its_lock_lingers():
    """A command that was just being started when the program was killed holds the session's lock too, for
    the moment until it runs. Whoever starts again at once must not be told that the session is in use."""
    import fcntl
    import threading
    model = Model(script(Say("one"), Say("two")))
    with Place(model) as place:
        solo = place.serve()
        session = solo.open()["session"]
        solo.turn("first")
        solo.kill()
        with open(os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")) as held:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
            threading.Timer(0.15, lambda: fcntl.flock(held, fcntl.LOCK_UN)).start()
            with place.serve() as solo:
                solo.open(resume=session)
                assert solo.turn("second")["text"] == "two"
    model.close()


def test_a_torn_journal_line_is_cut_off():
    model = Model(script(Say("one"), Say("two")))
    with Place(model) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            solo.turn("first")
            with place.serve() as other:
                refused("session_busy", lambda: other.open(resume=session))
        journal = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")
        with open(journal, "a") as f:
            f.write('{"t":"item","item":{"role":"us')
        with place.serve() as solo:
            solo.open(resume=session[:12])
            assert solo.turn("second")["text"] == "two"
            assert [m["role"] for m in model.requests[-1]["body"]["messages"]] == ["user", "assistant", "user"]
        with open(journal) as f:
            for line in f:
                json.loads(line)
        with open(journal) as f:
            lines = f.readlines()
        with open(journal, "w") as f:
            f.writelines(lines[:2] + ["garbage\n"] + lines[2:])
        with place.serve() as solo:
            refused("bad_session", lambda: solo.open(resume=session))
    model.close()


def test_retries_only_what_did_no_work():
    model = Model(script(Say(status=429, headers={"Retry-After": "1"}), Say(status=503), Say("got through")))
    with Place(model) as place, place.serve() as solo:
        solo.open()
        started = time.monotonic()
        done = solo.turn("go")
        assert done["text"] == "got through" and time.monotonic() - started >= 1
        assert done["receipt"]["requests"] == 3 and done["receipt"]["resent"] == 0
        assert done["receipt"]["cost_micro_usd"] == 20  # the refused ones cost nothing
        assert solo.ask("stats")["providers"][0]["rate_limited"] == 1
    model.close()

    # A reply that breaks off may have been paid for: AGENTS.md, rule 7. It is not asked for again.
    model = Model(lambda body, n: Say("breaks off", chunk=3, cut=3) if n == 0 else Say("later"))
    with Place(model) as place, place.serve() as solo:
        solo.open()
        done = solo.turn("go")
        assert done["status"] == "unknown_outcome" and len(model.requests) == 1, done
        assert done["receipt"]["resent"] == 0 and done["receipt"]["tokens"]["known"] is False
        assert solo.turn("again")["text"] == "later"  # the session is still good
    model.close()

    # Unless the person has said so, and then as often as they said.
    model = Model(script(Say("partial answer that breaks", chunk=5, cut=4), Say("whole answer")))
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"resend_unknown": 1})
        done = solo.turn("go")
        assert done["text"] == "whole answer" and done["receipt"]["resent"] == 1
        assert done["receipt"]["tokens"]["known"] is False  # the broken one may be billed, and nobody knows how much
        solo.event("text.reset")
    model.close()

    model = Model(lambda body, n: Say("breaks every time", chunk=3, cut=3) if n < 2 else Say("later"))
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"resend_unknown": 1})
        done = solo.turn("go")
        assert done["status"] == "unknown_outcome" and len(model.requests) == 2
        assert solo.turn("again")["text"] == "later"  # the session is still good
    model.close()

    model = Model(script(Say(status=400, body={"error": {"message": "no such thing"}}), Say("fine")))
    with Place(model) as place, place.serve() as solo:
        solo.open()
        done = solo.turn("go")
        assert done["status"] == "refused" and "no such thing" in done["receipt"]["error"] and len(model.requests) == 1
    model.close()


def test_unreachable_provider():
    model = Model(script(Say("x")))
    with Place(model) as place:
        model.close()
        place.env["ANTHROPIC_BASE_URL"] = "http://127.0.0.1:1"
        with place.serve() as solo:
            solo.open()
            solo.ask("turn.send", text="go")
            solo.event("notice")
            solo.ask("turn.cancel")
            assert solo.ask("turn.wait")["status"] == "cancelled"
        place.env["ANTHROPIC_BASE_URL"] = "http://192.0.2.1"
        with place.serve() as solo:
            refused("insecure_url", lambda: solo.open())


def test_budgets_hold():
    model = Model(lambda body, n: Say("more", [call("list_files", path=".")]))
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"max_requests": 3})
        done = solo.turn("go")
        assert done["status"] == "over_budget" and len(model.requests) == 3
        assert solo.ask("session.info")["budget"]["requests"] == 3
        solo.ask("session.set", settings={"max_requests": 0, "max_cost_micro_usd": 50})
        done = solo.turn("go on")  # the most the next request could cost does not fit
        assert done["status"] == "over_budget" and len(model.requests) == 3
        solo.ask("session.set", settings={"max_cost_micro_usd": 0, "max_rounds": 2})
        assert solo.turn("again")["status"] == "round_limit"
        refused("bad_setting", lambda: solo.ask("session.set", settings={"modle": "x"}))
    model.close()


def test_a_loop_is_noticed():
    model = Model(lambda body, n: Say("", [call("read_file", path="nope.txt")]))
    with Place(model) as place, place.serve() as solo:
        solo.open()
        done = solo.turn("go")
        assert done["status"] == "stuck" and len(model.requests) == 6
        assert "three times" in json.dumps(model.requests[3]["body"])
    model.close()


def test_long_conversation_is_shortened():
    def answer(body, n):
        if len(json.dumps(body)) > 60000:
            return Say(status=400, body={"error": {"message": "prompt is too long: 99999 tokens > 1000 maximum"}})
        return Say(f"answer {n}", thinking="hm")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open()
        for i in range(8):
            done = solo.turn(f"question {i} " + "x" * 9000)
            assert done["status"] == "done", done
        last = model.requests[-1]["body"]["messages"]
        assert "shortened" in last[0]["content"][0]["text"] and "question 0" in last[0]["content"][0]["text"]
        assert "question 7" in text_of(model.requests[-1]["body"])
        # Going back to before that point brings the original words back.
        solo.ask("rewind", turn=2, files=False)
        solo.turn("short")
        first = model.requests[-1]["body"]["messages"]
        assert first[0]["content"][0]["text"].startswith("question 0") and len(first) == 3
        assert first[1]["content"][0] == {"type": "thinking", "thinking": "hm", "signature": "sig-hm"}
    model.close()


def test_changing_the_provider_midway():
    def answer(body, n):
        return Say(calls=[call("list_files")], thinking="secret thought") if n == 0 else Say("done", thinking="more")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open()
        solo.turn("one")
        solo.ask("session.set", settings={"provider": "openai", "model": "gpt-6-luna"})
        assert solo.turn("two")["text"] == "done"
        items = model.requests[-1]["body"]["input"]
        assert [i.get("type") or i["role"] for i in items] == ["user", "function_call", "function_call_output", "assistant", "user"]
        assert "secret thought" not in json.dumps(items)
        solo.ask("session.set", settings={"provider": "anthropic", "model": "claude-haiku-5-5"})
        solo.turn("three")
        messages = model.requests[-1]["body"]["messages"]
        assert messages[1]["content"][0]["type"] == "thinking"  # its own content is back
    model.close()


def test_approvals():
    def answer(body, n):
        if n in (0, 3):
            return Say(calls=[call("execute_command", command="echo hi > made.txt")])
        if n == 1:
            assert "did not allow" in results(body)["call_0_0"]["content"]
            return Say("no then")
        return Say("ok")

    model = Model(lambda body, n: answer(body, n))
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "workspace"})
        solo.ask("turn.send", text="go")
        ask = solo.event("approval")
        assert ask["subject"] == "echo hi > made.txt"
        solo.ask("approval.answer", id=ask["id"], allow=False)
        solo.ask("turn.wait")
        assert place.read("made.txt") is None
        solo.turn("wait")
        solo.ask("turn.send", text="again")
        ask = solo.event("approval", after=solo.events.index(ask) + 1)
        solo.ask("approval.answer", id=ask["id"], allow=True)
        solo.ask("turn.wait")
        assert place.read("made.txt") == "hi\n"
        refused("no_approval", lambda: solo.ask("approval.answer", id="ask_x", allow=True))
        # Rules decide before the mode does.
    place = None
    model.close()

    model = Model(script(Say(calls=[call("execute_command", command="echo a > a.txt"), call("execute_command", command="rm -rf src/x")]), Say("ok")))
    with Place(model) as place:
        place.config("solo.json", {"rules": [{"tool": "execute_command", "match": "echo *", "action": "allow"}, {"tool": "*", "match": "rm *", "action": "reject"}]})
        done = place.run("-x", "go")  # nobody to ask
        assert done.returncode == 0, done.stderr
        assert place.read("a.txt") == "a\n"
        assert "Not allowed: a rule for * rm *" in json.dumps(model.requests[1]["body"])
    model.close()


def test_hooks():
    model = Model(script(Say(calls=[call("execute_command", command="touch forbidden"), call("execute_command", command="touch fine")]), Say("first end"), Say("second end")))
    check = 'python3 -c \'import json,sys; e=json.load(sys.stdin); assert e["tool_name"]=="Bash" and e["session_id"] and e["cwd"]; c=e["tool_input"]["command"]; print(json.dumps({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny" if "forbidden" in c else "allow","permissionDecisionReason":"not that"}}))\''
    with Place(model, {".codex/hooks.json": json.dumps({"hooks": {
            "PreToolUse": [{"matcher": "Bash|Edit", "hooks": [{"type": "command", "command": check}]}],
            "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo the build is red"}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "echo write a summary >&2; exit 2"}]}]}})}) as place, place.serve() as solo:
        solo.open(settings={"gate": "workspace"})
        hooks = solo.ask("hooks")
        assert len(hooks) == 3 and not any(h["trusted"] for h in hooks)  # a project's hooks wait for a person
        for hook in hooks:
            solo.ask("hooks", id=hook["id"], trust=True)
        assert solo.turn("go")["text"] == "second end"
        assert place.read("fine") == "" and place.read("forbidden") is None
        assert "the build is red" in text_of(model.requests[0]["body"])
        assert "not that" in json.dumps(model.requests[1]["body"]) and "write a summary" in text_of(model.requests[2]["body"])
    model.close()


def test_verify_sends_a_failure_back():
    def answer(body, n):
        if n == 0:
            return Say(calls=[call("write_file", path="n.txt", content="1\n")])
        if n == 2:
            assert "failed after your turn" in text_of(body) and "want 2" in text_of(body)
            return Say(calls=[call("write_file", path="n.txt", content="2\n")])
        return Say("done")

    model = Model(answer)
    with Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "free", "verify": "grep -q 2 n.txt || { echo want 2; exit 1; }", "bench": "echo result: 12.5 ms"})
        solo.ask("turn.send", text="go")
        done = solo.ask("turn.wait")
        assert place.read("n.txt") == "2\n" and len(model.requests) == 4
        assert done["receipt"]["origin"] == "verify" and done["receipt"]["tests"][-1]["passed"] is True
        assert done["receipt"]["benchmark"] == {"command": "echo result: 12.5 ms", "value": 12.5}
        assert solo.ask("receipts")[0]["tests"][0]["passed"] is False
    model.close()


def test_socket_is_shared_and_private():
    model = Model(script(Say("hello all", chunk=2)))
    with Place(model) as place:
        from harness import BINARY, Client
        path = os.path.join(place.top, "solo.sock")
        server = subprocess.Popen([BINARY, "serve", "--socket", path], cwd=place.project, env=place.env, stderr=subprocess.PIPE, text=True)
        with Client(place, path) as one, Client(place, path) as two:
            assert os.stat(path).st_mode & 0o777 == 0o600
            session = one.open()["session"]
            two.ask("turn.send", session=session, text="hi")
            assert one.ask("turn.wait", session=session)["text"] == "hello all"
            one.event("turn.end")
            two.event("turn.end")
            assert "".join(e["text"] for e in one.events if e["event"] == "text") == "hello all"
            seqs = [e["seq"] for e in one.events]
            assert seqs == sorted(seqs) and len(set(seqs)) == len(seqs)
            missed = two.ask("events", since=seqs[2])
            assert missed["gap"] is False and [e["seq"] for e in missed["events"]] == [e["seq"] for e in one.events if e["seq"] > seqs[2]]
            assert {m["name"] for m in two.ask("methods")} >= {"turn.send", "rewind", "swarm.start"}
            refused("no_method", lambda: one.ask("nonsense"))
            one.write("this is not json\n")
            assert one.ask("hello")["protocol"] == "recode-solo@v1"
            one.ask("shutdown")
        assert server.wait(10) == 0 and not os.path.exists(path)
    model.close()


def test_models_and_sessions_are_listed():
    model = Model(script(Say("x")))
    with Place(model) as place, place.serve() as solo:
        solo.open()
        solo.turn("remember me")
        assert [m["id"] for m in solo.ask("models")["models"]] == ["claude-haiku-5-5", "mock-1"]
        listed = solo.ask("session.list")
        assert listed[0]["text"] == "remember me" and listed[0]["turns"] == 1 and listed[0]["open"]
    model.close()


def test_killed_again_and_again():
    """Killed at random moments, four times per session. Whatever the moment: the session opens, no command
    runs twice, the provider is never sent a call without its result, and going back leaves nothing."""
    import random

    def session(seed):
        chance = random.Random(seed)

        def answer(body, n):
            messages = body["messages"]
            for at, message in enumerate(messages):
                calls = [p["id"] for p in message["content"] if p.get("type") == "tool_use"]
                if calls:
                    assert [p.get("tool_use_id") for p in messages[at + 1]["content"]] == calls
            done = sum(p.get("type") == "tool_use" for m in messages for p in m["content"])
            if done >= 12:
                return Say("finished")
            return Say("w", [call("execute_command", command=f"echo {n} >> log.txt; sleep 0.0{chance.randrange(5)}"), call("read_file", path="a.txt"),
                             call("write_file", path=f"n{done}.txt", content="x")], gap=0.003)

        with Model(answer) as model, Place(model, {"a.txt": "a\n", "mine.txt": "mine\n"}) as place:
            solo = place.serve()
            id = solo.open(settings={"gate": "free"})["session"]
            solo.ask("turn.send", text="go")
            for _ in range(4):
                time.sleep(chance.uniform(0, 0.25))
                solo.kill()
                solo = place.serve()
                solo.open(resume=id)
            if solo.ask("turn.list"):  # else it was killed before the message was on disk
                done = solo.ask("turn.wait")
                assert (done["status"], done["text"]) == ("done", "finished"), (seed, done)
                lines = place.read("log.txt").split()
                assert len(lines) == len(set(lines)), (seed, lines)
                assert solo.ask("rewind", turn=1)["conflicts"] == []
                assert sorted(f for f in os.listdir(place.project) if f != ".git") == ["a.txt", "mine.txt"], seed
            solo.close()

    for seed in range(8):
        session(seed)
