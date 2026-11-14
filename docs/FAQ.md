# Frequently asked questions

## What is Recodeing?

It is an early terminal coding assistant. In normal mode it can read and edit files and run
foreground commands. Its optional swarm divides a task among two read-only investigators, a
builder, and a reviewer, then leaves a proposal in a separate workspace.

## Why use the swarm?

The workflow makes the roles and handoff visible: two investigations happen in parallel, the
builder works from their reports, and the reviewer examines the proposal before you decide what
to do. Other agents offer overlapping features. We do not yet have evidence that Recodeing
outperforms another coding agent.

## Can I try it without an AI account?

Yes. The [offline demo](GETTING_STARTED.md#2-try-the-swarm-without-an-account) uses fixed,
scripted responses and does not contact a model. To work on a real task with Anthropic or OpenAI,
you need a configured provider and access to a model; calls can cost money.

## Does my code leave my computer?

Coordination happens locally, but model requests send the conversation and relevant project
information to the provider you choose. Recodeing filters some content and redacts known credential
patterns, but it cannot recognize every secret. Review your provider's terms and use an appropriate
project and environment.

## Does it control several machines?

Not today. Its optional local workers use two filtered snapshots on the same machine. Actual
remote-worker transport is a future direction. A missing file in a worker snapshot does not prove
it is missing from the original project.

## Does it change my original files?

A swarm run makes its proposal in a work copy. You can inspect that copy and, on Linux, explicitly
plan and apply its changes. In normal non-swarm mode, the default `free` permission setting allows
file changes and commands without asking. See [safety and boundaries](SAFETY.md).

## Does it run tests automatically?

No. Add `--swarm-check "YOUR_TEST_COMMAND"` when you want a check. It runs in a separate copy and
requires an OS sandbox or a configured VM. A review or passing check does not guarantee correctness,
and the check may not cover later changes.

## Does it modify my operating-system kernel?

No. Recodeing uses operating-system interfaces from a normal program. Its C layer handles system
work, its C++ engine handles text operations, and Rust coordinates the rest. The experimental VM
uses a guest kernel as a trusted input; it does not replace the host kernel.

## What happens if I stop it?

Ctrl-C requests cancellation during a normal turn or swarm run. In-flight work may already have
happened, and no action is automatically retried or rolled back. For a swarm, use
`recode --swarm-inspect WORKSPACE` to examine the retained journal and copies. An interrupted run
cannot be automatically resumed.

## Where are the files?

Saved conversations normally live under `~/.local/share/recode/`; `RECODE_HOME` relocates the
application data. Swarm copies and reports remain in the printed workspace even with `--no-save`.
Inspect and remove workspaces when you no longer need them. The [CLI reference](REFERENCE.md)
covers cleanup and exact limits.

## Limits

The project is an early build. Snapshots are filtered, copies are not OS sandboxes, model reviews
can miss issues, and redaction is incomplete. The [safety guide](SAFETY.md) and [full reference](REFERENCE.md#limits)
explain the boundaries and platform restrictions.
