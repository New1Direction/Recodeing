"""Every address that the pages and the Mac app ask at is one the dashboard answers."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import page_calls  # noqa: E402

ROUTES = {"/api/orbs": {"GET"}, "/api/orbs/{id}": {"DELETE"}, "/api/files/{*path}": {"GET"}}


def problems(name: str, text: str, in_page: set[str] = frozenset()) -> list[str]:
    return page_calls.unanswered(page_calls.calls_in(name, text), ROUTES, in_page)


class PageCallsTest(unittest.TestCase):
    def test_every_request_in_the_repository_has_an_answer(self) -> None:
        count, found = page_calls.check(page_calls.ROOT)
        self.assertEqual(found, [])
        self.assertGreater(count, 300, "the pages were not read")

    def test_an_address_that_is_not_there_is_found(self) -> None:
        self.assertIn("no such address", problems("a.js", 'await api("GET", "/api/orb");')[0])
        self.assertIn("a.js:2", problems("a.js", '\nimg.src = `/api/shot?path=${p}`;')[0])

    def test_a_method_that_is_not_taken_is_found(self) -> None:
        self.assertIn("takes only GET", problems("a.js", 'api("POST", "/api/orbs", task)')[0])
        self.assertIn("takes only GET", problems("a.js", 'fetch("/api/orbs", { method: "POST" })')[0])
        swift = 'URL(string: origin + "/api/orbs")\nreq.httpMethod = "POST"'
        self.assertIn("takes only GET", problems("A.swift", swift)[0])

    def test_requests_with_an_answer_pass(self) -> None:
        for text in (
            'api("GET", "/api/orbs?all=1")',
            'fetch("/api/orbs")',
            'api("DELETE", `/api/orbs/${encodeURIComponent(id)}`)',
            "fetch(`/api/files/${folder}/${name}`)",
        ):
            with self.subTest(text=text):
                self.assertEqual(problems("a.js", text), [])

    def test_what_is_no_request_or_not_readable_is_left_out(self) -> None:
        for text in ('{ placeholder: "/api/health" }', 'fetch("/api/orb/" + id)', 'if (pathname === "/api/x") {}'):
            with self.subTest(text=text):
                self.assertEqual(problems("a.js", text), [])

    def test_an_address_the_page_answers_itself_passes(self) -> None:
        self.assertEqual(problems("a.ts", 'fetch("/api/disk")', {"/api/disk"}), [])
        # That says nothing about the dashboard, or about the Mac app.
        self.assertIn("takes only GET", problems("a.js", 'api("POST", "/api/orbs")', {"/api/orbs"})[0])
        self.assertIn("no such address", problems("A.swift", 'URL(string: origin + "/api/disk")', {"/api/disk"})[0])


if __name__ == "__main__":
    unittest.main()
