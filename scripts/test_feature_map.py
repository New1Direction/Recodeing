"""docs/features.json agrees with the source, and the check that says so notices when it does not."""

from __future__ import annotations

import copy
import json
import tempfile
import unittest
from pathlib import Path

import importlib.util

_SPEC = importlib.util.spec_from_file_location(
    "feature_map", Path(__file__).resolve().parent / "feature_map.py")
feature_map = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(feature_map)

ROOT = feature_map.ROOT
FEATURES = json.loads((ROOT / feature_map.MAP).read_text(encoding="utf-8"))["features"]


def feature(**changes: object) -> dict:
    """A feature that has nothing wrong with it, with `changes` made to it."""
    good = {"id": "a", "name": "A", "group": "g", "tier": "core", "part": "always",
            "surfaces": ["cli"], "default_state": "on", "files": ["crates/recode/src/main.rs"],
            "tests": ["scripts/test_feature_map.py"], "depends_on": [], "in_solo": "no", "duplicated_in": [],
            "maintenance": "low", "claims": {}}
    return good | changes


class RealMapTest(unittest.TestCase):
    def test_the_map_agrees_with_the_source(self) -> None:
        self.assertEqual(feature_map.check(ROOT), [])

    def test_dropping_any_checked_claim_is_noticed(self) -> None:
        for kind, reader in feature_map.READERS.items():
            with self.subTest(kind):
                found = {kind: reader(ROOT)}
                name = found[kind][0]
                fewer = copy.deepcopy(FEATURES)
                for entry in fewer:
                    kept = [item for item in entry["claims"].get(kind, []) if item != name]
                    entry["claims"][kind] = kept
                self.assertEqual(feature_map.claim_problems(fewer, found),
                                 [f"{kind}: `{name}` belongs to no feature"])


class CheckTest(unittest.TestCase):
    def problems(self, *features: dict) -> list[str]:
        return feature_map.feature_problems(ROOT, list(features))

    def test_a_good_feature_has_no_problems(self) -> None:
        self.assertEqual(self.problems(feature()), [])

    def test_a_claim_that_is_gone_from_the_source_is_named(self) -> None:
        stale = feature(claims={"providers": ["openai", "gone"]})
        self.assertEqual(feature_map.claim_problems([stale], {"providers": ["openai"]}),
                         ["providers: `gone` is claimed but is not in the source"])

    def test_a_source_file_belongs_to_a_feature_or_is_named(self) -> None:
        with tempfile.TemporaryDirectory() as top:
            root = Path(top)
            for name in ("lib.rs", "web.rs", "web/page.rs", "jam/mod.rs", "jam/http.rs", "loose.rs", "loose_tests.rs"):
                path = root / "crates/x/src" / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("")
            owned = feature(files=[f"crates/x/src/{name}" for name in ("lib.rs", "web.rs", "jam/mod.rs")])
            self.assertEqual(feature_map.files_of_no_feature(root, [owned]),
                             ["`crates/x/src/loose.rs` belongs to no feature"])

    def test_where_the_checkout_lies_does_not_say_where_a_file_is(self) -> None:
        with tempfile.TemporaryDirectory() as top:
            for place in ("src", "tests", "src/tests/copy"):
                root = Path(top) / place / "Recodeing"
                for name in ("src/loose.rs", "build.rs", "tests/all.rs"):
                    path = root / "crates/x" / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("")
                self.assertEqual(feature_map.files_of_no_feature(root, []),
                                 ["`crates/x/src/loose.rs` belongs to no feature"], place)

    def test_files_dependencies_tiers_and_repeats_are_checked(self) -> None:
        self.assertEqual(self.problems(feature(tests=[])), ["`a` names no test"])
        for path in ("README.md", "scripts/feature_map.py", "crates/recode-core/src/lib.rs"):
            self.assertEqual(self.problems(feature(tests=[path])), [f"`a` names `{path}` as a test, which holds none"])

    def test_where_the_checkout_lies_does_not_make_a_file_a_test(self):
        with tempfile.TemporaryDirectory() as top:
            root = Path(top) / "tests" / "Recodeing-test"
            root.mkdir(parents=True)
            (root / "lib.rs").write_text("fn one() {}\n")
            self.assertFalse(feature_map.holds_tests(root, "lib.rs"))
        # Tests beside the code they test, a folder of tests and a script that checks something.
        near = ["crates/recode-ext/src/state_file.rs", "crates/recode/tests/hostile_tasks", "scripts/check-ui.sh"]
        self.assertEqual(self.problems(feature(tests=near)), [])
        self.assertEqual(self.problems(feature(files=["no/such.rs"])),
                         ["`a` names `no/such.rs`, which is gone"])
        self.assertEqual(self.problems(feature(depends_on=["b"])),
                         ["`a` depends on `b`, which is not a feature"])
        self.assertEqual(self.problems(feature(tier="vital")), ["`a` has the unknown tier `vital`"])
        self.assertEqual(self.problems(feature(), feature()), ["`a` is listed 2 times"])
        self.assertEqual(self.problems({"id": "a", **{key: value for key, value in feature().items()
                                                      if key != "part"}}), ["`a` has no part"])

    def test_a_part_must_match_where_the_files_are_compiled(self) -> None:
        server = ["crates/recode-server/src/lib.rs"]
        self.assertEqual(self.problems(feature(files=server, part="dashboard")), [])
        self.assertEqual(self.problems(feature(files=server)),
                         ["`a` is `always`, but none of its Rust files are in every build"])
        self.assertEqual(self.problems(feature(part="dashboard")),
                         ["`a` is `dashboard`, but all its Rust files are in every build"])
        self.assertEqual(self.problems(feature(files=["crates/recode/src/cloud.rs"], part="cloud")), [])

    def test_core_may_not_depend_on_an_experiment(self) -> None:
        trial = feature(id="b", tier="experimental")
        self.assertEqual(feature_map.core_depends_on_experiments([feature(depends_on=["b"]), trial]),
                         ["`a` is core but depends on `b`, which is experimental"])
        optional = feature(tier="optional", depends_on=["b"])
        self.assertEqual(feature_map.core_depends_on_experiments([optional, trial]), [])


