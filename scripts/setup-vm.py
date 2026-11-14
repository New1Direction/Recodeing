#!/usr/bin/env python3
"""Set up a pinned, unprivileged Debian 13 QEMU test room on x86-64 Linux.

Downloads only signed Debian archive data. No package maintainer scripts run. The selected
kernel is the Debian stable-release kernel; keep the archive and host dependencies current.
This is experimental and QEMU/shared libraries remain trusted. No root access is required.
"""
import argparse
import hashlib
import json
import lzma
import os
import pathlib
import platform
import re
import shutil
import subprocess
import tempfile
import urllib.request

BASE = "https://deb.debian.org/debian/"
SUITE = "dists/trixie/"
INDEX = "main/binary-amd64/Packages.xz"
KEYRING = "/usr/share/keyrings/debian-archive-keyring.gpg"
PACKAGES = [
    "qemu-system-x86", "qemu-system-common", "qemu-system-data", "seabios", "ipxe-qemu",
    "libaio1t64", "libcapstone5", "libfdt1", "libpmem1", "liburing2", "libvdeplug2t64",
    "libndctl6", "libdaxctl1", "busybox-static", "tcc", "libc6",
]


def fetch(path, limit):
    url = BASE + path
    print("Downloading", url, flush=True)
    with urllib.request.urlopen(url, timeout=120) as response:
        data = response.read(limit + 1)
    if len(data) > limit:
        raise ValueError("download exceeded limit: " + url)
    return data


def digest(data):
    return hashlib.sha256(data).hexdigest()


def package_index(data):
    result = {}
    for block in lzma.decompress(data).decode("utf-8").split("\n\n"):
        fields = {}
        for line in block.splitlines():
            if line and line[0] != " " and ": " in line:
                key, value = line.split(": ", 1)
                fields[key] = value
        if fields.get("Package"):
            result[fields["Package"]] = fields
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=pathlib.Path, help="new directory for the VM assets")
    parser.add_argument("--keyring", default=KEYRING, help="trusted Debian archive keyring")
    args = parser.parse_args()
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise SystemExit("This setup supports only Linux x86-64 hosts.")
    destination = args.output.absolute()
    if destination.exists() or destination.is_symlink():
        raise SystemExit("Output already exists; choose a new directory.")
    if not destination.parent.is_dir():
        raise SystemExit("The output parent directory must already exist.")
    if not pathlib.Path(args.keyring).is_file():
        raise SystemExit("A trusted Debian archive keyring is required.")
    with tempfile.TemporaryDirectory(prefix="recode-vm-setup-", dir=destination.parent) as tmp:
        tmp = pathlib.Path(tmp)
        release = fetch(SUITE + "InRelease", 2 * 1024 * 1024)
        release_path = tmp / "InRelease"
        release_path.write_bytes(release)
        gnupg = tmp / "gnupg"
        gnupg.mkdir(mode=0o700)
        subprocess.run(["gpg", "--homedir", str(gnupg), "--no-default-keyring", "--keyring",
                        args.keyring, "--verify", str(release_path)], check=True)
        text = release.decode("utf-8")
        if "\nCodename: trixie\n" not in text:
            raise ValueError("signed release is not Debian trixie")
        sha_section = text.split("\nSHA256:\n", 1)[1].split("\nSHA512:", 1)[0]
        matches = [line.split() for line in sha_section.splitlines() if line.split()[-1:] == [INDEX]]
        if len(matches) != 1:
            raise ValueError("signed index digest missing")
        expected_hash, expected_size, _ = matches[0]
        index = fetch(SUITE + INDEX, 40 * 1024 * 1024)
        if len(index) != int(expected_size) or digest(index) != expected_hash:
            raise ValueError("package index does not match signed release")
        packages = package_index(index)
        depends = packages["linux-image-cloud-amd64"]["Depends"]
        kernel = re.search(r"linux-image-[a-zA-Z0-9.+-]+-cloud-amd64", depends)
        if not kernel:
            raise ValueError("cannot identify the stable cloud kernel")
        selected = PACKAGES + [kernel.group()]
        root = tmp / "root"
        root.mkdir()
        for name in selected:
            entry = packages[name]
            size = int(entry["Size"])
            if size <= 0 or size > 128 * 1024 * 1024:
                raise ValueError("unsupported package size: " + name)
            data = fetch(entry["Filename"], size)
            if len(data) != size or digest(data) != entry["SHA256"]:
                raise ValueError("package digest mismatch: " + name)
            archive = tmp / "package.deb"
            archive.write_bytes(data)
            subprocess.run(["dpkg-deb", "-x", str(archive), str(root)], check=True)
        staging = tmp / "vm"
        (staging / "bin").mkdir(parents=True)
        (staging / "assets").mkdir()
        kernel_files = list((root / "boot").glob("vmlinuz-*-cloud-amd64"))
        if len(kernel_files) != 1:
            raise ValueError("expected one extracted cloud kernel")
        sources = {
            "qemu": (root / "usr/bin/qemu-system-x86_64", "bin/qemu-system-x86_64"),
            "kernel": (kernel_files[0], "assets/kernel"),
            "busybox": (root / "usr/bin/busybox", "assets/busybox"),
            "bios": (root / "usr/share/seabios/bios.bin", "assets/bios.bin"),
            "linuxboot_dma": (root / "usr/share/qemu/linuxboot_dma.bin", "assets/linuxboot_dma.bin"),
            "kvmvapic": (root / "usr/share/qemu/kvmvapic.bin", "assets/kvmvapic.bin"),
        }
        config = {"format": "recode-vm@v1"}
        for name, (source, target) in sources.items():
            shutil.copy2(source, staging / target)
            config[name] = {"path": str(destination / target), "sha256": digest(source.read_bytes())}
        guest_sources = [
            ("usr/bin/tcc", "usr/bin/tcc", True),
            ("usr/lib/x86_64-linux-gnu/tcc/libtcc1.a", "usr/lib/x86_64-linux-gnu/tcc/libtcc1.a", False),
            ("usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2", True),
            ("usr/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6", True),
            ("usr/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so", True),
            ("usr/lib/x86_64-linux-gnu/libm.so.6", "lib/x86_64-linux-gnu/libm.so.6", True),
        ]
        guest_dir = staging / "guest"
        guest_dir.mkdir()
        config["guest_files"] = []
        for number, (source_name, guest_name, executable) in enumerate(guest_sources):
            source = root / source_name
            target = guest_dir / str(number)
            shutil.copy2(source, target)
            config["guest_files"].append({"path": str(destination / "guest" / str(number)),
                                          "sha256": digest(source.read_bytes()),
                                          "guest_path": guest_name, "executable": executable})
        shutil.copytree(root / "usr/lib/x86_64-linux-gnu", staging / "lib", symlinks=True)
        config["library_dir"] = str(destination / "lib")
        (staging / "config.json").write_text(json.dumps(config, indent=2) + "\n")
        os.chmod(staging / "config.json", 0o600)
        env = {"PATH": "/usr/bin:/bin", "LANG": "C", "LD_LIBRARY_PATH": str(staging / "lib")}
        subprocess.run([str(staging / "bin/qemu-system-x86_64"), "--version"], env=env, check=True)
        os.rename(staging, destination)
        print("VM configuration:", destination / "config.json")
        print("Trusted host shared libraries are not pinned; see README limits.")


if __name__ == "__main__":
    main()
