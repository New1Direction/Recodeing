"""Check the Mac launch paths on every platform and the Swift behavior on a Mac.

Neither test opens a window or connects to a host. Swift uses an isolated temporary home directory
and bookmark, leaving the current user's real Recodeing settings untouched.
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MAC = ROOT / "packaging/macos"


def _file_fingerprint(path: Path) -> tuple[bool, int | None, str | None]:
    if not path.exists():
        return (False, None, None)
    st = path.stat()
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    return (True, st.st_mtime_ns, digest)


class MacWindowsTest(unittest.TestCase):
    def test_local_launch_and_project_changes_ignore_the_cloud_bookmark(self) -> None:
        app = "".join((MAC / name).read_text(encoding="utf-8") for name in ("RecodeingApp.swift", "RecodeingFolders.swift"))
        for name, times in (("applicationDidFinishLaunching", 1), ("startServer", 2), ("switchProject", 1)):
            bodies = [part.split("\n    }", 1)[0] for part in app.split(f"func {name}(")[1:]]
            self.assertEqual(len(bodies), times, name)
            for body in bodies:
                with self.subTest(name=name):
                    self.assertNotRegex(body, r"(?i)cloud|bookmark|loadURL|clearURL")

    def test_opening_cloud_does_not_replace_the_local_session(self) -> None:
        for filename in ("RecodeingCloud.swift", "RecodeingCloudWindow.swift"):
            text = (MAC / filename).read_text(encoding="utf-8")
            self.assertNotIn("stopServer()", text)
            self.assertNotIn("startServer()", text)
            self.assertNotIn("serverGeneration", text)
        cloud = (MAC / "RecodeingCloud.swift").read_text(encoding="utf-8")
        self.assertIn("CloudWindow(", cloud)
        self.assertIn("Show Local Mac", cloud)

    @unittest.skipUnless(sys.platform == "darwin", "Mac app requires Cocoa and WebKit")
    def test_cloud_window_on_mac(self) -> None:
        real_support = Path.home() / "Library/Application Support/Recodeing"
        real_files = [real_support / "cloud.url", real_support / "launch.conf"]
        before = {p: _file_fingerprint(p) for p in real_files}

        arch = "arm64" if platform.machine() == "arm64" else "x86_64"
        with tempfile.TemporaryDirectory(prefix="recode-mac-win-") as tmp:
            tmp_path = Path(tmp)
            test_home = tmp_path / "home"
            recode_home = tmp_path / "recode-home"
            bin_dir = tmp_path / "bin"
            workspace = tmp_path / "workspace"
            spawn_log = tmp_path / "spawns.jsonl"
            for folder in (
                test_home,
                recode_home,
                bin_dir,
                workspace / "project-one",
                workspace / "project-two",
            ):
                folder.mkdir(parents=True, exist_ok=True)

            mock_recode = bin_dir / "recode"
            mock_recode.write_text(
                textwrap.dedent(
                    """\
                    #!/usr/bin/env python3
                    import json, os, signal, sys

                    signal.alarm(15)
                    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
                    signal.signal(signal.SIGINT, lambda *_: sys.exit(0))

                    log_path = os.environ.get("RECODE_TEST_SPAWN_LOG")
                    if log_path:
                        with open(log_path, "a", encoding="utf-8") as fh:
                            fh.write(json.dumps({
                                "pid": os.getpid(),
                                "cwd": os.getcwd(),
                                "argv": sys.argv[1:],
                            }) + "\\n")

                    token = "0123456789abcdef" * 4
                    print(f"http://127.0.0.1:45123/#{token}", flush=True)
                    while True:
                        signal.pause()
                    """
                ),
                encoding="utf-8",
            )
            mock_recode.chmod(0o755)

            exe = bin_dir / "window-tests"
            env = {
                "HOME": str(test_home),
                "PATH": os.environ["PATH"],
                "RECODE_HOME": str(recode_home),
                "RECODE_MACOS_TEST_HOME": str(test_home),
                "RECODE_TEST_SPAWN_LOG": str(spawn_log),
            }
            subprocess.run(
                [
                    "swiftc",
                    "-D",
                    "RECODE_WINDOW_TESTS",
                    "-warnings-as-errors",
                    "-target",
                    f"{arch}-apple-macos13.0",
                    "-framework",
                    "Cocoa",
                    "-framework",
                    "WebKit",
                    "-o",
                    str(exe),
                    *(str(p) for p in sorted(MAC.glob("*.swift"))),
                    str(ROOT / "tests/macos/CloudWindowTests.swift"),
                ],
                check=True,
                env=env,
                timeout=180,
            )

            subprocess.run(
                [str(exe), "phase1", str(workspace)], check=True, env=env, timeout=20
            )
            subprocess.run(
                [str(exe), "phase2", str(workspace)], check=True, env=env, timeout=20
            )

            spawns = [
                json.loads(line)
                for line in spawn_log.read_text(encoding="utf-8").splitlines()
                if line.strip()
            ]
            self.assertEqual(
                len(spawns),
                3,
                f"expected 3 local dashboard starts (launch, project switch, restart), got {spawns}",
            )
            self.assertEqual(
                spawns[0]["argv"],
                ["dashboard", "--project", str(workspace / "project-one")],
            )
            self.assertEqual(
                spawns[1]["argv"],
                ["dashboard", "--project", str(workspace / "project-two")],
            )
            self.assertEqual(
                spawns[2]["argv"],
                ["dashboard", "--project", str(workspace / "project-two")],
            )

        after = {p: _file_fingerprint(p) for p in real_files}
        self.assertEqual(before, after, "real user Recodeing settings must never be modified")


if __name__ == "__main__":
    unittest.main()
