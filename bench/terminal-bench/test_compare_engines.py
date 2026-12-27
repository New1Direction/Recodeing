"""Tests for compare_engines.py. Plain Python: python -m unittest test_compare_engines"""

import unittest

import compare_engines as compare
import engines
import fake_harbor
import trials

MODEL = "anthropic/claude-sonnet-5-6"
SHA = {"recode": "aa", "recode-solo": "bb"}
OUTSIDE = {"stop": "provider", "graded": False}


def solved_by(both=0, solo=0, recode=0, neither=0):
    """What the trials say, task by task: who solved it."""
    rows = [(True, True)] * both + [(False, True)] * solo + [(True, False)] * recode
    rows += [(False, False)] * neither
    return [{"recode": {"solved": a}, "recode-solo": {"solved": b}} for a, b in rows]


def make_run(rows, mode="full", planned=None, **settings):
    """A run with one try for each row. A row can say anything `fake_harbor.trial` knows."""
    kept = {**engines.settings_for(MODEL, 5.0), "scripted": mode == "smoke", **settings}
    tasks = [
        {"name": f"org/t{at}", "source": "set/a" if at % 2 else "set/b"}
        for at in range(planned or len(rows))
    ]
    plan = {
        "mode": mode,
        "seed": 7,
        "settings": kept,
        "binaries": {engine: {"sha256": sha} for engine, sha in SHA.items()},
        "pairs": [{"task": task, "order": list(trials.ENGINES)} for task in tasks],
    }
    tries = []
    for at, row in enumerate(rows):
        for says in row if isinstance(row, list) else [row]:
            found = {}
            for engine, told in says.items():
                told = {"binary_sha256": SHA[engine], "settings": kept, **told}
                result = fake_harbor.trial(engine, tasks[at], {}, told, MODEL)
                found[engine] = trials.read_trial(result)
            tries.append(trials.Try(at, tuple(says), found))
    return trials.Run(plan, tuple(tries))


def but(rows, count, engine, **told):
    """The same rows, with something else said of `engine` in the first `count` of them."""
    return [
        {**row, engine: {**row[engine], **told}} if at < count else row
        for at, row in enumerate(rows)
    ]


EQUAL = solved_by(both=90, solo=20, recode=20, neither=80)


class VerdictTests(unittest.TestCase):
    def judge(self, rows, **more):
        found = compare.analyse(make_run(rows, **more))
        return found, compare.render(found)

    def test_two_equal_engines_are_not_worse(self):
        found, text = self.judge(EQUAL)
        self.assertEqual(found["verdict"], "not worse")
        self.assertEqual(found["no_verdict"], [])
        primary = found["primary"]
        self.assertEqual(
            (primary["tasks"], primary["only_solo"], primary["only_recode"]), (210, 20, 20)
        )
        self.assertEqual(primary["difference"], 0)
        self.assertTrue(-0.10 < primary["low"] < 0 < primary["high"])
        self.assertIn("NOT WORSE", text)

    def test_a_clear_loss_is_worse_and_a_clear_gain_is_better(self):
        self.assertEqual(self.judge(solved_by(60, 5, 55, 90))[0]["verdict"], "worse")
        self.assertEqual(self.judge(solved_by(60, 55, 5, 90))[0]["verdict"], "better")

    def test_a_smoke_run_or_a_probe_never_gives_a_verdict(self):
        for mode in ("smoke", "probe"):
            found, text = self.judge(solved_by(both=1), mode=mode)
            self.assertIsNone(found["verdict"])
            self.assertIn("NO VERDICT", text)
            self.assertIn(mode, found["no_verdict"][0])

    def test_too_few_whole_pairs_give_no_verdict(self):
        found, _ = self.judge(EQUAL[:199])
        self.assertIsNone(found["verdict"])
        self.assertIn("199", " ".join(found["no_verdict"]))

    def test_before_the_end_nobody_is_told_who_solved_what(self):
        found, text = self.judge(EQUAL, planned=211)
        self.assertIsNone(found["verdict"])
        self.assertIsNone(found["primary"])
        self.assertNotIn("solved", text.replace("who solved what", ""))
        self.assertIn("not finished", text)
        self.assertIn("$210.00", text)


