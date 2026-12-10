"""A stand-in for `cargo test`, used by eval/test_graders.py.

Usage: python3 -I fake_cargo.py SCENARIO.json [cargo arguments]

It builds and runs nothing. It appends each call (arguments, working directory, target
directory, nearest cargo config) to the scenario's log as one JSON line, then prints what `cargo test` prints for the
outcome the scenario names:

- `grader_target`, for a call with `--test NAME`: "pass" (NAME's file ran and its tests
  passed), "fail", "none_ran" (the target ran zero tests) or "other_file" (a target called NAME
  was built from a different file).
- `filter`, for any other call: "pass" or "fail".
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

PASSED_TESTS = 3


def nearest_cargo_config(folder: Path) -> str | None:
    """The text of the .cargo/config.toml cargo would read first from `folder`, or None."""
    for parent in (folder, *folder.parents):
        config = parent / ".cargo" / "config.toml"
        if config.is_file():
            return config.read_text(encoding="utf-8")
    return None
FAILED_EXIT = 101


def running_line(source: str, name: str) -> str:
    return f"     Running {source} (target/debug/deps/{name}-0123456789abcdef)\n"


def grader_target(outcome: str, name: str) -> int:
    source = "tests/planted.rs" if outcome == "other_file" else f"tests/{name}.rs"
    sys.stderr.write(running_line(source, name))
    if outcome == "fail":
        sys.stdout.write(f"running {PASSED_TESTS} tests\ntest grader_check ... FAILED\n\n")
        sys.stdout.write(f"test result: FAILED. {PASSED_TESTS - 1} passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n")
        sys.stderr.write(f"error: test failed, to rerun pass `--test {name}`\n")
        return FAILED_EXIT
    count = 0 if outcome == "none_ran" else PASSED_TESTS
    sys.stdout.write(f"running {count} tests\n\n")
    sys.stdout.write(f"test result: ok. {count} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n")
    return 0


def filtered_run(outcome: str) -> int:
    sys.stderr.write(running_line("unittests src/lib.rs", "lib"))
    if outcome == "fail":
        sys.stdout.write("test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 9 filtered out\n")
        sys.stderr.write("error: test failed, to rerun pass `--lib`\n")
        return FAILED_EXIT
    sys.stdout.write("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out\n")
    return 0


def main() -> int:
    scenario = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    args = sys.argv[2:]
    with open(scenario["log"], "a", encoding="utf-8") as log:
        call = {
            "args": args,
            "cwd": os.getcwd(),
            "target_dir": os.environ.get("CARGO_TARGET_DIR"),
            "config": nearest_cargo_config(Path.cwd()),
        }
        log.write(json.dumps(call) + "\n")
    if "--test" in args:
        return grader_target(scenario["grader_target"], args[args.index("--test") + 1])
    return filtered_run(scenario["filter"])


if __name__ == "__main__":
    raise SystemExit(main())
