"""Tests for scripts/macos_native_needed.py. No network; files live in a temp folder."""

from __future__ import annotations

import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

import macos_native_needed
from macos_native_needed import reasons


class ReasonsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "crates/recode-tui/src").mkdir(parents=True)
        (self.root / "crates/recode-tui/src/mac.rs").write_text(
            '#[cfg(any(target_os = "macos", target_os = "ios"))]\nfn f() {}\n'
        )
        (self.root / "crates/recode-tui/src/plain.rs").write_text("fn g() {}\n")
        (self.root / "crates/recode-tui/Cargo.toml").write_text(
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n"
        )
        (self.root / "docs").mkdir()
        (self.root / "docs/notes.md").write_text('Write cfg(target_os = "macos") for it.\n')

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_the_native_layers_and_the_job_itself_count_by_path(self) -> None:
        for path in (
            "native/src/proc.c",
            "engine/src/regex_vm.cpp",
            "crates/recode-ffi/src/process.rs",
            ".github/workflows/macos-native.yml",
            "scripts/macos_native_needed.py",
        ):
            self.assertTrue(reasons([path], self.root), path)

    def test_rust_and_cargo_files_with_macos_code_count(self) -> None:
        self.assertTrue(reasons(["crates/recode-tui/src/mac.rs"], self.root))
        self.assertTrue(reasons(["crates/recode-tui/Cargo.toml"], self.root))

    def test_other_changes_do_not(self) -> None:
        self.assertEqual(
            reasons(
                ["crates/recode-tui/src/plain.rs", "docs/notes.md", "crates/gone.rs", "README.md"],
                self.root,
            ),
            [],
        )

    def test_main_prints_a_github_output_line(self) -> None:
        for stdin, expected in (("native/Makefile\n", "run=true"), ("docs/notes.md\n\n", "run=false")):
            out = io.StringIO()
            with redirect_stdout(out):
                code = macos_native_needed.main(["--root", str(self.root)], io.StringIO(stdin))
            self.assertEqual(code, 0)
            self.assertEqual(out.getvalue().strip(), expected)


if __name__ == "__main__":
    unittest.main()
