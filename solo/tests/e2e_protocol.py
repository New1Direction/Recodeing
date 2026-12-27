"""The program says what spec/recode-solo-v1.md says. Every other test looks at its events too (harness.Client)."""

import os

import spec
from harness import Place
from mock_model import Model, Say, call


def test_the_specification_names_every_method_and_no_other():
    with Place() as place, place.serve() as client:
        has = {method["name"] for method in client.ask("methods")}
    assert has == spec.methods(), f"only in the program: {has - spec.methods()}; only in the specification: {spec.methods() - has}"


def test_a_receipt_has_the_members_of_the_specification():
    calls = [call("execute_command", command="echo hello > new.txt"), call("execute_command", command="sleep 0.2", background=True)]
    model = Model(lambda body, n: Say(calls=calls) if n == 0 else Say("done"))
    with Place(model, {"a.txt": "one\n"}) as place, place.serve() as client:
        client.open(settings={"gate": "free", "verify": "true", "bench": "echo 3 ms"})
        client.turn("Make a file")
        receipt = client.ask("receipts")[0]  # of this turn, also when the command in the background has ended and started another
    assert receipt["files"] and receipt["tests"] and receipt["benchmark"], receipt
    assert [command["background"] for command in receipt["commands"]] == [False, True], receipt
    problems = spec.receipt_problems(receipt, spec.receipt())
    assert not problems, problems


def test_what_the_specification_does_not_say_is_noticed():
    known = {"text": ({"text"}, {"more"})}
    message = {"event": "text", "seq": 1, "at": 2, "session": "s", "text": "a"}
    assert spec.event_problems(message, known) == []
    assert spec.event_problems({**message, "more": 1}, known) == []
    assert spec.event_problems({**message, "other": 1}, known) == ["text has other, which the specification does not name"]
    assert spec.event_problems({k: v for k, v in message.items() if k != "text"}, known) == ["text lacks text"]
    assert spec.event_problems({**message, "event": "new"}, known) == ["the specification has no event new"]


def test_every_event_of_the_specification_is_one_the_program_can_send():
    folder = os.path.join(os.path.dirname(spec.SPEC), "../solo/src")
    sources = "".join(open(os.path.join(folder, name)).read() for name in os.listdir(folder) if name.endswith(".cpp"))
    for name in spec.events():
        assert f'"{name}"' in sources, f"nothing in solo/src sends {name}"
