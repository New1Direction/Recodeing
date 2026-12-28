"""Git starts through `recode_tape::checkout::git_command`, and so does what starts Git itself, such as `gh`.

An agent can lay out its folder as a repository, with settings that name a program. Git, started there by Recodeing and so
outside the sandbox, would run it. `git_command` and `command_with_git` tell Git not to take such a folder for one. This
looks that no place starts them without.

Limits: it reads source text, and knows both by the name that they are started with. Tests may start them as they like.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SHARED = "crates/recode-tape/src/checkout/start.rs"

_START = re.compile(r'\bCommand::new\(\s*"((?:/usr/bin/)?(?:git|gh))"\s*,?\s*\)')
_TESTS = re.compile(r"#\[cfg\((?:all\()?test\b[^\n]*\n(?:#\[[^\n]*\n)*(?:pub(?:\([^)]*\))? )?mod \w+ \{")
_TEST_FILE = re.compile(r"(?:^|[_/])tests?(?:\.rs$|/)")


def started_alone(source: str) -> list[str]:
    """What `source` starts without the setting, as `line: program`. Its test modules, which stand at the end, are left out."""
    source = _TESTS.split(source)[0]
    return [f"{source.count(chr(10), 0, start.start()) + 1}: {start.group(1)}" for start in _START.finditer(source)]


class GitStarts(unittest.TestCase):
    maxDiff = None

    def test_every_start_has_the_setting(self) -> None:
        found = {}
        for path in sorted([*ROOT.glob("crates/*/src/**/*.rs"), *ROOT.glob("orbd/src/**/*.rs")]):
            name = path.relative_to(ROOT).as_posix()
            if name != SHARED and not _TEST_FILE.search(name) and (alone := started_alone(path.read_text(encoding="utf-8"))):
                found[name] = alone
        self.assertEqual(found, {}, "start these with git_command or command_with_git of recode_tape::checkout")

    def test_a_start_without_it_is_found(self) -> None:
        self.assertEqual(started_alone('let a = 1;\nCommand::new("git").output();'), ["2: git"])
        self.assertEqual(started_alone('tokio::process::Command::new(\n    "gh",\n)'), ["1: gh"])
        self.assertEqual(started_alone('Command::new("gh")'), ["1: gh"])
        self.assertEqual(started_alone('Command::from(git_command()); Command::new("github")'), [])
        self.assertEqual(started_alone('#[cfg(test)]\nmod tests {\n Command::new("git")'), [])


if __name__ == "__main__":
    unittest.main()
