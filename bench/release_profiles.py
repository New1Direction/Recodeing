#!/usr/bin/env python3
"""Measure an existing recode or compare clean native release builds with a scripted model.

Each line on stdout is a measurement. The regular budget check remains the release gate.
Limits: timings are for this host, excluding dependency downloads, packaging and signing.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROFILES = {"release": None, "thin-1": ("thin", "1"), "fat-8": ("fat", "8"), "thin-8": ("thin", "8")}


def over_budget(rules, measured, limits):
    if limits is None:
        return None
    over, _ = rules.judged(measured, limits)
    return over


def measure(program: Path) -> dict:
    sys.path.insert(0, str(ROOT / "bench"))
    import budgets

    system = budgets.system()
    limits = json.loads(budgets.LIMITS.read_text(encoding="utf-8")).get(system, {}).get("recode")
    with tempfile.TemporaryDirectory() as home:
        version = subprocess.check_output(
            [str(program), "--version"], cwd=home, text=True, timeout=15,
            env={"PATH": os.environ["PATH"], "HOME": home, "RECODE_HOME": home + "/recode"},
        ).strip()
    result = budgets.measure("recode", str(program))
    digest = hashlib.sha256()
    with program.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return {"system": system, "version": version, "sha256": digest.hexdigest(), **result,
            "over_budget": over_budget(budgets, result, limits)}


def build(profile: str) -> dict:
    # No shared target files, even if the caller has a warm target/ or profile overrides.
    env = {key: value for key, value in os.environ.items() if not key.startswith("CARGO_PROFILE_RELEASE_")}
    if settings := PROFILES[profile]:
        env["CARGO_PROFILE_RELEASE_LTO"], env["CARGO_PROFILE_RELEASE_CODEGEN_UNITS"] = settings
    with tempfile.TemporaryDirectory(prefix="recode-profile-") as folder:
        env["CARGO_TARGET_DIR"] = folder
        env["CARGO_BUILD_BUILD_DIR"] = folder
        start = time.monotonic()
        subprocess.run(["cargo", "build", "--frozen", "--release", "--bin", "recode"],
                       cwd=ROOT, env=env, check=True)
        seconds = round(time.monotonic() - start, 2)
        return {"profile": profile, "build_seconds": seconds, **measure(Path(folder) / "release/recode")}


def main(argv: list[str]) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--binary", type=Path, help="measure this executable without installing or building")
    source.add_argument("--build", nargs="+", choices=PROFILES, help="build and measure one profile at a time")
    args = parser.parse_args(argv)
    # A boxed build can have a private TMPDIR and no access to /tmp or /var/tmp.
    # Discover a bad scratch directory before spending minutes compiling.
    scratch = os.environ.setdefault("BENCH_DIR", tempfile.gettempdir())
    try:
        with tempfile.TemporaryDirectory(dir=scratch):
            pass
    except OSError as error:
        raise SystemExit(f"Cannot create a project in BENCH_DIR: {error}") from error
    if args.binary is not None:
        program = args.binary.resolve(strict=True)
        print(json.dumps({"profile": "existing", "build_seconds": None, **measure(program)}))
        return

    rustc = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, text=True).splitlines()
    host = next(line.split()[1] for line in rustc if line.startswith("host:"))
    subprocess.run(["cargo", "fetch", "--locked", "--target", host], cwd=ROOT, check=True)
    for profile in args.build:
        print(json.dumps({"rustc": rustc[0], **build(profile)}), flush=True)


if __name__ == "__main__":
    main(sys.argv[1:])
