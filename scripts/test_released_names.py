"""scripts/released_names.py names what a release had and this tree has not."""

import contextlib
import io
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
import released_names  # noqa: E402

TEXT = 'env("RECODE_HOME") env_name("TAKE_ID") "recode-take@v2" SessionUpdate'


def feature(**claims):
    return [{"id": "one", "tier": "core", "tests": [], "claims": claims}]


def problems(names, retired=None, features=None, text=TEXT, solo=()):
    released = {"release": "v1.0.0", "names": names, "retired": retired or {}}
    return released_names.check(released, features if features is not None else feature(**names), text, list(solo))


class ReleasedNames(unittest.TestCase):
    def test_this_tree_has_every_released_name_or_says_what_to_use_instead(self):
        script = Path(released_names.__file__)
        done = subprocess.run([sys.executable, "-B", str(script)], capture_output=True, text=True)
        self.assertEqual((done.returncode, done.stderr), (0, ""))

    def test_a_flag_that_is_gone_is_named(self):
        [problem] = problems({"flags": ["recode --until"]}, features=feature(flags=[]))
        self.assertIn("recode --until was in v1.0.0 and is gone", problem)

    def test_a_format_with_a_new_version_needs_a_word(self):
        names, now = {"wire_and_file_formats": ["recode-take@v2"]}, feature(wire_and_file_formats=["recode-take@v3"])
        self.assertEqual(len(problems(names, features=now)), 1)
        why = {"recode-take@v2": "recode-take@v3, which has the cost too"}
        self.assertEqual(problems(names, why, now), [])

    def test_a_name_that_only_the_map_still_has_is_gone(self):
        self.assertEqual(len(problems({"environment_variables": ["RECODE_OLD"]})), 1)

    def test_a_short_name_found_by_chance_in_the_text_is_not_enough(self):
        self.assertEqual(len(problems({"booth_modes": ["env"]}, features=feature(booth_modes=[]))), 1)

    def test_names_that_the_source_spells_in_another_way_are_found(self):
        self.assertEqual(problems({"env_runtime_core": ["RECODE_TAKE_ID"], "acp_methods": ["session/update"]}), [])

    def test_a_released_feature_does_not_go_away_in_silence(self):
        [problem] = problems({"features": ["one", "two"]}, features=feature())
        self.assertIn("features: two was in v1.0.0 and is gone", problem)

    def test_a_new_feature_outside_the_core_states_its_limits_and_a_test(self):
        new = {"id": "new", "tier": "optional", "tests": [], "claims": {}}
        self.assertEqual(len(problems({"features": []}, features=[new])), 2)
        whole = {**new, "limits": "Only one project at a time", "tests": ["a.rs"]}
        self.assertEqual(problems({"features": []}, features=[whole]), [])
        self.assertEqual(problems({"features": ["new"]}, features=[new]), [])

    def test_the_retired_list_has_no_empty_or_stale_entries(self):
        names = {"flags": ["recode --until"]}
        self.assertIn("still there", problems(names, {"recode --until": "use `recode --goal` for that"})[0])
        self.assertIn("never released", problems(names, {"recode --untill": "use `recode --goal` for that"})[0])
        self.assertIn("needs a reason", problems(names, {"recode --until": "gone"}, feature(flags=[]))[0])

    def test_a_new_list_leaves_out_what_the_release_did_not_have(self):
        now = feature(environment_variables=["RECODE_HOME", "RECODE_NEW"], flags=["recode --until"])
        new = released_names.updated("v2.0.0", now, TEXT, ["event idle"])
        self.assertEqual(new["names"]["environment_variables"], ["RECODE_HOME"])
        self.assertEqual((new["names"]["flags"], new["retired"]), (["recode --until"], {}))
        self.assertEqual(new["names"]["solo_members"], ["event idle"])

    def test_a_release_without_a_map_gets_no_list(self):
        before = (released_names.ROOT / released_names.LIST).read_bytes()
        with contextlib.redirect_stderr(io.StringIO()) as said:
            self.assertEqual(released_names.main(["--update", "no-such-release"]), 1)
        self.assertIn("by hand", said.getvalue())
        self.assertEqual((released_names.ROOT / released_names.LIST).read_bytes(), before)

    def test_a_member_that_left_the_specification_of_solo_is_named(self):
        spec = released_names.solo_specification()
        now = released_names.solo_members(spec)
        self.assertIn("event call.end: error", now)
        self.assertIn("receipt tokens.input", now)
        self.assertEqual(problems({"solo_members": now}, features=[], solo=now), [])
        without = released_names.solo_members(spec.replace("| `id`, `name`, `error`, `ms`, `text` |", "| `id`, `name`, `ms`, `text` |"))
        [problem] = problems({"solo_members": now}, features=[], solo=without)
        self.assertIn("event call.end: error was in v1.0.0 and is gone", problem)

    def test_a_name_in_a_test_does_not_count_as_there(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "src").mkdir()
            (root / "src" / "a.rs").write_text("RECODE_KEPT")
            (root / "src" / "a_tests.rs").write_text("RECODE_TESTED")
            subprocess.run(["git", "init", "-q", folder], check=True)
            subprocess.run(["git", "-C", folder, "add", "-A"], check=True)
            text = released_names.source(root)
        self.assertIn("RECODE_KEPT", text)
        self.assertNotIn("RECODE_TESTED", text)


if __name__ == "__main__":
    unittest.main()
