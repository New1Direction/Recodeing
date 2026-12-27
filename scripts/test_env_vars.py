#!/usr/bin/env python3
"""env_vars.py finds a variable that docs/SETTINGS.md does not explain, and a row that is no longer true."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import env_vars  # noqa: E402

PAGE = """# Settings

| `RECODE_ELSEWHERE` | A table before the variables does not count |

## Environment variables

| Variable | What it does |
| --- | --- |
| `RECODE_HOME` | Where files go |

### Internal

| `RECODE_A`, `RECODE_B` | The dashboard sets them |
"""
CODE = 'env("RECODE_HOME"); env("RECODE_A"); env("RECODE_B");'


def project(code: str = CODE, page: str = PAGE, not_variables=(), more: dict[str, str] = {}) -> list[str]:
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        for name, text in {"crates/a/src/lib.rs": code, env_vars.PAGE: page, **more}.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        return env_vars.problems(root, not_variables)


class EnvVars(unittest.TestCase):
    def test_this_repository(self):
        self.assertEqual(env_vars.problems(), [])

    def test_the_variables_of_this_repository_are_found(self):
        self.assertGreater(len(env_vars.used(env_vars.ROOT)), 80)

    def test_explained_variables_pass(self):
        self.assertEqual(project(), [])

    def test_a_variable_in_no_table(self):
        found = project(CODE + 'env("RECODE_NEW");')
        self.assertEqual(found, ["RECODE_NEW (crates/a/src/lib.rs): no table of docs/SETTINGS.md has it"])

    def test_a_table_of_settings_does_not_explain_a_variable(self):
        self.assertIn("RECODE_ELSEWHERE", project(CODE + 'env("RECODE_ELSEWHERE");')[0])

    def test_a_row_for_a_variable_that_is_gone(self):
        self.assertIn("RECODE_B: docs/SETTINGS.md has it and no program", project(CODE.replace("RECODE_B", "B"))[0])

    def test_a_row_that_says_nothing_and_a_second_row(self):
        self.assertIn("says nothing", project(page=PAGE.replace("Where files go", ""))[0])
        self.assertIn("two rows", project(page=PAGE + "| `RECODE_HOME` | Again |\n")[0])

    def test_installers_are_read_and_tests_are_not(self):
        self.assertIn("RECODE_X (install.sh)", project(more={"install.sh": "echo $RECODE_X"})[0])
        self.assertEqual(project(more={"crates/a/tests/it.rs": 'env("RECODE_X")'}), [])
        self.assertEqual(project(CODE + '\n#[cfg(test)]\nmod tests { env("RECODE_X"); }'), [])

    def test_a_name_that_is_no_variable(self):
        self.assertEqual(project(CODE + "RECODE_MARK", not_variables=("RECODE_MARK",)), [])
        self.assertIn("NOT_VARIABLES", project(not_variables=("RECODE_MARK",))[0])


if __name__ == "__main__":
    unittest.main()
