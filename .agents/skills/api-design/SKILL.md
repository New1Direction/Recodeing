---
name: api-design
description: Design or change public APIs, CLI flags, HTTP endpoints, or module boundaries from the caller side across Domain, Ergonomics, Boundaries, Failure Semantics, Composition, and Evolution.
---

# API Design

Activate before adding or altering public Rust traits/structs, HTTP routes, CLI flags, or Swarm tool contracts.

## Procedure

1. **Write real call sites first:** cover the common call, one advanced call, and one failure/cancellation call.
2. **Audit the six lenses:**
   - **Domain:** do types and enums enforce valid states instead of stringly-typed flags?
   - **Ergonomics:** is the 90% path one short call while power-user overrides stay explicit?
   - **Boundaries:** who owns mutation, validates untrusted input, and enforces gate/booth policy?
   - **Failure semantics:** what happens on timeout, cancellation, duplicate calls, or partial success? Never return a misleading `ok: true` for unverified effects.
   - **Composition:** can callers combine modules without leaking private state?
   - **Evolution:** can implementations swap cleanly without breaking existing clients?
3. **Verify the vertical slice** with black-box contract tests rather than private internals.
