"""What an earlier run was doing when it was killed must not go on under the next one. A command that
does changes files after they were looked at, and going back then leaves them as it made them.

Solo has a small process that waits for its end and stops what it was running. That one is killed too here, so that
all of it is left to the next start. What it does itself is in e2e_back.py.

No test here depends on how fast something is: whatever is still running waits for the file `go`, which
is made only after the session was opened again and rewound."""

import json
import os
import subprocess
import time

import harness
from e2e_agent import script
from harness import Place, wait_for
from mock_model import Model, Say, call

# Ends by itself after a while, so that a test that fails leaves nothing running for good.
WAIT_FOR = "for i in $(seq 300); do [ -e {} ] && break; sleep 0.05; done"
LATE = WAIT_FOR.format("go") + "; echo x > late.txt"
START = "echo $$ > started"
DETACHED = """import os, time
if os.fork() == 0:
    os.setsid()
    if os.fork() == 0:
        with open("started", "w") as f: f.write(str(os.getpid()))
        for i in range(300):
            if os.path.exists("go"): break
            time.sleep(0.05)
        open("late.txt", "w").close()
    os._exit(0)
time.sleep(30)
"""


def notices(solo):
    return [e["text"] for e in solo.events if e["event"] == "notice"]


def begun(place, **settings):
    """Starts a turn and waits until a command of it says that it runs."""
    solo = place.serve()
    session = solo.open(settings={"gate": "free", "recover": False, **settings})["session"]
    solo.ask("turn.send", text="go")
    wait_for(lambda: (place.read("started") or "").strip())
    return solo, session


def is_written_late(place, seconds=1.0):
    place.write("go", "")
    end = time.monotonic() + seconds
    while time.monotonic() < end and place.read("late.txt") is None:
        time.sleep(0.02)
    return place.read("late.txt") is not None


def has_ended(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def goes_on(command, ends=False, hooks=None, seconds=1.0):
    """Kills solo while `command` runs, opens the session again and goes back. Does anything write then?
    With `ends` the command itself, which waits for the file `end`, is over before the session is opened."""
    calls = [call("write_file", path="made.txt", content="x")] if hooks else [call("execute_command", command=command)]
    with Model(script(Say(calls=calls), Say("ok"))) as model, Place(model, {"a.txt": "a\n", "detach.py": DETACHED}) as place:
        if hooks:
            place.config("hooks.json", {"hooks": {hooks: [{"hooks": [{"type": "command", "command": command}]}]}})
        solo, session = begun(place)
        solo.kill(alone=False)
        if ends:
            place.write("end", "")
            wait_for(lambda: has_ended(int(place.read("started"))))
        if hooks:
            place.config("hooks.json", {})
        with place.serve() as solo:
            solo.open(resume=session)
            solo.ask("rewind", turn=1)
            return is_written_late(place, seconds), notices(solo)


def test_a_command_killed_before_it_was_noted_does_not_go_on():
    """Which process a command is was written down only after it ran. Whoever was killed in between left one
    that nobody knew of. A pipe that nobody reads in the place of that note held solo exactly there. Records
    have names of their own now, so solo is just killed; test_leftover.cpp stops it at each point."""
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo = place.serve()
        session = solo.open(settings={"gate": "free", "recover": False, "verify": f"{START}; {LATE}"})["session"]
        note = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "out", "check.pid")
        os.mkfifo(note)
        solo.ask("turn.send", text="go")
        wait_for(lambda: place.read("started") is not None)
        solo.kill(alone=False)
        os.unlink(note)
        with place.serve() as solo:
            solo.open(resume=session)
            solo.ask("rewind", turn=1)
            assert not is_written_late(place)


def test_what_a_command_started_is_stopped_although_the_command_has_ended():
    late, said = goes_on(f"({LATE}) & {START}; {WAIT_FOR.format('end')}", ends=True)
    assert not late, said
    assert any("stopped 1 command that" in text for text in said), said


