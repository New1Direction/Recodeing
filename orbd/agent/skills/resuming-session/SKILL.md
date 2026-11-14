---
name: resuming-session
description: Reconstructs recorded progress and resumes pending work. Use for session-pickup and handoffs.
license: MIT
---
# Session pickup

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

1. Read the ImOrb handoff context and prior thread with read_thread; use get_decision_history and find_related_changes to locate decisions. Do not read unrelated workspaces or private transcripts.
2. Reconstruct branch, worktree diff, completed work, open tasks, and evidence. Keep verified records distinct from unverified self-reports.
3. Compare completed versus pending work. Name the resume point without blindly redoing a finished investigation or overwriting others' edits.
4. Load the matching remaining-work playbook using load_skill. This pickup procedure ends once that route is chosen.
5. Check inherited claims against the original goal and real artifact where evidence is missing or invalidated. Do not equate a prior final message with independent proof.

Reply with the prior stopping point, inherited evidence, resume point, and outcome or blocker.
