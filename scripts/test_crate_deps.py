"""The crates depend on each other only as scripts/crate_deps.py allows, and it notices when not."""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

_SPEC = importlib.util.spec_from_file_location(
    "crate_deps", Path(__file__).resolve().parent / "crate_deps.py")
crate_deps = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(crate_deps)


def crates(**needs: dict) -> dict[str, dict]:
    """Every crate with no dependencies, but for the ones given (`_` stands for `-`)."""
    found = {name: {"dependencies": {}} for name in crate_deps.LEVELS}
    return found | {name.replace("_", "-"): {"dependencies": held} for name, held in needs.items()}


class RealTest(unittest.TestCase):
    def test_the_repository_follows_the_rules(self) -> None:
        self.assertEqual(crate_deps.check(crate_deps.ROOT), [])


class DirectionTest(unittest.TestCase):
    def problems(self, **needs: dict) -> list[str]:
        return crate_deps.direction_problems(crates(**needs))

    def test_down_and_between_parts_is_allowed(self) -> None:
        self.assertEqual(self.problems(recode_tools={"recode-ext": {}, "recode-core": {}},
                                       recode_agent={"recode-tools": {}}), [])

    def test_up_and_between_interfaces_is_not(self) -> None:
        self.assertEqual(self.problems(recode_core={"recode-ext": {}}),
                         ["`recode-core` (contract) may not depend on `recode-ext` (part)"])
        self.assertEqual(self.problems(recode_agent={"recode-server": {}}),
                         ["`recode-agent` (runtime) may not depend on `recode-server` (interface)"])
        self.assertEqual(self.problems(recode_tui={"recode-server": {}}),
                         ["`recode-tui` (interface) may not depend on `recode-server` (interface)"])

    def test_dependencies_for_one_system_or_for_the_build_count_too(self) -> None:
        held = crates()
        held["recode-core"] = {"target": {"cfg(unix)": {"build-dependencies": {"recode-ffi": {}}}}}
        self.assertEqual(crate_deps.direction_problems(held),
                         ["`recode-core` (contract) may not depend on `recode-ffi` (part)"])

    def test_a_renamed_dependency_is_seen(self) -> None:
        self.assertEqual(self.problems(recode_core={"short": {"package": "recode-ext"}}),
                         ["`recode-core` (contract) may not depend on `recode-ext` (part)"])

    def test_the_crates_of_orbd_have_to_follow_them_too(self) -> None:
        self.assertEqual(self.problems(orbd={"orbd-runner": {}, "recode-tape": {}}), [])
        self.assertEqual(self.problems(recode_tape={"orbd": {}}),
                         ["`recode-tape` (part) may not depend on `orbd` (program)"])
        self.assertEqual(self.problems(orbd={"recode": {}}),
                         ["`orbd` (program) may not depend on `recode` (program)"])

    def test_a_crate_without_a_level_is_named(self) -> None:
        self.assertEqual(self.problems(recode_new={}), ["`recode-new` has no level in LEVELS"])


