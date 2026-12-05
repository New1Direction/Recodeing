# Frequently asked questions

## What is Recodeing?

It is an early coding assistant with a terminal, local dashboard, swarm, and durable workspaces.
In normal mode it can read and edit files and run foreground commands. Its swarm divides a task
among two read-only investigators, a builder, and a reviewer.

## Why use the swarm?

The workflow makes the roles and handoff visible: two investigations happen in parallel, the
builder works from their reports, and the reviewer examines the proposal before you decide what
to do. Other agents offer overlapping features. We do not yet have evidence that Recodeing
outperforms another coding agent.

## Can I try it without an AI account?

Yes. The [offline dashboard demo](GETTING_STARTED.md#try-the-dashboard-offline) and the
[scripted swarm](GETTING_STARTED.md#2-try-the-swarm-without-an-account) use fixed responses and
do not contact a model. To work on a real task with Anthropic or OpenAI, you need a configured
provider and access to a model; calls can cost money.

## Does my code leave my computer?

Coordination happens locally, but model requests send the conversation and relevant project
information to the provider you choose. Recodeing filters some content and redacts known credential
patterns, but it cannot recognize every secret. Review your provider's terms and use an appropriate
project and environment.

## Does it control several machines?

The local worker batch uses two filtered snapshots on one machine. The workspace runtime
also has an optional remote runner for supported jobs, but `recode imorb` goals do not currently
dispatch runner jobs. A missing file in a worker snapshot does not prove it is missing from the
original project.

## Does it change my original files?

A swarm run makes its proposal in a work copy. You can inspect that copy and, on Linux, explicitly
plan and apply its changes. In normal non-swarm mode, the default `ask` permission setting asks
before each file change and command, and commands run in the OS sandbox. A one-shot run (`-x`)
cannot ask, so it refuses those actions and ends with an error that names the flags that let it
act: `--gate workspace` to work inside the project without asking, or `--gate free` to act
without asking at all. See [safety and boundaries](SAFETY.md).

## What if the sandbox cannot start on my machine?

A command that needs the sandbox does not run, and the error says why. When you have not chosen
a booth, it also names `--booth off`, which runs commands with your ordinary permissions. Nothing
runs outside the sandbox unless you choose that. Set `booth.mode` to `off` in your own settings
file to make that choice for every run.

## Does it run tests automatically?

For the local swarm, add `--swarm-check "YOUR_TEST_COMMAND"` when you want a check. It runs in a
separate copy and requires an OS sandbox or a configured VM. Durable goals run the checks
declared in their approved plan. A review or passing check does not guarantee correctness.

## Does it modify my operating-system kernel?

No. Recodeing uses operating-system interfaces from a normal program. Its local C layer handles
system work and its C++ engine handles text operations; the workspace runtime also retains
existing Rust OS calls. The experimental VM uses a guest kernel as a trusted input; it does not
replace the host kernel.

## What happens if I stop it?

Ctrl-C requests cancellation during a normal turn or swarm run. In-flight work may already have
happened, and no action is automatically retried or rolled back. For a swarm, use
`recode --swarm-inspect WORKSPACE` to examine the retained journal and copies. A local swarm cannot
be automatically resumed. Durable goals use the workspace scheduler and explicit controls.

## Where are the files?

Saved conversations normally live under `~/.local/share/recode/`; `RECODE_HOME` relocates the
application data. Swarm copies and reports remain in the printed workspace even with `--no-save`.
Inspect and remove workspaces when you no longer need them. The [CLI reference](REFERENCE.md)
covers cleanup and exact limits.

## Limits

The project is an early build. Snapshots are filtered, copies are not OS sandboxes, model reviews
can miss issues, and redaction is incomplete. The [safety guide](SAFETY.md) and [full reference](REFERENCE.md#limits)
explain the boundaries and platform restrictions.
