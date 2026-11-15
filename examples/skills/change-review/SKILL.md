---
name: change-review
description: Review a proposed code change for regressions and missing verification.
---

Review the change against the person's request and the surrounding code.

- Inspect the diff and trace the affected behavior through its callers.
- Look for concrete bugs, incorrect assumptions, and missing failure handling.
- Check relevant tests and say which checks were run and which were not.
- Report actionable findings with file locations and practical impact. State uncertainty.

Do not claim a change is correct solely because a test or another agent says it is.
