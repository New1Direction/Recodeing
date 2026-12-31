"""A shell line, a check or another `recode` that this program starts is stopped with everything it started.

`recode_gate::programs` does that, and `Leash` for an agent that works on its own: in time, when nobody waits any
more, and when `recode` itself is asked to end. Killing only the program that was started leaves its children
running, so a check that was given up went on changing the project. This looks that no new place starts one of them
without `programs`.

Limits: it reads source text. It knows a shell and this program's own file by how they are named, or by the
`agent_in` that makes the command for it, and takes the first start after that in the same file for the one that
belongs to it. Programs such as `git` and `gh`,
which start nothing that lasts, are not looked at, nor are blocking commands of `std`.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

CRATES = Path(__file__).resolve().parent.parent / "crates"
USERS = ("recode-agent", "recode-gate", "recode-server", "recode-tui", "recode")

# Files that start one in their own way, and why.
OWN_WAY = {
    "recode-server/src/leash.rs": "holds the process group of an agent that works on its own, with a shell beside it",
    "recode-server/src/orb_drivers.rs": "a remote agent goes on when the dashboard ends",
    "recode-server/src/shared.rs": "`agent_in` makes the command, and its callers start it",
}

_STARTS = re.compile(
    r'(?<!std::process::)\bCommand::new\(\s*(&?(?:"(?:/bin/)?(?:sh|bash|zsh)"'
    r"|(?:[\w.]+\.)?(?:exe|executable)|(?:std::)?env::current_exe\(\)\??))\s*\)"
    r"|\.(agent_in)\("
)
_HOW = re.compile(
    r"\bprograms::(?:(?:output|status)_\w+|check_within)\(|\bProgram::(?:start|listened_to)\(|\bLeash::start\("
    r"|\.(?:spawn|output|status|wait_with_output)\(\)"
)


def production(source: str) -> str:
    """`source` without its test modules, which stand at the end."""
    return re.split(r"#\[cfg\((?:all\()?test\b[^\n]*\n(?:#\[[^\n]*\n)*(?:pub(?:\([^)]*\))? )?mod \w+ \{", source)[0]


def not_whole(source: str) -> list[str]:
    """What `source` starts without `programs`, as `line: program`."""
    source = production(source)
    if "tokio::process" not in source and ".agent_in(" not in source:
        return []
    found = []
    for start in _STARTS.finditer(source):
        # One that is started nowhere below was made for a caller above.
        how = _HOW.search(source, start.end()) or _HOW.search(source)
        if how is None or how.group().startswith("."):
            line = source.count("\n", 0, start.start()) + 1
            found.append(f"{line}: {start.group(1) or start.group(2)}")
    return found


class StoppedWhole(unittest.TestCase):
    def test_every_shell_and_agent_is_started_through_programs(self) -> None:
        wrong = {}
        for crate in USERS:
            for path in sorted((CRATES / crate / "src").rglob("*.rs")):
                name = str(path.relative_to(CRATES))
                if path.stem.endswith("tests") or "/tests/" in name or name in OWN_WAY:
                    continue
                if found := not_whole(path.read_text(encoding="utf-8")):
                    wrong[name] = found
        self.assertEqual(wrong, {}, "start these with recode_gate::programs")

    def test_the_files_with_a_way_of_their_own_still_need_it(self) -> None:
        for name in OWN_WAY:
            self.assertTrue(not_whole((CRATES / name).read_text(encoding="utf-8")), name)

    def test_a_start_that_would_leave_children_behind_is_found(self) -> None:
        shell = 'use tokio::process::Command;\nlet mut c = Command::new("sh");\n'
        self.assertEqual(not_whole(shell + "timeout(LIMIT, c.output()).await"), ['2: "sh"'])
        self.assertEqual(not_whole(shell + "programs::output_within(&mut c, LIMIT).await"), [])
        own = "use tokio::process::Command;\nlet c = Command::new(&state.config.executable)\n.spawn();"
        self.assertEqual(not_whole(own), ["2: &state.config.executable"])
        again = "use tokio::process::Command;\nCommand::new(std::env::current_exe()?).spawn();"
        self.assertEqual(not_whole(again), ["2: std::env::current_exe()?"])
        made = "let (mut agent, _held) = state.agent_in(folder)?;\n"
        self.assertEqual(not_whole(made + "agent.output().await"), ["1: agent_in"])
        self.assertEqual(not_whole(made + "Program::start(&mut agent, input)"), [])
        self.assertEqual(not_whole(made + "Leash::start(&mut agent, lock)"), [])
        self.assertEqual(not_whole('use tokio::process;\nstd::process::Command::new("sh").status()'), [])
        self.assertEqual(not_whole(shell.replace("let", "#[cfg(test)]\nmod tests {\nlet")), [])


if __name__ == "__main__":
    unittest.main()
