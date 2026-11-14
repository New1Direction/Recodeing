---
name: maintaining-verification-skill
description: Audits a generated verify skill and every mapped feature. Use for maintain-verification-skill and verification-map drift.
license: MIT
---
# Maintain verification skill

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

1. Locate the requested project verify skill and its feature map. If several are ambiguous, ask which; if none exists, use creating-verification-skill.
2. Reconcile the README index with actual feature files: missing, duplicate, dead, or unindexed entries. Read each feature against source and recent user-facing changes. Produce one grounded live-verification recipe per feature.
3. Drive every mapped feature through the skill's own harness. One serially driven healthy instance for a service; an isolated session per short-lived CLI journey. Doctor before driving and after surprising behavior. Reset wedged state rather than trusting process liveness.
4. Preserve evidence across every cleanup. Tear down failed-iteration residue and only instances this run owns. Nothing started by a drive should outlive its usefulness.
5. Separate documentation drift, harness gaps, and actual product regressions. In an authorized maintenance task edit only the verify skill directory; re-drive every harness correction. Never change product code or weaken the map to hide failures. Otherwise propose corrections for human review.
6. Report clean (all features covered), changed (proven corrections), or blocked (precise missing prerequisite and attempted route). Include per-feature source/live coverage. No automatic PR or push; ImOrb approval rules apply.
