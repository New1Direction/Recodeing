---
name: refactoring
description: Changes code structure while preserving behavior. Use for refactoring tasks.
license: MIT
---
# Refactoring

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

1. Read the subsystem and pin its behavior with existing tests, characterization outputs, or an equivalence harness before moving structure. Compilation alone is not a behavior pin.
2. Name the target shape and the reader-load reduction. Keep boring local code when abstraction would add indirection.
3. Subtract dead code and redundant wrappers before adding structure. Move in small behavior-preserving steps, keeping the pin green.
4. Migrate all callers and delete the old interface in the same change. Check strings, docs, and back-references, not just typed usages.
5. Compare old and new observable outputs on the actual artifact. Run the project verify skill and feature map; inconclusive equivalence is not success.
6. Keep newly discovered bugs or features separate from the structural change. Use ImOrb's independent checks and different-model review; do not automatically ship externally.

Reply with the structural change, preserved contract, equivalence evidence, and reduced complexity. Do not claim new behavior as a refactor.
