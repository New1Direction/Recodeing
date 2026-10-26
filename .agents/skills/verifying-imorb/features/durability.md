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

## Gotchas

Requires Docker. These tests deliberately kill only their own processes. Never kill
by a broad command pattern or assume a process belongs to a test without checking
its ORBD_HOME. Actual provider billing and provider outage recovery are not covered
by the scripted-model journey.
