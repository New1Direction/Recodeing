---
name: catch-up
description: Recover verified current project truth from git state, CI runs, open PRs, and test outputs—grouped by outcome rather than tool chronology.
---

# Catch Up

Use when resuming an interrupted task, switching repos/branches, or onboarding mid-stream.

## Procedure

1. Gather durable facts first: `git status -sb`, `git log -n 8 --oneline`, recent test/CI results, and any active worktree or Swarm state.
2. Never present unverified plans or memory as completed facts.
3. Present one concise screen:
   - **Where we are:** 2–3 sentences on exact commit/branch/install state.
   - **What changed:** grouped by user-visible capability.
   - **What's verified:** exact commands/checks run and observed counts.
   - **What's blocked or uncertain:** concrete blockers or failing checks.
   - **Next move:** the single highest-leverage action.
