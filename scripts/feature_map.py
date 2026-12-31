#!/usr/bin/env python3
"""Check docs/features.json, the list of everything Recodeing does, against the source.

    scripts/feature_map.py            say what is out of step, and exit 1 when anything is
    scripts/feature_map.py --summary  count the features by tier and by the part that holds them

Each feature has a tier (`core`, `optional` or `experimental`) and a `part`: what has to be built or
run to have it. `always` is in every build of `recode`; `acp`, `dashboard`, `cloud`, `labs`, `riff-tools` and `vm-room` are
the parts a build can leave out (crates/recode/src/optional.rs); `solo`, `orbd`, `mac-app`, `browser-os` and `repo`
are programs and files of their own.

This reads the names people and other programs use out of the source (slash commands, model tools,
providers, settings, HTTP routes, labs switches, crates) and fails when one belongs to no feature, or
when a feature claims one that is gone. Commands and flags of `recode` are checked the same way by a
Rust test that asks the program's own parser (crates/recode/src/feature_map_tests.rs).

What a feature names as its test has to hold tests: a file or folder of tests by its name, a Rust file with
tests in it, or a `scripts/check*.sh`. Whether they test this feature is not checked.

Every Rust file in crates/ belongs to a feature: to one that names it, or that names the module it is in.
Without that nobody could tell whether the file is experimental (scripts/experimental_uses.py).

Limits: it reads source text, so a name built at run time is not seen. The other lists under `claims`
(environment variables, key bindings, file formats and more) were read once and are not checked here.
Whether a tier is right is a judgement; only the part is checked.
"""

from __future__ import annotations

import json
import re
import sys
import tomllib
from collections import Counter
from collections.abc import Callable
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAP = "docs/features.json"
TIERS = ("core", "optional", "experimental")
OPTIONAL_PARTS = ("acp", "dashboard", "cloud", "labs", "riff-tools", "vm-room")
PARTS = ("always", *OPTIONAL_PARTS, "solo", "orbd", "mac-app", "browser-os", "repo")
REQUIRED = ("id", "name", "group", "tier", "part", "surfaces", "default_state", "files", "tests",
            "depends_on", "in_solo", "duplicated_in", "maintenance", "claims")

_TEST_MODULE = re.compile(
    r"^#\[cfg\(test\)\]\s*\n(?:#\[[^\n]*\]\s*\n)*(?:pub(?:\(\w+\))? )?mod \w+ *\{", re.M)
# Where the parts are switched on, and how a module of one is declared.
SWITCHES = ("crates/recode/src/optional.rs", "crates/recode-agent/src/riff_tools.rs",
            *(f"crates/recode-{crate}/src/lib.rs" for crate in ("core", "store", "gate", "press", "tools")),
            *(f"crates/recode-server/src/{name}.rs"
              for name in ("lib", "labs", "bots_cloud_api", "chat_visuals_assets", "jam/mod")))
_MODULE = re.compile(r'^(?:#\[path = "([\w/]+\.rs)"\]\n)?(?:pub(?:\([\w ]+\))? )?mod (\w+);', re.M)
_SWITCHED = re.compile(r'#\[cfg\(feature = "([\w-]+)"\)\]\n(?:#\[path = "([\w/]+\.rs)"\]\n)?'
                       r'(?:pub(?:\(\w+\))? )?mod (\w+);')
_TEST_NAME = re.compile(r"(^|[/_.-])tests?([/_.-]|$)|(^|/)scripts/check[\w-]*\.sh$")
_RUST_TEST = re.compile(r"#\[(?:\w+::)?test\b|#\[cfg\((?:all\()?test\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*mod \w+")
_ROUTE = re.compile(r"\.route\(\s*\"([^\"]+)\"\s*,")
_METHOD = re.compile(r"\b(get|post|put|patch|delete|any|head|options)\(")
_STRUCT = re.compile(r"^pub struct (\w+) \{\n(.*?)^\}", re.M | re.S)
_FIELD = re.compile(r"^    pub (?:r#)?(\w+): (.+),$", re.M)


