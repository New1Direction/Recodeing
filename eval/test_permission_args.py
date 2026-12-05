"""The eval runners pass the permission flags the suite was measured with.

Run with: python3 -B -m unittest discover -s eval -p 'test_*.py'
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from run_eval import permission_args  # noqa: E402


class PermissionArgsTest(unittest.TestCase):
    def test_the_suite_runs_with_the_modes_it_was_measured_with(self) -> None:
        self.assertEqual(permission_args([]), ["--gate", "free", "--booth", "off"])

    def test_an_extra_arg_that_chooses_a_mode_is_not_overridden(self) -> None:
        self.assertEqual(permission_args(["--gate", "ask"]), ["--booth", "off"])
        self.assertEqual(permission_args(["--booth=required"]), ["--gate", "free"])
        self.assertEqual(permission_args(["--full-auto"]), [])
        self.assertEqual(
            permission_args(["--ultraspeed"]), ["--gate", "free", "--booth", "off"]
        )


if __name__ == "__main__":
    unittest.main()
