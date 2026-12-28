"""Every error type in the crates and in orbd implements recode_core::Coded (AGENTS.md: errors carry a code).

Scans the Rust sources for types that derive thiserror's `Error` or implement the trait by hand, and
checks that the same crate has an `impl Coded for` each. A plain text for an error has no code either:
no crate may get more functions for others that answer with one than STRING_ERRORS says.

Limits: it reads source text, not the compiler's view. A type declared by a macro, or an impl
written for a type alias, is not seen; a derive named `Error` from a crate other than thiserror
counts as thiserror's. Functions that answer with `anyhow::Error` are not counted: `orbd` does so
almost everywhere.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# How many functions of each crate that others can call answer with a text for an error. Only lower these.
STRING_ERRORS = {
    "recode": 5,
    "recode-agent": 41,
    "recode-bots": 5,
    "recode-core": 4,
    "recode-ext": 18,
    "recode-gate": 1,
    "recode-llm": 4,
    "recode-mcp": 6,
    "recode-server": 131,
    "recode-studio": 2,
    "recode-tape": 20,
    "recode-tools": 30,
    "recode-tui": 13,
    "recode-wasm": 8,
    "orbd": 2,
}

_ERROR_TYPE = re.compile(
    r"#\[derive\(([^)]*)\)\]"  # the derive list, which may span lines
    r"(?:\s*(?:#\[(?:[^\]\"]|\"(?:[^\"\\]|\\.)*\")*\]|//[^\n]*))*"  # attributes and comments before the item
    r"\s*(?:pub(?:\([^)]*\))?\s+)?(?:enum|struct)\s+(\w+)",
)
_DERIVES_ERROR = re.compile(r"(?:^|[\s,:])Error\s*(?:,|$)")
_ERROR_BY_HAND = re.compile(r"^impl\s+(?:(?:std|core)::error::)?Error\s+for\s+(\w+)", re.M)
_TESTS = re.compile(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*mod\s+\w+\s*\{")
_LENGTH = re.compile(r";[^;{}\[\]]*\]")  # of `[u8; 32]`
_ANSWER = re.compile(
    r"\bpub(?:\([^)]*\))?\s+(?:(?:async|const|unsafe)\s+)*fn\s+\w+[^{;]*?->\s*(?:[\w:]+::)?Result<([^{;]*)>\s*(?:where[^{;]*)?\{"
)
_TEXT = re.compile(r",\s*(?:String|Box<str>|&(?:'\w+\s+)?str)\s*,?\s*$")
_CODED_IMPL = re.compile(r"impl\s*(?:<[^>]*>\s*)?(?:[\w:]+::)?Coded\s+for\s+(?:[\w:]+::)?(\w+)")


def error_types(source: str) -> list[str]:
    """Names of the types in `source` that derive `Error` or implement it by hand."""
    derived = [
        match.group(2)
        for match in _ERROR_TYPE.finditer(source)
        if _DERIVES_ERROR.search(match.group(1).strip())
    ]
    return derived + _ERROR_BY_HAND.findall(source)


def string_errors(source: str) -> int:
    """How many functions for others in `source` answer with a text for an error, tests left out."""
    # Without the lengths, a `;` ends a declaration that has no body.
    answers = _ANSWER.findall(_LENGTH.sub("]", _TESTS.split(source)[0]))
    return sum(1 for answer in answers if _TEXT.search(answer))


def coded_types(source: str) -> set[str]:
    """Names of the types in `source` given an `impl Coded for`."""
    return set(_CODED_IMPL.findall(source))


def crate_sources(root: Path) -> dict[str, list[str]]:
    """The Rust sources of each crate by its folder's name, files of tests left out."""
    is_test = re.compile(r"(?:^|_)tests?\.rs$|/tests?/")
    return {
        src.parent.name: [
            path.read_text(encoding="utf-8")
            for path in sorted(src.rglob("*.rs"))
            if not is_test.search(path.relative_to(src).as_posix())
        ]
        for src in sorted([*root.glob("crates/*/src"), *root.glob("orbd/src"), *root.glob("orbd/runner/src")])
    }


def missing_codes(root: Path) -> list[str]:
    """`crate: Type` for each error type whose crate has no `impl Coded for` it."""
    missing = []
    for crate, sources in crate_sources(root).items():
        coded = set().union(*(coded_types(text) for text in sources))
        for name in sorted({name for text in sources for name in error_types(text)}):
            if name not in coded:
                missing.append(f"{crate}: {name}")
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

    def test_finds_an_error_type_whose_text_has_a_bracket(self) -> None:
        source = '#[derive(Error)]\n#[error("[{0}] is \\"no\\" list]")]\npub struct A(String);'
        self.assertEqual(error_types(source), ["A"])

    def test_finds_an_error_type_that_is_written_by_hand(self) -> None:
        source = "impl std::error::Error for A {}\nimpl Error for B {}\nimpl From<Error> for C {}"
        self.assertEqual(error_types(source), ["A", "B"])

    def test_counts_only_functions_for_others_that_answer_with_a_text(self) -> None:
        source = """
pub fn one(a: &str) -> Result<(), String> { Ok(()) }
pub(crate) async fn two(
    a: Vec<u8>,
) -> std::result::Result<Vec<Option<u8>>, String>
where
    u8: Copy,
{ Ok(a) }
pub const fn three(a: [u8; 4]) -> Result<[u8; 4], &'static str> { Ok(a) }
pub async unsafe fn four(a: &[[u8; 2]; 3]) -> Result<(), Box<str>> { Ok(()) }
pub fn typed() -> Result<String, TypedError> { todo!() }
pub fn listed() -> Result<[u8; 2], TypedError> { todo!() }
fn own() -> Result<(), String> { Ok(()) }
pub fn text() -> String { String::new() }
#[cfg(test)]
mod tests {
    pub fn helper() -> Result<(), String> { Ok(()) }
}
"""
        self.assertEqual(string_errors(source), 4)

    def test_finds_coded_impls_with_paths_and_generics(self) -> None:
        source = "impl Coded for A {}\nimpl recode_core::Coded for crate::B {}\nimpl<T> Coded for C<T> {}"
        self.assertEqual(coded_types(source), {"A", "B", "C"})


class RepositoryTest(unittest.TestCase):
    def test_every_error_type_in_the_crates_has_a_code(self) -> None:
        self.assertEqual(missing_codes(ROOT), [], "implement recode_core::Coded for these")

    def test_no_crate_gets_more_errors_without_a_code(self) -> None:
        for crate, sources in crate_sources(ROOT).items():
            with self.subTest(crate=crate):
                found = sum(string_errors(text) for text in sources)
                self.assertEqual(
                    found,
                    STRING_ERRORS.get(crate, 0),
                    "more: answer with an error type that has a code; fewer: lower the number in STRING_ERRORS",
                )


if __name__ == "__main__":
    unittest.main()
