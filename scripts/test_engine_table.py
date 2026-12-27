"""The tables of docs/SOLO.md that compare the engines are what solo/bench/table.py makes of the saved results."""

from __future__ import annotations

import importlib.util
import json
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_SPEC = importlib.util.spec_from_file_location("table", ROOT / "solo/bench/table.py")
table = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(table)

RESULTS = ROOT / "solo/bench/results"


class EngineTableTest(unittest.TestCase):
    def shown(self, marker: str) -> str:
        text = table.GUIDE.read_text(encoding="utf-8")
        return text.split(f"<!-- {marker} -->\n")[1].split(f"\n<!-- /{marker} -->")[0]

    def test_no_figure_was_typed_by_hand(self) -> None:
        for marker, name in (("bench", "linux-x86_64"), ("bench mac", "macos-arm64-github-runner")):
            with self.subTest(marker):
                source = RESULTS / f"{name}.json"
                made = table.table(json.loads(source.read_text()), table.WHO, source)
                self.assertEqual(self.shown(marker), made)
        folder = RESULTS / "2026-12-27-ryzen"
        report, columns = table.versions(folder, ["be89c6e3", "5f5ba829"])
        self.assertEqual(self.shown("bench versions"), table.table(report, columns, folder))

    def test_several_runs_give_the_median_of_each_figure(self) -> None:
        runs = [{"a": {"ms": ms}, "failed": False} for ms in (9, 1, 2)]
        self.assertEqual(table.middle(runs), {"a": {"ms": 2}, "failed": False})


if __name__ == "__main__":
    unittest.main()
