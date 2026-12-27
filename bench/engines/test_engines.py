"""Tests of the rules around the figures: what is quiet, what decides, what is reported.

    python3 -I -B bench/engines/test_engines.py
"""

from __future__ import annotations

import asyncio
import copy
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import crowd  # noqa: E402
import endpoints  # noqa: E402
import facts  # noqa: E402
import mac  # noqa: E402
import main  # noqa: E402
import probes_load  # noqa: E402
import quiet  # noqa: E402
import report  # noqa: E402
import runner  # noqa: E402
import wire  # noqa: E402

GOOD_LOOK = {"cpu_idle_percent": 97.0, "cpu_idle_needed": 90.0, "swap_mib": 0.0, "memory_pressure": 1, "thermal_level": 0,
             "mains": True, "low_power_mode": False, "build_running": False}  # fmt: skip


def probe(samples: dict, **more: object) -> dict:
    return {"error": None, "seconds": 1.0, "samples": samples, "orders": [], "versus": [("solo", "recode")], "failures": [],
            "unsupported": {}, "facts": {}, "notes": [], "not_even": [], **more}  # fmt: skip


def all_probes(ratio: float) -> dict:
    """Twelve pairs for every primary endpoint, solo at `ratio` of recode, and a recovery without a loss."""
    probes: dict = {}
    for one in endpoints.PRIMARY:
        samples = probes.setdefault(one.probe, probe({}))["samples"]
        base = [100.0 + n for n in range(12)]
        samples[one.metric] = {one.baseline: base, one.candidate: [value * ratio for value in base]}
    clean = {"kills": 60, "opened": 60, "repeated": 0, "forgotten": 0}
    probes["recovery"] = probe({}, facts={"solo": dict(clean), "recode": dict(clean)})
    return probes


def document(label: str = "quiet", ratio: float = 0.5) -> dict:
    probes = all_probes(ratio)
    engine = {"version": "1.0.0", "bytes": 1000, "sha256": "ab" * 32}
    return {
        "started": "2026-01-02T03:04:05+00:00", "seconds": 60.0, "label": label, "hardware_warning": None, "builds_differ": None,
        "machine": {"model": "Mac0,0", "cpu": "x", "memory_gib": 16, "macos": "0"}, "engines": {"recode": engine, "solo": engine},
        "commit": "0", "seed": 7, "scale": {"name": "full"}, "quiet": {"reasons": {}, "looks": []}, "probes": probes,
        "decision": endpoints.decide(probes, 7, label == "quiet"),
    }  # fmt: skip


class Quiet(unittest.TestCase):
    def test_a_quiet_machine_breaks_no_rule(self) -> None:
        self.assertEqual(quiet.problems(GOOD_LOOK), [])

    def test_each_rule_is_noticed(self) -> None:
        bad = {"cpu_idle_percent": 89.9, "swap_mib": 65.0, "memory_pressure": 2, "thermal_level": 1, "mains": False,
               "low_power_mode": True, "build_running": True}  # fmt: skip
        for name, value in bad.items():
            with self.subTest(name):
                self.assertEqual(len(quiet.problems({**GOOD_LOOK, name: value})), 1)

    def test_a_figure_that_could_not_be_read_is_not_a_pass(self) -> None:
        for name in ("cpu_idle_percent", "swap_mib", "memory_pressure", "thermal_level", "mains", "low_power_mode"):
            with self.subTest(name):
                self.assertEqual(quiet.problems({**GOOD_LOOK, name: None}), [f"{name} could not be read"])

    def test_quick_is_exploratory_on_a_quiet_machine(self) -> None:
        self.assertEqual(main.labelled(quiet.Watch(), runner.QUICK)[0], "exploratory")
        self.assertEqual(main.labelled(quiet.Watch(), runner.FULL)[0], "quiet")


class Decision(unittest.TestCase):
    def test_better_everywhere_is_a_yes(self) -> None:
        self.assertTrue(endpoints.decide(all_probes(0.5), 7, True)["answer"].startswith("yes"))

    def test_a_little_slower_is_within_the_margin(self) -> None:
        self.assertTrue(endpoints.decide(all_probes(1.05), 7, True)["answer"].startswith("yes"))

    def test_one_worse_endpoint_is_a_no(self) -> None:
        probes = all_probes(0.5)
        columns = probes["turn"]["samples"]["cpu_ms"]
        columns["solo"] = [value * 1.5 for value in columns["recode"]]
        found = endpoints.decide(probes, 7, True)
        self.assertTrue(found["answer"].startswith("no:"))
        self.assertEqual(found["worse"], ["turn.cpu_ms"])

    def test_an_endpoint_that_was_not_tested_is_never_a_yes(self) -> None:
        probes = all_probes(0.5)
        del probes["edit"]
        found = endpoints.decide(probes, 7, True)
        self.assertTrue(found["answer"].startswith("open"))
        self.assertEqual(found["open"], ["edit.ms_per_patch"])

    def test_one_lost_command_of_solo_is_a_no(self) -> None:
        for kind, change in (("repeated", 1), ("forgotten", 1), ("opened", 59)):
            with self.subTest(kind):
                probes = all_probes(0.5)
                probes["recovery"]["facts"]["solo"][kind] = change
                self.assertTrue(endpoints.decide(probes, 7, True)["answer"].startswith("no:"))

    def test_without_recovery_the_answer_stays_open(self) -> None:
        probes = all_probes(0.5)
        del probes["recovery"]
        self.assertTrue(endpoints.decide(probes, 7, True)["answer"].startswith("open"))

    def test_an_exploratory_run_claims_nothing(self) -> None:
        self.assertTrue(endpoints.decide(all_probes(0.5), 7, False)["answer"].startswith("no claim"))