class OtherRulesTest(unittest.TestCase):
    def test_what_can_be_left_out_stays_optional(self) -> None:
        self.assertEqual(crate_deps.optional_problems(crates(recode={"recode-server": {"optional": True}})), [])
        self.assertEqual(crate_deps.optional_problems(crates(recode={"recode-server": {}})),
                         ["`recode` must keep `recode-server` an optional dependency"])
        self.assertEqual(crate_deps.optional_problems(crates(recode_agent={"recode-studio": {}})),
                         ["`recode-agent` must keep `recode-studio` an optional dependency"])

    def test_the_runner_needs_nothing_that_builds_c(self) -> None:
        self.assertEqual(crate_deps.pure_problems(crates(orbd_runner={"recode-core": {}})), [])
        self.assertEqual(
            crate_deps.pure_problems(crates(orbd_runner={"recode-tape": {}}, recode_tape={"recode-ffi": {}})),
            ["`orbd-runner` is built without a C compiler and may not need `recode-ffi`"])

    def test_every_member_of_the_workspace_is_read(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in ("crates/recode", "orbd", "orbd/runner"):
                (root / name).mkdir(parents=True)
                (root / name / "Cargo.toml").write_text(
                    f'[package]\nname = "{name.replace("/", "-")}"\n', encoding="utf-8")
            self.assertEqual(set(crate_deps.manifests(root)), {"crates-recode", "orbd", "orbd-runner"})
            workspace = root / "Cargo.toml"
            workspace.write_text('[workspace]\nmembers = ["crates/*", "orbd", "orbd/runner"]', encoding="utf-8")
            self.assertEqual(crate_deps.member_problems(root), [])
            workspace.write_text('[workspace]\nmembers = ["crates/*", "orbd", "orbd/runner", "new"]',
                                 encoding="utf-8")
            self.assertEqual(crate_deps.member_problems(root),
                             ["Cargo.toml has the members crates/*, orbd, orbd/runner, new, and MEMBERS has "
                              "crates/*, orbd, orbd/runner"])

    def test_a_build_script_that_names_solo_is_noticed(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / "crates/recode-ffi/build.rs"
            script.parent.mkdir(parents=True)
            script.write_text('println!("../../solo/src");', encoding="utf-8")
            self.assertEqual(crate_deps.solo_problems(Path(folder)),
                             ["crates/recode-ffi/build.rs names solo/"])

    def test_a_wrong_row_is_named_and_corrected(self) -> None:
        held = crates(recode_ext={"recode-core": {}}, recode={"recode-acp": {"optional": True}})
        rows = "\n".join(f"| `{name}` | job | nothing |" for name in held)
        problems = crate_deps.table_problems(rows, held)
        self.assertEqual(len(problems), 2, problems)
        self.assertIn("`recode-ext` depends on nothing; it is core", problems[0])
        fixed = crate_deps.corrected(rows, held)
        self.assertIn("| `recode` | job | acp (optional) |", fixed)
        self.assertEqual(crate_deps.table_problems(fixed, held), [])
        self.assertEqual(crate_deps.table_problems(fixed.replace("| `xtask` | job | nothing |", ""), held),
                         ["docs/ARCHITECTURE.md has no row for `xtask`"])


class DiagramTest(unittest.TestCase):
    HELD = {"recode_tui": {"recode-agent": {}}, "recode_ext": {"recode-core": {}},
            "recode": {"recode-server": {"optional": True}, "recode-ext": {}}}

    def test_it_shows_each_level_and_which_levels_need_each_other(self) -> None:
        drawn = crate_deps.diagram(crates(**self.HELD))
        self.assertIn('contract["<b>Contracts</b><br/>core, kernel"]', drawn)
        self.assertIn('interface["<b>Interfaces</b><br/>acp, server (optional), tui"]', drawn)
        arrows = [line.strip() for line in drawn.splitlines() if " --> " in line and "native" not in line]
        self.assertEqual(arrows, ["program --> interface", "program --> part", "interface --> runtime",
                                  "part --> contract"])

    def test_a_page_without_it_or_with_an_old_one_is_noticed_and_corrected(self) -> None:
        held = crates(**self.HELD)
        self.assertEqual(crate_deps.diagram_problems("# Architecture", held),
                         ["docs/ARCHITECTURE.md has no place for the crate diagram"])
        page = f"above\n{crate_deps.DRAWN[0]}\nold\n{crate_deps.DRAWN[1]}\nbelow\n"
        self.assertEqual(crate_deps.diagram_problems(page, held),
                         ["docs/ARCHITECTURE.md draws the crates as they were. Run --update"])
        fixed = crate_deps.corrected(page, held)
        self.assertEqual(crate_deps.diagram_problems(fixed, held), [])
        self.assertTrue(fixed.startswith("above\n") and fixed.endswith("\nbelow\n"), fixed)
        self.assertEqual(crate_deps.corrected(fixed, held), fixed)


if __name__ == "__main__":
    unittest.main()