class ErrorTests(unittest.TestCase):
    def test_an_error_that_is_not_the_models_drops_the_pair_and_is_no_failure(self):
        rows = [
            [row, {"recode": OUTSIDE}] if at < 4 else row
            for at, row in enumerate(but(EQUAL, 4, "recode", **OUTSIDE))
        ]
        found = compare.analyse(make_run(rows))
        self.assertEqual(found["primary"]["tasks"], 206)
        self.assertEqual(found["dropped"]["recode"], {"provider": 4})
        self.assertEqual(found["dropped"]["recode-solo"], {})
        self.assertEqual(found["verdict"], "not worse")
        self.assertIn("provider", compare.render(found))

    def test_a_second_try_that_worked_is_the_result(self):
        rows = [
            [{**EQUAL[0], "recode-solo": OUTSIDE}, {"recode-solo": {"solved": True}}],
            *EQUAL[1:],
        ]
        found = compare.analyse(make_run(rows))
        self.assertEqual(found["primary"]["tasks"], 210)
        self.assertEqual(found["dropped"]["recode-solo"], {})

    def test_the_engines_own_failure_is_graded_and_named(self):
        found = compare.analyse(
            make_run(but(EQUAL, 3, "recode-solo", stop="engine_crash", solved=False))
        )
        self.assertEqual(found["primary"]["tasks"], 210)
        self.assertEqual(found["stops"]["recode-solo"]["engine_crash"], 3)
        self.assertIn("engine_crash", compare.render(found))

    def drop(self, solo, recode):
        rows = but(EQUAL, solo, "recode-solo", **OUTSIDE)
        rows = but(rows[::-1], recode, "recode", **OUTSIDE)
        return compare.analyse(make_run([[row, row] for row in rows]))

    def test_errors_that_hit_one_engine_more_give_no_verdict(self):
        self.assertIsNone(self.drop(9, 0)["verdict"])
        self.assertIn("one engine", " ".join(self.drop(9, 0)["no_verdict"]))
        self.assertIsNotNone(self.drop(5, 4)["verdict"])

    def test_too_many_dropped_pairs_give_no_verdict(self):
        rows = solved_by(both=110, solo=20, recode=20, neither=110)
        rows = but(but(rows, 15, "recode", **OUTSIDE)[::-1], 15, "recode-solo", **OUTSIDE)
        found = compare.analyse(make_run([[row, row] for row in rows]))
        self.assertEqual(found["primary"]["tasks"], 230)
        self.assertIsNone(found["verdict"])
        self.assertIn("10 %", " ".join(found["no_verdict"]))

    def test_the_worst_the_dropped_pairs_could_hide_is_said(self):
        found = self.drop(5, 4)
        worst = found["worst_case"]
        self.assertLess(worst["low"], found["primary"]["low"])
        self.assertEqual(worst["tasks"], 210)


class ComparableTests(unittest.TestCase):
    def reasons(self, **told):
        found = compare.analyse(make_run(but(EQUAL, 1, "recode-solo", **told)))
        self.assertIsNone(found["verdict"])
        return " ".join(found["no_verdict"])

    def test_arms_that_were_not_equal_give_no_verdict(self):
        self.assertIn("settings", self.reasons(settings={"model": "other"}))
        self.assertIn("program", self.reasons(binary_sha256="cc"))
        self.assertIn("task", self.reasons(checksum="another"))
        self.assertIn("model", self.reasons(models=["claude-of-another-day"]))

    def test_a_ceiling_that_stops_many_trials_gives_no_verdict(self):
        rows = but(EQUAL, 12, "recode", stop="spend_limit", solved=False)
        found = compare.analyse(make_run(rows))
        self.assertIsNone(found["verdict"])
        self.assertIn("ceiling", " ".join(found["no_verdict"]))
        self.assertIsNotNone(
            compare.analyse(make_run(but(EQUAL, 8, "recode", stop="spend_limit", solved=False)))[
                "verdict"
            ]
        )


