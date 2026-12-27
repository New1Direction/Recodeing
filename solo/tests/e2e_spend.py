"""What was spent, when the program is killed while a request is out, and when a session is forked."""

import json
import os

from e2e_agent import script
from e2e_terminal import Screen
from harness import Place, wait_for
from mock_model import Model, Say, call, prepared

ONE_DOLLAR = 1000000
HELD = Say("nobody hears this", delay=60)


def budget_of(solo, **which):
    return solo.ask("session.info", **which)["budget"]


def journal_of(place, session):
    return os.path.join(place.env["RECODE_HOME"], "data/solo/sessions", session, "journal.jsonl")


def killed_while_asking(place, model, before=(), **settings):
    """Runs the turns in `before`, then kills the program once the provider holds the next request.
    Returns the session and its budget as it was when nothing was out."""
    solo = place.serve()
    session = solo.open(settings={"recover": False, **settings})["session"]
    for text in before:
        assert solo.turn(text)["status"] == "done"
    known, seen = budget_of(solo), len(model.requests)
    solo.ask("turn.send", text="the one that is cut off")
    wait_for(lambda: len(model.requests) == seen + 1)
    solo.kill()
    return session, known


def test_a_request_cut_off_by_a_crash_counts_as_the_most_it_can_cost():
    with Model(script(Say("one"), HELD, Say("three"))) as model, Place(model) as place:
        session, known = killed_while_asking(place, model, before=["first"], max_cost_micro_usd=ONE_DOLLAR)
        assert (known["requests"], known["tokens"], known["cost_micro_usd"]) == (1, 120, 20)
        with place.serve() as solo:
            solo.open(resume=session)
            budget = budget_of(solo)
            assert budget["requests"] == 2, budget
            assert budget["tokens"] is None and budget["cost_micro_usd"] is None  # unknown, and not 0
            # It may have written all it was allowed to: 32,000 tokens, which cost 16,000 micro-dollars.
            assert budget["tokens_at_most"] > 32000 and budget["cost_at_most_micro_usd"] > 16000
            assert any("may have been paid for" in e["text"] for e in solo.events if e["event"] == "notice")
            # The ceiling holds against that, and not against the 20 that were seen.
            solo.ask("session.set", settings={"max_cost_micro_usd": budget["cost_at_most_micro_usd"] + 1000})
            assert solo.turn("go on")["status"] == "over_budget" and len(model.requests) == 2
        with place.serve() as solo:
            solo.open(resume=session, changes={"max_cost_micro_usd": ONE_DOLLAR})
            assert budget_of(solo)["cost_at_most_micro_usd"] == budget["cost_at_most_micro_usd"]  # counted once
            assert solo.turn("go on")["text"] == "three"


def test_a_lost_request_without_a_price_makes_the_total_unknown():
    with Model(script(HELD, Say("two"))) as model, Place(model, provider="local") as place:
        session, _ = killed_while_asking(place, model)
        priced = {"provider": "anthropic", "model": "claude-haiku-5-5", "max_cost_micro_usd": ONE_DOLLAR}
        with place.serve() as solo:
            solo.open(resume=session, changes=priced)
            done = solo.turn("go on")
            assert done["status"] == "over_budget" and len(model.requests) == 1, done
            assert "part of the spend is unknown" in done["receipt"]["error"]
            budget = budget_of(solo)
            assert budget["cost_micro_usd"] is None and budget["cost_at_most_micro_usd"] is None
            solo.ask("session.set", settings={"max_cost_micro_usd": 0})
            assert solo.turn("go on without a ceiling")["text"] == "two"


def test_each_try_of_a_request_is_counted_when_the_last_is_cut_off():
    # Turned away: that one cost nothing. Broken off: that one may have been paid for as well.
    for first, resend, paid in ((Say(status=503), 0, 1), (Say("breaks off", chunk=3, cut=3), 1, 2)):
        with Model(script(first, HELD)) as model, Place(model) as place:
            solo = place.serve()
            session = solo.open(settings={"recover": False, "resend_unknown": resend})["session"]
            solo.ask("turn.send", text="go")
            wait_for(lambda: len(model.requests) == 2)
            solo.kill()
            with place.serve() as solo:
                solo.open(resume=session)
                budget = budget_of(solo)
                assert budget["requests"] == 2 and budget["tokens"] is None, budget
                assert paid * 32000 < budget["tokens_at_most"] < (paid + 1) * 32000, budget


