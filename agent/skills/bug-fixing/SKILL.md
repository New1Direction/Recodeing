---
name: bug-fixing
description: Reproduces and fixes reported bugs. Use for bug-fix tasks and regressions.
license: MIT
---
# Bug fix

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

Own the task in ImOrb: plan, implement, review, verify. Do not delegate ownership.
1. Read the affected code and recorded history with find_related_changes and read_thread.
2. Reproduce on the user's matching surface using the project's verify skill and feature map. Record the failing output. An inconclusive or wrong-surface repro is not a pass.
3. Form competing hypotheses; instrument or bisect to eliminate them. Confirm the mechanism with runtime evidence, not merely source plausibility.
4. Add a regression test that fails without the fix. Implement the smallest correction justified by evidence. Revert speculative changes whose hypotheses were refuted.
5. Repeat the same repro and declared project checks. Confirm observable results, not just absence of exceptions. Ask whether tests would still pass with imported functions returning undefined.
6. Submit for ImOrb's independent sandbox verification and cross-model interrogate review. Human approval still governs external effects; do not push or open a PR without authorization.

Reply with the failure, confirmed cause, correction, and failing-then-passing evidence. Propose shared learning through propose_improvement rather than silently changing project rules.