def read(root: Path, path: str) -> str:
    return (root / path).read_text(encoding="utf-8")


def without_tests(source: str) -> str:
    """`source` up to its test module."""
    found = _TEST_MODULE.search(source)
    return source[: found.start()] if found else source


def section(source: str, start: str, end: str) -> str:
    """From `start` to the first `end` after it. A table that moved is an error, not an empty list."""
    begin = source.index(start)
    return source[begin : source.index(end, begin)]


def rust_sources(root: Path, folder: str) -> list[Path]:
    paths = sorted((root / folder).rglob("*.rs"))
    return [path for path in paths if not re.search(r"(^|_)tests?\.rs$|/tests/", path.relative_to(root).as_posix())]


def call_body(source: str, start: int) -> str:
    """The text of a call from just after its opening parenthesis to the matching one."""
    depth, at, in_string = 1, start, False
    while depth:
        char = source[at]
        if in_string:
            at += char == "\\"
            in_string = char != '"'
        else:
            in_string = char == '"'
            depth += (char == "(") - (char == ")")
        at += 1
    return source[start : at - 1]


def routes(source: str) -> list[str]:
    """`GET|POST /path` for each axum route in `source`."""
    found = []
    for match in _ROUTE.finditer(source):
        body = call_body(source, source.index("(", match.start()) + 1)
        methods = sorted({method.upper() for method in _METHOD.findall(body)})
        found.append(f"{'|'.join(methods)} {match.group(1)}")
    return found


def dashboard_routes(root: Path) -> list[str]:
    paths = rust_sources(root, "crates/recode-server/src")
    kept = [path for path in paths if path.name != "phone_bridge.rs"]
    return [route for path in kept for route in routes(without_tests(path.read_text("utf-8")))]


def phone_routes(root: Path) -> list[str]:
    source = without_tests(read(root, "crates/recode-server/src/phone_bridge.rs"))
    return [f"[phone-bridge] {route}" for route in routes(source)]


def settings(root: Path) -> list[str]:
    """Every setting, by walking the fields of `Settings`."""
    files = ("crates/recode-core/src/config.rs", "crates/recode-core/src/riff_config.rs")
    structs = {name: _FIELD.findall(body) for path in files
               for name, body in _STRUCT.findall(read(root, path))}
    wrappers = ((r"Option<(\w+)>", ""), (r"Vec<(\w+)>", "[]"),
                (r"BTreeMap<String, (\w+)>", ".<name>"))

    def leaves(prefix: str, kind: str) -> list[str]:
        for pattern, suffix in wrappers:
            wrapped = re.fullmatch(pattern, kind)
            if wrapped and wrapped.group(1) in structs:
                prefix, kind = prefix + suffix, wrapped.group(1)
                break
        if kind not in structs:
            return [prefix]
        dot = "." if prefix else ""
        return [leaf for name, inner in structs[kind] for leaf in leaves(prefix + dot + name, inner)]

    return leaves("", "Settings")


def model_tools(root: Path) -> list[str]:
    paths = [path for folder in ("crates/recode-agent/src", "crates/recode-tools/src")
             for path in rust_sources(root, folder)]
    declared = re.compile(r'ToolSpec::builtin\(\s*"([a-z_]+)"')
    return [name for path in paths
            for name in declared.findall(without_tests(path.read_text("utf-8")))]


def terminal_commands(root: Path) -> list[str]:
    source = read(root, "crates/recode-tui/src/model_picker.rs")
    return re.findall(r'^\s*\(?\s*"(/[a-z]+)"', section(source, "TUI_SLASH_COMMANDS:", "\n];"), re.M)


def page_commands(root: Path) -> list[str]:
    source = read(root, "crates/recode-server/ui/src/commands.ts")
    return [f"/{name}" for name in re.findall(r'^    name: "([a-z-]+)"', source, re.M)]


def providers(root: Path) -> list[str]:
    source = read(root, "crates/recode-llm/src/connect.rs")
    return re.findall(r'^\s*"([a-z-]+)"[^\n]*=> Some\(Self::\w+\)', source, re.M)


