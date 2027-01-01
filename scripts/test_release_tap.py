"""Check the optional tap step against a local, offline replacement for gh."""

import base64
import json
import os
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RELEASE = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")


class TapTest(unittest.TestCase):
    def test_tap_payload_creates_and_updates_the_stamped_formula(self):
        step = RELEASE.split("- name: Sync stamped Formula/recode.rb", 1)[1].split("\n      - ", 1)[0]
        script = textwrap.dedent(step.split("run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for relative in ["scripts/stamp_homebrew.py", "packaging/homebrew/recode.rb"]:
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(ROOT / relative, root / relative)
            (root / "dist").mkdir()
            (root / "dist/SHA256SUMS").write_text("".join(
                f"{'a' * 64}  recode-{arch}-{platform}.tar.gz\n"
                for arch in ["x86_64", "aarch64"] for platform in ["apple-darwin", "unknown-linux-musl"]
            ))
            gh = root / "gh"
            gh.write_text("""#!/bin/sh
set -eu
test "$1" = api
dest=repos/test/tap/contents/Formula/recode.rb
if [ "$2" = "$dest" ]; then
    test -n "$PREVIOUS" || exit 1
    echo "$PREVIOUS"
else
    test "$2" = --method && test "$3" = PUT && test "$4" = "$dest" && test "$5" = --input || exit 1
    cp "$6" sent.json
fi
""")
            gh.chmod(0o700)
            for previous in ["", "1234abcd"]:
                with self.subTest(previous=previous):
                    env = dict(PATH=f"{tmp}:{os.environ['PATH']}", HOME=tmp, RUNNER_TEMP=tmp,
                               TAP_REPO="test/tap", VERSION="9.8.7", HOMEBREW_TAP_TOKEN="fixture",
                               PREVIOUS=previous)
                    run = subprocess.run(["bash", "-euo", "pipefail", "-c", script], cwd=root, env=env,
                                         capture_output=True, text=True, check=False)
                    self.assertEqual(run.returncode, 0, run.stderr)
                    payload = json.loads((root / "sent.json").read_text())
                    self.assertEqual(payload["message"], "recode 9.8.7")
                    self.assertEqual(payload.get("sha"), previous or None)
                    self.assertEqual(base64.b64decode(payload["content"], validate=True), (root / "recode.rb").read_bytes())
                    (root / "sent.json").unlink()
