"""Select the orbd platform test that may bind port 443 on the disposable runner."""

from __future__ import annotations

import json
import os
import re
import sys
from collections.abc import Iterable
from pathlib import Path


def platform_binary(workspace: Path, messages: Iterable[str]) -> Path:
    source = workspace / "orbd/tests/platform.rs"
    binaries = set()
    for line in messages:
        artifact = json.loads(line)
        if artifact.get("reason") != "compiler-artifact":
            continue
        target = artifact["target"]
        if (
            target["name"] == "platform"
            and target["kind"] == ["test"]
            and target["src_path"] == str(source)
            and artifact["profile"]["test"]
        ):
            binaries.add(artifact["executable"])
    if len(binaries) != 1 or None in binaries:
        raise ValueError("expected one orbd platform test executable from Cargo")
    binary = Path(binaries.pop())
    debug = workspace / "target/debug"
    # Cargo has emitted both layouts. In the per-target layout both hashes must agree.
    suffix = binary.name.removeprefix("platform-")
    if (
        not re.fullmatch("[0-9a-f]{16}", suffix)
        or binary not in (
            debug / "deps" / f"platform-{suffix}",
            debug / "build/orbd" / suffix / "out" / f"platform-{suffix}",
        )
        or binary.resolve() != binary
        or not binary.is_file()
        or not os.access(binary, os.X_OK)
    ):
        raise ValueError(f"unexpected platform test executable: {binary}")
    return binary


if __name__ == "__main__":
    print(platform_binary(Path(os.environ["GITHUB_WORKSPACE"]), sys.stdin))
