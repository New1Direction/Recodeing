"""Tests for what is read out of the engines' event logs: tally.py, prices.py and the stops in outcomes.py.

Plain Python: python -m unittest test_tally
"""

import json
import unittest

import outcomes
import prices
import tally

MODEL = "anthropic/claude-sonnet-5-6"  # $2 in, $10 out, $0.10 cache read, $2.50 cache write


def meter(fresh, out, read=0, write=0):
    usage = {
        "input_tokens": fresh,
        "output_tokens": out,
        "cache_read_input_tokens": read,
        "cache_creation_input_tokens": write,
    }
    return {"type": "system", "subtype": "meter", "usage": usage, "total_cost_usd": None}


def asks(name, given, call="c1", parent=None):
    block = {"type": "tool_use", "id": call, "name": name, "input": given}
    message = {"model": "claude-sonnet-5-6", "content": [block]}
    return {"type": "assistant", "message": message, "parent_tool_use_id": parent}


def answers(name, failed=False, call="c1", parent=None):
    block = {"type": "tool_result", "tool_use_id": call, "content": "x", "is_error": failed}
    return {
        "type": "user",
        "message": {"content": [block]},
        "tool": {"name": name},
        "parent_tool_use_id": parent,
    }


def result(total, turns=2, **more):
    usage = total["usage"] if total else None
    return {
        "type": "result",
        "subtype": "success",
        "is_error": False,
        "num_turns": turns,
        "usage": usage,
        "total_cost_usd": None,
        "permission_denials": [],
        **more,
    }


def solo_usage(fresh, out, read=0, write=0, cost=0):
    return {
        "event": "usage",
        "input": fresh,
        "output": out,
        "cache_read": read,
        "cache_write": write,
        "cost_micro_usd": cost,
    }


def turn_end(status="done", requests=1, known=True, cost=0, resent=0, error=None):
    receipt = {
        "v": "recode-receipt@v1",
        "status": status,
        "requests": requests,
        "resent": resent,
        "model": "claude-sonnet-5-6",
        "tokens": {"known": known, "input": 0, "output": 0, "cache_read": 0, "cache_write": 0},
        "cost_micro_usd": cost,
    }
    if error:
        receipt["error"] = error
    return {"event": "turn.end", "status": status, "receipt": receipt}


START, IDLE = {"event": "turn.start", "turn": 1}, {"event": "idle"}


class PriceTests(unittest.TestCase):
    def usage(self, *counts):
        return tally.Usage(*counts)

    def test_the_rates_come_from_the_table_both_engines_are_built_with(self):
        found = prices.cost_usd(MODEL, [self.usage(1_000_000, 100_000, 2_000_000, 400_000)])
        self.assertAlmostEqual(found, 2.0 + 1.0 + 0.2 + 1.0)

    def test_a_long_prompt_has_its_own_rate_and_is_judged_request_by_request(self):
        short = self.usage(90_000, 0, 0, 0)
        long = self.usage(10_000, 0, 100_000, 0)
        self.assertAlmostEqual(prices.cost_usd("claude-haiku-5-5", [short, short]), 0.018)
        self.assertAlmostEqual(
            prices.cost_usd("claude-haiku-5-5", [long]), (10_000 * 0.5 + 100_000 * 0.05) / 1e6
        )

    def test_an_unknown_model_or_count_has_no_cost_and_not_zero(self):
        self.assertIsNone(prices.cost_usd("anthropic/no-such-model", [self.usage(1, 1, 0, 0)]))
        self.assertIsNone(prices.cost_usd(MODEL, [self.usage(None, 1, 0, 0)]))
        self.assertIsNone(prices.cost_usd(MODEL, [self.usage(1, None, 0, 0)]))

    def test_a_price_that_changes_on_a_date_is_taken_as_of_that_date(self):
        used = [self.usage(1_000_000, 0, 0, 0)]
        self.assertAlmostEqual(prices.cost_usd("gemini-4-carbon", used, at=1_796_083_199), 2.0)
        self.assertAlmostEqual(prices.cost_usd("gemini-4-carbon", used, at=1_796_083_200), 4.0)


