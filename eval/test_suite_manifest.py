"""The frozen eval suite matches eval/suite_manifest.sha256.

Run: python3 -I -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import hashlib
import unittest
from pathlib import Path

ROOT_DIR = Path(__file__).resolve().parent.parent
MANIFEST = ROOT_DIR / "eval" / "suite_manifest.sha256"


def manifest_entries() -> list[tuple[str, str]]:
    entries = []
    for line in MANIFEST.read_text(encoding="utf-8").splitlines():
        if line.strip():
            digest, rel_path = line.split(maxsplit=1)
            entries.append((digest, rel_path.strip()))
    return entries


class SuiteManifestTests(unittest.TestCase):
    def test_every_listed_file_matches_its_hash(self) -> None:
        entries = manifest_entries()
        self.assertTrue(entries, "suite manifest is empty")
        for digest, rel_path in entries:
            with self.subTest(path=rel_path):
                actual = hashlib.sha256((ROOT_DIR / rel_path).read_bytes()).hexdigest()
                self.assertEqual(actual, digest, f"{rel_path} changed; a runner-only fix must update the manifest")


if __name__ == "__main__":
    unittest.main()
