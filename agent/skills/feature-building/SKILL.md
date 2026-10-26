---
name: feature-building
description: Implements new behavior with observable acceptance checks. Use for feature tasks.
license: MIT
---
# Feature

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

1. Read the affected subsystem, callers, project instructions, and verify feature map. State the user-visible contract and acceptance checks before coding.
2. Name blocking prerequisites, independent workstreams, shared mutable state, and the smallest safe decomposition. One owner is appropriate for code-coupled work; never require delegation just to create separation.
3. Choose the simplest domain shape that expresses the contract. Explain meaningful alternatives; do not add one-use layers or speculative options.
4. Implement small coherent slices with tests of observable behavior. Use asymmetric inputs where a plausible wrong implementation produces a different answer.
5. Exercise the real user surface and declared checks. Extend the verify feature map through the reviewed proposal mechanism unless the requested task explicitly includes creating or maintaining that artifact.
6. ImOrb independently re-runs checks and requests interrogate review from a different model before completion. Report disagreements and blockers, not invented success. External actions require human authorization.

Reply with what was built, consequential choices, observed verification, and open decisions.