class RecodeTests(unittest.TestCase):
    def test_a_finished_run_is_priced_from_its_tokens_since_recode_reports_no_cost(self):
        lines = [
            meter(1000, 20, 0, 500),
            meter(100, 20, 1500, 0),
            result(meter(1100, 40, 1500, 500)),
        ]
        found = tally.of_recode(lines)
        self.assertEqual(found.requests, 2)
        self.assertIsNone(found.resent)
        cost, at_least = tally.priced(found, MODEL)
        self.assertAlmostEqual(cost, (1100 * 2 + 40 * 10 + 1500 * 0.1 + 500 * 2.5) / 1e6)
        self.assertAlmostEqual(at_least, cost)

    def test_a_run_that_was_cut_has_an_unknown_cost_and_a_lower_bound(self):
        cost, at_least = tally.priced(tally.of_recode([meter(1000, 20)]), MODEL)
        self.assertIsNone(cost)
        self.assertAlmostEqual(at_least, 2200 / 1e6)

    def test_what_helpers_used_is_in_the_total_and_is_paid_for(self):
        found = tally.of_recode([meter(1000, 0), result(meter(5000, 0))])
        self.assertAlmostEqual(tally.priced(found, MODEL)[0], 0.01)
        # With a rate that depends on the length of each prompt, the helpers' share is not known.
        cost, at_least = tally.priced(found, "claude-haiku-5-5")
        self.assertIsNone(cost)
        self.assertAlmostEqual(at_least, 0.0001)

    def test_a_total_with_a_hole_in_it_is_unknown(self):
        cost, at_least = tally.priced(
            tally.of_recode([meter(10, 5), result(meter(None, 5))]), MODEL
        )
        self.assertIsNone(cost)
        self.assertGreater(at_least, 0)

    def test_calls_edits_and_repeats_are_counted_for_the_main_agent_only(self):
        lines = [
            asks("patch", {"path": "a"}),
            answers("patch", failed=True),
            asks("patch", {"path": "a"}),
            answers("patch", failed=True),
            asks("execute_command", {"command": "ls"}),
            answers("execute_command"),
            asks("read_file", {"path": "a"}, parent="c9"),
            answers("read_file", failed=True, parent="c9"),
            asks("patch", {"path": "a"}),
            answers("patch"),
            result(meter(1, 1), permission_denials=[{"code": "guarded_file"}]),
        ]
        found = tally.of_recode(lines)
        self.assertEqual((found.calls, found.failed_calls, found.repeated_calls), (4, 2, 1))
        self.assertEqual((found.edits, found.failed_edits, found.refused_calls), (3, 2, 1))
        self.assertEqual(found.models, ("claude-sonnet-5-6",))


class SoloTests(unittest.TestCase):
    def test_every_turn_counts_also_those_a_background_command_woke(self):
        lines = [
            START,
            solo_usage(1000, 20, 0, 500, cost=3450),
            turn_end(requests=1, cost=3450),
            IDLE,
            START,
            solo_usage(100, 20, 1500, 0, cost=550),
            turn_end(requests=2, cost=550),
            IDLE,
        ]
        found = tally.of_solo(lines)
        self.assertEqual((found.requests, found.resent), (3, 0))
        cost, _ = tally.priced(found, MODEL)
        self.assertAlmostEqual(cost, 0.004)
        self.assertAlmostEqual(found.reported_cost_usd, cost)

    def test_a_turn_with_unknown_tokens_makes_the_cost_unknown_never_zero(self):
        lines = [
            START,
            solo_usage(1000, 20),
            turn_end("unknown_outcome", known=False, cost=None),
            IDLE,
        ]
        found = tally.of_solo(lines)
        cost, at_least = tally.priced(found, MODEL)
        self.assertIsNone(cost)
        self.assertAlmostEqual(at_least, 0.0022)
        self.assertIsNone(found.reported_cost_usd)

    def test_a_run_cut_in_the_middle_of_a_turn_keeps_what_it_spent_at_least(self):
        found = tally.of_solo([START, solo_usage(1000, 20)])
        self.assertIsNone(found.requests)
        self.assertIsNone(found.resent)
        cost, at_least = tally.priced(found, MODEL)
        self.assertIsNone(cost)
        self.assertAlmostEqual(at_least, 0.0022)

    def test_a_request_that_was_turned_away_was_not_billed(self):
        refused = {"event": "usage", "input": None, "output": None, "cost_micro_usd": 0}
        found = tally.of_solo(
            [START, solo_usage(1000, 20), refused, turn_end("rate_limited", 7), IDLE]
        )
        self.assertAlmostEqual(tally.priced(found, MODEL)[0], 0.0022)

    def test_calls_edits_repeats_and_refusals(self):
        def call(name, args, error=False, text=""):
            return [
                {"event": "call.start", "id": "c", "name": name, "args": args},
                {"event": "call.end", "id": "c", "name": name, "error": error, "text": text},
            ]

        lines = [
            START,
            *call("patch", {"edits": [1]}, True),
            *call("patch", {"edits": [1]}),
            *call(
                "write_file", {}, False
            ),  # too long to be in the log, so nobody knows if it repeats
            *call("write_file", {}, False),
            *call("execute_command", {"command": "git push"}, True, "Not allowed (publish): no."),
            turn_end(),
            IDLE,
        ]
        found = tally.of_solo(lines)
        self.assertEqual((found.calls, found.failed_calls, found.repeated_calls), (5, 2, 1))
        self.assertEqual((found.edits, found.failed_edits, found.refused_calls), (4, 1, 1))

    def test_an_empty_log_says_nothing_and_claims_nothing(self):
        for empty in (tally.of_solo([]), tally.of_recode([])):
            self.assertIsNone(empty.requests)
            self.assertEqual(tally.priced(empty, MODEL), (None, None))

    def test_lines_that_are_not_json_are_passed_over(self):
        self.assertEqual(tally.lines_of('not json\n[1]\n{"event":"idle"}\n'), [IDLE])


