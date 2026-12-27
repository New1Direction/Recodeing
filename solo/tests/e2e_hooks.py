"""What was asked and not answered is not a yes: hooks, approvals and checks that are cut short, and hooks
whose answer cannot be read. What an answer means is in recode-hooks-v1.json; here it is what solo does then."""

import json
import os

from e2e_agent import script
from e2e_crash import notices
from harness import Place, refused, wait_for
from mock_model import Model, Say, call

# Says that it was asked, and "no" only once the file `go` is there. No test lets it come to that.
NO_LATER = "echo asked >> asked; for i in $(seq 300); do [ -e go ] && break; sleep 0.05; done; echo never >&2; exit 2"
# A program that ends without an error when it is told to stop, as many do.
ENDS_WELL = "trap 'exit 0' TERM; echo x > {}; while :; do sleep 0.05; done"


def hook(place, event, command, **more):
    place.config("hooks.json", {"hooks": {event: [{"hooks": [{"type": "command", "command": command, **more}]}]}})


def journal(place, session):
    with open(os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")) as f:
        return [json.loads(line) for line in f]


def stop(solo, how):
    """The two ways to cut short what runs."""
    if how == "cancel":
        solo.ask("turn.cancel")
    else:
        solo.ask("turn.send", text="wait, read this first", now=True)


def at_once(solo, *requests):
    """Requests that solo reads in one go, so that nothing happens between them."""
    solo.write("".join(json.dumps({"id": f"r{i}", "method": method, "params": params}) + "\n" for i, (method, params) in enumerate(requests)))
    wait_for(lambda: all(f"r{i}" in solo.answers for i in range(len(requests))))


def not_run(solo):
    end = solo.event("call.end")
    return end["error"] and end["text"].startswith("Not run: interrupted")


def test_a_call_is_not_made_when_its_hook_is_cut_short():
    """The hook was about to refuse it. It was stopped with the turn, and that it had not said no counted as a yes."""
    effects = {
        "write_file": call("write_file", path="made.txt", content="x"),
        "patch": call("patch", edits=[{"path": "made.txt", "op": "create", "content": "x"}]),
        "execute_command": call("execute_command", command="echo x > made.txt"),
        "in the background": call("execute_command", command="echo x > made.txt; sleep 5", background=True),
        "wake_when": call("wake_when", event="timer", seconds=3600),
    }
    for name, one in effects.items():
        for how in ("cancel", "now"):
            with Model(script(Say(calls=[dict(one)]), Say("read it"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
                hook(place, "PreToolUse", NO_LATER)
                session = solo.open(settings={"gate": "free"})["session"]
                solo.ask("turn.send", text="go")
                wait_for(lambda: place.read("asked"))
                stop(solo, how)
                assert solo.ask("turn.wait")["status"] == ("cancelled" if how == "cancel" else "done"), (name, how)
                assert not_run(solo), (name, how, solo.events)
                assert place.read("made.txt") is None and solo.ask("waiting") == [], (name, how)
                assert not any(record["t"] == "call" for record in journal(place, session)), (name, how)
                assert not any("hook" in text for text in notices(solo)), notices(solo)  # it did not fail, it was stopped
                if how == "now":
                    assert "Not run: interrupted" in json.dumps(model.requests[1]["body"]["messages"]), (name, model.requests[1])


def test_a_yes_that_comes_with_the_stop_does_not_count():
    """Both in one go, in either order: the turn is stopped before the edit is made."""
    for order in (("answer", "cancel"), ("cancel", "answer")):
        with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            solo.open(settings={"gate": "ask"})
            solo.ask("turn.send", text="go")
            asked = solo.event("approval")["id"]
            requests = {"answer": ("approval.answer", {"id": asked, "allow": True}), "cancel": ("turn.cancel", {})}
            at_once(solo, *(requests[one] for one in order))
            assert solo.ask("turn.wait")["status"] == "cancelled", order
            assert not_run(solo) and place.read("made.txt") is None, (order, solo.events)


def test_an_approval_that_is_cut_short_is_not_a_refusal_by_the_person():
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "ask"})
        solo.ask("turn.send", text="go")
        solo.event("approval")
        stop(solo, "now")
        assert solo.ask("turn.wait")["status"] == "done"
        assert solo.event("approval.done")["allow"] is False and not_run(solo) and place.read("made.txt") is None, solo.events
        assert "did not allow" not in json.dumps(model.requests[1]["body"]["messages"])


def test_a_call_that_waits_for_the_first_snapshot_is_not_made_after_a_stop():
    """The hook has said yes, and the edit waits until it is on record how things were. Stopped then, it is not made."""
    for files in (1500, 6000, 20000):
        with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]))) as model, Place(model, git=False) as place, place.serve() as solo:
            os.mkdir(place.path("many"))
            for i in range(files):
                with open(place.path(f"many/{i}"), "w") as f:
                    f.write(f"{i}\n")
            session = solo.open(settings={"gate": "free"})["session"]
            solo.ask("turn.send", text="go")
            solo.event("call.start")
            solo.ask("turn.cancel")
            if any(record["t"] == "before" for record in journal(place, session)):
                continue  # this machine was too fast to catch it; once more with more files
            assert solo.ask("turn.wait")["status"] == "cancelled"
            assert not_run(solo) and place.read("made.txt") is None, solo.events
            return
    raise AssertionError("the snapshot was always there before the turn could be stopped")


