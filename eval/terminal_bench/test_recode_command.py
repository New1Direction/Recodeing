"""The harbor adapter's commands and log reading, tested without harbor, Docker, a network or a model.

The install script and the run command are executed for real with `sh`, against fake `curl`,
`uname`, `sha256sum` and `recode` programs in a temporary folder.

Run with: python3 -I -B -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import recode_command as rc  # noqa: E402

SONNET = rc.RecodeModel(provider="anthropic", model="claude-sonnet-5-5")


def _write_program(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def _archive(member: str = "recode", symlink: bool = False) -> bytes:
    """A release-shaped .tar.gz holding a fake `recode` that prints its version."""
    body = b"#!/bin/sh\necho 'recode 0.9.0'\n"
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        info = tarfile.TarInfo(member)
        if symlink:
            info.type = tarfile.SYMTYPE
            info.linkname = "/bin/sh"
            tar.addfile(info)
        else:
            info.size = len(body)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(body))
    return buf.getvalue()


class ParseModelTest(unittest.TestCase):
    def test_splits_harbor_model_name_into_provider_and_model(self) -> None:
        # Arrange / Act
        model = rc.parse_model("anthropic/claude-sonnet-5-5")

        # Assert
        self.assertEqual(model, SONNET)
        self.assertEqual(model.key_env, "ANTHROPIC_API_KEY")

    def test_openai_models_use_the_openai_key(self) -> None:
        model = rc.parse_model("openai/gpt-6.2-astra")

        self.assertEqual((model.provider, model.model, model.key_env), ("openai", "gpt-6.2-astra", "OPENAI_API_KEY"))

    def test_refuses_a_name_without_a_provider(self) -> None:
        for bad in (None, "", "claude-sonnet-5-5"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rc.parse_model(bad)

    def test_refuses_a_provider_the_adapter_does_not_run(self) -> None:
        with self.assertRaisesRegex(ValueError, "not 'gemini'"):
            rc.parse_model("gemini/gemini-4-carbon")

    def test_refuses_an_empty_or_padded_model_part(self) -> None:
        for bad in ("anthropic/", "anthropic/ claude"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rc.parse_model(bad)


class VersionTest(unittest.TestCase):
    def test_installs_the_pinned_version_by_default(self) -> None:
        self.assertEqual(rc.check_version(None), "0.9.0")
        self.assertEqual(rc.check_version("v0.9.0"), "0.9.0")

    def test_refuses_a_version_whose_checksums_are_not_pinned(self) -> None:
        with self.assertRaisesRegex(ValueError, "0.9.0 only"):
            rc.check_version("0.8.1")

    def test_reads_the_version_line(self) -> None:
        self.assertEqual(rc.parse_version_output("recode 0.9.0\n"), "0.9.0")
        self.assertIsNone(rc.parse_version_output("sh: recode: not found"))

    def test_pins_one_checksum_for_each_linux_target(self) -> None:
        self.assertEqual(set(rc.RELEASE_SHA256), set(rc.MACHINE_TARGETS))
        for digest in rc.RELEASE_SHA256.values():
            self.assertRegex(digest, r"^[0-9a-f]{64}$")


class InstallScriptTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.bin = self.root / "fakebin"
        self.bin.mkdir()
        self.dest = self.root / "installed" / "recode"
        self.dest.parent.mkdir()
        self.curl_log = self.root / "curl.log"
        _write_program(
            self.bin / "curl",
            "#!/bin/sh\n"
            'out=""; url=""\n'
            'while [ $# -gt 0 ]; do case "$1" in\n'
            '  -o) out="$2"; shift 2 ;;\n'
            "  --proto|--retry) shift 2 ;;\n"
            "  -*) shift ;;\n"
            '  *) url="$1"; shift ;;\n'
            "esac; done\n"
            'printf "%s\\n" "$url" >> "$CURL_LOG"\n'
            'cp "$FAKE_ARCHIVE" "$out"\n',
        )
        _write_program(
            self.bin / "uname",
            '#!/bin/sh\nif [ "$1" = "-m" ]; then echo "$FAKE_MACHINE"; else exit 1; fi\n',
        )
        _write_program(
            self.bin / "sha256sum",
            f"#!{sys.executable} -I\n"
            "import hashlib, sys\n"
            "data = open(sys.argv[1], 'rb').read()\n"
            "print(hashlib.sha256(data).hexdigest() + '  ' + sys.argv[1])\n",
        )

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run(self, archive: bytes, machine: str, checksums: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        archive_path = self.root / "release.tar.gz"
        archive_path.write_bytes(archive)
        if checksums is None:
            digest = hashlib.sha256(archive).hexdigest()
            checksums = {target: digest for target in rc.RELEASE_SHA256}
        script = rc.install_script(install_path=str(self.dest), checksums=checksums)
        env = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "FAKE_ARCHIVE": str(archive_path),
            "FAKE_MACHINE": machine,
            "CURL_LOG": str(self.curl_log),
            "TMPDIR": str(self.root),
        }
        return subprocess.run(["sh", "-c", script], env=env, capture_output=True, text=True, timeout=60)

    def test_installs_the_archive_that_matches_the_pinned_checksum(self) -> None:
        # Arrange
        archive = _archive()

        # Act
        done = self._run(archive, "x86_64")

        # Assert
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("recode 0.9.0", done.stdout)
        self.assertTrue(os.access(self.dest, os.X_OK))
        self.assertEqual(
            self.curl_log.read_text().split(),
            ["https://github.com/New1Direction/Recodeing/releases/download/v0.9.0/recode-x86_64-unknown-linux-musl.tar.gz"],
        )

    def test_picks_the_arm_build_on_an_arm_machine(self) -> None:
        done = self._run(_archive(), "aarch64")

        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(self.curl_log.read_text().strip().endswith("recode-aarch64-unknown-linux-musl.tar.gz"))

    def test_installs_nothing_when_the_download_does_not_match(self) -> None:
        # Arrange: the pinned checksums, which no fake archive matches
        archive = _archive()

        # Act
        done = self._run(archive, "x86_64", checksums=dict(rc.RELEASE_SHA256))

        # Assert
        self.assertEqual(done.returncode, 1)
        self.assertIn("checksum does not match", done.stderr)
        self.assertFalse(self.dest.exists())

    def test_installs_nothing_on_a_machine_without_a_linux_build(self) -> None:
        done = self._run(_archive(), "riscv64")

        self.assertEqual(done.returncode, 1)
        self.assertIn("no Linux build for riscv64", done.stderr)
        self.assertFalse(self.curl_log.exists())

    def test_refuses_an_archive_whose_recode_is_not_a_plain_file(self) -> None:
        done = self._run(_archive(symlink=True), "x86_64")

        self.assertEqual(done.returncode, 1)
        self.assertIn("no recode program as a plain file", done.stderr)
        self.assertFalse(self.dest.exists())

    def test_the_default_script_installs_to_usr_local_bin_from_the_v090_release(self) -> None:
        script = rc.install_script()

        self.assertIn("/usr/local/bin/recode --version", script)
        self.assertIn("/releases/download/v0.9.0/recode-$target.tar.gz", script)
        for digest in rc.RELEASE_SHA256.values():
            self.assertIn(digest, script)


class RunArgsTest(unittest.TestCase):
    def test_runs_unattended_with_an_explicit_gate_and_booth(self) -> None:
        args = rc.run_args(SONNET, 1000)

        self.assertEqual(
            args,
            [
                "/usr/local/bin/recode",
                "--provider", "anthropic",
                "--model", "claude-sonnet-5-5",
                "--no-save",
                "--stream-input",
                "--stream-json",
                "--gate", "free",
                "--booth", "off",
                "--max-requests", "1000",
            ],
        )  # fmt: skip

    def test_appends_extra_args(self) -> None:
        args = rc.run_args(SONNET, 50, rc.split_extra_args("--thinking --compact-at 80"))

        self.assertEqual(args[-5:], ["--max-requests", "50", "--thinking", "--compact-at", "80"])

    def test_extra_args_that_choose_a_mode_replace_the_adapters_choice(self) -> None:
        for extra in (["--gate", "workspace"], ["--booth=auto"], ["--full-auto"]):
            with self.subTest(extra=extra):
                args = rc.run_args(SONNET, 50, extra)
                self.assertNotIn("free", args)
                self.assertNotIn("off", args)
                self.assertEqual(args[-len(extra):], extra)

    def test_refuses_extra_args_that_repeat_what_the_adapter_sets(self) -> None:
        for extra in ("--model other", "--provider=openai", "-x hi", "-xhi", "-phi", "--resume tk_1",
                      "--max-requests 3", "--output-format json", "--swarm plan.toml"):
            with self.subTest(extra=extra), self.assertRaisesRegex(ValueError, "the adapter sets it"):
                rc.split_extra_args(extra)

    def test_refuses_a_request_cap_below_one(self) -> None:
        with self.assertRaises(ValueError):
            rc.run_args(SONNET, 0)

    def test_the_default_cap_lifts_the_twenty_request_turn_limit(self) -> None:
        self.assertGreater(rc.DEFAULT_MAX_REQUESTS, 20)


class RunShellCommandTest(unittest.TestCase):
    """Runs the command text with `sh` and a fake recode that echoes its input."""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.fake = self.root / "recode"
        _write_program(
            self.fake,
            f"#!{sys.executable} -I\n"
            "import json, os, sys\n"
            "line = sys.stdin.read()\n"
            "print(json.dumps({'type': 'result', 'echo': json.loads(line), 'argv': sys.argv[1:]}))\n"
            "print('diagnostic for the log', file=sys.stderr)\n"
            "sys.exit(int(os.environ.get('FAKE_EXIT', '0')))\n",
        )
        self.input = self.root / "instruction.jsonl"
        self.out = self.root / "logs" / "recode.jsonl"
        self.err = self.root / "logs" / "recode.stderr.txt"
        self.out.parent.mkdir()

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run(self, exit_code: int) -> subprocess.CompletedProcess:
        self.input.write_text(rc.stream_input_line("Fix the build; don't touch 'tests/'.\n"))
        command = rc.run_shell_command([str(self.fake), "--stream-json"], str(self.input), str(self.out), str(self.err))
        env = {"PATH": "/usr/bin:/bin", "FAKE_EXIT": str(exit_code)}
        return subprocess.run(["sh", "-c", command], env=env, capture_output=True, text=True, timeout=60)

    def test_feeds_the_instruction_on_stdin_and_keeps_stream_and_diagnostics_apart(self) -> None:
        # Act
        done = self._run(0)

        # Assert
        self.assertEqual(done.returncode, 0, done.stderr)
        record = json.loads(self.out.read_text())
        self.assertEqual(record["echo"]["message"]["content"], "Fix the build; don't touch 'tests/'.\n")
        self.assertEqual(record["argv"], ["--stream-json"])
        self.assertEqual(self.err.read_text(), "diagnostic for the log\n")
        self.assertEqual(done.stdout, "")

    def test_removes_the_instruction_file(self) -> None:
        self._run(0)

        self.assertFalse(self.input.exists())

    def test_passes_a_failure_on_with_the_end_of_stderr(self) -> None:
        done = self._run(3)

        self.assertEqual(done.returncode, 3)
        self.assertIn("recode exited with status 3", done.stderr)
        self.assertIn("diagnostic for the log", done.stderr)

    def test_quotes_paths(self) -> None:
        command = rc.run_shell_command(["recode"], "/tmp/a b", "/logs/o;rm", "/logs/e")

        self.assertIn("'/tmp/a b'", command)
        self.assertIn("'/logs/o;rm'", command)


class InputAndSettingsTest(unittest.TestCase):
    def test_the_instruction_is_one_user_message_line(self) -> None:
        line = rc.stream_input_line("Écris un test.\nThen run it.")

        self.assertTrue(line.endswith("\n"))
        self.assertEqual(line.count("\n"), 1)
        self.assertEqual(json.loads(line), {"type": "user", "message": {"content": "Écris un test.\nThen run it."}})

    def test_refuses_an_empty_instruction(self) -> None:
        with self.assertRaises(ValueError):
            rc.stream_input_line(" \n")

    def test_refuses_an_instruction_over_the_stream_input_limit(self) -> None:
        with self.assertRaisesRegex(ValueError, "at most 262144"):
            rc.stream_input_line("x" * rc.MAX_STREAM_INPUT_BYTES)

    def test_spend_ceiling_is_written_in_micro_dollars(self) -> None:
        settings = json.loads(rc.settings_json(25, disable_web_search=False))

        self.assertEqual(settings, {"limits": {"max_cost_micro_usd": 25_000_000}})
        self.assertEqual(json.loads(rc.settings_json(0.5, False))["limits"]["max_cost_micro_usd"], 500_000)

    def test_refuses_a_spend_ceiling_that_is_not_a_positive_amount(self) -> None:
        for bad in (0, -1, float("nan"), float("inf")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rc.settings_json(bad, False)

    def test_turning_off_web_search_sets_the_search_backend_to_none(self) -> None:
        settings = json.loads(rc.settings_json(None, disable_web_search=True))

        self.assertEqual(settings, {"web": {"search": "none"}})

    def test_no_settings_file_when_nothing_is_set(self) -> None:
        self.assertIsNone(rc.settings_json(None, disable_web_search=False))


def _line(event: dict) -> str:
    return json.dumps(event) + "\n"


def _usage(fresh: object, read: object, write: object, out: object) -> dict:
    return {
        "input_tokens": fresh,
        "output_tokens": out,
        "cache_read_input_tokens": read,
        "cache_creation_input_tokens": write,
        "reasoning_tokens": None,
    }


def _meter(total: dict, parent: str | None = None) -> str:
    return _line({"type": "system", "subtype": "meter", "usage": total, "total_usage": total, "parent_tool_use_id": parent})


class ParseStreamTest(unittest.TestCase):
    def test_reads_tokens_and_cost_from_the_result_line(self) -> None:
        # Arrange
        lines = [
            _line({"type": "system", "subtype": "init", "session_id": None}),
            _meter(_usage(10, 1_000, 200, 50)),
            _line({
                "type": "result", "subtype": "success", "is_error": False, "num_turns": 7,
                "stop_reason": "end_turn", "usage": _usage(40, 150_000, 20_000, 6_000),
                "total_cost_usd": 0.1234, "permission_denials": [], "session_id": None,
            }),
        ]  # fmt: skip

        # Act
        summary = rc.parse_stream(lines)

        # Assert
        self.assertTrue(summary.has_result)
        self.assertEqual((summary.subtype, summary.is_error, summary.num_turns), ("success", False, 7))
        self.assertEqual(
            summary.harbor_counts(),
            {"n_input_tokens": 170_040, "n_cache_tokens": 150_000, "n_output_tokens": 6_000, "cost_usd": 0.1234},
        )
        self.assertEqual(summary.permission_denials, 0)

    def test_counts_that_were_not_reported_stay_unknown_not_zero(self) -> None:
        lines = [_line({"type": "result", "subtype": "success", "is_error": False, "num_turns": 2,
                        "usage": _usage(3_400, None, None, 82), "total_cost_usd": None})]  # fmt: skip

        counts = rc.parse_stream(lines).harbor_counts()

        self.assertEqual(counts, {"n_input_tokens": None, "n_cache_tokens": None, "n_output_tokens": 82, "cost_usd": None})

    def test_a_known_zero_stays_zero(self) -> None:
        lines = [_line({"type": "result", "subtype": "success", "is_error": False, "usage": _usage(0, 0, 0, 0), "total_cost_usd": 0})]

        counts = rc.parse_stream(lines).harbor_counts()

        self.assertEqual(counts, {"n_input_tokens": 0, "n_cache_tokens": 0, "n_output_tokens": 0, "cost_usd": 0.0})

    def test_a_null_usage_leaves_every_count_unknown(self) -> None:
        lines = [_line({"type": "result", "subtype": "error_during_execution", "is_error": True,
                        "error_code": "outcome_unknown", "usage": None, "total_cost_usd": None})]  # fmt: skip

        summary = rc.parse_stream(lines)

        self.assertEqual(summary.error_code, "outcome_unknown")
        self.assertTrue(all(value is None for value in summary.harbor_counts().values()))

    def test_a_killed_run_has_no_result_and_only_a_lower_bound(self) -> None:
        # Arrange: the task timeout killed recode after two requests
        lines = [_meter(_usage(5, 1_000, 900, 40)), _meter(_usage(9, 2_000, 1_100, 90))]

        # Act
        summary = rc.parse_stream(lines)

        # Assert
        self.assertFalse(summary.has_result)
        self.assertTrue(all(value is None for value in summary.harbor_counts().values()))
        self.assertEqual(summary.last_meter_total, rc.TokenCounts(9, 2_000, 1_100, 90))
        self.assertEqual(summary.metadata()["last_meter_total"]["cache_read"], 2_000)

    def test_helper_meters_do_not_replace_the_main_agents_total(self) -> None:
        lines = [_meter(_usage(1, 2, 3, 4)), _meter(_usage(100, 200, 300, 400), parent="call_1")]

        self.assertEqual(rc.parse_stream(lines).last_meter_total, rc.TokenCounts(1, 2, 3, 4))

    def test_skips_lines_that_are_not_json_objects(self) -> None:
        lines = ["warning: something\n", "{not json\n", "[1, 2]\n", "\n",
                 _line({"type": "result", "subtype": "success", "is_error": False, "usage": _usage(1, 2, 3, 4)})]  # fmt: skip

        self.assertEqual(rc.parse_stream(lines).harbor_counts()["n_input_tokens"], 6)

    def test_counts_of_the_wrong_kind_are_unknown(self) -> None:
        lines = [_line({"type": "result", "subtype": "success", "is_error": "no",
                        "usage": _usage(True, -1, "7", 1.5), "total_cost_usd": "0.10"})]  # fmt: skip

        summary = rc.parse_stream(lines)

        self.assertIsNone(summary.is_error)
        self.assertEqual(summary.usage, rc.TokenCounts(None, None, None, None))
        self.assertIsNone(summary.cost_usd)

    def test_an_empty_stream_reports_nothing(self) -> None:
        summary = rc.parse_stream([])

        self.assertFalse(summary.has_result)
        self.assertIsNone(summary.last_meter_total)


# Streams written by recode's own encoder; `cargo test -p recode-line --test golden` keeps them
# equal to what the code writes.
GOLDEN = Path(__file__).resolve().parents[2] / "crates" / "recode-line" / "tests" / "golden"


class GoldenStreamTest(unittest.TestCase):
    def _summary(self, name: str) -> rc.RunSummary:
        with (GOLDEN / name).open(encoding="utf-8") as lines:
            return rc.parse_stream(lines)

    def test_reads_every_golden_stream_as_its_result_line_says(self) -> None:
        files = sorted(GOLDEN.glob("*.jsonl"))
        self.assertGreater(len(files), 0)
        for path in files:
            with self.subTest(golden=path.name):
                lines = path.read_text(encoding="utf-8").splitlines()
                result = json.loads(lines[-1])
                summary = self._summary(path.name)
                self.assertTrue(summary.has_result)
                self.assertEqual(summary.subtype, result["subtype"])
                self.assertEqual(summary.is_error, result["is_error"])
                self.assertEqual(summary.cost_usd, result["total_cost_usd"])
                self.assertEqual(summary.permission_denials, len(result["permission_denials"]))

    def test_a_cache_write_that_was_not_reported_leaves_total_input_unknown(self) -> None:
        # plain_answer: fresh input 1200 and cache reads 800 known, cache writes null
        counts = self._summary("plain_answer.jsonl").harbor_counts()

        self.assertEqual(counts, {"n_input_tokens": None, "n_cache_tokens": 800, "n_output_tokens": 14, "cost_usd": 0.00453})

    def test_a_turn_with_an_unknown_outcome_reports_no_counts(self) -> None:
        summary = self._summary("failed_turn.jsonl")

        self.assertEqual(summary.error_code, "outcome_unknown")
        self.assertIsNone(summary.usage)
        self.assertTrue(all(value is None for value in summary.harbor_counts().values()))

    def test_output_that_was_not_reported_stays_unknown(self) -> None:
        self.assertIsNone(self._summary("extensions.jsonl").harbor_counts()["n_output_tokens"])

    def test_the_main_agents_last_meter_matches_the_result_in_a_run_with_a_helper(self) -> None:
        summary = self._summary("overdub.jsonl")

        self.assertEqual(summary.last_meter_total, summary.usage)
        self.assertEqual(summary.last_meter_total, rc.TokenCounts(4100, None, None, 105))


if __name__ == "__main__":
    unittest.main()