class StopTests(unittest.TestCase):
    def recode(self, code, exit_code=1, error=""):
        return outcomes.stop_of_recode(code, exit_code, error)

    def solo(self, status, error="", exit_code=1):
        return outcomes.stop_of_solo(status, exit_code, error)

    def test_both_engines_use_the_same_words(self):
        pairs = [
            (self.recode(None, 0), self.solo("done", exit_code=0), "finished"),
            (self.recode("turn_limit"), self.solo("round_limit"), "step_limit"),
            (
                self.recode("request_limit"),
                self.solo("over_budget", "the limit of 200 model requests is reached"),
                "step_limit",
            ),
            (
                self.recode("spend_limit"),
                self.solo(
                    "over_budget", "the next request could pass the spend ceiling of $5.0000"
                ),
                "spend_limit",
            ),
            (self.recode("max_tokens"), self.solo("length"), "output_limit"),
            (self.recode("context_overflow"), self.solo("context_overflow"), "context_full"),
            (
                self.recode("refusal"),
                self.solo("refused", "the model declined to answer"),
                "refused",
            ),
            (self.recode("identical_failures"), self.solo("stuck"), "stuck"),
            (self.recode("rate_limited"), self.solo("rate_limited", "HTTP 429: slow"), "provider"),
            (self.recode("network_error"), self.solo("unreachable"), "network"),
            (self.recode("outcome_unknown"), self.solo("unknown_outcome"), "unknown_outcome"),
            (self.recode("session_error"), self.solo("error", "the disk is full"), "engine_error"),
            (self.recode(None, 139), self.solo(None, exit_code=139), "engine_crash"),
            (self.recode("auth_failed", 2), self.solo("refused", "HTTP 401: no"), "configuration"),
        ]
        for recode, solo, word in pairs:
            with self.subTest(word=word):
                self.assertEqual((recode, solo), (word, word))

    def test_a_ceiling_that_cannot_be_kept_is_not_the_models_doing(self):
        unpriced = "this model has no known price, so a spend ceiling cannot be kept"
        self.assertEqual(self.solo("over_budget", unpriced), "configuration")
        self.assertEqual(self.recode("spend_unpriced"), "configuration")
        lost = "part of the spend is unknown, so a spend ceiling cannot be kept"
        self.assertEqual(self.solo("over_budget", lost), "unknown_outcome")

    def test_an_empty_account_is_not_the_models_doing(self):
        empty = "Your credit balance is too low to access the Anthropic API."
        self.assertEqual(self.recode("invalid_request", error=empty), "billing")
        self.assertEqual(self.solo("refused", f"HTTP 400: {empty}"), "billing")
        self.assertEqual(self.recode("invalid_request", error="messages: bad"), "rejected_request")
        self.assertEqual(self.solo("refused", "HTTP 400: messages: bad"), "rejected_request")

    def test_a_program_that_never_began_a_turn_is_a_matter_of_configuration(self):
        self.assertEqual(self.solo(None, "anthropic needs a key [no_key]"), "configuration")
        self.assertEqual(self.solo(None, "there is no option --x", exit_code=2), "configuration")

    def test_a_code_nobody_listed_is_the_engines_and_is_never_dropped(self):
        self.assertEqual(self.recode("brand_new_code"), "engine_error")
        self.assertEqual(self.solo("brand_new_status"), "engine_error")

    def test_each_word_has_a_kind_and_only_outside_ones_drop_a_pair(self):
        outside = {word for word, kind in outcomes.STOPS.items() if kind == outcomes.OUTSIDE}
        self.assertEqual(
            outside, {"configuration", "provider", "network", "unknown_outcome", "billing"}
        )
        self.assertEqual(outcomes.STOPS["engine_crash"], outcomes.ENGINE)
        self.assertEqual(outcomes.STOPS["spend_limit"], outcomes.LIMIT)

    def test_every_recode_code_that_is_not_the_model_is_outside(self):
        for code in sorted(outcomes.NOT_THE_MODEL):
            with self.subTest(code=code):
                self.assertEqual(outcomes.STOPS[self.recode(code)], outcomes.OUTSIDE)


class RoundTripTests(unittest.TestCase):
    def test_a_tally_goes_into_a_trials_metadata_as_json(self):
        found = tally.of_solo([START, solo_usage(1000, 20, cost=2200), turn_end(cost=2200), IDLE])
        kept = json.loads(json.dumps(tally.metadata(found, MODEL)))
        self.assertEqual(kept["requests"], 1)
        self.assertEqual(
            kept["tokens"], {"input": 1000, "output": 20, "cache_read": 0, "cache_write": 0}
        )
        self.assertAlmostEqual(kept["list_cost_usd"], 0.0022)
        self.assertAlmostEqual(kept["list_cost_at_least_usd"], 0.0022)

    def test_tokens_of_a_cut_run_are_unknown_as_a_whole(self):
        kept = tally.metadata(tally.of_solo([START, solo_usage(1000, 20)]), MODEL)
        self.assertEqual(
            kept["tokens"], {"input": None, "output": None, "cache_read": None, "cache_write": None}
        )


if __name__ == "__main__":
    unittest.main()
