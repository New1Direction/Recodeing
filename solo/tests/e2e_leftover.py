"""What a crash left running, seen from other sessions and from swarms, and messages it cut off.
As in e2e_crash.py: whatever still runs waits for the file `go`, so nothing depends on speed, and nobody stops it when
solo is killed, so that it is left to the next start."""

import fcntl
import json
import os
import shutil
import subprocess
import sys
import threading

from e2e_agent import script
from e2e_crash import DETACHED, LATE, START, WAIT_FOR, begun, has_ended, is_written_late, notices
from harness import Place, wait_for
from mock_model import Model, Say, call

RUNS_ON = f"{START}; {LATE}"


def crashed(place, command=RUNS_ON):
    """A session that was killed while its command ran. The command's process number."""
    solo, _ = begun(place)
    solo.kill(alone=False)
    return int(place.read("started"))


def runs(command, *after):
    return Model(script(Say(calls=[call("execute_command", command=command)]), *(after or [Say("ok")] * 4)))


def listed(place):
    folder = os.path.join(place.env["RECODE_HOME"], "data/solo/running")
    return os.listdir(folder) if os.path.isdir(folder) else []


def runner(how="", then="while True: print('tick', flush=True); time.sleep(0.02)", work=("/bin/sh", "-c", LATE)):
    """A program with a worker that keeps the session of the command and none of the files the command was given, as
    Python starts them. It goes on for as long as somebody reads what it prints."""
    return f"""import os, subprocess, sys, time
worker = subprocess.Popen({list(work)!r}{how})
with open("worker", "w") as f: f.write(str(worker.pid))
with open("runner", "w") as f: f.write(str(os.getpid()))
if not os.path.exists("started"):
    with open("started", "w") as f: f.write(str(worker.pid))
{then}
"""


# Started by a program that is gone, with nothing in its environment: no sign of the command is left on it.
MIDDLE = """import subprocess
worker = subprocess.Popen(["/bin/sh", "-c", WORK], env={})
with open("started", "w") as f: f.write(str(worker.pid))
""".replace("WORK", repr(LATE))


def test_a_worker_without_the_files_of_its_command_is_stopped():
    """The program dies of its broken pipe when Solo is killed, and only its worker is left."""
    for how in ({}, {"booth": False}, {"background": True}):
        command = call("execute_command", command="python3 runner.py", **({"background": True} if "background" in how else {}))
        with Model(script(Say(calls=[command]), *[Say("ok")] * 3)) as model, Place(model, {"a.txt": "a\n", "runner.py": runner()}) as place:
            solo, session = begun(place, **{name: value for name, value in how.items() if name == "booth"})
            worker = int(place.read("started"))
            wait_for(lambda: place.read("runner"))
            solo.kill(alone=False)
            wait_for(lambda: has_ended(int(place.read("runner"))))
            assert not has_ended(worker), how
            with place.serve() as solo:
                solo.open(resume=session)
                assert has_ended(worker), (how, notices(solo))
                assert any("stopped 1 command that" in text for text in notices(solo)), (how, notices(solo))
                assert not is_written_late(place), how


def test_a_worker_without_the_files_of_its_command_does_not_outlive_it():
    """Without any crash, in a group of its own."""
    for background in (False, True):
        command = call("execute_command", command="python3 runner.py", background=background)
        program = runner(", process_group=0, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL", then="")
        with Model(script(Say(calls=[command]), *[Say("ok")] * 3)) as model, Place(model, {"a.txt": "a\n", "runner.py": program}) as place, place.serve() as solo:
            solo.open(settings={"gate": "free"})
            solo.turn("go")
            if background:
                solo.event("command.end")
            assert has_ended(int(place.read("started"))), (background, notices(solo))
            assert not is_written_late(place)


