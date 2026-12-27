"""Stable code does not begin to use an experimental part, and the check that says so sees every way to write a path."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import experimental_uses as checked  # noqa: E402


def used(code: str, inside: str = "routes.rs") -> list[str]:
    """What `code`, in a stable file of the crate `x`, uses of the experimental `race`, `jam::http` and `recode-core`'s `race`."""
    with tempfile.TemporaryDirectory() as top:
        root = Path(top)
        files = {"crates/x/src/race.rs": "", "crates/x/src/race/lane.rs": "use crate::race;", "crates/x/src/jam/http.rs": "",
                 "crates/recode-core/src/race.rs": "", f"crates/x/src/{inside}": code}
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        (root / "docs").mkdir()
        labs = ["crates/x/src/race.rs", "crates/x/src/jam/http.rs", "crates/recode-core/src/race.rs", f"crates/x/src/{inside}"]
        features = [{"tier": "experimental", "files": labs}, {"tier": "core", "files": [f"crates/x/src/{inside}"]}]
        (root / "docs/features.json").write_text(json.dumps({"features": features}))
        return [f"{module}:{line}" for (_, module), line in checked.uses(root).items()]


class Uses(unittest.TestCase):
    def test_the_source_has_only_the_uses_that_are_known(self) -> None:
        self.assertEqual(checked.problems(checked.uses(checked.ROOT), checked.baseline(checked.ROOT)), [])

    def test_a_path_is_seen_however_it_is_written(self) -> None:
        for code in ("use crate::race;", "use crate::{a, b::{c, d}, race::Lane};", "use crate::race as r;",
                     "fn f() { crate::race::go(); }", "mod race;\nfn f() { race::go(); }", "use super::race::Lane;"):
            with self.subTest(code):
                self.assertEqual([use.split(":")[0] for use in used(code)], ["x/race"])

    def test_a_module_in_a_folder_and_one_of_another_crate_are_told_apart(self) -> None:
        self.assertEqual(used("use recode_core::race::Verdict;"), ["recode-core/race:1"])
        self.assertEqual(used("use crate::jam::http;"), ["x/jam::http:1"])
        self.assertEqual(used("use super::http::Reply;", "jam/links.rs"), ["x/jam::http:1"])
        self.assertEqual(used("use axum::http::StatusCode;\nuse std::race::Condition;"), [])

    def test_texts_comments_and_tests_are_no_use(self) -> None:
        self.assertEqual(used('// crate::race::go\nconst A: &str = "crate::race::go";\n#[cfg(test)]\nmod tests {\n use crate::race;\n}'), [])

    def test_what_only_the_labs_build_has_is_no_use(self) -> None:
        gated = '#[cfg(feature = "labs")]\npub use crate::race::{Lane, Run};\nuse crate::jam::http;'
        self.assertEqual(used(gated), ["x/jam::http:3"])

    def test_a_new_use_and_one_that_is_gone_are_named(self) -> None:
        new, gone = checked.problems({("a.rs", "x/race"): 7}, {("b.rs", "x/race")})
        self.assertIn("`a.rs:7` uses the experimental `x/race`", new)
        self.assertIn("`b.rs` no longer uses `x/race`", gone)


if __name__ == "__main__":
    unittest.main()