class Written(unittest.TestCase):
    def test_the_protocol_and_the_code_name_the_same_endpoints(self) -> None:
        text = (HERE / "PROTOCOL.md").read_text()
        table = re.findall(r"^\| `([a-z_]+\.[^`]+)` \| `([^`]+)` / `([^`]+)` \|$", text, re.M)
        self.assertEqual(table, [(one.name, one.candidate, one.baseline) for one in endpoints.PRIMARY])
        self.assertIn(f"**{endpoints.MARGIN:.2f}**", text)

    def test_the_protocol_names_the_quiet_rules_of_the_code(self) -> None:
        text = " ".join((HERE / "PROTOCOL.md").read_text().split())
        for words in (f"{quiet.IDLE_PERCENT:.0f} % idle", f"{quiet.IDLE_PERCENT_BETWEEN:.0f} % between", f"{quiet.SWAP_MIB:.0f} MiB of swap",
                      f"{crowd.KEEP_FREE_MIB:,.0f} MiB", f"{runner.FULL.kills} kills", quiet.BUILD_LOCK):  # fmt: skip
            self.assertIn(words, text)

    def test_every_primary_endpoint_belongs_to_a_probe_and_can_be_judged(self) -> None:
        for one in endpoints.PRIMARY:
            self.assertIn(one.probe, main.PROBES)
            self.assertTrue(endpoints.judged(one.metric), one.metric)

    def test_the_full_scale_reaches_every_size_an_endpoint_names(self) -> None:
        self.assertIn(3000, runner.FULL.sizes)
        self.assertIn(1000, runner.FULL.turns)
        self.assertGreater(runner.FULL.long_steps * runner.FULL.long_file, 4_000_000)

    def test_the_evidence_for_each_unevenness_is_still_there(self) -> None:
        for one in facts.DIFFERENCES:
            for file, words in one.evidence:
                with self.subTest(file):
                    self.assertIn(words, (wire.ROOT / file).read_text())

    def test_unevenness_only_names_probes_that_exist(self) -> None:
        self.assertEqual({name for one in facts.DIFFERENCES for name in one.probes} - set(main.PROBES), set())