def test_what_may_be_somebody_elses_is_named_and_not_stopped():
    files = {"a.txt": "a\n", "runner.py": runner(work=("python3", "middle.py"), then="while True: print('tick', flush=True); time.sleep(0.02)").replace(
        'if not os.path.exists("started"):', "if worker.wait() != 0:"), "middle.py": MIDDLE}
    for background in (False, True):
        command = call("execute_command", command="python3 runner.py", background=background)
        with Model(script(Say(calls=[command]), *[Say("ok")] * 3)) as model, Place(model, files) as place:
            solo, session = begun(place, recover=background)
            worker = int(place.read("started"))
            wait_for(lambda: place.read("runner"))
            solo.kill(alone=False)
            wait_for(lambda: has_ended(int(place.read("runner"))))

            def said(solo):
                return [text for text in notices(solo) if "still running" in text and f"(pid {worker}" in text]
            with place.serve() as solo:
                solo.open(resume=session)
                assert not has_ended(worker) and len(said(solo)) == 1, (background, notices(solo))
                if background:  # and the model is not told that it is over
                    solo.ask("turn.wait")
                    assert heard(model, f"(pid {worker}") == 1 and heard(model, "did not survive") == 0
                solo.ask("rewind", turn=1)
                assert len(said(solo)) == 2, notices(solo)
                assert is_written_late(place, 20)
                wait_for(lambda: has_ended(worker))
            with place.serve() as solo:
                solo.open(resume=session)
                assert notices(solo) == [], notices(solo)
            assert listed(place) == []


def test_a_copy_of_a_session_does_not_touch_the_original():
    """The copy is a session of its own, and what runs is the original's."""
    with runs(f"{START}; {WAIT_FOR.format('go')}; echo finished", Say("done")) as model, Place(model, {"a.txt": "a\n"}) as place:
        first, session = begun(place)
        sessions = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions")
        shutil.copytree(os.path.join(sessions, session), os.path.join(sessions, "solo_copy"))
        shutil.copytree(place.env["RECODE_HOME"], os.path.join(place.top, "other"))
        for name, home in (("solo_copy", place.env["RECODE_HOME"]), (session, os.path.join(place.top, "other"))):
            place.env["RECODE_HOME"] = home
            with place.serve() as second:
                assert second.open(resume=name, changes={"recover": False})["session"] == name
                assert not has_ended(int(place.read("started"))), notices(second)
                assert any(f"(pid {int(place.read('started'))}" in text for text in notices(second)), notices(second)
                assert [turn["status"] for turn in second.ask("turn.list")] == ["interrupted"]
        place.write("go", "")
        with first:
            receipt = first.ask("turn.wait")["receipt"]
            assert receipt["status"] == "done" and receipt["commands"][0]["exit"] == "0", receipt


def test_another_session_in_the_folder_stops_it_too():
    def session(place, solo):
        solo.open(settings={"gate": "free"})

    def deeper(place, solo):
        solo.ask("session.open", workspace=place.path("deep"), settings=place.settings)

    def swarm(place, solo):
        solo.ask("swarm.start", workspace=place.project, task="t", agents=1, checks=["true"], settings=place.settings)
        solo.ask("swarm.status", wait=True)

    for begin in (session, deeper, swarm):
        with runs(RUNS_ON) as model, Place(model, {"a.txt": "a\n", "deep/b.txt": "b\n"}) as place:
            pid = crashed(place)
            with place.serve() as solo:
                begin(place, solo)
                assert has_ended(pid), begin.__name__
                about = [e.get("session") or e.get("swarm") for e in solo.events if "stopped 1 command that" in e.get("text", "")]
                assert len(about) == 1 and about[0], (begin.__name__, solo.events)
                assert not is_written_late(place)


def test_a_swarm_on_the_command_line_says_it():
    with runs(RUNS_ON) as model, Place(model, {"a.txt": "a\n"}) as place:
        pid = crashed(place)
        done = place.run("swarm", "-", text=json.dumps({"task": "t", "agents": 1, "settings": place.settings}))
        assert has_ended(pid) and "- stopped 1 command that" in done.stderr, done