class CostTests(unittest.TestCase):
    def test_cost_per_solved_task_has_a_ratio_and_an_interval(self):
        found = compare.analyse(make_run(but(EQUAL, 210, "recode-solo", cost=0.25)))
        cost = found["per_solved"]["cost"]
        self.assertAlmostEqual(cost["baseline"], 210 * 0.5 / 110)
        self.assertAlmostEqual(cost["ratio"], 0.5)
        self.assertEqual(cost["word"], "lower")
        self.assertIn("$", compare.render(found))

    def test_an_unknown_cost_is_left_out_with_its_pair_and_never_read_as_zero(self):
        found = compare.analyse(make_run(but(EQUAL, 5, "recode-solo", cost=None, at_least=0.1)))
        cost = found["per_solved"]["cost"]
        self.assertEqual((cost["tasks"], cost["unknown"]), (205, 5))
        self.assertAlmostEqual(cost["ratio"], 1.0)
        self.assertEqual(found["verdict"], "not worse")

    def test_the_known_part_of_an_unknown_cost_is_shown_beside_it(self):
        """Trials that a time limit cut off are often the dear ones, so leaving them out can mislead."""
        rows = but(EQUAL, 9, "recode-solo", cost=None, at_least=4.0)
        found = compare.analyse(make_run(rows))
        self.assertAlmostEqual(found["per_solved"]["cost"]["ratio"], 1.0, places=6)
        self.assertAlmostEqual(
            found["per_solved"]["cost_at_least"]["ratio"], (201 * 0.5 + 9 * 4) / (210 * 0.5)
        )
        self.assertIn("with the known part", compare.render(found))
        self.assertNotIn("with the known part", compare.render(compare.analyse(make_run(EQUAL))))

    def test_a_total_with_an_unknown_part_is_only_a_lower_bound(self):
        text = compare.render(compare.analyse(make_run(but(EQUAL, 5, "recode-solo", cost=None))))
        [line] = [line for line in text.splitlines() if line.startswith("list cost")]
        self.assertIn("0.5, 0.5, 105", line)
        self.assertIn("at least 102", line)

    def test_many_unknown_costs_leave_the_cost_open_and_the_tasks_judged(self):
        found = compare.analyse(make_run(but(EQUAL, 30, "recode-solo", cost=None, at_least=0.1)))
        self.assertEqual(found["verdict"], "not worse")
        self.assertEqual(found["per_solved"]["cost"]["word"], "no verdict")
        self.assertIn("unknown", compare.render(found))

    def test_what_recode_cannot_say_is_shown_as_unknown(self):
        found = compare.analyse(make_run(but(EQUAL, 40, "recode-solo", resent=1)))
        resent = next(row for row in found["measures"] if row["name"] == "requests sent again")
        self.assertEqual(resent["recode"]["n"], 0)
        self.assertEqual(resent["recode-solo"]["total"], 40)
        self.assertIsNone(resent["difference"])
        [line] = [line for line in compare.render(found).splitlines() if "sent again" in line]
        self.assertIn("unknown", line)

    def test_failed_edits_and_calls_have_a_difference_with_an_interval(self):
        found = compare.analyse(make_run(but(EQUAL, 210, "recode-solo", failed_edits=2)))
        edits = next(row for row in found["measures"] if row["name"] == "failed edits")
        self.assertEqual((edits["difference"], edits["low"], edits["high"]), (2, 2, 2))
        self.assertEqual(edits["recode-solo"]["p95"], 2)


class DatasetTests(unittest.TestCase):
    def test_each_dataset_is_shown_but_gets_no_verdict(self):
        found = compare.analyse(make_run(EQUAL))
        self.assertEqual(sum(row["tasks"] for row in found["datasets"].values()), 210)
        self.assertEqual(set(found["datasets"]), {"set/a", "set/b"})


if __name__ == "__main__":
    unittest.main()