def test_a_job_in_a_group_of_its_own_is_stopped():
    late, said = goes_on(f"set -m; ({LATE}) & {START}; sleep 30")
    assert not late, said


def test_a_hook_is_stopped_like_a_command():
    for event in ("PreToolUse", "PostToolUse"):
        late, said = goes_on(f"{START}; {LATE}", hooks=event)
        assert not late, (event, said)


def test_leftovers_are_stopped_before_anything_else_runs():
    with Model(script(Say(calls=[call("execute_command", command=f"{START}; {LATE}")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = begun(place)
        solo.kill(alone=False)
        place.config("hooks.json", {"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "touch go; sleep 0.5"}]}]}})
        with place.serve() as solo:
            solo.open(resume=session)
            assert place.read("go") is not None and place.read("late.txt") is None


def test_a_job_does_not_outlive_its_command():
    """Without any crash. A job in a group of its own went on after its command had ended."""
    job = f"set -m; ({LATE}) & {START}; sleep 0.2"
    for how, settings, one in (("command", {}, call("execute_command", command=job)),
                               ("background", {}, call("execute_command", command=job, background=True)),
                               ("check", {"verify": job}, call("write_file", path="made.txt", content="x"))):
        with Model(script(Say(calls=[one]), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            solo.open(settings={"gate": "free", **settings})
            solo.turn("go")
            if how == "background":
                solo.event("command.end")
                solo.ask("turn.wait")
            assert (place.read("started") or "").strip()
            solo.ask("rewind", turn=1)
            assert not is_written_late(place), how


def test_what_outlives_its_command_is_named():
    """A program that left the command's session, as a daemon does, is not stopped. Whoever goes back has to
    know that it still runs, and which one it is. Also after a clean end, and no longer than it is true."""
    detach = DETACHED.replace("time.sleep(30)", "")
    calls = [call("execute_command", command="python3 detach.py; while [ ! -s started ]; do sleep 0.01; done")]
    with Model(script(Say(calls=calls), Say("ok"))) as model, Place(model, {"a.txt": "a\n", "detach.py": detach}) as place:
        def said(solo):
            return [text for text in notices(solo) if "still running" in text and f"(pid {pid})" in text]
        with place.serve() as solo:
            session = solo.open(settings={"gate": "free"})["session"]
            assert solo.turn("go")["status"] == "done"
            pid = int(place.read("started"))
            assert len(said(solo)) == 1, notices(solo)
            assert f"(pid {pid})" in json.dumps(model.requests[1]["body"]["messages"][-1])  # the model knows it too
            solo.ask("rewind", turn=1)
            assert len(said(solo)) == 2, notices(solo)
        with place.serve() as solo:
            solo.open(resume=session)
            assert len(said(solo)) == 1 and not has_ended(pid), notices(solo)
            assert is_written_late(place, 20)
            wait_for(lambda: has_ended(pid))
        with place.serve() as solo:
            solo.open(resume=session)
            assert not any("still" in text for text in notices(solo)), notices(solo)


def test_what_detached_itself_is_said_to_be_still_running():
    """It left the command's session on purpose, as a daemon does, and is not followed. That is said when the
    session is opened, and again by a rewind, since what was put back may not stay as it is."""
    late, said = goes_on("python3 detach.py", seconds=20)
    assert late, "it was stopped after all: then docs/SOLO.md can promise more"
    assert len([text for text in said if "still running" in text]) == 2, said


def test_a_command_runs_only_while_its_record_is_there():
    """The other half of the promise: solo removes the record before it reads it, so a process that comes
    too late to write into it must not become the command."""
    with Place() as place:
        def launched(record):
            return subprocess.run([harness.BINARY, "__noted", record, "/bin/sh", "-c", "echo ran; cat " + record],
                                  capture_output=True, text=True, timeout=20)
        record = place.path("cmd.pid")
        gone = launched(record)
        assert gone.returncode == 127 and gone.stdout == "" and "could not be put on record" in gone.stderr, gone
        place.write("cmd.pid", "")
        ran = launched(record)
        assert ran.returncode == 0 and ran.stdout.startswith("ran\n") and int(ran.stdout.split()[1]) > 1, ran


def test_a_start_that_was_cut_off_too_does_not_lose_the_work():
    """After a crash solo closes the turn and then goes on with a new one. Killed between the two, the next
    start found a closed turn and nothing to do. What that leaves on disk is written here by hand."""
    closed = json.dumps({"t": "end", "status": "interrupted", "after": "", "inexact": True, "receipt": None}) + "\n"
    for recover in (True, False):
        with Model(script(Say("nobody hears this", delay=60), Say("went on"))) as model, Place(model, {"a.txt": "a\n"}) as place:
            solo = place.serve()
            session = solo.open(settings={"gate": "free", "recover": recover})["session"]
            solo.ask("turn.send", text="go")
            wait_for(lambda: len(model.requests) == 1)
            solo.kill(alone=False)
            with open(os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl"), "a") as f:
                f.write(closed)

            def turns(**more):
                with place.serve() as solo:
                    solo.open(resume=session)
                    solo.ask("turn.wait")
                    if more:
                        solo.ask("rewind", **more)
                    return [turn["status"] for turn in solo.ask("turn.list")]
            if not recover:
                assert turns() == ["interrupted"] and len(model.requests) == 1
                continue
            assert turns() == ["interrupted", "done"]
            assert turns(turn=2) == ["interrupted"]
            assert turns() == ["interrupted"] and len(model.requests) == 2  # it was taken back on purpose


def test_no_record_is_left_when_a_command_has_ended():
    calls = [call("execute_command", command="true"), call("execute_command", command="exit 3"), call("write_file", path="made.txt", content="x")]
    with Model(script(Say(calls=calls), Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        place.config("hooks.json", {"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "true"}]}]}})
        session = solo.open(settings={"gate": "free", "verify": "true"})["session"]
        assert solo.turn("go")["status"] == "done"
        folder = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "out")
        assert [name for name in os.listdir(folder) if name.endswith(".pid")] == []


def test_a_stranger_with_the_same_number_is_left_alone():
    """Process numbers are used again. A record whose process began at another time names somebody else."""
    with Model(script(Say("ok"))) as model, Place(model) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            assert solo.turn("go")["status"] == "done"
        stranger = subprocess.Popen(["sleep", "60"], start_new_session=True)
        try:
            folder = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "out")
            with open(os.path.join(folder, "cmd_old.pid"), "w") as f:
                f.write(f"{stranger.pid} 1.1")
            with place.serve() as solo:
                solo.open(resume=session)
                assert stranger.poll() is None
                assert not any("stopped" in text or "still" in text for text in notices(solo)), notices(solo)
            assert not os.path.exists(os.path.join(folder, "cmd_old.pid"))
        finally:
            stranger.kill()
            stranger.wait()


def test_what_cannot_be_noticed_is_not_said_to_be_stopped():
    """One that left the session and closed what it was given, as daemons do. Nothing shows that it runs."""
    daemon = f"import subprocess, time; subprocess.Popen(['/bin/sh', '-c', {f'{START}; {LATE}'!r}], start_new_session=True); time.sleep(30)"
    calls = [call("execute_command", command="python3 daemon.py")]
    with Model(script(Say(calls=calls), Say("ok"))) as model, Place(model, {"a.txt": "a\n", "daemon.py": daemon}) as place:
        solo, session = begun(place)
        solo.kill(alone=False)
        with place.serve() as solo:
            solo.open(resume=session)
            assert any("stopped 1 command" in text and "may still run" in text for text in notices(solo)), notices(solo)
        assert is_written_late(place)
