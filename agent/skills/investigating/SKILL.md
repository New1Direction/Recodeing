---
name: investigating
description: Produces cited explanations and recommendations without edits. Use for investigation tasks.
license: MIT
---
# Investigation

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

This procedure is read-only. Do not edit code, run writes, or open a PR.
1. Identify the question and inspect the direct source of truth: code, runtime evidence, or records. Use find_related_changes and get_decision_history for motivation; do not invent history.
2. Challenge the premise and actively seek contradictory evidence. Distinguish observations, hypotheses, and unverified inherited claims.
3. Explain the overview, key concepts, mechanism, code locations, and gotchas with citations. For a choice, give alternatives and actual tradeoffs plus a recommendation.
4. State uncertainty and the missing evidence explicitly. If implementation is needed, hand back the finding and route to bug-fixing or feature-building only when authorized.

Reply with the answer and evidence, not a code change or a verification success claim.
