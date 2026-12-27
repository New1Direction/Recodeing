"""Tests for stats.py. No engine, no network: python3 -I bench/engines/test_stats.py"""

import math
import random
import statistics
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import stats  # noqa: E402


class QuantileTest(unittest.TestCase):
    def test_agrees_with_the_standard_library(self) -> None:
        chance = random.Random(1)
        for size in (2, 5, 20, 21, 100):
            values = [chance.gauss(10, 3) for _ in range(size)]
            cuts = statistics.quantiles(values, n=20, method="inclusive")
            self.assertAlmostEqual(stats.quantile(values, 0.95), cuts[18])
            self.assertAlmostEqual(stats.quantile(values, 0.5), statistics.median(values))

    def test_ends_and_order_do_not_matter(self) -> None:
        self.assertEqual(stats.quantile([3, 1, 2], 0), 1)
        self.assertEqual(stats.quantile([3, 1, 2], 1), 3)
        self.assertEqual(stats.quantile([7], 0.95), 7)

    def test_no_values_is_an_error_and_not_zero(self) -> None:
        with self.assertRaises(ValueError):
            stats.quantile([], 0.5)


class DescribeTest(unittest.TestCase):
    def test_p95_is_unknown_below_twenty_samples(self) -> None:
        self.assertIsNone(stats.describe([1.0] * 19)["p95"])
        self.assertEqual(stats.describe([1.0] * 20)["p95"], 1.0)

    def test_nothing_measured_is_none_everywhere(self) -> None:
        self.assertEqual(stats.describe([None, None]), {"n": 0, "median": None, "p95": None, "min": None, "max": None})

    def test_unknown_values_are_left_out_and_not_read_as_zero(self) -> None:
        self.assertEqual(stats.describe([4.0, None, 6.0])["median"], 5.0)
        self.assertEqual(stats.describe([4.0, None, 6.0])["n"], 2)


class PairTest(unittest.TestCase):
    def test_a_pair_with_a_missing_half_is_dropped_whole(self) -> None:
        pairs, dropped = stats.pair([1.0, None, 3.0, 4.0], [2.0, 5.0, None, 8.0])
        self.assertEqual((pairs, dropped), ([(1.0, 2.0), (4.0, 8.0)], 2))

    def test_different_lengths_are_an_error(self) -> None:
        with self.assertRaises(ValueError):
            stats.pair([1.0], [1.0, 2.0])


class BootstrapTest(unittest.TestCase):
    def test_same_seed_same_interval(self) -> None:
        values = [random.Random(3).gauss(0, 1) for _ in range(20)]
        self.assertEqual(stats.bootstrap_interval(values, seed=5), stats.bootstrap_interval(values, seed=5))

    def test_too_few_values_give_no_interval(self) -> None:
        self.assertIsNone(stats.bootstrap_interval([1.0] * (stats.MIN_PAIRS - 1), seed=1))
        self.assertIsNotNone(stats.bootstrap_interval([1.0] * stats.MIN_PAIRS, seed=1))

    def test_no_spread_gives_a_point(self) -> None:
        self.assertEqual(stats.bootstrap_interval([2.0] * 10, seed=1), (2.0, 2.0))

    def test_another_statistic_can_be_resampled_and_the_median_stays_the_default(self) -> None:
        values = [1.0, 2.0, 2.0, 3.0, 9.0, 4.0, 5.0, 2.5]
        low, high = stats.bootstrap_interval(values, seed=5, statistic=max)
        self.assertEqual(high, 9.0)
        self.assertGreater(low, stats.bootstrap_interval(values, seed=5)[0])

    def test_the_minimum_is_where_even_the_whole_range_covers_95_percent(self) -> None:
        # The range of n values misses the true median only when all fall on one side of it.
        self.assertGreaterEqual(1 - 2 * 0.5**stats.MIN_PAIRS, 0.95)
        self.assertLess(1 - 2 * 0.5 ** (stats.MIN_PAIRS - 1), 0.95)

    def test_covers_the_true_median_about_as_often_as_it_says(self) -> None:
        # 400 experiments with a known answer. A median's percentile bootstrap is a little too
        # narrow or wide at small sizes; far off would mean the code is wrong.
        chance = random.Random(11)
        for size in (12, 30):
            covered = 0
            for trial in range(400):
                logs = [math.log(1.2) + chance.gauss(0, 0.2) for _ in range(size)]
                low, high = stats.bootstrap_interval(logs, seed=trial, resamples=400)
                covered += low <= math.log(1.2) <= high
            self.assertGreaterEqual(covered / 400, 0.91, size)
            self.assertLessEqual(covered / 400, 0.99, size)


