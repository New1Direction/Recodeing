"""Going back after a crash, in the middle of it, and beside others: what comes back, what stays, and what is said.
Nothing here depends on speed: where a test kills solo in the middle of something, each outcome is a right one."""

import json
import os
import subprocess

from e2e_agent import script
from e2e_crash import LATE, START, begun, has_ended, is_written_late, notices
from e2e_leftover import runner
from harness import Place, wait_for
from mock_model import Model, Say, call


def journal(place, session):
    return os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")


def ran(command, *more):
    return Model(script(Say(calls=[call("execute_command", command=command)]), Say("ok"), *more))


def test_a_file_that_goes_out_of_sight_is_in_the_receipt_and_named():
    with ran("echo local.txt > .gitignore; echo garbage > local.txt") as model, Place(model, {"a.txt": "a\n"}, git=True) as place:
        place.write("local.txt", "mine\n")
        with place.serve() as solo:
            solo.open(settings={"gate": "free"})
            receipt = solo.turn("go")["receipt"]
            assert {"path": "local.txt", "status": "U", "added": None, "removed": None} in receipt["files"], receipt["files"]
            assert "local.txt is no longer recorded" in solo.ask("diff")["diff"]
            back = solo.ask("rewind", turn=1)
            assert back["conflicts"] == ["local.txt"] and place.read("local.txt") == "garbage\n", back
            # What was in it can be had again.
            os.rename(place.path("local.txt"), place.path("aside.txt"))
            solo.ask("restore", snapshot=receipt["snapshots"]["before"], paths=["local.txt"])
            assert place.read("local.txt") == "mine\n" and place.read("aside.txt") == "garbage\n"


# --- cut off in the middle of it ------------------------------------------------------------------

MANY = {f"f/{i:04d}.txt": f"old {i}\n" for i in range(1200)}


def in_the_middle(place, back):
    """A turn that changed every file, and a solo killed when the first of them is back. The session, and
    whether it was faster and had finished."""
    solo = place.serve()
    session = solo.open(settings={"gate": "free"})["session"]
    assert solo.turn("go")["status"] == "done"
    solo.write(json.dumps({"id": "r", "method": "rewind", "params": {"turn": 1, **back}}) + "\n")
    wait_for(lambda: place.read("f/0000.txt") == MANY["f/0000.txt"])
    solo.kill()
    with open(journal(place, session)) as f:
        return session, '"t":"rewind"' in f.read()


def test_a_rewind_that_was_cut_off_is_finished():
    for back in ({}, {"exact": True}):
        with ran("for i in f/*.txt; do echo new > $i; done; echo made > made.txt", Say("next")) as model, Place(model, MANY) as place:
            session, was_done = in_the_middle(place, back)
            place.write("f/1199.txt", "typed since\n")
            place.write("mine.txt", "made since\n")
            with place.serve() as solo:
                solo.open(resume=session)
                assert solo.ask("turn.list") == [], back
                assert all(place.read(name) == text for name, text in MANY.items() if name != "f/1199.txt"), back
                assert place.read("made.txt") is None and place.read("f/1199.txt") == "typed since\n" and place.read("mine.txt") == "made since\n"
                told = [text for text in notices(solo) if "went back to before turn 1" in text]
                assert len(told) == (not was_done), notices(solo)
                assert was_done or ("f/1199.txt" in told[0] and "f/1198.txt" not in told[0]), notices(solo)
                solo.turn("and now")
                assert "go" not in [part["text"] for message in model.requests[-1]["body"]["messages"] for part in message["content"] if "text" in part]
            with place.serve() as solo:
                solo.open(resume=session)
                assert len(solo.ask("turn.list")) == 1 and not any("went back" in text for text in notices(solo))


