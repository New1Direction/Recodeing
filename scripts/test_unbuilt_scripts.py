"""Scripts that need a real machine or a long run to do their work: the parts that can go wrong without one."""

from __future__ import annotations

import importlib.util
import lzma
import unittest
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).resolve().parent.parent


def load(path: str) -> ModuleType:
    """The script at `path`, as a module. None of them does anything until its `main` is called."""
    spec = importlib.util.spec_from_file_location(Path(path).stem.replace("-", "_"), ROOT / path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class BenchTableTest(unittest.TestCase):
    """The table of docs/SOLO.md (solo/bench/table.py)."""

    def test_a_figure_that_is_missing_is_not_a_nothing(self) -> None:
        figure = load("solo/bench/table.py").figure
        self.assertEqual(figure(None, " ms"), "–")
        self.assertEqual(figure(0, " ms"), "0.00 ms")

    def test_a_figure_is_written_as_exactly_as_its_size_asks_for(self) -> None:
        figure = load("solo/bench/table.py").figure
        said = [figure(value, " ms") for value in (1.234, 12.04, 12.34, 1234.5)]
        self.assertEqual(said, ["1.23 ms", "12 ms", "12.3 ms", "1,234 ms"])


class VmRoomTest(unittest.TestCase):
    """The list of packages that the test room is put together from (scripts/setup-vm.py)."""

    def test_the_list_of_packages_is_read_by_name(self) -> None:
        text = """Package: tcc
Version: 0.9.28
Description: small compiler
 It says: this line is not a field.
SHA256: aa

Package: libc6
Version: 2.41
"""
        packages = load("scripts/setup-vm.py").package_index(lzma.compress(text.encode()))
        self.assertEqual(sorted(packages), ["libc6", "tcc"])
        tcc = {"Package": "tcc", "Version": "0.9.28", "Description": "small compiler", "SHA256": "aa"}
        self.assertEqual(packages["tcc"], tcc)


if __name__ == "__main__":
    unittest.main()