class CompareTest(unittest.TestCase):
    def setUp(self) -> None:
        chance = random.Random(2)
        self.baseline = [chance.uniform(5, 500) for _ in range(25)]

    def test_finds_a_known_ratio_through_noise_both_share(self) -> None:
        # Slow moments hit both halves of a pair, so they cancel. That is why runs are paired.
        chance = random.Random(4)
        candidate = [value * 0.5 * math.exp(chance.gauss(0, 0.02)) for value in self.baseline]
        found = stats.compare(candidate, self.baseline, seed=1)
        self.assertAlmostEqual(found["ratio"], 0.5, delta=0.02)
        self.assertLess(found["ratio_low"], 0.5)
        self.assertGreater(found["ratio_high"], 0.49)
        self.assertLess(found["ratio_high"] - found["ratio_low"], 0.05)

    def test_swapping_the_sides_inverts_the_ratio(self) -> None:
        chance = random.Random(6)
        for size in (24, 25):
            baseline = self.baseline[:size]
            candidate = [value * chance.uniform(0.5, 1.5) for value in baseline]
            one = stats.compare(candidate, baseline, seed=9)
            other = stats.compare(baseline, candidate, seed=9)
            self.assertAlmostEqual(one["ratio"] * other["ratio"], 1.0)
            self.assertAlmostEqual(one["difference"], -other["difference"])

    def test_pairing_matters(self) -> None:
        candidate = [value * 0.9 for value in self.baseline]
        shuffled = candidate[1:] + candidate[:1]
        paired = stats.compare(candidate, self.baseline, seed=1)
        broken = stats.compare(shuffled, self.baseline, seed=1)
        self.assertAlmostEqual(paired["ratio_high"], 0.9)
        self.assertGreater(broken["ratio_high"], 0.95)

    def test_few_pairs_give_a_ratio_without_an_interval(self) -> None:
        found = stats.compare([1.0, 1.0, 1.0], [2.0, 2.0, 2.0], seed=1)
        self.assertEqual((found["ratio"], found["ratio_low"], found["pairs"]), (0.5, None, 3))

    def test_a_ratio_to_zero_is_unknown(self) -> None:
        found = stats.compare([0.0] * 8, [0.0] * 8, seed=1)
        self.assertIsNone(found["ratio"])
        self.assertEqual(found["difference"], 0.0)

    def test_nothing_in_common_is_unknown(self) -> None:
        found = stats.compare([None, 1.0], [1.0, None], seed=1)
        self.assertEqual((found["ratio"], found["difference"], found["pairs"], found["dropped"]), (None, None, 0, 2))


class VerdictTest(unittest.TestCase):
    def test_every_outcome(self) -> None:
        cases = {
            (0.4, 0.6): "better",
            (0.9, 1.05): "not worse",
            (1.02, 1.08): "not worse",
            (0.9, 1.3): "unclear",
            (1.2, 1.5): "worse",
        }
        for (low, high), expected in cases.items():
            self.assertEqual(stats.verdict(low, high, margin=1.10), expected, (low, high))

    def test_on_the_margin_is_not_inside_it(self) -> None:
        self.assertEqual(stats.verdict(1.0, 1.10, margin=1.10), "unclear")
        self.assertEqual(stats.verdict(0.9, 1.0, margin=1.10), "not worse")

    def test_a_small_loss_that_may_be_within_the_margin_is_not_worse_yet(self) -> None:
        self.assertEqual(stats.verdict(1.02, 1.30, margin=1.10), "unclear")
        self.assertEqual(stats.verdict(1.10, 1.30, margin=1.10), "unclear")
        self.assertEqual(stats.verdict(1.11, 1.30, margin=1.10), "worse")

    def test_no_interval_is_not_tested(self) -> None:
        self.assertEqual(stats.verdict(None, None, margin=1.10), "not tested")


class FailureBoundTest(unittest.TestCase):
    def test_no_failures_follow_the_rule_of_three(self) -> None:
        self.assertAlmostEqual(stats.failure_bound(0, 100), 1 - 0.05 ** (1 / 100), places=6)
        self.assertAlmostEqual(stats.failure_bound(0, 100), 3 / 100, places=2)

    def test_known_values(self) -> None:
        # Clopper-Pearson, one-sided 95 %, is the 0.95 quantile of Beta(k + 1, n - k). These two come from
        # integrating that density numerically, not from the code under test.
        self.assertAlmostEqual(stats.failure_bound(1, 20), 0.216106, places=6)
        self.assertAlmostEqual(stats.failure_bound(5, 50), 0.198833, places=6)

    def test_all_failed(self) -> None:
        self.assertEqual(stats.failure_bound(10, 10), 1.0)

    def test_no_rounds_is_an_error(self) -> None:
        with self.assertRaises(ValueError):
            stats.failure_bound(0, 0)


class OrderTest(unittest.TestCase):
    def test_same_seed_same_order_and_all_arms_each_time(self) -> None:
        arms = ["a", "b", "c"]
        one, other = stats.orders(arms, 10, seed=3), stats.orders(arms, 10, seed=3)
        self.assertEqual(one, other)
        self.assertTrue(all(sorted(order) == arms for order in one))
        self.assertNotEqual(one, stats.orders(arms, 10, seed=4))

    def test_each_of_two_arms_goes_first_equally_often(self) -> None:
        for seed in range(20):
            firsts = [order[0] for order in stats.orders(["a", "b"], 10, seed)]
            self.assertEqual(firsts.count("a"), 5, seed)

    def test_an_order_is_followed_by_its_mirror_so_that_drift_cancels(self) -> None:
        rounds = stats.orders(["a", "b", "c", "d"], 6, seed=8)
        for even, odd in zip(rounds[::2], rounds[1::2]):
            self.assertEqual(sorted((tuple(even), tuple(even[::-1]))), sorted((tuple(even), tuple(odd))))


class AgreementTest(unittest.TestCase):
    def test_spread_is_from_lowest_to_highest_over_the_middle(self) -> None:
        self.assertAlmostEqual(stats.spread([100.0, 101.0, 99.0]), 0.02)
        self.assertEqual(stats.spread([5.0, 5.0]), 0.0)
        self.assertIsNone(stats.spread([5.0]))
        self.assertIsNone(stats.spread([5.0, None, 5.0]))


if __name__ == "__main__":
    unittest.main()
