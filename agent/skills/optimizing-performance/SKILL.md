---
name: optimizing-performance
description: Measures and improves runtime performance. Use for perf tasks and latency or throughput regressions.
license: MIT
---
# Perf

Adapted from pstack's perf-issue playbook, Lauren Tan (2026), MIT; see ../LICENSE.

1. Capture a baseline on the matching user surface through the project verify skill. Fix workload, build mode, machine, warmup, sample count, and units; retain traces.
2. Ground hypotheses in the measured trace, then inspect the source. Try in order: stop unused work; avoid repeats; do less; defer; move off the critical path; parallelize; make the operation cheaper. Stop when the target is met.
3. Implement one justified change at a time. Re-run the identical workload and correctness checks before keeping it.
4. Parse baseline and post-change artifacts. Report distributions and noise, not a cherry-picked fastest run. Inconclusive or wrong-surface measurements are not a pass.
5. Submit to ImOrb's independent checks and cross-model review. Never trade away the user's contract without explicit agreement.

Reply with baseline, post-change result, delta, methodology, artifact locations, and remaining limitations.
