"""ENGINES.md and the code hold the same rules. Plain Python: python -m unittest test_protocol"""

import json
import re
import unittest
from pathlib import Path

import compare_engines as compare
import engines
import outcomes
import paired
import trials

PAGE = Path(__file__).resolve().with_name("ENGINES.md").read_text()
WORDS = " ".join(PAGE.split())


class ProtocolTests(unittest.TestCase):
    def says(self, *wanted):
        for words in wanted:
            with self.subTest(words=words):
                self.assertIn(words, WORDS)

    def test_the_rules_for_a_verdict(self):
        self.says(
            f"wholly above -{100 * compare.MARGIN:.0f} points",
            f"Fewer than {compare.MIN_PAIRS} tasks",
            f"more than {100 * compare.MAX_DROPPED:.0f} % of the pairs were dropped",
            f"chance gives less than {100 * compare.UNEVEN:.0f} % of the time",
            f"stopped more than {100 * compare.MAX_AT_CEILING:.0f} % of the trials",
            f"When more than {100 * compare.MAX_UNKNOWN_COST:.0f} % are unknown",
            f"needs {paired.MIN_SOLVED_FOR_INTERVAL} solved tasks",
        )

    def test_the_settings(self):
        self.says(
            f"| Effort | `{engines.EFFORT}` |",
            f"| Spend ceiling of a trial | ${engines.CEILING_USD:.2f} |",
            f"| {engines.MAX_OUTPUT} tokens |",
            f"| Most model requests | {engines.MAX_STEPS} |",
            f"**${engines.RUN_CEILING_USD:.0f} for the whole run**",
        )
        self.assertEqual(engines.STOP_AFTER_UNGRADED, 3)
        self.assertEqual(trials.MAX_TRIES, 2)

    def test_the_tasks(self):
        kept = json.loads(engines.TASKS_FILE.read_text())
        self.says(f"{len(kept['tasks'])} distinct tasks", f"`{kept['seed']}:<name>`")
        for one in kept["datasets"]:
            self.says(f"| `{one['name']}` | {one['tasks']} | {one['taken']} |")

    def percents(self, start):
        """The percentages in the table row that starts like this."""
        row = next(line for line in PAGE.splitlines() if line.startswith(start))
        return [int(number) for number in re.findall(r"(\d+) %", row)]

    def test_the_power(self):
        def power(discordance, difference):
            return round(
                100 * paired.power(compare.MIN_PAIRS, discordance, difference, compare.MARGIN)
            )

        shares = self.percents("| Tasks that only one")
        self.assertEqual(self.percents("| Power"), [power(share / 100, 0) for share in shares])
        gaps = [0.02, -0.02, -0.05, -0.10]
        self.assertEqual(self.percents('| "Not worse"'), [power(0.25, gap) for gap in gaps])
        self.says(f"about {paired.tasks_needed(0.25, 0, 0.05)} tasks")

    def test_the_guess_of_the_cost(self):
        self.says(
            f"{engines.GUESS_REQUESTS} requests", f"prompt of {engines.GUESS_PROMPT:,} tokens"
        )
        self.says(f"grows by {engines.GUESS_GROWTH:,}", f"{engines.GUESS_OUTPUT} tokens of output")
        for model, trial, whole in re.findall(
            r"\| `(anthropic/[^`]+)` \| \$([\d.]+) \| about \$(\d+)", PAGE
        ):
            with self.subTest(model=model):
                self.assertEqual(f"{engines.expected_trial_usd(model):.2f}", trial)
                self.assertEqual(f"{440 * engines.expected_trial_usd(model):.0f}", whole)

    def test_every_measure_of_the_report_is_named(self):
        for name, _ in compare.MEASURES:
            word = (
                name.split(",")[0]
                .removeprefix("list ")
                .removeprefix("input ")
                .removeprefix("output ")
            )
            self.says(word.removeprefix("model "))

    def test_every_kind_of_stop_is_in_the_table(self):
        self.assertEqual(len(set(outcomes.STOPS.values())), 4)


if __name__ == "__main__":
    unittest.main()
