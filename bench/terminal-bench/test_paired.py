"""Tests for paired.py. Plain Python: python -m unittest test_paired"""

import math
import random
import unittest

import paired


def likeliest_only_baseline(b, c, n, difference):
    """The baseline-only rate that explains the counts best when the difference is given, by search."""
    low, high = max(0.0, -difference), (1 - difference) / 2
    if high <= low:
        return low
    best, at = -math.inf, low
    for step in range(1, 20000):
        rate = low + (high - low) * step / 20000
        both = 1 - 2 * rate - difference
        if rate + difference <= 0 or both <= 0:
            continue
        found = (n - b - c) * math.log(both)
        found += b * math.log(rate + difference) if b else 0
        found += c * math.log(rate) if c else 0
        if found > best:
            best, at = found, rate
    return at


class ScoreIntervalTests(unittest.TestCase):
    def test_at_no_difference_it_is_mcnemars_test(self):
        for b, c in ((12, 5), (30, 9), (1, 7)):
            self.assertAlmostEqual(paired.score(b, c, 200, 0.0), (b - c) / math.sqrt(b + c))

    def test_the_closed_form_is_the_most_likely_rate(self):
        for b, c, n, difference in ((12, 25, 200, -0.1), (30, 20, 200, 0.03), (3, 9, 60, -0.2)):
            found = paired.only_baseline_rate(b, c, n, difference)
            self.assertAlmostEqual(found, likeliest_only_baseline(b, c, n, difference), places=3)

    def test_swapping_the_arms_mirrors_the_interval(self):
        low, high = paired.score_interval(25, 14, 200)
        self.assertAlmostEqual(paired.score_interval(14, 25, 200)[0], -high, places=6)
        self.assertAlmostEqual(paired.score_interval(14, 25, 200)[1], -low, places=6)

    def test_it_holds_the_estimate_and_narrows_with_more_tasks(self):
        low, high = paired.score_interval(20, 20, 200)
        self.assertTrue(low < 0 < high)
        more_low, more_high = paired.score_interval(80, 80, 800)
        self.assertLess(more_high - more_low, 0.6 * (high - low))

    def test_no_disagreement_at_all_still_leaves_room_for_one(self):
        low, high = paired.score_interval(0, 0, 200)
        self.assertLess(low, -0.01)
        self.assertGreater(high, 0.01)
        self.assertGreater(low, -0.03)

    def test_the_interval_covers_the_true_difference_about_as_often_as_it_says(self):
        chance = random.Random(4)
        covered, rounds = 0, 1500
        for _ in range(rounds):
            draws = [chance.random() for _ in range(200)]
            b, c = sum(d < 0.10 for d in draws), sum(0.10 <= d < 0.25 for d in draws)
            low, high = paired.score_interval(b, c, 200)
            covered += low <= -0.05 <= high
        self.assertTrue(0.93 <= covered / rounds <= 0.97, covered / rounds)

    def test_nothing_or_nonsense_has_no_interval(self):
        for wrong in ((1, 1, 0), (5, 6, 10), (-1, 0, 10)):
            with self.assertRaises(ValueError):
                paired.score_interval(*wrong)


class VerdictTests(unittest.TestCase):
    def test_each_place_of_the_interval_has_its_word(self):
        cases = {
            (0.01, 0.12): "better",
            (-0.09, 0.05): "not worse",
            (-0.09, -0.01): "not worse, but lower",
            (-0.25, -0.11): "worse",
            (-0.15, 0.02): "unclear",
            (-0.12, -0.02): "unclear, but lower",
            (0.0, 0.1): "not worse",
            (-0.10, 0.05): "unclear",
        }
        for (low, high), word in cases.items():
            with self.subTest(low=low, high=high):
                self.assertEqual(paired.verdict(low, high, 0.10), word)


class PowerTests(unittest.TestCase):
    def test_the_figures_of_the_protocol(self):
        """ENGINES.md quotes these. If one changes, change it there."""

        def percent(discordance, difference, n=200):
            return round(100 * paired.power(n, discordance, difference, 0.10))

        self.assertEqual(
            [percent(rate, 0) for rate in (0.15, 0.20, 0.25, 0.30, 0.40)], PROTOCOL_EQUAL
        )
        self.assertEqual([percent(0.25, gap) for gap in (0.02, -0.02, -0.05, -0.10)], PROTOCOL_GAPS)
        self.assertEqual(paired.tasks_needed(0.25, 0.0, 0.05), PROTOCOL_TASKS_FOR_5)
        # How often a true gain of 10 points is found to be "better".
        self.assertEqual(round(100 * paired.power(200, 0.25, 0.10, 0.0)), 82)

    def test_the_formula_agrees_with_drawing_it_out(self):
        chance = random.Random(11)
        for discordance, difference in ((0.25, 0.0), (0.25, -0.05)):
            only_a = (discordance + difference) / 2
            passed, rounds = 0, 800
            for _ in range(rounds):
                draws = [chance.random() for _ in range(200)]
                b = sum(d < only_a for d in draws)
                c = sum(only_a <= d < discordance for d in draws)
                passed += paired.score_interval(b, c, 200)[0] > -0.10
            expected = paired.power(200, discordance, difference, 0.10)
            self.assertAlmostEqual(passed / rounds, expected, delta=0.06)

    def test_at_the_margin_itself_it_is_wrong_no_more_than_1_time_in_40(self):
        self.assertAlmostEqual(paired.power(200, 0.25, -0.10, 0.10), 0.025, places=3)


class PerSolvedTests(unittest.TestCase):
    def pairs(self, a_cost, b_cost, count=60):
        """(cost, solved) of the candidate and the baseline. Both solve two of three."""
        return [((a_cost, at % 3 > 0), (b_cost, at % 3 > 0)) for at in range(count)]

    def test_what_failed_tasks_cost_is_paid_by_the_solved_ones(self):
        found = paired.per_solved(self.pairs(1.0, 2.0), seed=1)
        self.assertAlmostEqual(found["candidate"], 1.5)
        self.assertAlmostEqual(found["baseline"], 3.0)
        self.assertAlmostEqual(found["ratio"], 0.5)
        self.assertLess(found["ratio_low"], 0.5001)
        self.assertGreater(found["ratio_high"], 0.4999)

    def test_no_solved_task_means_no_figure_and_not_a_free_one(self):
        found = paired.per_solved([((1.0, False), (1.0, True))] * 30, seed=1)
        self.assertIsNone(found["candidate"])
        self.assertIsNone(found["ratio"])

    def test_few_solved_tasks_give_a_figure_without_an_interval(self):
        found = paired.per_solved(self.pairs(1.0, 1.0, 9), seed=1)
        self.assertAlmostEqual(found["ratio"], 1.0)
        self.assertIsNone(found["ratio_low"])


PROTOCOL_EQUAL = [95, 89, 81, 73, 61]
PROTOCOL_GAPS = [92, 62, 30, 3]
PROTOCOL_TASKS_FOR_5 = 785

if __name__ == "__main__":
    unittest.main()
