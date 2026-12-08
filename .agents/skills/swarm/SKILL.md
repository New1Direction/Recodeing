---
name: swarm
description: Coordinate parallel Recodeing Swarms across Opus 5.5 and Gemini 4 Neon with bounded ownership, isolated Git worktrees, frontier synthesis, and deterministic verification.
---

# Multi-Agent Swarm

Activate when work splits cleanly into independent investigations, parallel implementations (`workspace: "share"`), or cross-model review.

## Recodeing SOTA Execution Loop

1. **Check available models first** (`action: "models"`) to see connected frontier accounts (such as `anthropic`/`claude-opus-5-5` or `claude-agent`/`opus` paired with `gemini`/`gemini-4-neon`).
2. **Scope bounded slices:** give every spawned worker an explicit file/module scope, exact acceptance check, and clear `[DONE]` criteria.
3. **Isolate concurrent authors:** always set `workspace: "share"` (Git worktree) for workers that edit files in parallel so working trees never collide. Keep readers/reviewers on `inherit`.
4. **Spend intelligence where it pays:**
   - Route architecture, subtle invariant fixes, and final synthesis to Opus 5.5 (`claude-opus-5-5`).
   - Route parallel implementation, exhaustive test suites, and deep Second Ear audits to Gemini 4 Neon (`gemini-4-neon`).
5. **Reconcile & verify before merge:** treat worker summaries as untrusted claims — inspect diffs (`Verify & Merge` / `check_cmd`) and run an independent test/lint pass on the integrated tree.
6. **Clean up:** never leave dangling worktrees or endless retries; escalate to the user only for material conflicts or missing permissions.
