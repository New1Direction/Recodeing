# Recodeing, explained

![A floating robot beside a glass workspace with glowing panels.](assets/orb-workspace.png)

*Concept art: this illustrates the idea; it is not a picture of the product interface.*

## What is it?

Recodeing is a coding assistant you use from a terminal. You give it a task in a software project,
and it can read files, propose changes, and help you inspect the result. It connects to an AI model
you choose; Recodeing itself is not a model.

This repository combines two pieces:

- **Recodeing** is the terminal assistant. It includes a local swarm: several roles working on a
  task in a coordinated sequence.
- **ImOrb** is the included workspace runtime. It can manage containerized workspaces, recorded
  goals, checks, and spending limits. The `recode imorb` command prepares and controls a
  four-role goal using ImOrb's own agents.

Think of the first as the team you ask for help, and the second as a managed place to run and
follow a job. You can use the local assistant without setting up ImOrb.

## How does a local swarm work?

![A task branches to a code scout and a test scout, then goes to a builder, an optional check, a reviewer, and a person who decides what to do.](assets/orb-workflow.svg)

Imagine asking it to fix a login bug:

1. **You describe the task.** Run the assistant in the project and tell it what you want.
2. **Two scouts look around.** One investigates the code; the other looks for tests and risks.
   They run in parallel and have read-only file tools.
3. **A builder proposes a change.** It uses their reports to edit a separate project copy.
4. **A reviewer looks at the result.** If you requested a check, that runs in another copy.
   The reviewer reports concerns; you can also request a review-and-repair round.
5. **You decide what to do.** Inspect the workspace and proposal. On Linux there is an explicit
   plan-and-apply workflow if you choose to bring the proposed files into the original project.

This is a way to organize work, not a promise the answer is right. The check only runs when you
ask for it. A passing check or a model review cannot prove the change is correct.

## What changes with an ImOrb goal?

A durable goal is useful when you want work to have a stored plan and a state you can return to.
It is a separate workflow from the local swarm:

1. Prepare an ImOrb host and **four distinct orbs** for the same project and base.
2. Describe the goal, select actual models, set per-role budgets, and choose project checks.
3. Inspect the plan and create a draft. Starting it requires explicit spending confirmation and
   a running ImOrb supervisor.
4. Follow the goal's state, reports, checks, costs, and proposal. You can request a pause or
   cancellation; already admitted work may still have effects.
5. Inspect the result and decide what to do with it.

An **orb** here is a containerized workspace managed by ImOrb. The goal uses ImOrb's first-party
agents as the two scouts, builder, and reviewer; it does not put Recodeing's local agents inside
those workspaces. The host records goal state, and recovery stops on uncertain outcomes instead
of assuming an action is safe to repeat.

The reviewer receives the proposed diff and reports findings. Its baseline checks run against the
original workspace, and its semantic review is not an automatic blocking approval gate. A receipt
can help identify where a report came from; it does not prove the report is true. Inspect the
evidence and proposal yourself.

[Set up and follow a durable goal →](IMORB.md)

## Which should I use?

| I want to… | Start with | What to expect |
| --- | --- | --- |
| Ask about a codebase or do a focused task | The terminal assistant | A model conversation with file and command tools, subject to your permission settings. |
| Get several perspectives on one change | The local swarm | Parallel scouts, a builder's copy, an optional check, and a review. |
| Track a budgeted job through separate workspaces | An ImOrb goal | A stored plan, containerized workspaces, checks, reports, and recorded goal state. |
| See the idea without a model account | The offline demo or [interactive guide](explorer.html) | Fixed responses or a visual simulation. Neither measures AI quality. |

## Try it without an AI account

From the repository root, build the project and check your local setup:

```sh
cargo build --locked
RECODE_BIN="$PWD/target/debug/recode"
"$RECODE_BIN" --doctor
```

You need Rust 1.92 or newer, Cargo, and a C/C++ toolchain. Build dependencies may require network
access; `--doctor` does not contact a model. Follow the
[offline demo](../README.md#offline-demo) to see a scripted swarm leave the original file alone.

To preview the shape of an ImOrb goal without contacting a model, run this from the repository
root after building:

```sh
"$RECODE_BIN" imorb plan examples/imorb-swarm.json
```

That example contains placeholders, so it is a plan to inspect, not a ready-to-run goal. A real
goal needs Linux, Docker, a configured ImOrb host and supervisor, four workspaces, credentials,
models, budgets, and suitable project checks. Follow the [workspace guide](IMORB.md).

## What should I know before using it?

- **Your data can leave your machine.** Your chosen model provider receives relevant prompts and
  project content. Automatic redaction cannot catch every secret, and model calls can cost money.
- **Permissions depend on the mode.** Normal conversations default to allowing edits and commands
  without asking. Interactive `--gate ask` requests approval for changes; see
  [safety and boundaries](SAFETY.md).
- **A copy is not a full security boundary.** Local swarm copies are filtered and may omit files;
  they are not operating-system sandboxes. Containerized ImOrb workspaces have their own
  [security limitations](../orbd/docs/security-limitations.md).
- **The roles do not replace your judgment.** Reports, diffs, and checks can be incomplete or
  misleading. Test the change and inspect the original project and the proposed result.
- **Remote execution has a specific scope.** The local swarm runs on one machine. ImOrb includes
  a separate optional remote runner, but `recode imorb` does not currently dispatch goal steps to it.

Go next to [getting started](GETTING_STARTED.md), the [local swarm walkthrough](SWARM_GUIDE.md),
or the [documentation index](README.md).
