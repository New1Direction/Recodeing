#!/usr/bin/env python3
"""A name that a release gave people or other programs is not dropped by accident.

    scripts/released_names.py                 name every released name that is gone, and exit 1
    scripts/released_names.py --update v1.31.0  after that release: add its names to the list

docs/released-names.json holds the names of the last release: commands, flags, settings, tools,
environment variables, formats and the rest of KINDS. Each has to be in docs/features.json still,
which `scripts/feature_map.py` and a Rust test hold against the source. The kinds that those two do
not check are looked up in the source here. A name that goes away on purpose, or a format that gets a new
version, is written under `retired` with what to use instead.

The same holds for the features themselves. A feature that is newer than the list and not `core` has to
say its `limits` in docs/features.json and name a test.

# Limits

- It compares names, not what they do.
- Members of a protocol are compared for Solo only. The parameters of its methods are not.
- The dashboard's own HTTP routes are left out: its page is always from the same build.
- A name that the source does not spell out is not seen, unless SPELLED says what to look for.
- A short name, such as the mode `off`, is found in any text, so for those only the map protects.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIST = "docs/released-names.json"
MAP = "docs/features.json"
# Held against the source by scripts/feature_map.py or by crates/recode/src/feature_map_tests.rs.
CHECKED = ("features", "commands", "flags", "settings", "model_tools", "providers", "terminal_slash_commands", "http_routes_phone_bridge")
# Looked up in the source here.
IN_SOURCE = (
    "acp_methods", "booth_modes", "booth_networks", "env_installers_and_packaging", "env_runtime_core",
    "environment_variables", "gate_modes", "github_action_inputs", "hook_events", "line_input_types",
    "line_output_types", "line_result_subtypes", "line_system_subtypes", "provider_aliases", "riffs", "solo_env",
    "solo_events", "solo_flags", "solo_settings", "vscode_commands", "wire_and_file_formats",
)  # fmt: skip
KINDS = CHECKED + IN_SOURCE
# The methods, events and receipt members of recode-solo@v1. solo/tests/spec.py reads them from the specification, and
# Solo's end-to-end tests hold the program to it. `recode-line@v1` has golden files instead.
SOLO = "solo_members"
SOLO_SPEC = "spec/recode-solo-v1.md"
# Names that a library writes; the source has only its name for them.
SPELLED = {"session/update": "SessionUpdate"}
MIN_REASON = 15


def names(features: list[dict]) -> dict[str, list[str]]:
    """The names of each kind that the features claim."""
    found: dict[str, set[str]] = {kind: set() for kind in KINDS}
    for feature in features:
        found["features"].add(feature["id"])
        for kind in KINDS[1:]:
            found[kind].update(feature["claims"].get(kind, []))
    return {kind: sorted(all_names) for kind, all_names in found.items()}


def source(root: Path, revision: str | None = None) -> str:
    """All the program text, without tests: a name that only a test uses is gone."""
    tree = [revision] if revision else []
    command = ["git", "-C", str(root), "grep", "-hI", "-e", "", *tree, "--", ".", ":!docs", ":!*test*", ":!CHANGELOG.md", ":!*.md"]
    return subprocess.run(command, check=True, capture_output=True, text=True, errors="replace").stdout


def solo_specification(revision: str | None = None) -> str:
    if revision is None:
        return (ROOT / SOLO_SPEC).read_text()
    command = ["git", "-C", str(ROOT), "show", f"{revision}:{SOLO_SPEC}"]
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def solo_members(specification: str) -> list[str]:
    sys.path.insert(0, str(ROOT / "solo/tests"))
    try:
        import spec
    finally:
        sys.path.pop(0)
    return spec.promised(specification)


def gone(kind: str, name: str, now: dict[str, list[str]], text: str) -> bool:
    if kind in CHECKED or kind == SOLO or name not in now[kind]:
        return name not in now[kind]
    # `recode_core::names::env_name("TAKE_ID")` makes RECODE_TAKE_ID.
    spellings = (name, f'env_name("{name.removeprefix("RECODE_")}")', SPELLED.get(name, name))
    return not any(spelling in text for spelling in spellings)


def new_feature_problems(released: list[str], features: list[dict]) -> list[str]:
    """What a feature that no release had yet does not say about itself."""
    problems = []
    for feature in features:
        if feature["id"] in released or feature["tier"] == "core":
            continue
        if len(feature.get("limits", "")) < MIN_REASON:
            problems.append(f"features: {feature['id']} is new and {feature['tier']}: say what it cannot do under `limits`")
        if not feature["tests"]:
            problems.append(f"features: {feature['id']} is new and {feature['tier']}: name a test")
    return problems


def check(released: dict, features: list[dict], text: str, solo: list[str]) -> list[str]:
    now, retired = {**names(features), SOLO: solo}, released["retired"]
    problems = new_feature_problems(released["names"].get("features", []), features)
    for kind, known in released["names"].items():
        for name in known:
            is_gone, reason = gone(kind, name, now, text), retired.get(name)
            if is_gone and reason is None:
                problems.append(f"{kind}: {name} was in {released['release']} and is gone; keep it, or say under `retired` what to use instead")
            if not is_gone and reason is not None:
                problems.append(f"{kind}: {name} is listed as retired and still there")
    known = {name for all_names in released["names"].values() for name in all_names}
    problems += [f"retired: {name} was never released" for name in retired if name not in known]
    problems += [f"retired: {name} needs a reason that says what to use instead" for name, why in retired.items() if len(why) < MIN_REASON]
    return problems


def updated(release: str, features: list[dict], text: str, solo: list[str]) -> dict:
    """The list after `release`. What the map claims and the released source does not have is left out."""
    now = {**names(features), SOLO: solo}
    return {
        "format": "recode-released-names@v1",
        "release": release,
        "names": {kind: [name for name in all_names if not gone(kind, name, now, text)] for kind, all_names in now.items()},
        "retired": {},
    }


def main(argv: list[str]) -> int:
    if argv[:1] == ["--update"] and len(argv) == 2:
        show = subprocess.run(["git", "-C", str(ROOT), "show", f"{argv[1]}:{MAP}"], capture_output=True, text=True)
        if show.returncode != 0:
            # With the map of a later version, names would count as released that no release had.
            print(f"released_names: {argv[1]} is not here or has no {MAP}, so its names have to be added by hand", file=sys.stderr)
            return 1
        new = updated(argv[1], json.loads(show.stdout)["features"], source(ROOT, argv[1]), solo_members(solo_specification(argv[1])))
        (ROOT / LIST).write_text(json.dumps(new, indent=1, ensure_ascii=False) + "\n")
        return 0
    if argv:
        print(__doc__, file=sys.stderr)
        return 2
    released = json.loads((ROOT / LIST).read_text())
    problems = check(released, json.loads((ROOT / MAP).read_text())["features"], source(ROOT), solo_members(solo_specification()))
    for problem in problems:
        print(f"released_names: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
