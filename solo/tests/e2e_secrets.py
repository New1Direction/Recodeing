"""A credential that the model writes itself. It must not reach the journal, the answer, the events or
the next request, and a call that holds one must not run. The texts here are made up."""

import json
import os

from e2e_agent import script
from harness import Place
from mock_model import Model, Say, call

KEY = "sk-" + "Ab3dE5gH" * 4
TOKEN = "ghp" + "_" + "a1B2c3D4" * 5
PASSWORD = "hunter" + "2isNotGood"
SECRETS = (KEY, TOKEN, PASSWORD)
ANSWER = f"Here you are:\n\n    export OPENAI_KEY='{KEY}'\n\nand {TOKEN}, then DB_PASSWORD={PASSWORD} for the rest. Done é✓."
SHOWN = ("Here you are:\n\n    export OPENAI_KEY='[REDACTED:provider_api_key]'\n\n"
         "and [REDACTED:github_token], then DB_PASSWORD=[REDACTED:env_assignment] for the rest. Done é✓.")
FORMATS = ("anthropic", "openai", "local")


def saved(place):
    """Everything solo has on disk, as text."""
    out = []
    for folder, _, names in os.walk(place.env["RECODE_HOME"]):
        for name in names:
            with open(os.path.join(folder, name), encoding="utf-8", errors="replace") as f:
                out.append(f.read())
    return "\n".join(out)


def held(text):
    return [one for one in SECRETS if one in text]


def streamed(solo):
    """What a client has shown: the pieces of text, put together. A key is in no single one of them."""
    out = ""
    for event in solo.events:
        out = "" if event["event"] == "text.reset" else out + event["text"] if event["event"] == "text" else out
    return out


def pieces(solo):
    return "".join(e["text"] for e in solo.events if e["event"] == "text")


def test_an_answer_shows_the_place_of_a_credential_and_not_the_credential():
    for provider in FORMATS:
        for chunk in (1, 7, None):
            with Model(script(Say(ANSWER, chunk=chunk), Say("Fine."))) as model, Place(model, provider=provider) as place:
                with place.serve() as solo:
                    solo.open()
                    done = solo.turn("go")
                    assert done["status"] == "done" and done["text"] == SHOWN, (provider, chunk, done["text"])
                    assert streamed(solo) == SHOWN, (provider, chunk, streamed(solo))
                    assert not held(json.dumps(solo.events)), provider
                    assert solo.turn("and now?")["text"] == "Fine."
                asked = json.dumps(model.requests[1]["body"])
                assert not held(asked) and "[REDACTED:github_token]" in asked, provider
                assert not held(saved(place)), provider
                assert len(model.requests) == 2  # an answer is not asked for again


def test_the_printed_answer_holds_no_credential():
    with Model(script(Say(ANSWER, chunk=5))) as model, Place(model) as place:
        done = place.run("-x", "go")
        assert done.returncode == 0 and done.stdout == SHOWN + "\n", done.stdout
        assert not held(done.stdout + done.stderr)
        events = place.run("-x", "go", "--json").stdout
        assert not held(events) and not held("".join(json.loads(line).get("text", "") for line in events.splitlines() if '"text"' in line))


def test_a_call_with_a_credential_is_not_run_and_the_model_is_asked_again():
    unclean = {"write_file": {"path": "conf.py", "content": f"KEY = '{KEY}'\n"}, "execute_command": {"command": f"echo {TOKEN} > conf.py"}}
    for provider in FORMATS:
        for name, args in unclean.items():
            first = Say("I write it.", calls=[call("write_file", path="other.txt", content="x"), call(name, **args)])
            again = Say(calls=[call("write_file", path="conf.py", content="KEY = os.environ['KEY']\n")])
            with Model(script(first, again, Say("ok"))) as model, Place(model, provider=provider) as place:
                with place.serve() as solo:
                    solo.open(settings={"gate": "free"})
                    done = solo.turn("go")
                    assert done["status"] == "done" and done["text"] == "ok", (provider, name, done)
                    # Nothing of the first reply was done, not even the harmless part of it.
                    assert place.read("other.txt") is None and place.read("conf.py") == "KEY = os.environ['KEY']\n", (provider, name)
                    assert len([e for e in solo.events if e["event"] == "call.start"]) == 1
                    assert streamed(solo) == "ok" and not held(json.dumps(solo.events) + pieces(solo))
                    assert any("credential" in e["text"] for e in solo.events if e["event"] == "notice")
                asked = json.dumps(model.requests[1]["body"])
                assert "not saved or run" in asked and "I write it." not in asked and not held(asked), (provider, name)
                assert not held(saved(place)), (provider, name)


def test_a_model_that_does_not_stop_is_asked_three_times_in_all():
    bad = Say(calls=[call("write_file", path="conf.py", content=f"DB_PASSWORD = '{PASSWORD}'\n")])
    with Model(lambda body, n: bad if n < 3 else Say("better")) as model, Place(model) as place, place.serve() as solo:
        session = solo.open(settings={"gate": "free"})["session"]
        done = solo.turn("go")
        assert done["status"] == "withheld" and len(model.requests) == 3, done
        assert done["receipt"]["requests"] == 3 and "credential" in done["receipt"]["error"], done["receipt"]
        assert place.read("conf.py") is None and not held(json.dumps([done, solo.events]) + saved(place))
        # The conversation is whole: it goes on, here and after a restart.
        assert solo.turn("again")["text"] == "better"
        solo.close()
        with place.serve() as later:
            later.open(resume=session)
            assert later.turn("more")["text"] == "better"
        assert not held(json.dumps([r["body"] for r in model.requests]))


def test_code_that_names_where_a_secret_is_kept_is_left_alone():
    text = 'DB_PASSWORD = os.environ["DB_PASSWORD"]\nAPI_TOKEN=${API_TOKEN}\n{"password": "${PW}"}\nMIN_PASSWORD = 12\n'
    for provider in FORMATS:
        step = Say(f"I use {text}", calls=[call("write_file", path="conf.py", content=text)], thinking="a plan", chunk=4)
        with Model(script(step, Say("ok"))) as model, Place(model, provider=provider) as place, place.serve() as solo:
            solo.open(settings={"gate": "free"})
            assert solo.turn("go")["status"] == "done" and len(model.requests) == 2, provider
            assert place.read("conf.py") == text, provider
            assert pieces(solo) == f"I use {text}ok", provider
            if provider == "anthropic":  # signed reasoning still goes back as it came
                assert model.requests[1]["body"]["messages"][1]["content"][0]["signature"] == "sig-a plan"


def test_reasoning_with_a_credential_is_not_kept():
    step = Say("On it.", calls=[call("write_file", path="a.txt", content="x")], thinking=f"the key is {KEY}")
    with Model(script(step, Say("ok"))) as model, Place(model) as place:
        with place.serve() as solo:
            solo.open(settings={"gate": "free"})
            assert solo.turn("go")["status"] == "done" and place.read("a.txt") == "x"
        sent = model.requests[1]["body"]["messages"][1]["content"]
        assert [part["type"] for part in sent] == ["text", "tool_use"], sent
        assert not held(json.dumps(model.requests[1]["body"]) + saved(place))


def test_events_show_a_message_the_way_it_is_kept():
    with Model(script(Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        solo.turn(f"use {KEY}")
        assert not held(json.dumps(solo.events)) and not held(saved(place)) and not held(json.dumps(model.requests[0]["body"]))