def test_a_rewind_is_finished_wherever_it_was_cut_off():
    """What each point of it leaves on disk is written here by hand: the intention, and none, some or all of the files."""
    for done in ((), ("a.txt",), ("a.txt", "b.txt", "made.txt")):
        with ran("echo new > a.txt; echo new > b.txt; echo made > made.txt") as model, Place(model, {"a.txt": "a\n", "b.txt": "b\n"}) as place:
            with place.serve() as solo:
                session = solo.open(settings={"gate": "free"})["session"]
                solo.turn("go")
            for name in done:
                os.unlink(place.path(name)) if name == "made.txt" else place.write(name, name[0] + "\n")
            with open(journal(place, session), "a") as f:
                f.write(json.dumps({"t": "rewinding", "to": 1}) + "\n")
            with place.serve() as solo:
                solo.open(resume=session)
                assert solo.ask("turn.list") == [], done
                assert [place.read(name) for name in ("a.txt", "b.txt", "made.txt")] == ["a\n", "b\n", None], done
                assert [text for text in notices(solo) if "left as" in text] == [], notices(solo)


def test_a_rewind_that_failed_is_not_done_later():
    """It was refused, or the work went on without it: then the next start has nothing to finish."""
    with ran("echo new > a.txt", Say("next")) as model, Place(model, {"a.txt": "a\n"}) as place:
        with place.serve() as solo:
            session = solo.open(settings={"gate": "free"})["session"]
            solo.turn("go")
        with open(journal(place, session), "a") as f:
            f.write(json.dumps({"t": "rewinding", "to": 1}) + "\n")
            f.write(json.dumps({"t": "rewinding", "to": 0}) + "\n")
        with place.serve() as solo:
            solo.open(resume=session)
            assert len(solo.ask("turn.list")) == 1 and place.read("a.txt") == "new\n"


# --- what others did after a crash ----------------------------------------------------------------

def crashed(place, **settings):
    """A session that was killed in a turn that had made from_a.txt and changed ours.txt. Whoever notes the end of solo has done so."""
    solo, session = begun(place, **settings)
    solo.kill()
    wait_for(lambda: place.watchers() == [])
    return session


A_TURN = "echo a > from_a.txt; echo a >> ours.txt; echo $$ > started; sleep 20"
FILES = {"ours.txt": "0\n", "mine.txt": "v1\n", "old.txt": "old\n", "src/x.c": "x\n"}


def gone_back(solo, **more):
    back = solo.ask("rewind", turn=1, **more)
    return back, {name: sorted(back[name]) for name in ("written", "deleted", "conflicts")}


def test_what_another_session_did_after_a_crash_stays():
    """It looks at the project when it starts, and that is what the turn is held to have left."""
    def answer(body, n):
        return [Say(calls=[call("execute_command", command=A_TURN)]),
                Say(calls=[call("execute_command", command="echo b > from_b.txt; echo b > src/x.c; rm old.txt")]), Say("B is done"), Say("next")][min(n, 3)]
    with Model(answer) as model, Place(model, FILES) as place:
        session = crashed(place)
        with place.serve() as solo:
            solo.open(settings={"gate": "free"})
            solo.turn("go")
        place.write("mine.txt", "typed later\n")
        place.write("new.txt", "made later\n")
        with place.serve() as solo:
            solo.open(resume=session)
            _, back = gone_back(solo)
            assert back == {"written": ["ours.txt"], "deleted": ["from_a.txt", "started"], "conflicts": []}, back
        assert place.read("ours.txt") == "0\n" and place.read("from_a.txt") is None
        assert [place.read(name) for name in ("from_b.txt", "src/x.c", "mine.txt", "new.txt", "old.txt")] == ["b\n", "b\n", "typed later\n", "made later\n", None]