def test_a_session_elsewhere_leaves_it_and_does_not_forget_it():
    with runs(RUNS_ON) as model, Place(model, {"a.txt": "a\n"}) as place:
        pid, other = crashed(place), os.path.join(place.top, "project-2")
        os.mkdir(other)
        with place.serve() as solo:
            solo.ask("session.open", workspace=other, settings=place.settings)
            assert not has_ended(pid) and notices(solo) == []
        with place.serve() as solo:
            solo.open()
            assert has_ended(pid)
        assert listed(place) == []


def test_what_another_solo_is_doing_is_left_alone():
    with runs(RUNS_ON) as model, Place(model, {"a.txt": "a\n"}) as place:
        first, _ = begun(place)
        with first, place.serve() as second:
            second.open()
            second.open()  # and two in one program
            assert not has_ended(int(place.read("started"))) and notices(second) == []
            assert is_written_late(place, 20)
            first.ask("turn.wait")
        assert listed(place) == []


def test_a_lock_that_a_dying_solo_leaves_for_a_moment_hides_nothing():
    """A command that is just being started has every file of its solo open until it runs, also after that was killed."""
    with runs(RUNS_ON) as model, Place(model, {"a.txt": "a\n"}) as place:
        pid = crashed(place)
        name, = listed(place)
        held = open(os.path.join(place.env["RECODE_HOME"], "data/solo/running", name))
        fcntl.flock(held, fcntl.LOCK_EX)
        timer = threading.Timer(0.2, held.close)
        timer.start()
        with place.serve() as solo:
            solo.open()
            assert held.closed and has_ended(pid)
        timer.join()


