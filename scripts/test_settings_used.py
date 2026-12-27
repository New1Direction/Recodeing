#!/usr/bin/env python3
"""settings_used.py finds a setting that nothing reads, and an entry in the list that is no longer true."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import settings_used  # noqa: E402

CONFIG = """pub struct Settings {
    pub ui: UiSettings,
    pub rack_dirs: Vec<String>,
}

pub struct UiSettings {
    pub sound: bool,
    pub theme: Option<String>,
}
"""


def project(listed: str, code: str, router: str = "") -> list[str]:
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        files = {
            settings_used.CONFIG: CONFIG,
            settings_used.LISTED: f"pub const WITHOUT_EFFECT: [&str; 1] = [{listed}];",
            "crates/recode/src/main.rs": code,
            "crates/recode-llm/src/routing.rs": router,
        }
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        return settings_used.problems(root)


class SettingsUsed(unittest.TestCase):
    def test_this_repository(self):
        self.assertEqual(settings_used.problems(), [])

    def test_every_setting_is_found(self):
        known = settings_used.settings((settings_used.ROOT / settings_used.CONFIG).read_text())
        self.assertGreater(len(known), 60)
        self.assertIn("tools.disable", known)

    def test_used_and_listed_settings_pass(self):
        code = "play(settings.ui.theme); find(settings.rack_dirs);"
        self.assertEqual(project('"ui.sound"', code), [])

    def test_a_setting_that_nothing_reads(self):
        found = project('"ui.sound"', "find(settings.rack_dirs);")
        self.assertEqual(len(found), 1)
        self.assertIn("ui.theme: nothing reads it", found[0])

    def test_a_comment_and_a_test_are_not_readers(self):
        code = "find(settings.rack_dirs); // settings.ui.theme\n#[cfg(test)]\nmod tests { settings.ui.theme }"
        self.assertIn("ui.theme: nothing reads it", project('"ui.sound"', code)[0])

    def test_a_listed_setting_that_is_used(self):
        code = "settings.ui.theme; settings.ui.sound; settings.rack_dirs"
        self.assertIn("ui.sound: used, and listed", project('"ui.sound"', code)[0])

    def test_a_listed_name_that_is_no_setting(self):
        code = "settings.ui.theme; settings.ui.sound; settings.rack_dirs"
        self.assertIn("ui.volume: listed", project('"ui.volume"', code)[0])
        self.assertEqual(project('"rack_dirs.first"', code), [])

    def test_code_that_no_program_runs_is_not_a_reader(self):
        code = "settings.ui.theme; settings.rack_dirs"
        router = "impl Router { settings.ui.sound }"
        self.assertEqual(project('"ui.sound"', code, router), [])
        found = project('"ui.sound"', code + "; use recode_llm::{Provider, Router};", router)
        self.assertIn("uses it now", found[0])


if __name__ == "__main__":
    unittest.main()