def test_what_the_person_did_after_a_crash_stays():
    """Nobody looked at the project in between. What changed after solo had ended is left alone and named."""
    with ran(A_TURN, Say("next"), Say("next")) as model, Place(model, FILES) as place:
        elsewhere = os.path.join(place.top, "photos")
        os.makedirs(os.path.join(elsewhere, "2025"))
        with open(os.path.join(elsewhere, "2025/one.jpg"), "w") as f:
            f.write("a photo\n")
        session = crashed(place)
        place.write("mine.txt", "typed later\n")
        place.write("src/new.c", "made later\n")
        place.write("ours.txt", "typed over what the agent wrote\n")
        os.rename(elsewhere, place.path("photos"))  # the files in it have not changed for that
        for start in range(2):  # the second one goes by what the first has noted
            with place.serve() as solo:
                solo.open(resume=session)
                if start == 0:
                    continue
                _, back = gone_back(solo)
                assert back == {"written": [], "deleted": ["from_a.txt", "started"],
                                "conflicts": ["mine.txt", "ours.txt", "photos/2025/one.jpg", "src/new.c"]}, back
        assert [place.read(name) for name in ("mine.txt", "src/new.c", "ours.txt", "photos/2025/one.jpg")] == [
            "typed later\n", "made later\n", "typed over what the agent wrote\n", "a photo\n"]


def test_without_a_sign_of_when_solo_ended_nothing_is_guessed():
    """As it is with a session of 1.31.0, or when the process that notes the end was killed too: what the journal does not
    vouch for is left."""
    with ran(A_TURN, Say("next")) as model, Place(model, FILES) as place:
        solo, session = begun(place)
        solo.kill(alone=False)
        place.write("mine.txt", "typed later\n")
        running = os.path.join(place.env["RECODE_HOME"], "data/solo/running")
        os.unlink(os.path.join(running, session))
        with place.serve() as solo:
            solo.open(resume=session)
            _, back = gone_back(solo)
            assert "mine.txt" in back["conflicts"] and "mine.txt" not in back["written"], back
        assert place.read("mine.txt") == "typed later\n"


def test_what_solo_was_running_ends_when_it_is_killed():
    """Without a next start. That one says it, whichever session it is of."""
    for booth in (True, False):
        for same in (True, False):
            command = f"{START}; python3 runner.py; {LATE}"
            with ran(command, Say("next")) as model, Place(model, {**FILES, "runner.py": runner()}) as place:
                solo, session = begun(place, booth=booth)
                worker = wait_for(lambda: place.read("runner") and int(place.read("worker")))
                solo.kill()
                wait_for(lambda: has_ended(worker) and has_ended(int(place.read("started"))))
                assert not is_written_late(place)
                with place.serve() as solo:
                    solo.open(**({"resume": session} if same else {}))
                    assert [text for text in notices(solo) if "stopped 1 command that" in text], notices(solo)
                with place.serve() as solo:
                    solo.open()
                    assert notices(solo) == [], notices(solo)


def test_what_a_swarm_was_running_ends_when_it_is_killed():
    with Model(None) as model, Place(model, FILES) as place:
        command = f"cd '{place.project}'; {START}; {LATE}"  # with the sandbox off, a copy is not all it can write to
        model.answer = script(Say(calls=[call("execute_command", command=command)]), Say("ok"))
        solo = place.serve()
        solo.ask("swarm.start", workspace=place.project, task="t", agents=1, settings={**place.settings, "gate": "free", "booth": False}, checks=[])
        wait_for(lambda: (place.read("started") or "").strip())
        solo.kill()
        wait_for(lambda: has_ended(int(place.read("started"))))
        assert not is_written_late(place)


def test_who_waits_for_the_end_of_solo_ends_with_it():
    with ran("true", Say("on"), Say("on")) as model, Place(model, FILES) as place:
        with place.serve() as solo:
            session = solo.open(settings={"gate": "free"})["session"]
            assert place.watchers() == []
            solo.turn("go")
            solo.turn("on")
            assert len(place.watchers()) == 1
            solo.ask("session.close", session=session)
            assert place.watchers() == []
            solo.open(resume=session)
            solo.turn("on")
        assert place.watchers() == []