def test_what_a_swarm_was_doing_is_stopped():
    for kind in ("member", "check"):
        with Place() as place:
            here = f"cd '{place.project}'; {RUNS_ON}"  # with the sandbox off, a copy is not all it can write to
            calls = [call("execute_command", command=here)] if kind == "member" else [call("write_file", path="m.txt", content="x")]
            with Model(script(Say(calls=calls), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as used:
                used.project = place.project
                settings = {**used.settings, "gate": "free", "booth": False}
                solo = used.serve()
                solo.ask("swarm.start", workspace=place.project, task="t", agents=1, settings=settings, checks=[here] if kind == "check" else [])
                wait_for(lambda: (place.read("started") or "").strip())
                solo.kill(alone=False)
                with used.serve() as solo:
                    solo.open()
                    assert has_ended(int(place.read("started"))), kind
                    assert any("stopped 1 command that" in text for text in notices(solo)), (kind, notices(solo))
                    assert not is_written_late(place), kind
                assert listed(used) == []


def test_what_detached_itself_is_named_in_other_sessions_too():
    detach = DETACHED.replace("time.sleep(30)", "")
    with runs("python3 detach.py; while [ ! -s started ]; do sleep 0.01; done") as model, Place(model, {"a.txt": "a\n", "detach.py": detach}) as place:
        with place.serve() as solo:
            solo.open(settings={"gate": "free"})
            solo.turn("go")
            pid = int(place.read("started"))

        def said(solo):
            return [text for text in notices(solo) if "still running" in text and f"(pid {pid})" in text]
        with place.serve() as solo:
            solo.open()
            assert len(said(solo)) == 1, notices(solo)
            solo.turn("go")
            solo.ask("rewind", turn=1)
            assert len(said(solo)) == 2, notices(solo)
            assert is_written_late(place, 20)
            wait_for(lambda: has_ended(pid))
        with place.serve() as solo:
            solo.open()
            assert notices(solo) == []
        assert listed(place) == []


def test_a_stranger_in_a_session_of_the_same_number_is_not_reported():
    """The first process of its session is gone, and nothing in it has the record open: it is somebody else's."""
    stranger = """import os, time
if os.fork() == 0:
    os.setsid()
    member = os.fork()
    if member:
        print(os.getpid(), member, flush=True)
        os._exit(0)
    os.close(1); os.close(2)
    time.sleep(30)
    os._exit(0)
os.wait()
"""
    with Model(script(Say("ok"))) as model, Place(model) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            solo.turn("go")
        leader, member = subprocess.run([sys.executable, "-c", stranger], capture_output=True, text=True, check=True).stdout.split()
        record = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "out", "cmd_old.pid")
        try:
            with open(record, "w") as f:
                f.write(f"{leader} 1.1")
            with place.serve() as solo:
                solo.open(resume=session)
                assert not has_ended(int(member)) and notices(solo) == [], notices(solo)
            assert not os.path.exists(record)
        finally:
            os.kill(int(member), 9)


def heard(model, text):
    """How many messages with `text` the model has been sent, in the newest request."""
    return sum(text in json.dumps(message) for message in model.requests[-1]["body"]["messages"])


def test_a_message_that_arrived_during_a_turn_survives_a_crash():
    """Woken while a turn runs, the agent reads the message only at its next round. Killed before that, the
    journal said that it had been told."""
    ends = call("execute_command", command="while [ ! -e go ]; do sleep 0.01; done; echo it is over", background=True)
    for how, first, wanted in (("timer", [], "look at the deploy"), ("command", [ends], "ended with exit code 0")):
        with Model(script(Say(calls=[*first, call("execute_command", command=f"{START}; sleep 20")]), Say("told"), Say("next"))) as model, \
                Place(model, {"a.txt": "a\n"}) as place:
            solo, session = begun(place, recover=True)
            if how == "timer":
                solo.write_wake(1, "look at the deploy")
            else:
                place.write("go", "")
            solo.event("wake")
            assert solo.ask("waiting") == [] or how == "command"  # it has happened, so nobody waits for it
            solo.kill(alone=False)
            with place.serve() as solo:
                solo.open(resume=session)
                assert solo.ask("turn.wait")["text"] == "told"
                assert heard(model, wanted) == 1, how
            with place.serve() as solo:  # and is not told a second time
                solo.open(resume=session)
                assert solo.turn("go on")["text"] == "next"
                assert heard(model, wanted) == 1 and [t["origin"] for t in solo.ask("turn.list")] == ["user", "wake", "user"], how


def test_a_message_that_was_cancelled_does_not_come_back():
    with runs(f"{START}; sleep 20", Say("on")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = begun(place)
        with solo:
            solo.write_wake(1, "look at the deploy")
            solo.event("wake")
            solo.ask("turn.cancel")
            solo.ask("turn.wait")
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.turn("go on")["text"] == "on" and heard(model, "look at the deploy") == 0


def test_an_impossible_count_does_not_make_the_conversation_short():
    for usage in ({"input_tokens": 2**64 - 1, "output_tokens": 100}, {"input_tokens": 2**64 - 51, "output_tokens": 100}):
        with Model(script(Say("ok", usage=usage), Say("ok"))) as model, Place(model) as place, place.serve() as solo:
            solo.open(settings={"max_tokens": 10**6})
            solo.turn("go")
            assert solo.ask("session.info")["context"]["tokens"] == 2**64 - 1
            assert solo.turn("again")["status"] == "over_budget"


def test_what_a_swarm_leaves_running_is_named_at_its_end():
    detach = DETACHED.replace("time.sleep(30)", "")
    with runs("python3 detach.py; while [ ! -s started ]; do sleep 0.01; done; cat started") as model, Place(model, {"a.txt": "a\n", "detach.py": detach}) as place:
        with place.serve() as solo:
            solo.ask("swarm.start", workspace=place.project, task="t", agents=1, keep=True, settings=place.settings)
            swarm = solo.ask("swarm.status", wait=True)
            copy = os.path.join(place.env["RECODE_HOME"], "data/solo/swarms", swarm["id"], "copies/1")
            with open(os.path.join(copy, "started")) as f:
                pid = int(f.read())
            said = [e for e in solo.events if e["event"] == "swarm.notice" and f"(pid {pid})" in e["text"]]
            assert [e["swarm"] for e in said] == [swarm["id"]], solo.events
        with place.serve() as solo:
            solo.open()
            assert any(f"(pid {pid})" in text for text in notices(solo)), notices(solo)
        open(os.path.join(copy, "go"), "w").close()
        wait_for(lambda: has_ended(pid))