def labs_switches(root: Path) -> list[str]:
    return re.findall(r'\bkey: "([a-z_]+)"',
                      without_tests(read(root, "crates/recode-server/src/labs.rs")))


def crates(root: Path) -> list[str]:
    return sorted(path.parent.name for path in (root / "crates").glob("*/Cargo.toml"))


# What is read from the source, by its name under `claims`.
READERS: dict[str, Callable[[Path], list[str]]] = {
    "crates": crates,
    "http_routes_dashboard": dashboard_routes,
    "http_routes_phone_bridge": phone_routes,
    "labs_switches": labs_switches,
    "model_tools": model_tools,
    "providers": providers,
    "settings": settings,
    "page_slash_commands": page_commands,
    "terminal_slash_commands": terminal_commands,
}


def always_built(root: Path) -> set[str]:
    """The crates in every build of `recode`: those reached without an optional dependency."""
    reached: set[str] = set()
    waiting = ["recode"]
    while waiting:
        name = waiting.pop()
        if name in reached:
            continue
        reached.add(name)
        manifest = tomllib.loads(read(root, f"crates/{name}/Cargo.toml"))
        for dependency, how in manifest.get("dependencies", {}).items():
            optional = isinstance(how, dict) and how.get("optional", False)
            if not optional and (root / "crates" / dependency).is_dir():
                waiting.append(dependency)
    return reached


def module_file(root: Path, parent: str, path: str, module: str) -> str:
    """Where `mod module;` in the file `parent` is, relative to `root`."""
    beside = Path(parent).parent
    if path:
        return (beside / path).as_posix()
    folder = beside if Path(parent).name in ("lib.rs", "main.rs", "mod.rs") else Path(parent).with_suffix("")
    own = folder / f"{module}.rs"
    return (own if (root / own).exists() else folder / module / "mod.rs").as_posix()


def modules_under(root: Path, top: str) -> list[str]:
    """The file `top` and those of all modules that it declares, and they in turn."""
    if not (root / top).exists():
        return []
    children = [module_file(root, top, path, module) for path, module in _MODULE.findall(read(root, top))]
    return [top, *(file for child in children for file in modules_under(root, child))]


def optional_files(root: Path) -> dict[str, str]:
    """The files that only an optional part compiles, and that part. Each is switched on where its module is
    declared, in one of SWITCHES; the modules under it go with it."""
    return {file: part for switch in SWITCHES if (root / switch).exists()
            for part, path, module in _SWITCHED.findall(read(root, switch))
            for file in modules_under(root, module_file(root, switch, path, module))}


def claim_problems(features: list[dict], found: dict[str, list[str]]) -> list[str]:
    problems = []
    for kind, names in found.items():
        claimed = {name for feature in features for name in feature["claims"].get(kind, [])}
        problems += [f"{kind}: `{name}` belongs to no feature" for name in sorted(set(names) - claimed)]
        problems += [f"{kind}: `{name}` is claimed but is not in the source"
                     for name in sorted(claimed - set(names))]
    return problems


def part_problem(feature: dict, always: set[str], moved: dict[str, str]) -> str | None:
    """What is wrong with a feature's `part`, judged by where its Rust files are compiled."""
    rust = [path for path in feature["files"] if re.match(r"crates/[^/]+/src/.*\.rs$", path)]
    in_every_build = [path for path in rust if path.split("/")[1] in always and path not in moved]
    if feature["part"] == "always" and rust and not in_every_build:
        return "is `always`, but none of its Rust files are in every build"
    if feature["part"] in OPTIONAL_PARTS and rust and len(in_every_build) == len(rust):
        return f"is `{feature['part']}`, but all its Rust files are in every build"
    if feature["part"] == "labs" and not any(moved.get(path) == "labs" for path in rust):
        return "is `labs`, but none of its Rust files are only in that part"
    if feature["part"] == "dashboard" and rust and all(moved.get(path) == "labs" for path in rust):
        return "is `dashboard`, but its Rust files are only in the part `labs`"
    return None


