"""What comes from outside is not always text. One byte that is no UTF-8, or half of an escaped pair, used to get
into the conversation, and then the provider refused every later request of the session. The stand-in provider
refuses such a request too (mock_model.py), and every test sees whether what solo says is UTF-8 (harness.py)."""

import json
import os

from e2e_agent import script
from e2e_hooks import hook
from harness import Place
from mock_model import Model, Say, call, prepared

A = "/v1/messages"
MENDED = "caf\ufffd"


def bad(path, say, old=b"caf#", new=b"caf\xe9"):
    """A reply in which each `caf#` ends in a byte of another encoding."""
    return Say(raw=prepared(path, say, lambda events: [event.replace(old, new) for event in events]))


def test_a_hook_can_print_a_byte_that_is_no_text():
    said = {"UserPromptSubmit": '{"hookSpecificOutput":{"additionalContext":"caf\\351"}}', "PostToolUse": '{"decision":"block","reason":"caf\\351"}',
            "Stop": '{"decision":"block","reason":"caf\\351"}'}
    for event, answer in said.items():
        with Model(script(Say(calls=[call("read_file", path="a.txt")]), *[Say("ok")] * 4)) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            hook(place, event, f"printf '{answer}'")
            solo.open()
            assert solo.turn("first")["status"] == "done", (event, solo.events[-1])
            assert solo.turn("and again")["status"] == "done", event
            assert MENDED in json.dumps(model.requests[-1]["body"], ensure_ascii=False), event


def test_a_reply_can_hold_a_byte_that_is_no_text():
    """Text and arguments are mended. What a provider signed goes back as it came."""
    where = {"anthropic": (A, {}), "openai": ("/v1/responses", {"provider": "openai", "model": "gpt-6-sol"}), "local": ("/v1/chat/completions", {"provider": "local", "model": "mock-1"})}
    for name, (path, settings) in where.items():
        reply = Say("caf#", calls=[call("write_file", path="made.txt", content="caf#")], thinking="deep" if name == "anthropic" else None)
        with Model(script(bad(path, reply), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
            solo.open(settings={"gate": "free", **settings})
            done = solo.turn("go")
            assert done["status"] == "done" and place.read("made.txt") == MENDED, (name, done, solo.events)
            assert solo.turn("on")["status"] == "done", name
            sent = json.dumps(model.requests[-1]["body"], ensure_ascii=False)
            assert sent.count(MENDED) == 2, (name, sent)
            assert name != "anthropic" or '"signature": "sig-deep"' in sent, sent


def test_what_was_signed_and_arrived_damaged_is_not_sent_back():
    """Mended it would be another signature, and refused as well. The reply goes back as text and calls."""
    with Model(script(bad(A, Say("hello", thinking="deep"), b"sig-deep", b"sig-\xe9"), Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        assert solo.turn("go")["text"] == "hello" and solo.turn("on")["status"] == "done"
        said = model.requests[1]["body"]["messages"][1]
        assert said == {"role": "assistant", "content": [{"type": "text", "text": "hello"}]}, said


def test_a_character_that_comes_in_two_pieces_arrives_whole():
    whole = "caf\u00e9".encode()

    def split(events):
        for event in events:
            yield from [event.replace(b"caf#", whole[:-1]), event.replace(b"caf#", whole[-1:])] if b"caf#" in event else [event]
    with Model(script(Say(raw=prepared(A, Say("caf#"), split)), Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        assert solo.turn("go")["text"] == "caf\u00e9"
        solo.turn("on")
        assert "caf\u00e9" in json.dumps(model.requests[1]["body"], ensure_ascii=False)


def test_half_of_an_escaped_pair_in_a_call_does_not_end_the_session():
    """A model can write `\\ud83d` without its other half. That is JSON by its grammar, and no provider takes it back."""
    reply = bad(A, Say(calls=[call("write_file", path="made.txt", content="caf#")]), b"caf#", b"caf\\\\ud83d")
    with Model(script(reply, Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        assert solo.turn("go")["status"] == "done", solo.events
        assert solo.turn("on")["status"] == "done" and place.read("made.txt") == MENDED


def test_an_error_can_hold_a_byte_that_is_no_text():
    error = {"type": "error", "error": {"type": "bad", "message": "caf#"}}
    broken = Say(raw=prepared(A, Say("x"), lambda events: [events[0], json.dumps(error).encode().replace(b"#", b"\xe9")]))
    with Model(script(broken, Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        assert solo.turn("go")["receipt"]["error"] == MENDED
        assert solo.turn("on")["status"] == "done"


def test_a_session_that_already_holds_such_a_byte_can_be_used_again():
    """Its file stays as it is; what is read from it is mended. What a provider signed cannot be told from the rest
    there, so of a reply with such a byte only the text and the calls go back."""
    with Model(script(Say("caf#", calls=[call("read_file", path="a.txt")], thinking="deep"), Say("ok"), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            solo.turn("a message with a caf# in it")
        journal = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")
        with open(journal, "rb") as f:
            damaged = f.read().replace(b"caf#", b"caf\xe9")
        assert damaged.count(b"\xe9") >= 3
        with open(journal, "wb") as f:
            f.write(damaged)
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.turn("on")["status"] == "done", solo.events
            sent = json.dumps(model.requests[-1]["body"], ensure_ascii=False)
            assert sent.count(MENDED) == 2 and "sig-deep" not in sent, sent
            fork = solo.ask("fork")["id"]
            assert solo.turn("and in a copy", session=fork)["status"] == "done"
        with open(journal, "rb") as f:
            assert f.read().startswith(damaged)

    # The half of a pair that an earlier version saved in a call.
    with Model(script(Say(calls=[call("read_file", path="caf#")]), Say("ok"), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            solo.turn("go")
        journal = os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")
        with open(journal) as f:
            damaged = f.read().replace("caf#", "caf\\ud83d")
        with open(journal, "w") as f:
            f.write(damaged)
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.turn("on")["status"] == "done", solo.events


def test_a_request_that_is_not_text_is_refused():
    """Mending it would do something else than what was asked for."""
    with Model(script(Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        solo.write('{"id":"m","method":"turn.send","params":{"text":"caf\udce9"}}\n')
        solo.write('{"id":"\udce9","method":"stats"}\n')
        solo.ask("stats")
        assert solo.answers["m"]["error"]["code"] == "bad_json" and "UTF-8" in solo.answers["m"]["error"]["message"]
        assert solo.answers[None]["error"]["code"] == "bad_json" and model.requests == []
        assert solo.turn("caf\u00e9")["text"] == "ok"
