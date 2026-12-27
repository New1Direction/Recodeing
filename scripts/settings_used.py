#!/usr/bin/env python3
"""Every setting does something, or the program says that it does not.

A setting is a field of a struct in crates/recode-core/src/config.rs that `Settings` holds. It is used when
code outside of the settings loader reads it: as `group.field`, or as `.field` in a file that names the
group's type. A setting that nothing reads must be in `WITHOUT_EFFECT`
(crates/recode-ext/src/settings/trust/without_effect.rs), and one that is read must not be.

Limits: this reads text and not types. A field with a common name in a file that also names the group's type
counts as used. Settings inside a list or a map (a rule, a hook, an MCP server, a channel) are not looked at
one by one.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG = "crates/recode-core/src/config.rs"
LISTED = "crates/recode-ext/src/settings/trust/without_effect.rs"
# These load, merge, check and show settings, whatever they mean.
LOADERS = ("crates/recode-core/src/config", "crates/recode-ext/src/settings")
# Code that reads settings and that no program runs: its file, and how a use of it would look.
NOT_RUN = {
    "crates/recode-llm/src/routing.rs": re.compile(r"\brecode_llm::(?:routing::)?(?:\{[^;]*\b)?Router\b"),
}


def fields(source: str, struct: str) -> dict[str, str]:
    """The public fields of `struct` with their types, or nothing when there is no such struct."""
    body = re.search(rf"pub struct {struct} \{{\n(.*?)^\}}", source, re.S | re.M)
    return dict(re.findall(r"^    pub (?:r#)?(\w+): (.+),$", body[1], re.M)) if body else {}


def settings(source: str) -> dict[str, str]:
    """Each setting as `group.field`, or its name alone, with the type that holds it."""
    found = {}
    for group, kind in fields(source, "Settings").items():
        inner = fields(source, kind)
        found |= {f"{group}.{field}": kind for field in inner} if inner else {group: "Settings"}
    return found


def readers(root: Path) -> dict[str, str]:
    """The code that may read a setting, without tests and comments, by path."""
    code = {}
    for path in sorted((root / "crates").glob("*/src/**/*.rs")):
        name = path.relative_to(root).as_posix()
        if name.startswith(LOADERS) or re.search(r"tests?(/|\.rs$)", name):
            continue
        text = path.read_text(encoding="utf-8").split("\n#[cfg(test)]\nmod tests {")[0]
        code[name] = re.sub(r"//.*", "", text)
    return code


def split_not_run(code: dict[str, str]) -> tuple[dict[str, str], list[str]]:
    """The code that runs, and a problem for each exception that is no longer true."""
    found = []
    for name, use in NOT_RUN.items():
        users = [path for path, text in code.items() if path != name and use.search(text)]
        if users:
            found.append(f"{name}: {users[0]} uses it now. Take it out of NOT_RUN in scripts/settings_used.py")
    return {path: text for path, text in code.items() if path not in NOT_RUN}, found


def is_used(setting: str, kind: str, code: dict[str, str]) -> bool:
    group, _, field = setting.rpartition(".")
    direct = re.compile(rf"\b{group}\s*\.{field}\b" if group else rf"\bsettings\s*\.{field}\b")
    named = re.compile(rf"\b{kind}\b")
    read = re.compile(rf"\.{field}\b")
    return any(
        direct.search(text) or (group and named.search(text) and read.search(text))
        for text in code.values()
    )


def problems(root: Path = ROOT) -> list[str]:
    config = (root / CONFIG).read_text(encoding="utf-8")
    table = re.search(r"WITHOUT_EFFECT[^=]*= \[(.*?)\];", (root / LISTED).read_text(encoding="utf-8"), re.S)
    listed = re.findall(r'"([\w.]+)"', table[1]) if table else []
    known = settings(config)
    groups = {name.partition(".")[0] for name in known}
    code, found = split_not_run(readers(root))
    found += [
        f"{name}: listed as having no effect, and there is no such setting"
        for name in listed
        # A name may go further than a setting, into a map: `routing.channels.ear`.
        if name not in groups and not any(f"{name}.".startswith(f"{one}.") for one in known)
    ]
    for name, kind in known.items():
        is_listed = name in listed or name.partition(".")[0] in listed
        used = is_used(name, kind, code)
        if used and is_listed:
            found.append(f"{name}: used, and listed in {LISTED} as having no effect")
        elif not used and not is_listed:
            found.append(f"{name}: nothing reads it. Make it work, or list it in {LISTED}")
    return found


if __name__ == "__main__":
    found = problems()
    for problem in found:
        print(f"settings_used: {problem}")
    sys.exit(bool(found))
