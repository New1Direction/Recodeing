---
name: pausing-safely
description: Leaves a durable, resumable checkpoint. Use only for explicit pause-safely or stop requests.
license: MIT
---
# Pause safely

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

Use only on an explicit pause request. "Keep going" is not permission to pause.
1. Stop at a safe atomic boundary. Finish the current step or explain exactly what is incomplete; start no new work.
2. Preserve edits on disk and report their state. Commit only if authorized. Never reset others' work, push, publish, or open a PR merely to pause.
3. Write a workspace-local resume note with intent, progress, verified evidence versus hypotheses, current branch/diff, key paths, unfinished steps, and first resume action. Link the recorded ImOrb thread instead of copying its entire trail.
4. Clean up only disposable processes or resources created by this task; retain proof artifacts. Request the operator's ImOrb pause action rather than claiming a model message changed supervisor state.

Reply with the checkpoint path, what is durable versus uncertain, whether the tree is runnable, and the first resume action. A checkpoint is not task completion.
