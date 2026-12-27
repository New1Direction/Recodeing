"""Installer file/authorization contracts; never modify the test host."""
import hashlib
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile


def load(name):
    loader = importlib.machinery.SourceFileLoader(name, str(Path(__file__).resolve().parents[1] / "packaging" / name))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class InstallerContracts(unittest.TestCase):
    def test_full_check_requires_disposable_host_before_build(self):
        source = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cargo = root / "cargo"
            cargo.write_text("#!/bin/sh\ntouch \"$CALLED\"\nexit 9\n")
            cargo.chmod(0o755)
            called = root / "called"
            env = {"PATH": f"{root}:/usr/bin:/bin", "HOME": str(root), "CALLED": str(called)}
            result = subprocess.run(["bash", str(source / "scripts/check.sh"), "--full"], env=env, text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("requires a disposable host", result.stderr)
            self.assertFalse(called.exists(), "no build or test runs before the disposable-host check")

    @unittest.skipUnless(sys.platform.startswith("linux") and platform.machine() in ("x86_64", "aarch64"), "Linux package builder")
    def test_build_script_uses_workspace_target_directory(self):
        source = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            project = root / "project"
            (project / "scripts").mkdir(parents=True)
            (project / "docs").mkdir()
            (project / "agent" / "skills").mkdir(parents=True)
            for path in ["scripts/build-installer.sh", "Cargo.toml", "ImOrb.desktop", "docs/installation.md", "agent/skills/LICENSE"]:
                shutil.copy2(source / path, project / path)
            shutil.copytree(source / "packaging", project / "packaging")
            bin_dir = root / "bin"
            bin_dir.mkdir()
            cargo = bin_dir / "cargo"
            cargo.write_text("""#!/bin/sh
if [ "$1" = build ]; then
  mkdir -p "$FAKE_TARGET/release"
  printf 'workspace binary' > "$FAKE_TARGET/release/orbd"
elif [ "$1" = metadata ]; then
  python3 -c 'import json,os; print(json.dumps({"target_directory":os.environ["FAKE_TARGET"],"packages":[]}))'
else exit 1; fi
""")
            rustc = bin_dir / "rustc"
            rustc.write_text("#!/bin/sh\nprintf 'host: x86_64-unknown-linux-gnu\\n'\n")
            dpkg = bin_dir / "dpkg-deb"
            dpkg.write_text("""#!/bin/sh
set -eu
case "$3" in "$HOME"/*) ;; *) echo "staging escaped the test directory" >&2; exit 1 ;; esac
mkdir -p "$FAKE_RESULT"
cp "$3/usr/lib/imorb/orbd" "$FAKE_RESULT/orbd"
printf 'fixture package' > "$4"
""")
            for binary in (cargo, rustc, dpkg):
                binary.chmod(0o755)
            # The script uses mktemp. Keep its staging files in this test's writable directory.
            env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(root), "TMPDIR": str(root),
                   "FAKE_TARGET": str(root / "workspace-target"), "FAKE_RESULT": str(root / "result")}
            result = subprocess.run(["bash", str(project / "scripts/build-installer.sh")], env=env, text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((root / "result/orbd").read_text(), "workspace binary")

    def test_verified_runtime_is_atomic_and_does_not_extract_other_paths(self):
        prepare = load("prepare")
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as z:
            z.writestr("release/bun", b"verified-runtime")
            z.writestr("../outside", b"must-not-extract")
        digest = hashlib.sha256(archive.getvalue()).hexdigest()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "bin"
            archive.seek(0)
            prepare.install_runtime(root, archive, digest, "release/bun")
            self.assertEqual((root / "bun").read_bytes(), b"verified-runtime")
            self.assertEqual(stat.S_IMODE((root / "bun").stat().st_mode), 0o755)
            self.assertEqual(list(Path(directory).iterdir()), [root])
            archive.seek(0)
            with self.assertRaisesRegex(RuntimeError, "checksum"):
                prepare.install_runtime(root, archive, "0" * 64, "release/bun")
            self.assertEqual((root / "bun").read_bytes(), b"verified-runtime")
            self.assertEqual(list(root.iterdir()), [root / "bun"])
        with self.assertRaisesRegex(RuntimeError, "Non-HTTPS"):
            prepare.HTTPSRedirect().redirect_request(None, None, 302, "", {}, "http://example.invalid/bun.zip")

    def test_host_configuration_preserves_foreign_files_and_symlinks(self):
        helper = load("configure-host")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "imorb.conf"
            helper.write_owned(path, "br_netfilter\n", 0o644)
            helper.write_owned(path, "br_netfilter\n", 0o644)
            self.assertEqual(path.read_text(), "br_netfilter\n")
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o644)
            with self.assertRaisesRegex(RuntimeError, "differs"):
                helper.write_owned(path, "different\n", 0o644)
            link = Path(directory) / "link"
            link.symlink_to(path)
            with self.assertRaisesRegex(RuntimeError, "differs"):
                helper.write_owned(link, "br_netfilter\n", 0o644)
            self.assertTrue(link.is_symlink())
            self.assertEqual(path.read_text(), "br_netfilter\n")

    def test_privileged_helper_requires_regular_authorized_caller_and_no_arguments(self):
        helper = load("configure-host")
        with patch.object(helper.os, "geteuid", return_value=1000), patch.object(helper.sys, "argv", ["configure-host"]):
            with self.assertRaises(RuntimeError):
                helper.account()
        with patch.object(helper.os, "geteuid", return_value=0), patch.object(helper.sys, "argv", ["configure-host", "other-user"]):
            with self.assertRaises(RuntimeError):
                helper.account()
        with patch.object(helper.os, "geteuid", return_value=0), patch.object(helper.sys, "argv", ["configure-host"]), patch.dict(os.environ, {"PKEXEC_UID":"0"}):
            with self.assertRaises(RuntimeError):
                helper.account()
        user = helper.pwd.struct_passwd(("desktop-user", "x", 1001, 1001, "", "/home/desktop-user", "/bin/bash"))
        with patch.object(helper.os, "geteuid", return_value=0), patch.object(helper.sys, "argv", ["configure-host"]), patch.dict(os.environ, {"PKEXEC_UID":"1001"}), patch.object(helper.pwd, "getpwuid", return_value=user):
            self.assertEqual(helper.account().pw_uid, 1001)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ["run/systemd/system", "etc/modules-load.d", "etc/sysctl.d", "etc/sudoers.d"]:
                (root / name).mkdir(parents=True)
            with patch.object(helper, "Path", side_effect=lambda p: root / str(p).lstrip("/")), patch.object(helper, "account", return_value=user), patch.object(helper.subprocess, "run"):
                helper.configure()
            policy = root / "etc/sudoers.d/imorb-1001"
            self.assertEqual(policy.read_text(), "desktop-user ALL=(root) NOPASSWD: /usr/sbin/nft\ndesktop-user ALL=(desktop-user:docker) NOPASSWD: /usr/bin/docker\n")
            self.assertEqual(stat.S_IMODE(policy.stat().st_mode), 0o440)


if __name__ == "__main__":
    unittest.main()
