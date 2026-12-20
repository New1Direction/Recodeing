#!/usr/bin/env python3
"""Stamp release SHA-256 digests from `SHA256SUMS` into `packaging/homebrew/recode.rb`."""

from __future__ import annotations

import argparse
import re
from pathlib import Path

REQUIRED_ARCHIVES = (
    "recode-aarch64-apple-darwin.tar.gz",
    "recode-x86_64-apple-darwin.tar.gz",
    "recode-aarch64-unknown-linux-musl.tar.gz",
    "recode-x86_64-unknown-linux-musl.tar.gz",
)

HEX64_RE = re.compile(r"^[a-f0-9]{64}$")


def parse_sha256sums(sums_text: str) -> dict[str, str]:
    digests: dict[str, str] = {}
    for raw in sums_text.splitlines():
        line = raw.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) < 2:
            raise ValueError(f"malformed SHA256SUMS line: {raw!r}")
        digest = parts[0].lower()
        filename = parts[1].lstrip("*./")
        if not HEX64_RE.match(digest):
            raise ValueError(f"invalid sha256 digest for {filename}: {digest!r}")
        digests[Path(filename).name] = digest
    for req in REQUIRED_ARCHIVES:
        if req not in digests:
            raise ValueError(f"missing required archive {req} in SHA256SUMS")
    return digests


def stamp_formula(template_text: str, version: str, digests: dict[str, str]) -> str:
    clean_ver = version.strip().lstrip("v")
    if not re.match(r"^\d+\.\d+\.\d+$", clean_ver):
        raise ValueError(f"invalid semantic version: {version!r}")

    updated, n_ver = re.subn(
        r'^(\s*version\s+")[0-9]+\.[0-9]+\.[0-9]+(")',
        rf"\g<1>{clean_ver}\2",
        template_text,
        count=1,
        flags=re.MULTILINE,
    )
    if n_ver != 1:
        raise ValueError("could not locate `version \"X.Y.Z\"` in Homebrew formula")

    for archive in REQUIRED_ARCHIVES:
        digest = digests[archive]
        pattern = re.compile(
            rf'(url\s+"[^"]*/{re.escape(archive)}"\s*\n\s*sha256\s+")[a-f0-9]{{64}}(")'
        )
        updated, count = pattern.subn(rf"\g<1>{digest}\2", updated, count=1)
        if count != 1:
            raise ValueError(f"could not stamp sha256 for {archive} in Homebrew formula")
    return updated


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    default_formula = repo_root / "packaging" / "homebrew" / "recode.rb"
    parser = argparse.ArgumentParser(description="Stamp SHA256SUMS into Homebrew formula")
    parser.add_argument("--sums", type=Path, required=True, help="Path to SHA256SUMS file")
    parser.add_argument("--version", required=True, help="Release version (e.g. 1.9.0)")
    parser.add_argument("--formula", type=Path, default=default_formula, help="Template formula path")
    parser.add_argument("--out", type=Path, required=True, help="Output stamped formula path")
    args = parser.parse_args()

    digests = parse_sha256sums(args.sums.read_text(encoding="utf-8"))
    stamped = stamp_formula(args.formula.read_text(encoding="utf-8"), args.version, digests)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(stamped, encoding="utf-8")
    print(f"Stamped Homebrew formula v{args.version.lstrip('v')} -> {args.out}")


if __name__ == "__main__":
    main()
