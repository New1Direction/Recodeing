"""Dry-run the release comparison with a stand-in for cargo. No compilation or model."""

import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import release_profiles as profiles  # noqa: E402


class ReleaseProfilesTest(unittest.TestCase):
    def test_fresh_build_per_profile_with_no_changes_to_release_defaults(self):
        seen = []

        def build(argv, *, cwd, env, check):
            self.assertEqual(cwd, profiles.ROOT)
            self.assertTrue(check)
            self.assertEqual(argv, ["cargo", "build", "--frozen", "--release", "--bin", "recode"])
            folder = Path(env["CARGO_TARGET_DIR"])
            self.assertEqual(list(folder.iterdir()), [])
            seen.append((folder, env.get("CARGO_PROFILE_RELEASE_LTO"),
                         env.get("CARGO_PROFILE_RELEASE_CODEGEN_UNITS")))
            (folder / "release").mkdir()
            (folder / "release/recode").write_bytes(b"example")

        with mock.patch.dict(os.environ, CARGO_PROFILE_RELEASE_LTO="off", CARGO_PROFILE_RELEASE_CODEGEN_UNITS="3"), \
                mock.patch.object(profiles.subprocess, "run", side_effect=build), \
                mock.patch.object(profiles, "measure", return_value={"measured": True}):
            for profile in ["release", "thin-1", "fat-8", "thin-8"]:
                row = profiles.build(profile)
                self.assertEqual(row["profile"], profile)
                self.assertTrue(row["measured"])
                self.assertGreaterEqual(row["build_seconds"], 0)
                self.assertFalse(seen[-1][0].exists())
        self.assertEqual(len(set(folder for folder, _, _ in seen)), 4)
        self.assertEqual([(lto, units) for _, lto, units in seen],
                         [(None, None), ("thin", "1"), ("fat", "8"), ("thin", "8")])

    def test_binary_uses_the_given_file_without_building(self):
        with tempfile.TemporaryDirectory() as tmp:
            program = Path(tmp) / "mine"
            program.write_text("#!/bin/sh\nexit 0\n")
            program.chmod(0o700)
            with mock.patch.dict(os.environ, BENCH_DIR=tmp), \
                    mock.patch.object(profiles, "measure", return_value={"measured": True}) as measure, \
                    mock.patch.object(profiles, "build") as build, mock.patch("builtins.print"):
                profiles.main(["--binary", str(program)])
                measure.assert_called_once_with(program.resolve())
                build.assert_not_called()

    def test_missing_and_excess_budgets_are_distinct(self):
        result = {"size_bytes": 101}
        rules = mock.Mock()
        rules.judged.return_value = (["size_bytes over budget"], [])
        self.assertIsNone(profiles.over_budget(rules, result, None))
        rules.judged.assert_not_called()
        self.assertEqual(profiles.over_budget(rules, result, {"size_bytes": 97}), ["size_bytes over budget"])

    def test_bad_bench_directory_stops_before_cargo(self):
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.dict(os.environ, BENCH_DIR=str(Path(tmp) / "missing")), \
                mock.patch.object(profiles.subprocess, "check_output") as run:
            with self.assertRaisesRegex(SystemExit, "BENCH_DIR"):
                profiles.main(["--build", "release"])
            run.assert_not_called()