def test_a_fork_goes_on_from_what_was_spent():
    with Model(script(Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        first = solo.open(settings={"max_requests": 3})["session"]
        solo.turn("one")
        solo.turn("two")
        spent = budget_of(solo)
        for turn in (0, 2):  # from now, and from before a turn whose cost is then still paid
            fork = solo.ask("fork", turn=turn, session=first)["id"]
            assert budget_of(solo, session=fork) == spent
            assert solo.turn("three", session=fork)["status"] == "done"
            assert solo.turn("four", session=fork)["status"] == "over_budget"
        assert budget_of(solo, session=first) == spent  # what a fork spends is its own


def test_a_session_of_an_earlier_version_keeps_its_totals():
    # As 1.31.0 wrote it: no word of a request that is about to go out, and one `used` for all tries.
    earlier = [
        {"t": "turn", "n": 1, "origin": "user", "at": "2026-12-26T09:00:00Z"},
        {"t": "item", "item": {"role": "user", "text": "one"}},
        {"t": "used", "requests": 3, "tokens": 120, "cost_micro_usd": 20, "exact": True, "bounded": True},
        {"t": "item", "item": {"role": "assistant", "text": "done", "calls": [], "family": "anthropic", "wire": [{"type": "text", "text": "done"}]}},
        {"t": "end", "status": "done", "after": "", "receipt": None},
        {"t": "turn", "n": 2, "origin": "user", "at": "2026-12-26T09:01:00Z"},
        {"t": "item", "item": {"role": "user", "text": "two"}},
    ]
    at_most = {"t": "used", "requests": 1, "tokens": 40000, "cost_micro_usd": 17000, "exact": False, "bounded": True}
    with Model(script(Say("ok"))) as model, Place(model) as place:
        for more, tokens, cost in (([], 120, 20), ([at_most], 40120, 17020)):
            with place.serve() as solo:
                session = solo.open(settings={"recover": False})["session"]
            with open(journal_of(place, session), "a") as f:
                f.writelines(json.dumps(line, separators=(",", ":")) + "\n" for line in earlier + more)
            with place.serve() as solo:
                solo.open(resume=session)
                budget = budget_of(solo)
                assert budget["requests"] == 3 + len(more)
                known = budget["tokens"], budget["cost_micro_usd"]
                assert known == ((None, None) if more else (tokens, cost))
                if more:
                    assert (budget["tokens_at_most"], budget["cost_at_most_micro_usd"]) == (tokens, cost)
                assert solo.turn("three")["text"] == "ok"


def test_counts_that_do_not_fit_stay_at_the_largest_and_are_not_exact():
    """A provider can report any number. Two of them started the sum again near zero, and it was called known."""
    half = {"input_tokens": 2**63, "output_tokens": 2**63, "cache_read_input_tokens": 2**63, "cache_creation_input_tokens": 2**63}
    calls = [call("read_file", path="a.txt")]
    with Model(script(Say(calls=calls, usage=half), Say("ok", usage=half), Say("ok"))) as model, Place(model, {"a.txt": "a\n"}) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            tokens = solo.turn("go")["receipt"]["tokens"]
            assert [tokens[key] for key in ("input", "output", "cache_read", "cache_write")] == [2**64 - 1] * 4, tokens
            assert tokens["known"] is False, tokens
            before = budget_of(solo)
            assert before["tokens"] is None and before["tokens_at_most"] == 2**64 - 1, before
        with place.serve() as solo:
            solo.open(resume=session)
            assert budget_of(solo) == before
    with Model(script(Say("ok", usage={key: 2**62 for key in half}))) as model, Place(model) as place:
        screen = Screen(place)  # these fit one by one; the terminal shows their sum
        screen.expect("> ")
        screen.type("go\r")
        screen.expect(f"· at least {2**64 - 1} tokens")
        screen.type("/exit\r")
        assert screen.end() == 0


def test_a_reply_whose_start_is_repeated_after_its_end_still_counts():
    """The counts went back to a known 0, and the session went on past its ceiling."""
    again = {"type": "message_start", "message": {"usage": {"input_tokens": 0, "output_tokens": 0}}}
    reply = Say(raw=prepared("/v1/messages", Say("ok", usage={"output_tokens": 20000}), lambda events: [*events, json.dumps(again).encode()]))
    with Model(lambda body, n: reply) as model, Place(model) as place, place.serve() as solo:
        solo.open(settings={"max_tokens": 95000})
        said = [solo.turn("go")["status"] for _ in range(4)]
        # Three replies of 20,100 tokens leave less than a fourth may use: 32,000 and the conversation.
        assert said == ["done", "done", "done", "over_budget"] and budget_of(solo)["tokens"] == 60300, (said, budget_of(solo))


def test_a_reply_without_its_count_counts_as_the_most_it_can_be():
    """The start of a reply says `output_tokens: 1`, whatever comes after it."""
    def uncounted(events):
        return [b'{"type":"message_delta","delta":{"stop_reason":"end_turn"}}' if b'"message_delta"' in event else event for event in events]
    with Model(lambda body, n: Say(raw=prepared("/v1/messages", Say("ok"), uncounted))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        done, budget = solo.turn("go"), budget_of(solo)
        assert done["status"] == "done" and done["receipt"]["tokens"]["known"] is False and done["receipt"]["cost_micro_usd"] is None, done
        assert budget["tokens"] is None and budget["tokens_at_most"] > 32000 and budget["cost_at_most_micro_usd"] > 16000, budget
