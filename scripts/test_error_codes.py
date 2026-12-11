"""Every error type in the crates implements recode_core::Coded (AGENTS.md: errors carry a code).

Scans the Rust sources under crates/*/src for types that derive thiserror's `Error`, and checks
that the same crate has an `impl Coded for` each.

Limits: it reads source text, not the compiler's view. A type declared by a macro, or an impl
written for a type alias, is not seen; a derive named `Error` from a crate other than thiserror
counts as thiserror's.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

CRATES = Path(__file__).resolve().parent.parent / "crates"

_ERROR_TYPE = re.compile(
    r"#\[derive\(([^)]*)\)\]"  # the derive list, which may span lines
    r"(?:\s*(?:#\[[^\]]*\]|//[^\n]*))*"  # attributes and comments before the item
    r"\s*(?:pub(?:\([^)]*\))?\s+)?(?:enum|struct)\s+(\w+)",
)
_DERIVES_ERROR = re.compile(r"(?:^|[\s,:])Error\s*(?:,|$)")
_CODED_IMPL = re.compile(r"impl\s*(?:<[^>]*>\s*)?(?:[\w:]+::)?Coded\s+for\s+(?:[\w:]+::)?(\w+)")


def error_types(source: str) -> list[str]:
    """Names of the types in `source` that derive `Error`."""
    return [
        match.group(2)
        for match in _ERROR_TYPE.finditer(source)
        if _DERIVES_ERROR.search(match.group(1).strip())
    ]


def coded_types(source: str) -> set[str]:
    """Names of the types in `source` given an `impl Coded for`."""
    return set(_CODED_IMPL.findall(source))


def missing_codes(crates: Path) -> list[str]:
    """`crate: Type` for each error type whose crate has no `impl Coded for` it."""
    missing = []
    for src in sorted(crates.glob("*/src")):
        sources = [path.read_text(encoding="utf-8") for path in sorted(src.rglob("*.rs"))]
        coded = set().union(*(coded_types(text) for text in sources))
        for name in sorted({name for text in sources for name in error_types(text)}):
            if name not in coded:
                missing.append(f"{src.parent.name}: {name}")
    return missing


class ScanTest(unittest.TestCase):
    def test_finds_error_types_through_attributes_comments_and_split_derives(self) -> None:
        source = """
#[derive(Debug, thiserror::Error)]
pub enum A { #[error("a")] One }

#[derive(
    Debug,
    Error,
)]
/// docs
#[non_exhaustive]
pub(crate) enum B { #[error("b")] Two }

#[derive(Debug, Clone)]
pub struct NotAnError;

#[derive(Debug, ErrorKind)]
enum AlsoNot { X }
"""
        self.assertEqual(error_types(source), ["A", "B"])

    def test_finds_coded_impls_with_paths_and_generics(self) -> None:
        source = "impl Coded for A {}\nimpl recode_core::Coded for crate::B {}\nimpl<T> Coded for C<T> {}"
        self.assertEqual(coded_types(source), {"A", "B", "C"})


class RepositoryTest(unittest.TestCase):
    def test_every_error_type_in_the_crates_has_a_code(self) -> None:
        self.assertEqual(missing_codes(CRATES), [], "implement recode_core::Coded for these")


if __name__ == "__main__":
    unittest.main()
