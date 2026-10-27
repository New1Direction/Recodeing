# Durable execution

## Sub-features

Supervisor restart, exactly-once tool completion, fenced tasks, paused ambiguous
commands, operator resolution, contiguous durable event history.

## How to get to it (user POV)

Start a task, watch progress, and use `orbd host agent pause/resume` when an
interrupted command has an uncertain outcome. Resume requires an explicit resolution
for an ambiguous tool call; a model's pause message does not change supervisor state.

## Driving it with the Rust integration harness

Run `cargo test --test agent agent_acceptance_survives_supervisor_kill -- --nocapture`.
Expected: the task reaches Completed after host and orb supervisor kills, each tool
executes once, usage matches provider records, and independent verification passes.
The full suite also covers ambiguous commands and operator-mediated recovery.

## Persistent goals

Use `orbd host goal create/start/show/pause/cancel` for an operator-approved plan
above individual runs. The goal pause stops future admissions, not the already
admitted child's authority. A blocked child needs explicit operator resolution.

Run `cargo test --test platform goals_` without Docker for immutable-plan,
allocation/dependency validation and durable controls. Run
`cargo test --test agent persistent_goal_coordinates_isolated_agents_and_survives_crash -- --nocapture`
with Docker for the complete two-orb journey. Expected: an unchanged read-only
researcher, a builder patch, fresh checks/negative control, one verified dependency
message, and a Completed goal after actual SIGKILLs at admission and before/after
completion. Missing evidence blocks without replay; later tampering changes current
integrity status; child pause, cancellation and goal expiry do not dispatch extra
work. Receipts and bundles export to `target/goal-evidence/goal-clamp/`.

This does not cover a second physical machine, live-provider planning/recovery,
automatic patch integration or physical host loss. See `docs/goals.md`.

## Gotchas

Requires Docker. These tests deliberately kill only their own processes. Never kill
by a broad command pattern or assume a process belongs to a test without checking
its ORBD_HOME. Actual provider billing and provider outage recovery are not covered
by the scripted-model journey.
