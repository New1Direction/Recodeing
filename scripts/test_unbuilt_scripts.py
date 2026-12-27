"""Scripts that need a real machine or a long run to do their work: the parts that can go wrong without one."""

from __future__ import annotations

import importlib.util
import json
import lzma
import tempfile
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


class PlatformBinaryTest(unittest.TestCase):
    """Only the disposable runner's exact orbd test may receive a port capability."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.select = load("orbd/scripts/platform_binary.py").platform_binary

    def artifact(self, relative: str, source: str = "orbd/tests/platform.rs") -> str:
        binary = self.root / relative
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.touch(mode=0o700)
        return json.dumps({
            "reason": "compiler-artifact",
            "target": {"name": "platform", "kind": ["test"], "src_path": str(self.root / source)},
            "profile": {"test": True},
            "executable": str(binary),
        })

    def test_both_cargo_layouts(self) -> None:
        for folder in ("deps", "build/orbd/0123456789abcdef/out"):
            binary = f"target/debug/{folder}/platform-0123456789abcdef"
            self.assertEqual(self.select(self.root, [self.artifact(binary)]), self.root / binary)

    def test_reject_another_source_directory_hash_or_executable(self) -> None:
        valid = "target/debug/deps/platform-0123456789abcdef"
        messages = [
            [],
            [self.artifact(valid, "other/tests/platform.rs")],
            [self.artifact("elsewhere/platform-0123456789abcdef")],
            [self.artifact("target/debug/build/orbd/0123456789abcdef/out/platform-0000000000000000")],
            [self.artifact(valid), self.artifact("target/debug/deps/platform-1111111111111111")],
        ]
        for entry in messages:
            with self.subTest(messages=entry), self.assertRaises(ValueError):
                self.select(self.root, entry)
        message = self.artifact(valid)
        binary = self.root / valid
        binary.chmod(0o600)
        with self.assertRaises(ValueError):
            self.select(self.root, [message])
        binary.unlink()
        binary.symlink_to(self.root / "elsewhere/platform-0123456789abcdef")
        with self.assertRaises(ValueError):
            self.select(self.root, [message])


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