class ReaderTest(unittest.TestCase):
    def test_routes_are_read_across_lines_and_not_from_tests(self) -> None:
        source = '''
fn app() { Router::new()
    .route("/a", get(list).post(add))
    .route(
        "/b/{id}",
        delete(|| async { ")" }),
    ) }
#[cfg(test)]
mod tests { fn t() { Router::new().route("/c", get(x)); } }
'''
        found = feature_map.routes(feature_map.without_tests(source))
        self.assertEqual(found, ["GET|POST /a", "DELETE /b/{id}"])

    def test_a_table_that_moved_is_an_error_and_not_an_empty_list(self) -> None:
        with self.assertRaises(ValueError):
            feature_map.section("nothing here", "TUI_SLASH_COMMANDS:", "];")

    def test_optional_dependencies_are_not_in_every_build(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name, needs in (("recode", "one.workspace = true\ntwo = { workspace = true, optional = true }"),
                                ("one", ""), ("two", "")):
                (root / "crates" / name).mkdir(parents=True)
                (root / "crates" / name / "Cargo.toml").write_text(f"[dependencies]\n{needs}\n", "utf-8")
            self.assertEqual(feature_map.always_built(root), {"recode", "one"})

    def test_the_files_of_a_part_are_those_under_its_switch(self) -> None:
        found = feature_map.optional_files(ROOT)
        self.assertEqual(found["crates/recode/src/cloud.rs"], "cloud")
        for name in ("calls.rs", "calls/web.rs"):
            self.assertEqual(found[f"crates/recode-agent/src/riff_tools/{name}"], "riff-tools")
        self.assertNotIn("crates/recode-agent/src/riff_tools/missing.rs", found)
        self.assertEqual(set(found.values()), set(feature_map.OPTIONAL_PARTS))


if __name__ == "__main__":
    unittest.main()