def holds_tests(root: Path, path: str) -> bool:
    """Going by its name in the repository, or by what is in it when it is Rust. Where the checkout lies says nothing."""
    if _TEST_NAME.search(path):
        return True
    return path.endswith(".rs") and bool(_RUST_TEST.search((root / path).read_text(encoding="utf-8")))


def feature_problems(root: Path, features: list[dict]) -> list[str]:
    ids = Counter(feature.get("id") for feature in features)
    problems = [f"`{name}` is listed {count} times" for name, count in ids.items() if count > 1]
    always, moved = always_built(root), optional_files(root)
    for feature in features:
        lacks = [key for key in REQUIRED if key not in feature]
        if lacks:
            problems.append(f"`{feature.get('id')}` has no {', '.join(lacks)}")
            continue
        said = [f"has the unknown {key} `{feature[key]}`"
                for key, known in (("tier", TIERS), ("part", PARTS)) if feature[key] not in known]
        said += [] if feature["files"] else ["names no file"]
        said += [] if feature["tests"] else ["names no test"]
        paths = feature["files"] + feature["tests"] + feature["duplicated_in"]
        said += [f"names `{path}`, which is gone" for path in paths if not (root / path).exists()]
        said += [f"names `{path}` as a test, which holds none" for path in feature["tests"]
                 if (root / path).exists() and not holds_tests(root, path)]
        said += [f"depends on `{name}`, which is not a feature"
                 for name in feature["depends_on"] if name not in ids]
        wrong = part_problem(feature, always, moved)
        said += [wrong] if wrong else []
        problems += [f"`{feature['id']}` {what}" for what in said]
    return problems


def files_of_no_feature(root: Path, features: list[dict]) -> list[str]:
    """The Rust files in crates/ that no feature names, nor any module that they are in."""
    named = {path for feature in features for path in feature["files"]}

    def has_owner(path: Path) -> bool:
        # `crates/x/src/a/b.rs` is in the module `a`, whose file is `a.rs` or `a/mod.rs`.
        above = path.parents[: len(path.parts) - 4 + 1]
        return any(name.as_posix() in named for name in
                   (path, *(folder.with_suffix(".rs") for folder in above), *(folder / "mod.rs" for folder in above)))

    paths = [path.relative_to(root) for path in rust_sources(root, "crates")]
    paths = [path for path in paths if "/src/" in path.as_posix()]
    return [f"`{path.as_posix()}` belongs to no feature" for path in paths
            if not re.search(r"_tests/|/tests\.rs$", path.as_posix()) and not has_owner(path)]


def core_depends_on_experiments(features: list[dict]) -> list[str]:
    tiers = {feature["id"]: feature["tier"] for feature in features}
    return [f"`{feature['id']}` is core but depends on `{name}`, which is experimental"
            for feature in features if feature["tier"] == "core"
            for name in feature["depends_on"] if tiers.get(name) == "experimental"]


def check(root: Path) -> list[str]:
    features = json.loads(read(root, MAP))["features"]
    problems = feature_problems(root, features)
    if problems:
        return problems
    found = {kind: reader(root) for kind, reader in READERS.items()}
    empty = [f"{kind}: nothing was found in the source, so its reader is out of date"
             for kind, names in found.items() if not names]
    return (empty + claim_problems(features, found) + core_depends_on_experiments(features)
            + files_of_no_feature(root, features))


def summary(root: Path) -> str:
    features = json.loads(read(root, MAP))["features"]
    count = Counter((feature["part"], feature["tier"]) for feature in features)
    rows = [f"{'part':<12}" + "".join(f"{tier:>14}" for tier in TIERS)]
    rows += [f"{part:<12}" + "".join(f"{count[part, tier]:>14}" for tier in TIERS) for part in PARTS]
    return "\n".join([*rows, f"{len(features)} features"])


def main() -> int:
    if "--summary" in sys.argv[1:]:
        print(summary(ROOT))
        return 0
    problems = check(ROOT)
    for problem in problems:
        print(f"feature_map: {problem}", file=sys.stderr)
    if problems:
        print(f"feature_map: fix {MAP}. Every feature needs an entry there.", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
