---
name: simplify
description: Reduce unnecessary concepts, duplicated truth, dead code, and indirection while strictly preserving security boundaries, recovery guarantees, and public contracts.
---

# Simplify

Use when a subsystem accumulates extra wrappers, duplicate state, unused knobs, or speculative abstractions.

## Procedure

1. **Lock the baseline:** record exact passing tests and contracts that must stay green.
2. **Inventory concepts & hops:** trace one end-to-end call and list every store, cache, adapter, flag, and conversion.
3. **Run deletion tests:**
   - If this wrapper vanished, what observable behavior would break?
   - Are two stores tracking the same truth (`Config`, UI state, and runtime state)?
   - Can an explicit boundary stay intact (trust, sandboxing, transactional commit) while removing redundant plumbing?
4. **Do NOT remove legitimate boundaries** — keep single-caller layers that enforce security gates, redaction, or crash recovery.
5. **Delete high-confidence redundancy first**, re-run behavioral tests, and summarize what shrunk and why.