class Report(unittest.TestCase):
    def test_unknown_is_a_word_and_not_a_zero(self) -> None:
        self.assertEqual(report.number(None), "unknown")
        self.assertEqual(report.number(0.0), "0")
        self.assertEqual([report.number(value) for value in (1234.5, 12.34, 1.234, 0.01234)], ["1,234", "12.3", "1.23", "0.0123"])

    def test_the_page_shows_failures_and_what_was_not_run(self) -> None:
        one = document()
        one["probes"]["turn"] |= {"failures": [{"arm": "solo", "repetition": 3, "why": "it\nfell | over"}], "unsupported": {"a": "b"}}
        one["probes"]["edit"]["error"] = "broken"
        page = report.markdown(one)
        for words in ("1 samples failed", "it fell | over", "- a: b", "This probe failed", "## Limits"):
            self.assertIn(words, page)

    def test_an_exploratory_page_says_so_first(self) -> None:
        page = report.markdown(document("exploratory"))
        self.assertLess(page.index("exploratory"), page.index("## Decision"))
        self.assertIn("no claim", page)

    def test_three_equal_quiet_runs_agree(self) -> None:
        self.assertIn("Publishable: yes", report.agreement([document()] * 3))

    def test_runs_do_not_agree_when_few_loud_apart_or_different(self) -> None:
        apart, other = copy.deepcopy(document()), copy.deepcopy(document())
        samples = apart["probes"]["turn"]["samples"]["ms"]
        samples["solo"] = [value * 1.03 for value in samples["solo"]]
        other["engines"]["solo"] = {**other["engines"]["solo"], "sha256": "cd" * 32}
        for documents in ([document()] * 2, [document(), document(), document("exploratory")], [document(), document(), apart],
                          [document(), document(), other]):  # fmt: skip
            self.assertIn("Publishable: no", report.agreement(documents))

    def test_a_result_is_never_written_over(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            first, second = main.save(document(), Path(folder)), main.save(document(), Path(folder))
            self.assertEqual([first.name, second.name], ["2026-01-02-Mac0-0.json", "2026-01-02-Mac0-0-2.json"])
            self.assertEqual(json.loads(first.read_text())["seed"], 7)


class Samples(unittest.TestCase):
    def test_a_failed_repetition_leaves_a_hole_and_moves_nothing(self) -> None:
        result = runner.Result()
        result.add("solo", 0, {"ms": 1.0})
        result.add("solo", 2, {"ms": 3.0})
        result.add("recode", 1, {"ms": 2.0})
        result.finish(4)
        self.assertEqual(result.samples["ms"], {"solo": [1.0, None, 3.0, None], "recode": [None, 2.0, None, None]})

    def test_work_that_crosses_a_minute_is_shared_out_and_none_is_lost(self) -> None:
        rate = probes_load.per_bin([(0.0, 30.0), (30.0, 90.0)], 120.0, 2, 10.0)
        self.assertEqual([round(value, 6) for value in rate], [15.0, 5.0])

    def test_work_after_the_end_does_not_count(self) -> None:
        self.assertEqual(probes_load.per_bin([(50.0, 70.0)], 60.0, 1, 10.0), [5.0])


class Guard(unittest.TestCase):
    def test_it_stops_for_each_reason_and_when_it_cannot_see(self) -> None:
        self.assertIsNone(crowd.trouble(1, 8000.0, 0.0))
        for look in ((2, 8000.0, 0.0), (1, 2999.0, 0.0), (1, 8000.0, 65.0), (None, 8000.0, 0.0), (1, None, 0.0)):
            self.assertIsNotNone(crowd.trouble(*look), look)

    def test_a_crowd_that_would_not_fit_is_not_started(self) -> None:
        self.assertIsNone(crowd.too_many(100, 100, 10.0, 8000.0, 300, 2666))
        self.assertIn("MiB", crowd.too_many(512, 512, 12.0, 8000.0, 300, 2666) or "")
        self.assertIn("limit", crowd.too_many(1024, 1024, 0.1, 8000.0, 300, 2666) or "")
        self.assertIsNotNone(crowd.too_many(1, 1, None, None, 300, 2666))


class Wire(unittest.TestCase):
    @staticmethod
    def events(say: wire.Say) -> list[dict]:
        body, out = wire.encode(say), []
        while body:
            size, _, body = body.partition(b"\r\n")
            data, body = body[: int(size, 16)], body[int(size, 16) + 2 :]
            out += [json.loads(line[6:]) for line in data.decode().splitlines() if line.startswith("data: ")]
        return out

    def test_the_pieces_of_a_reply_make_the_whole_text(self) -> None:
        events = self.events(wire.Say("alpha beta \u00fc gamma", chunk=4))
        pieces = [one["delta"] for one in events if one["type"] == "response.output_text.delta"]
        self.assertEqual("".join(pieces), "alpha beta \u00fc gamma")
        self.assertTrue(all(len(piece) <= 4 for piece in pieces))

    def test_two_calls_have_two_places(self) -> None:
        """Without `output_index`, `recode` takes the second call for the first and drops one."""
        say = wire.Say(calls=[wire.call("read_file", path="a"), wire.call("read_file", path="b")])
        done = [one for one in self.events(say) if one["type"] == "response.output_item.done"]
        self.assertEqual([one["output_index"] for one in done], [0, 1])

    def test_a_crowd_is_answered_only_when_all_have_asked(self) -> None:
        with wire.TimedModel(crowd._answer) as model:
            model.wait_for(5)

            async def everybody() -> None:
                await asyncio.gather(*(crowd._client(model.port) for _ in range(5)))

            asyncio.run(everybody())
            self.assertEqual(model.peak, 5)
            last_question = max(one.complete for one in model.exchanges[:5])
            self.assertTrue(all(one.first_sent >= last_question for one in model.exchanges))

    def test_events_are_numbered_and_end_once(self) -> None:
        events = self.events(wire.Say("x"))
        self.assertEqual([one["sequence_number"] for one in events], list(range(len(events))))
        self.assertEqual([one["type"] for one in events].count("response.completed"), 1)


class Energy(unittest.TestCase):
    def test_energy_of_a_short_run_is_unknown(self) -> None:
        self.assertIsNone(mac.believable_energy(5.0, mac.ENERGY_NEEDS_CPU_MS - 1))
        self.assertEqual(mac.believable_energy(5.0, mac.ENERGY_NEEDS_CPU_MS + 1), 5.0)
        self.assertIsNone(mac.believable_energy(None, 100.0))


if __name__ == "__main__":
    unittest.main()
