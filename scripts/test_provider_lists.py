"""Every place that lists the model providers has the ones that `--provider` takes."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def read(name: str) -> str:
    return (ROOT / name).read_text()


def providers() -> set[str]:
    """The values of `ProviderArg`, as clap names them."""
    body = re.search(r"enum ProviderArg \{(.*?)\n\}", read("crates/recode/src/flags.rs"), re.S)[1]
    found = re.findall(r'(?:#\[value\(name = "([a-z-]+)"\)\]\s*)?^    ([A-Z]\w*),', body, re.M)
    return {name or variant.lower() for name, variant in found}


def words(text: str) -> set[str]:
    return set(re.findall(r"[a-z]+(?:-[a-z]+)*", text)) - {"or"}


class ProviderListsTest(unittest.TestCase):
    def test_the_flag_has_providers(self) -> None:
        self.assertIn("claude-agent", providers())
        self.assertIn("local", providers())

    def test_the_mac_app_takes_each_of_them(self) -> None:
        app = read("packaging/macos/RecodeingApp.swift")
        allowed = re.search(r"allowedProviders: Set<String> = \[(.*?)\]", app, re.S)[1]
        self.assertEqual(set(re.findall(r'"([a-z-]+)"', allowed)), providers())
        self.assertEqual(words(re.search(r"# provider  (.*)", app)[1]), providers())

    def test_the_launcher_without_swift_takes_each_of_them(self) -> None:
        launcher = read("scripts/build-macos-app.sh")
        passed_on = re.search(r'case "\$provider" in\s*(.*?)\)\s*args', launcher, re.S)[1]
        self.assertEqual(words(passed_on), providers())
        self.assertEqual(words(re.search(r"# provider  (.*)", launcher)[1]), providers())


if __name__ == "__main__":
    unittest.main()
