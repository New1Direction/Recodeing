"""Extra recode flags reach only the arm they are given for.

Run with: python3 -B -m unittest discover -s eval -p 'test_*.py'
"""

import sys
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval.run_matrix import (  # noqa: E402
    apply_config_args,
    parse_config_spec,
    recode_command,
)


class ConfigArgsTest(unittest.TestCase):
    def configs(self):
        return [
            parse_config_spec("base=recode:/opt/recode"),
            parse_config_spec("bg=recode:/opt/recode"),
        ]

    def test_extra_args_reach_only_their_arm(self) -> None:
        base, bg = apply_config_args(
            self.configs(), ["bg=--delegate-readonly --delegate-background"]
        )
        base_cmd = recode_command(base, "model-x", 60, "do it")
        bg_cmd = recode_command(bg, "model-x", 60, "do it")
        self.assertNotIn("--delegate-background", base_cmd)
        self.assertEqual(
            bg_cmd[-4:], ["--delegate-readonly", "--delegate-background", "-x", "do it"]
        )
        self.assertEqual(base_cmd[:-2], bg_cmd[:-4])

    def test_args_for_an_unknown_arm_are_refused(self) -> None:
        with self.assertRaises(ValueError):
            apply_config_args(self.configs(), ["other=--delegate-readonly"])

    def test_args_for_an_arm_that_is_not_recode_are_refused(self) -> None:
        configs = [parse_config_spec("cc=claude_code:claude")]
        with self.assertRaises(ValueError):
            apply_config_args(configs, ["cc=--delegate-readonly"])

    def test_an_arg_that_chooses_a_mode_is_not_overridden(self) -> None:
        (arm,) = apply_config_args(
            [parse_config_spec("a=recode:/opt/recode")], ["a=--gate ask"]
        )
        cmd = recode_command(arm, "model-x", 60, "do it")
        self.assertEqual(cmd.count("--gate"), 1)


if __name__ == "__main__":
    unittest.main()