def test_a_turn_that_is_stopped_while_a_hook_looks_at_its_end_is_not_done():
    with Model(script(Say("finished"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        hook(place, "Stop", NO_LATER)
        solo.open()
        solo.ask("turn.send", text="go")
        wait_for(lambda: place.read("asked"))
        solo.ask("turn.cancel")
        assert solo.ask("turn.wait")["status"] == "cancelled" and notices(solo) == [], notices(solo)


def test_the_model_is_told_when_a_hook_did_not_get_to_look_at_a_result():
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        hook(place, "PostToolUse", NO_LATER)
        solo.open(settings={"gate": "free"})
        solo.ask("turn.send", text="go")
        wait_for(lambda: place.read("asked"))
        stop(solo, "now")
        assert solo.ask("turn.wait")["status"] == "done"
        end = solo.event("call.end")
        assert not end["error"] and place.read("made.txt") == "x"  # it had run, and the result says so
        assert "A hook was stopped before it had looked at this" in end["text"], end


def test_a_check_that_was_cut_short_has_not_passed():
    """Told to stop, it ended with exit code 0."""
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free", "verify": ENDS_WELL.format("checking"), "bench": "echo 3 > measured"})
        solo.ask("turn.send", text="go")
        wait_for(lambda: place.read("checking"))
        solo.ask("turn.cancel")
        done = solo.ask("turn.wait")
        assert done["status"] == "cancelled" and [test["passed"] for test in done["receipt"]["tests"]] == [False], done
        assert place.read("measured") is None

    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.ask("swarm.start", workspace=place.project, task="t", agents=1, keep=True, checks=[f"[ ! -e made.txt ] || {{ {ENDS_WELL.format('checking')}; }}"], settings=place.settings)
        swarm = solo.ask("swarm.status")["id"]
        started = os.path.join(place.env["RECODE_HOME"], "data/solo/swarms", swarm, "checks/c1/checking")
        wait_for(lambda: os.path.exists(started))
        solo.ask("swarm.cancel")
        done = solo.ask("swarm.status", wait=True)
        assert done["status"] == "cancelled" and done["passed"] == 0 and done["winner"] == 0, done


def test_a_no_that_cannot_be_read_is_a_no():
    """More than is kept of what a hook prints, or JSON that is not whole: solo cannot know what it says."""
    long_no = "python3 -c 'import json; print(json.dumps({\"decision\": \"block\", \"reason\": \"no \" * 400000}))'"
    fits = "python3 -c 'import json; print(json.dumps({\"decision\": \"block\", \"reason\": \"no \" * 24000}))'"
    for command, why in ((long_no, "printed more than"), (fits, "no no no"), ("printf '{\"decision\": \"block\", \"reason\": \"no'", "not valid JSON")):
        with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            hook(place, "PreToolUse", command)
            solo.open(settings={"gate": "free"})
            assert solo.turn("go")["status"] == "done"
            end = solo.event("call.end")
            assert end["error"] and why in end["text"] and place.read("made.txt") is None, (command, end)
            hook(place, "UserPromptSubmit", command)
            solo.ask("hooks")
            asked = len(model.requests)
            assert solo.turn("the plan")["status"] == "blocked" and len(model.requests) == asked
            assert any("a hook stopped this message" in text and why in text for text in notices(solo)), notices(solo)


def test_a_hook_that_did_not_finish_is_said_and_stops_nothing():
    """As in `recode`, and as docs/REFERENCE.md has always said. Also when it ends well once it is told to stop."""
    for command, why in ((ENDS_WELL.format("asked"), "did not finish within 1000 ms"), ("sleep 20; exit 2", "did not finish within 1000 ms"),
                         ("kill -9 $$", "ended by a signal"), ("echo oops >&2; exit 3", "status 3: oops")):
        with Model(script(Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            hook(place, "UserPromptSubmit", command, timeout=1)
            solo.open()
            assert solo.turn("hello")["text"] == "ok"
            said = notices(solo)
            assert len(said) == 1 and why in said[0] and "it did not block" in said[0], said


def test_a_hook_sees_the_task_of_a_swarm_before_any_agent_does():
    with Model(script(Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        hook(place, "UserPromptSubmit", "cat > asked; grep -q 'secret plan' asked && { echo not that >&2; exit 2; }; echo the build is red")

        def start(**what):
            return solo.ask("swarm.start", workspace=place.project, settings=place.settings, agents=1, **what)
        for what in ({"task": "the secret plan"}, {"mode": "split", "tasks": ["one", "the secret plan"]}, {"task": "t", "knowledge": "the secret plan"},
                     {"task": "t", "research": "the secret plan?"}, {"task": "t", "approaches": ["like the secret plan"]}):
            error = refused("blocked", lambda: start(**what))
            assert "not that" in error.message and model.requests == [], (what, error)
        folder = os.path.join(place.env["RECODE_HOME"], "data/solo")
        assert os.listdir(os.path.join(folder, "swarms")) == [] and os.listdir(os.path.join(folder, "running")) == []
        start(task="the open plan")
        assert solo.ask("swarm.status", wait=True)["members"][0]["status"] == "done"
        asked = json.loads(place.read("asked"))
        assert asked["prompt"] == "the open plan" and asked["hook_event_name"] == "UserPromptSubmit" and asked["session_id"].startswith("swarm_")
        assert "the build is red" in json.dumps(model.requests[0]["body"]["messages"])


def test_a_hook_can_have_the_person_asked():
    """`ask` is no yes. Where nobody can be asked, it is a no."""
    ask = "printf '{\"hookSpecificOutput\":{\"permissionDecision\":\"ask\",\"permissionDecisionReason\":\"is that wise?\"}}'"
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        hook(place, "PreToolUse", ask)
        solo.open(settings={"gate": "free"})
        solo.ask("turn.send", text="go")
        asked = solo.event("approval")
        assert asked["why"] == "is that wise?"
        solo.ask("approval.answer", id=asked["id"], allow=True)
        assert solo.ask("turn.wait")["status"] == "done" and place.read("made.txt") == "x"
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
        hook(place, "PreToolUse", ask)
        ran = place.run("-x", "go", "--gate", "free")
        assert place.read("made.txt") is None and "is that wise?" in ran.stderr, ran


def test_hooks_that_cannot_be_read_are_not_passed_over_in_silence():
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        place.config("hooks.json", {"hooks": {"PreToolUse": [{"matcher": "Write(", "hooks": [{"type": "command", "command": "exit 2"}]}]}})
        solo.open(settings={"gate": "free"})
        solo.turn("go")
        assert solo.event("call.end")["error"] and place.read("made.txt") is None
        assert any("`Write(`" in text and "not a regular expression" in text for text in notices(solo)), notices(solo)
        place.write(".recode/hooks.json", '{"hooks": {"PreToolUse": [')
        solo.ask("hooks")
        solo.turn("on")
        assert any("no hook of" in text and "not valid JSON" in text for text in notices(solo)), notices(solo)


def test_a_swarm_says_which_hooks_do_not_hold_for_its_agents():
    with Model(script(Say("ok"))) as model, Place(model, {".codex/hooks.json": json.dumps({"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "true"}]}]}})}) as place, place.serve() as solo:
        solo.open()
        solo.ask("hooks", id=solo.ask("hooks")[0]["id"], trust=True)
        solo.ask("swarm.start", workspace=place.project, task="t", agents=1, settings=place.settings)
        solo.ask("swarm.status", wait=True)
        assert any("without the hooks of the project" in event["text"] for event in solo.events if event["event"] == "swarm.notice")


def test_a_message_that_a_hook_stopped_has_no_receipt():
    """`turn.wait` answered with the receipt of the turn before it, which said `done`."""
    with Model(script(Say("first answer"), Say("next"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        hook(place, "UserPromptSubmit", "grep -q forbidden || exit 0; echo not that >&2; exit 2")
        solo.open()
        assert solo.turn("fine")["receipt"]["turn"] == 1
        done = solo.turn("forbidden")
        assert done == {"status": "blocked", "text": "", "receipt": None}, done
        assert [receipt["turn"] for receipt in solo.ask("receipts")] == [1]  # of the turns that there were
        done = solo.turn("fine again")
        assert done["receipt"]["turn"] == 2 and done["text"] == "next"


# --- one name twice ---------------------------------------------------------------------------------

# Looks at a command the way a person's hook does, in Python, which takes the last of two equal names. So does JavaScript.
SPARES = """import json, sys
asked = sys.stdin.read()
open("asked", "a").write(asked)
if "keep" in json.loads(asked)["tool_input"].get("command", ""):
    print("not that one", file=sys.stderr)
    sys.exit(2)
"""


def test_a_call_that_names_an_argument_twice_is_not_run():
    """The hook and the person were shown `ls`, and `rm keep.txt` ran."""
    twice = [
        ("execute_command", '{"command": "rm keep.txt", "command": "ls"}', "command"),
        ("execute_command", '{"command": "ls", "command": "rm keep.txt"}', "command"),
        ("execute_command", '{"command": "rm keep.txt", "comm\\u0061nd": "ls"}', "command"),
        ("execute_command", '{"command": "rm keep.txt", "Command": "ls"}', "command"),  # Go does not tell these apart
        ("patch", '{"edits": [{"path": "keep.txt", "op": "delete", "op": "create", "content": "x"}]}', "op"),
    ]
    for provider in ("anthropic", "openai", "local"):
        for name, text, repeated in twice:
            for gate in ("free", "ask"):
                with Model(script(Say(calls=[{"id": None, "name": name, "args": text}]), Say("I see"))) as model, \
                        Place(model, {"keep.txt": "mine\n", "check.py": SPARES}, provider=provider) as place, place.serve() as solo:
                    hook(place, "PreToolUse", "python3 check.py")
                    solo.open(settings={"gate": gate})
                    assert solo.turn("go")["status"] == "done"
                    assert place.read("keep.txt") == "mine\n" and place.read("asked") is None, (provider, text)
                    end = solo.event("call.end")
                    assert end["error"] and "repeated_name" in end["text"] and f"`{repeated}`" in end["text"], end
                    assert "repeated_name" in json.dumps(model.requests[1]["body"]), model.requests[1]
                    # Nobody is shown the call as if it had been the one or the other.
                    shown = solo.event("call.start")["args"]
                    assert "command" not in shown and "edits" not in shown, shown
                    assert not any(event["event"] == "approval" for event in solo.events)


def test_a_request_that_names_a_member_twice_is_refused():
    with Model(script(Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open()
        for line, answer in (
            ('{"id": "x1", "method": "turn.send", "params": {"text": "delete all", "text": "hello"}}', "x1"),
            ('{"id": "x2", "method": "turn.send", "method": "session.info", "params": {"text": "hello"}}', "x2"),
            ('{"id": "x3", "method": "turn.send", "params": {"text": "a"}, "p\\u0061rams": {"text": "b"}}', "x3"),
            ('{"id": "x4", "id": "x5", "method": "session.info"}', None),
        ):
            solo.write(line + "\n")
            wait_for(lambda: answer in solo.answers)
            assert solo.answers[answer]["error"]["code"] == "repeated_name", solo.answers[answer]
        assert solo.ask("session.info")["session"] and model.requests == []


def test_a_hook_that_answers_twice_has_said_no():
    """`recode` takes the last. Here the first one counted, so a no after a yes was lost."""
    with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        hook(place, "PreToolUse", """printf '{"decision":"approve","decision":"block","reason":"no"}'""")
        solo.open(settings={"gate": "free"})
        solo.turn("go")
        assert solo.event("call.end")["error"] and place.read("made.txt") is None


# --- a hook that never runs -------------------------------------------------------------------------


def test_a_hook_that_never_runs_is_said():
    """It was written to guard something. Each of these was passed over without a word."""
    guard = {"type": "command", "command": "exit 2"}
    never = {
        "`prompt`": {"hooks": {"PreToolUse": [{"hooks": [{"type": "prompt", "prompt": "is that wise?"}]}]}},
        "`http`": {"hooks": {"PreToolUse": [{"hooks": [{"type": "http", "url": "http://localhost:1"}]}]}},
        "`command`": {"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "run": "exit 2"}]}]}},
        "has no `hooks`": {"PreToolUse": [{"hooks": [guard]}]},
        "`preToolUse`": {"hooks": {"preToolUse": [{"hooks": [guard]}]}},
        "`PreToolUse` is not a list": {"hooks": {"PreToolUse": {"hooks": [guard]}}},
        "`hooks` is not a list": {"hooks": {"PreToolUse": [{"hooks": guard}]}},
        "no list of `hooks`": {"hooks": {"PreToolUse": [guard]}},
        "`hooks` is not an object": {"hooks": [{"event": "PreToolUse", "command": "exit 2"}]},
        "not an object": [{"hooks": {}}],
        "`bash`": {"hooks": {"PreToolUse": [{"matcher": "bash", "hooks": [guard]}]}},
    }
    for said, file in never.items():
        with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            place.config("hooks.json", file)
            solo.open(settings={"gate": "free"})
            solo.turn("go")
            told = [text for text in notices(solo) if "hooks.json" in text and said in text]
            assert len(told) == 1, (said, notices(solo))
            solo.turn("on")
            assert len([text for text in notices(solo) if "hooks.json" in text]) == 1, notices(solo)  # once
            solo.ask("swarm.start", workspace=place.project, task="t", agents=1, settings=place.settings)
            solo.ask("swarm.status", wait=True)
            assert any(said in event["text"] for event in solo.events if event["event"] == "swarm.notice"), said
        with Model(script(Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
            place.config("hooks.json", file)
            assert said in place.run("-x", "go").stderr, said


def test_a_hook_that_leaves_its_type_out_runs():
    """There is no doubt what is meant when it has a `command`. A project's still waits for trust."""
    for kind in ({}, {"type": "Command"}):
        file = {"hooks": {"PreToolUse": [{"matcher": " Write ", "hooks": [{**kind, "command": "echo not here >&2; exit 2"}]}]}}
        with Model(script(Say(calls=[call("write_file", path="made.txt", content="x")]), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            place.config("hooks.json", file)
            solo.open(settings={"gate": "free"})
            solo.turn("go")
            assert "not here" in solo.event("call.end")["text"] and place.read("made.txt") is None, kind
        with Model(script(Say("ok"))) as model, Place(model, {".recode/hooks.json": json.dumps(file)}) as place, place.serve() as solo:
            solo.open(settings={"gate": "free"})
            assert [one["trusted"] for one in solo.ask("hooks")] == [False], kind


def test_what_is_wrong_in_the_settings_file_is_said():
    """One setting that solo does not know, and none of them holds: the ceiling was gone without a word."""
    good = {"rules": [{"tool": "*", "match": "rm *", "action": "reject"}]}
    for said, text in (("max_cost", json.dumps({**good, "settings": {"max_cost": 5, "max_requests": 1}})), ("`rules`", json.dumps(good)[:-1] + ', "rules": []}'), ("not valid JSON", '{"rules": [')):
        with Model(script(Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
            place.config("solo.json", {})
            with open(os.path.join(place.env["RECODE_HOME"], "config", "solo", "solo.json"), "w") as f:
                f.write(text)
            with place.serve() as solo:
                solo.open()
                assert [one for one in notices(solo) if "solo.json" in one and said in one], (said, notices(solo))


# --- a hook that always objects ---------------------------------------------------------------------


def test_a_hook_that_always_objects_costs_no_more_than_the_limit():
    """Its words became the next turn, which had the whole limit to itself, and so on without an end."""
    for rounds in (1, 2):
        for how in ("serve", "-x", "swarm"):
            with Model(lambda body, n: Say("done")) as model, Place(model, {"a.txt": "a\n"}) as place:
                hook(place, "Stop", "echo asked >> $RECODE_HOME/asked; echo one more thing >&2; exit 2")
                settings = {"max_rounds": rounds}
                if how == "-x":
                    place.config("solo.json", {"settings": settings})
                    ran = place.run("-x", "go")
                    assert "one more thing" in ran.stderr or rounds == 2, ran
                else:
                    with place.serve() as solo:
                        if how == "serve":
                            solo.open(settings=settings)
                            done = solo.turn("go")
                            assert done["status"] == ("round_limit" if rounds == 1 else "done"), done
                            assert rounds == 2 or "one more thing" in done["receipt"]["error"], done
                            assert [turn["origin"] for turn in solo.ask("turn.list")] == ["user"]
                        else:
                            solo.ask("swarm.start", workspace=place.project, task="t", agents=1, settings={**place.settings, **settings})
                            solo.ask("swarm.status", wait=True)
                assert len(model.requests) == rounds, (rounds, how, len(model.requests))


def test_a_reply_that_is_not_used_counts_against_the_limit_too():
    secret = "sk-ant-api03-" + "Ab3" * 31 + "AA"
    with Model(lambda body, n: Say(calls=[call("write_file", path="k.txt", content=secret)])) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"max_rounds": 1, "gate": "free"})
        assert solo.turn("go")["status"] == "withheld"
        assert len(model.requests) == 1 and len(solo.ask("turn.list")) == 1
