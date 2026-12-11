"""A failed Node grader reports Node's error, not the first line of its stack.

Run with: python3 -B -m unittest discover -s eval -p 'test_*.py'
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval.tasks import node_error_detail  # noqa: E402

ASSERTION = """node:internal/modules/run_main:123
    triggerUncaughtException(
    ^

AssertionError [ERR_ASSERTION]: Expected values to be strictly deep-equal:
+ actual - expected

  [
+   {
+     handle: 'alpha',
    at file:///tmp/node/[eval1]:4:8
    at ModuleJob.run (node:internal/modules/esm/module_job:271:25) {
  code: 'ERR_ASSERTION'
}

Node.js v22.22.3"""

MISSING_MODULE = """node:internal/modules/esm/resolve:275
    throw new ERR_MODULE_NOT_FOUND(
          ^

Error [ERR_MODULE_NOT_FOUND]: Cannot find module '/tmp/node/tools/lint.mjs' imported from /tmp/node/[eval1]
    at finalizeResolution (node:internal/modules/esm/resolve:275:11) {
  code: 'ERR_MODULE_NOT_FOUND'
}

Node.js v22.22.3"""


class NodeErrorDetailTest(unittest.TestCase):
    def test_an_assertion_shows_its_message_and_diff_not_the_stack(self) -> None:
        detail = node_error_detail(ASSERTION)
        self.assertTrue(detail.startswith("AssertionError [ERR_ASSERTION]: Expected values to be strictly deep-equal:"))
        self.assertIn("handle: 'alpha'", detail)
        self.assertNotIn("run_main", detail)
        self.assertNotIn(" at ", detail)

    def test_a_missing_module_names_the_module(self) -> None:
        detail = node_error_detail(MISSING_MODULE)
        self.assertEqual(detail, "Error [ERR_MODULE_NOT_FOUND]: Cannot find module '/tmp/node/tools/lint.mjs' imported from /tmp/node/[eval1]")

    def test_the_detail_stays_short(self) -> None:
        long_diff = ASSERTION.replace("+     handle: 'alpha',", "\n".join(f"+ line {i}" for i in range(200)))
        self.assertLessEqual(len(node_error_detail(long_diff)), 300)

    def test_text_with_no_error_line_is_kept_rather_than_dropped(self) -> None:
        self.assertEqual(node_error_detail("exit 3"), "exit 3")


if __name__ == "__main__":
    unittest.main()
