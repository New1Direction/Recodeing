"""What you say reaches the agent: once `turn.send` has answered that a message arrived, the agent is told it
exactly once, also when solo is killed before it could read it."""

import json
import os
import sys
import time

from e2e_agent import script, text_of
from e2e_crash import START, begun, notices
from e2e_leftover import heard, runs
from e2e_secrets import KEY
from harness import Place, refused, wait_for
from mock_model import Model, Say, call

SLEEPS = f"{START}; sleep 20"
# A hook that says when it was asked, and lets the message pass once the file `go` is there.
SLOW_HOOK = "echo asked >> asked; for i in $(seq 300); do [ -e go ] && break; sleep 0.05; done"


def steered(place, *texts, **settings):
    """A session in the middle of a command, to which these messages were sent meanwhile."""
    solo, session = begun(place, **settings)
    for text in texts:
        assert solo.ask("turn.send", text=text) == {"ok": True, "steering": True}
    return solo, session


def prompt_hook(place, command):
    place.config("hooks.json", {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": command}]}]}})


def last_said(model, count):
    return [text_of(model.requests[-1]["body"], at) for at in range(-count, 0)]


def origins(solo):
    return [turn["origin"] for turn in solo.ask("turn.list")]


def journal_of(place, session):
    with open(os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")) as f:
        return f.read()


def test_a_message_sent_during_a_turn_survives_a_kill():
    with runs(SLEEPS, Say("both"), Say("next")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = steered(place, "mind the tests", "and the docs", recover=True)
        solo.kill()
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.ask("turn.wait")["text"] == "both"
            # Before the work goes on, not after: one of them may say that it should not.
            assert last_said(model, 2) == ["mind the tests", "and the docs"] and len(model.requests) == 2
            assert any("mind the tests" in text and "and the docs" in text for text in notices(solo)), notices(solo)
            assert [e["text"] for e in solo.events if e["event"] == "steer"] == ["mind the tests", "and the docs"]
        with place.serve() as solo:  # and not a second time
            solo.open(resume=session)
            assert solo.turn("go on")["text"] == "next" and origins(solo) == ["user", "recovery", "user"]
            assert heard(model, "mind the tests") == 1 and heard(model, "and the docs") == 1


def test_without_recovery_it_waits_for_your_next_message():
    with runs(SLEEPS, Say("on"), Say("next")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = steered(place, "mind the tests")
        solo.kill()
        for _ in range(2):  # also when that start is itself cut off
            solo = place.serve()
            assert solo.open(resume=session)["queued"] == 1
            assert any("mind the tests" in text and "your next one" in text for text in notices(solo)), notices(solo)
            fork = solo.ask("fork")["id"]
            assert solo.ask("session.info", session=fork)["queued"] == 0  # it was said to the other one
            solo.ask("snapshot", session=session)
            info = solo.ask("session.info", session=session)
            assert info["queued"] == 1 and not info["busy"] and len(model.requests) == 1, info
            solo.kill()
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.turn("go on")["text"] == "on"
            assert last_said(model, 2) == ["mind the tests", "go on"] and len(model.requests) == 2
            solo.turn("and on")
            assert heard(model, "mind the tests") == 1 and origins(solo) == ["user", "user", "user"]


def test_what_waits_for_your_next_message_starts_nothing_else():
    with Model(script(Say("on"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        session = solo.open(settings={"max_wakes": 0})["session"]
        solo.write_wake(1, "look at the deploy")
        solo.event("wake")
        solo.ask("fork", open=False)
        solo.ask("turn.wait", session=session)
        assert solo.ask("session.info")["queued"] == 1 and model.requests == []
        solo.turn("go on")
        assert "look at the deploy" in last_said(model, 2)[0] and last_said(model, 1) == ["go on"]


def test_a_word_from_you_counts_also_behind_something_that_woke_it():
    """What woke the agent once too often begins the turn, and your message goes along with it."""
    with Model(script(Say("on"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"max_wakes": 1})
        for held in (0, 1):
            solo.write_wake(1)
            wait_for(lambda: len([e for e in solo.events if e["event"] == "wake"]) == held + 1)
            solo.ask("turn.wait")
            assert solo.ask("session.info")["queued"] == held
        solo.turn("go on")
        solo.write_wake(1)
        wait_for(lambda: len(model.requests) == 3)
        solo.ask("turn.wait")
        assert solo.ask("session.info")["queued"] == 0 and origins(solo) == ["wake", "wake", "wake"]


def test_a_session_that_wakes_itself_while_it_works_is_stopped_too():
    """`max_wakes` was looked at only when nothing ran, and what came in during a turn began the next one."""
    def answer(body, n):
        if n % 2:
            return Say("waiting")
        return Say(calls=[call("write_file", path=f"n{n}.txt", content="x"), call("wake_when", event="file", path="bell")]) if n < 12 else Say("enough")

    ring = "echo x >> bell; sleep 0.4"  # the check of each turn does what the session waits for, before the turn is over
    with Model(answer) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free", "max_wakes": 2, "verify": ring})
        solo.turn("go")
        assert origins(solo) == ["user", "wake", "wake"], origins(solo)
        assert solo.ask("session.info")["queued"] == 1
        assert [text for text in notices(solo) if "woken 2 times" in text], notices(solo)
        solo.turn("go on")  # a word from you, and it may again
        assert origins(solo) == ["user", "wake", "wake", "wake", "wake", "wake"], origins(solo)


def test_without_recovery_a_start_begins_nothing_by_itself():
    """Also not for what the session waited for and what happened before or without solo."""
    lost = call("execute_command", command=f"{START}; sleep 20", background=True)
    bell = call("wake_when", event="file", path="bell", note="the bell")
    for calls, ring, told, woken in (([lost], None, "did not survive it", 1), ([call("execute_command", command=START), bell], "rung", "the bell", 1),
                                     ([lost, bell], "rung", "the bell", 2)):
        for unread in (False, True):
            waits = woken + unread
            steps = [Say(calls=calls), Say(calls=[call("execute_command", command="touch waits; sleep 20")]) if unread else Say("ended"), Say("on"), Say("next")]
            with Model(script(*steps)) as model, Place(model, {"a.txt": "a\n"}) as place:
                solo, session = begun(place)
                if unread:
                    wait_for(lambda: place.read("waits") is not None)
                    solo.ask("turn.send", text="only when I say so")
                else:
                    solo.ask("turn.wait")
                solo.kill()
                if ring:
                    place.write("bell", ring)
                for _ in range(2):  # and the next start neither
                    solo = place.serve()
                    solo.open(resume=session)
                    wait_for(lambda: solo.ask("session.info")["queued"] == waits)
                    solo.ask("turn.wait")
                    assert len(model.requests) == 2 and not solo.ask("session.info")["busy"], (calls, unread)
                    assert any("waits for your next message" in text and told in text for text in notices(solo)), notices(solo)
                    solo.kill()
                with place.serve() as solo:
                    solo.open(resume=session)
                    wait_for(lambda: solo.ask("session.info")["queued"] == waits)
                    assert solo.turn("go on")["text"] == "on" and len(model.requests) == 3
                    said = [text_of(model.requests[-1]["body"], at) for at in range(-waits - 1, 0)]
                    assert sum(told in text for text in said) == 1, said
                    assert heard(model, "only when I say so") == unread and heard(model, "go on") == 1
                    assert solo.ask("session.info")["queued"] == 0


def test_checks_that_were_over_before_a_start_wait_for_you_too():
    with Model(script(Say("on"))) as model, Place(model, {"a.txt": "a\n", "bin/gh": "#!/bin/sh\nwhile [ -e pending ]; do sleep 0.02; done; echo all green\n", "pending": ""}) as place:
        os.chmod(os.path.join(place.project, "bin/gh"), 0o755)
        place.env["PATH"] = os.path.join(place.project, "bin") + ":" + place.env["PATH"]
        with place.serve() as solo:
            session = solo.open(settings={"recover": False, "github": False})["session"]
            solo.ask("waiting.add", event="ci", pr=7)
        os.remove(os.path.join(place.project, "pending"))
        with place.serve() as solo:
            solo.open(resume=session)
            assert "all green" in solo.event("wake")["text"]
            solo.ask("turn.wait")
            assert solo.ask("session.info")["queued"] == 1 and model.requests == [], notices(solo)
            assert solo.turn("go on")["text"] == "on" and heard(model, "all green") == 1


def test_what_wakes_a_session_later_does_not_hand_over_what_waits_for_you():
    with runs(SLEEPS, Say("on")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = steered(place, "mind the tests")
        solo.kill()
        with place.serve() as solo:
            assert solo.open(resume=session)["queued"] == 1
            solo.write_wake(1, "look at the deploy")
            solo.event("wake")
            solo.ask("turn.wait")
            assert solo.ask("session.info")["queued"] == 2 and len(model.requests) == 1
            assert solo.turn("go on")["text"] == "on"
            assert heard(model, "mind the tests") == 1 and heard(model, "look at the deploy") == 1
    with Model(script(Say("woken"))) as model, Place(model) as place:  # when nothing waits, it wakes it
        with place.serve() as solo:
            session = solo.open(settings={"recover": False})["session"]
            solo.write_wake(2, "look at the deploy")
        with place.serve() as solo:
            solo.open(resume=session)
            wait_for(lambda: model.requests)
            assert solo.ask("turn.wait")["text"] == "woken" and origins(solo) == ["wake"]


def test_a_message_that_starts_a_turn_survives_a_kill():
    """Solo answers at once, and the turn is on record only after the person's hooks have seen the message."""
    for recover, closed in ((True, False), (False, False), (True, True)):
        with Model(script(Say("begun"), Say("next"))) as model, Place(model, {"a.txt": "a\n"}) as place:
            prompt_hook(place, SLOW_HOOK)
            solo = place.serve()
            session = solo.open(settings={"recover": recover})["session"]
            assert solo.ask("turn.send", text="mind the tests") == {"ok": True, "steering": False}
            wait_for(lambda: place.read("asked"))
            assert solo.ask("turn.list") == []
            if closed:
                solo.ask("session.close")
            solo.kill()
            place.write("go", "")
            with place.serve() as solo:
                solo.open(resume=session)
                assert any("mind the tests" in text for text in notices(solo)), notices(solo)
                if recover:
                    assert solo.ask("turn.wait")["text"] == "begun" and origins(solo) == ["user"]
                    assert place.read("asked") == "asked\n" * 2  # the hook had not let it through yet
                assert solo.turn("go on")["text"] == ("next" if recover else "begun")
                assert heard(model, "mind the tests") == 1


def test_a_message_that_was_taken_back_stays_away():
    with runs(SLEEPS, Say("on")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = steered(place, "mind the tests")
        solo.ask("turn.cancel")
        solo.ask("turn.wait")
        solo.kill()
        with place.serve() as solo:
            assert solo.open(resume=session)["queued"] == 0
            assert solo.turn("go on")["text"] == "on" and heard(model, "mind the tests") == 0

    with runs(SLEEPS, Say("on")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = steered(place, "mind the tests")
        solo.kill()
        with place.serve() as solo:
            assert solo.open(resume=session)["queued"] == 1
            solo.ask("turn.cancel")  # while it waits
            assert solo.ask("session.info")["queued"] == 0
        with place.serve() as solo:
            assert solo.open(resume=session)["queued"] == 0
            assert solo.turn("go on")["text"] == "on" and heard(model, "mind the tests") == 0

    with runs(SLEEPS, Say("on")) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        prompt_hook(place, "grep -q tests && { echo not that >&2; exit 2; }; exit 0")
        session = solo.open()["session"]
        solo.turn("mind the tests")
        assert "a hook stopped this message: not that" in notices(solo) and model.requests == []
        solo.kill()
        with place.serve() as solo:
            assert solo.open(resume=session)["queued"] == 0 and notices(solo) == []


def test_a_message_that_cannot_be_saved_is_refused():
    limit = "import os, resource, signal, sys; signal.signal(signal.SIGXFSZ, signal.SIG_IGN); " \
            "resource.setrlimit(resource.RLIMIT_FSIZE, (65536, 65536)); os.execv(sys.argv[1], sys.argv[1:])"
    small = [sys.executable, "-c", limit]
    with runs(SLEEPS, Say("on"), Say("next")) as model, Place(model, {"a.txt": "a\n"}) as place:
        place.serve = lambda serve=place.serve: serve(small)
        solo, session = begun(place)
        error = refused("io", lambda: solo.ask("turn.send", text="too long " * 10000, now=True))
        assert "cannot write to the session file" in error.message
        info = solo.ask("session.info")
        assert info["queued"] == 0 and info["busy"], info  # nor did it cut the command short
        solo.kill()
        assert "too long" not in journal_of(place, session)
        with place.serve() as solo:
            assert solo.open(resume=session)["queued"] == 0
            assert solo.turn("go on")["text"] == "on" and heard(model, "too long") == 0
            # There is room to say that it arrived, and none to put it into the conversation.
            assert solo.turn("quite long " * 3500)["status"] == "error"
            assert solo.ask("session.info")["queued"] == 1 and len(model.requests) == 2
        del place.serve
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.turn("go on")["text"] == "next" and heard(model, "quite long") == 1


def test_a_turn_that_cannot_be_put_on_record_is_not_one():
    """The one before it was said to begin and end again, and its receipt was replaced."""
    limit = "import os, resource, signal, sys; signal.signal(signal.SIGXFSZ, signal.SIG_IGN); " \
            "resource.setrlimit(resource.RLIMIT_FSIZE, (65536, 65536)); os.execv(sys.argv[1], sys.argv[1:])"
    with Model(script(Say("one"), Say("two"))) as model, Place(model) as place:
        with place.serve([sys.executable, "-c", limit]) as solo:
            session = solo.open(settings={"github": False})["session"]
            first = solo.turn("x" * 100)["receipt"]
            saved = journal_of(place, session)
            line = next(line for line in saved.splitlines() if "x" * 100 in line and '"t":"message"' in line)
            room = 65536 - len(saved) - (len(line) + 1 - 100)
            seen = len(solo.events)
            solo.ask("turn.send", text="y" * (room - 20))  # it fits, and nothing after it
            done = solo.ask("turn.wait")
            assert done == {"status": "error", "text": "", "receipt": None}, done
            events = [event["event"] for event in solo.events[seen:]]
            assert "turn.start" not in events and "turn.end" not in events and "notice" in events, events
            assert solo.ask("receipts") == [first] and [turn["status"] for turn in solo.ask("turn.list")] == ["done"]
            assert solo.ask("session.info")["queued"] == 1 and len(model.requests) == 1
        with place.serve() as solo:  # there is room again
            solo.open(resume=session)
            assert solo.ask("turn.wait")["text"] == "two" and heard(model, "y" * (room - 20)) == 1


def test_a_message_is_not_shortened_before_the_model_had_it():
    """A long conversation is shortened from its beginning, and what you had just said can stand there too."""
    big, second = "B" * 400_000, "and the docs"  # more than the window by the size of it; the stand-in takes it
    waits = "echo $$ > started; while [ ! -e go ]; do sleep 0.02; done"
    with Model(script(Say("ok"), Say(calls=[call("execute_command", command=waits)]), Say("both", usage={"input_tokens": 95_000}), Say("on"))) as model, \
            Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free", "model": "a-model", "context": 100_000})
        solo.turn("the first task")
        solo.ask("turn.send", text="the second task")
        wait_for(lambda: (place.read("started") or "").strip())
        for text in (big, second):
            solo.ask("turn.send", text=text)
        place.write("go", "")
        assert solo.ask("turn.wait")["text"] == "both"
        assert last_said(model, 2) == [big, second]  # what came before them was shortened
        assert any("shortened the conversation" in text for text in notices(solo)), notices(solo)
        solo.turn("go on")
        assert heard(model, big) == 0 and heard(model, "go on") == 1  # it has had it


def test_a_message_that_does_not_fit_does_not_block_the_session():
    """The provider says that it is too long. It stays whole for that turn, and gives way to the next."""
    big = "B" * 100_000

    def answer(body, n):
        whole = any(big in json.dumps(message) for message in body["messages"])
        return Say(status=400, body={"error": {"message": "prompt is too long: 99999 tokens > 1000 maximum"}}) if whole else Say("on")

    with Model(answer) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        done = solo.turn(big)
        assert done["status"] == "context_overflow" and heard(model, big) == 1, done
        assert solo.turn("something shorter")["text"] == "on"
        assert last_said(model, 1) == ["something shorter"] and "BBBB" in json.dumps(model.requests[-1]["body"]["messages"][0])


def test_a_message_of_4_mib_arrives_however_it_is_escaped():
    """A smiley of 4 bytes is 12 when it is escaped, and one letter can be 6."""
    smileys, letters = "\U0001F600" * (1 << 20), "a" * (4 << 20)
    with Model(script(Say("one"), Say("two"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        for text, escaped in ((smileys, json.dumps(smileys)), (letters, '"' + "\\u0061" * (4 << 20) + '"')):
            solo.write('{"id":"big","method":"turn.send","params":{"text":' + escaped + "}}\n")
            wait_for(lambda: "big" in solo.answers)
            assert "result" in solo.answers.pop("big")
            assert solo.ask("turn.wait")["status"] == "done"
            assert text_of(model.requests[-1]["body"]) == text
        assert refused("too_large", lambda: solo.ask("turn.send", text=smileys + "!"))


def test_a_line_that_is_too_long_is_answered_and_skipped():
    """It ended the whole program, with code 0 and without a word."""
    much = "x" * (26 << 20)
    with Model(script(Say("on"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        for line, id in ((f'{{"id":"big","method":"turn.send","params":{{"text":"{much}"}}}}', "big"),
                         (f'{{"method": "turn.send", "session": null, "id" : 77, "params":{{"text":"{much}"}}}}', 77),
                         (f'{{"method":"turn.send","params":{{"text":"{much}"}},"id":"last"}}', None), (much, None)):
            solo.write(line + "\n")
            wait_for(lambda: id in solo.answers)
            error = solo.answers.pop(id)["error"]
            assert error["code"] == "too_large" and "MiB" in error["message"], error
            assert solo.ask("session.info")["turns"] == 0  # and what follows is read as ever
        assert solo.turn("go on")["text"] == "on" and len(model.requests) == 1


def test_a_credential_in_a_message_is_not_saved():
    with runs(SLEEPS, Say("on")) as model, Place(model, {"a.txt": "a\n"}) as place:
        solo, session = steered(place, f"the key is {KEY}, mind it")
        solo.kill()
        assert "mind it" in journal_of(place, session) and KEY not in journal_of(place, session)
        with place.serve() as solo:
            solo.open(resume=session)
            assert not any(KEY in text for text in notices(solo))
            solo.turn("go on")
            assert heard(model, "mind it") == 1 and heard(model, KEY) == 0


def test_a_hook_sees_the_messages_sent_during_a_turn():
    """As in `recode`: whatever way a message gets to the agent, the person's hook can stop it."""
    stops = "if grep -q forbidden; then echo not that >&2; exit 2; fi; echo from the hook"
    steps = Say(calls=[call("execute_command", command=f"{START}; while [ ! -e go ]; do sleep 0.01; done")]), Say("read"), Say("the end", delay=0.5), Say("next")
    with Model(script(*steps)) as model, Place(model, {"a.txt": "a\n"}) as place:
        prompt_hook(place, stops)
        solo, session = steered(place, "forbidden words", "fine words")
        with solo:
            place.write("go", "")
            assert solo.ask("turn.wait")["text"] == "read" and len(model.requests) == 2
            assert heard(model, "forbidden") == 0 and "fine words" in last_said(model, 1)[0] and "from the hook" in last_said(model, 1)[0]
            assert [text for text in notices(solo) if "hook" in text] == ["a hook stopped this message: not that"]
            # At the end of a turn, with nothing else to say: that is no reason to ask the model again.
            solo.ask("turn.send", text="more")
            wait_for(lambda: len(model.requests) == 3)
            solo.ask("turn.send", text="more forbidden words")
            assert solo.ask("turn.wait")["text"] == "the end" and len(model.requests) == 3
            time.sleep(0.1)
            assert not solo.ask("session.info")["busy"]
        with place.serve() as solo:  # and it does not come back
            assert solo.open(resume=session)["queued"] == 0
            solo.turn("go on")
            assert "forbidden" not in json.dumps(model.requests[-1]["body"]["messages"])


def test_a_message_taken_back_while_a_hook_looks_at_it_is_not_said():
    """The hook had not let it through, and the person did not want it any more."""
    begin = [call("execute_command", command=f"{START}; while [ ! -e begun ]; do sleep 0.01; done")]
    for steps in ([], [Say(calls=begin)]):
        with Model(script(*steps, Say("on"), Say("next"))) as model, Place(model, {"a.txt": "a\n"}) as place:
            prompt_hook(place, f"grep -q tests || exit 0; {SLOW_HOOK}")
            solo = place.serve()
            session = solo.open(settings={"gate": "free"})["session"]
            if steps:
                solo.ask("turn.send", text="begin")
                wait_for(lambda: (place.read("started") or "").strip())
            solo.ask("turn.send", text="mind the tests")
            place.write("begun", "")
            wait_for(lambda: place.read("asked"))
            solo.ask("turn.cancel")
            assert solo.ask("turn.wait")["status"] == "cancelled" and len(model.requests) == len(steps)
            assert solo.turn("go on")["text"] == "on" and heard(model, "mind the tests") == 0
            solo.kill()
            with place.serve() as solo:
                assert solo.open(resume=session)["queued"] == 0


def test_what_you_say_after_you_stopped_a_turn_starts_the_next():
    """Also when the stopped turn has not ended yet, because a hook was still looking at an earlier message."""
    begin = [call("execute_command", command=f"{START}; while [ ! -e begun ]; do sleep 0.01; done")]
    for hook in (True, False):
        with Model(script(Say(calls=begin), Say("on"))) as model, Place(model, {"a.txt": "a\n"}) as place:
            if hook:
                prompt_hook(place, f"grep -q tests || exit 0; {SLOW_HOOK}")
            solo, session = begun(place)
            with solo:
                if hook:
                    solo.ask("turn.send", text="mind the tests")
                    place.write("begun", "")
                    wait_for(lambda: place.read("asked"))
                solo.write("".join(json.dumps({"id": id, "method": method, "params": {"text": "do this"}}) + "\n"
                                   for id, method in (("stop", "turn.cancel"), ("say", "turn.send"))))  # at once
                wait_for(lambda: "say" in solo.answers)
                assert solo.ask("turn.wait")["text"] == "on" and last_said(model, 1) == ["do this"]
                assert [turn["status"] for turn in solo.ask("turn.list")] == ["cancelled", "done"]
