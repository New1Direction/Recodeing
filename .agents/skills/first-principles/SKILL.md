---
name: first-principles
description: Challenge apparent limits of tools, APIs, or defaults before building workarounds; isolate hard constraints, inspect mechanisms, and run a cheap discriminating experiment.
---

# First Principles

Use when an apparent tool limit, subtle bug, or costly architectural assumption blocks progress.

## Procedure

1. **State the real outcome** without naming a fixed implementation.
2. **Separate hard constraints from habits** — distinguish OS/protocol/contract rules from arbitrary defaults or inherited abstractions.
3. **Inspect the real mechanism** — read the exact code, protocol payload, or trace rather than guessing from docs.
4. **Design the minimal solution** from necessary primitives and compare against one credible alternative.
5. **Run the cheapest discriminating test** (targeted unit test, benchmark, or micro-probe) to settle uncertainty with observed evidence.

## Output Contract

- **Goal & Observed Mechanism:** what the code/protocol actually does today (`file:line`).
- **Hard Constraints vs Assumptions:** what cannot change vs what we can drop.
- **Experiment & Evidence:** exact command run and measured outcome.
- **Minimal Next Move:** smallest reversible change.
