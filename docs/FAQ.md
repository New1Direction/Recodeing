# Frequently asked questions

## What is Recodeing?

Recodeing is a local-first coding agent and full-stack app studio with a terminal UI (`recode`), native Mac desktop app (`Recodeing.app` + `◉` menu bar orb), Browser Studio, remote agents, a phone as a remote control (**Connect a phone**), 1-click **Opus + Gemini Neon** orchestration (`--pair`), Interactive Multi-Agent Swarms (`/swarm`), **Claude / Gemini / ChatGPT** plan bridges, Bots, Pressings, and OS-sandboxed workspaces.

## What is the difference between `/swarm` and `--swarm`?

- **`/swarm <goal>` (Interactive Swarms UI):** Opens inside the Dashboard or Mac app with a Coordinator + dynamic workers, a public `@mention` board, optional isolated Git worktrees (`share` / `branch`), live SSE tool streaming, visual Captures, a Flow & Mentions Graph, and an Inspector diff/merge drawer.
- **`recode --swarm` (CLI Swarm Proposals):** Runs an isolated one-shot pipeline (two read-only investigators, a builder copy, optional sandboxed check, and a reviewer) before you plan and apply.

## Why use Swarms?

The workflow makes roles, ownership, diffs, and handoffs visible rather than hidden inside one long prompt. For risky or multi-part tasks, isolated copies or git worktrees keep changes inspectable until you choose to merge.

## How do updates work? Is there telemetry?

Recodeing sends **no analytics or crash reports**. Interactive sessions run at most one cached daily bare `HEAD` check to `github.com/New1Direction/Recodeing/releases/latest` (skipped in CI, pipes, `--mock`, and `--demo`; disable with `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`). They also ask the accounts you connected for [their lists of models](DASHBOARD.md#which-models-are-offered) (disable with `RECODE_NO_MODEL_CHECK=1`). Run `recode update` to upgrade both `~/.local/bin/recode` and `~/Applications/Recodeing.app` via SHA-256 verified release archives, or `recode update --check` to check without installing.

## How can I monitor spend and cache hit rate?

Run `recode top` to open the live monitor showing real-time spend, prompt cache hit rate, and per-channel cost breakdown (see [the Monitor guide](MONITOR.md)).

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
plan and apply its changes. In normal non-swarm mode, the default `workspace` permission setting
edits files and runs commands inside the project without asking, and asks before writing outside
it or running destructive or outward-facing commands. Commands run in the OS sandbox. A one-shot
run (`-x`) cannot ask, so it refuses the actions that need a question and ends with an error that
names the flags that let it act, such as `--gate free` to act without asking at all. See [safety and boundaries](SAFETY.md).

## What if the sandbox cannot start on my machine?

A command that needs the sandbox does not run, and the error says why. When you have not chosen
a booth, it also names `--booth off`, which runs commands with your ordinary permissions. Nothing
runs outside the sandbox unless you choose that. Set `booth.mode` to `off` in your own settings
file to make that choice for every run.

## A command needs the network. Do I have to turn the sandbox off?

No. The agent can ask to run that one command outside the sandbox, and you answer in the chat:
**Allow once**, **Always allow `gh` outside the sandbox** (kept for the project), or **Deny**.
Everything else keeps running inside it. In the app, **Full Access** is the level with no
sandbox and no questions at all; in the terminal it is `/access full`, or `recode access full` for good. See [leaving the sandbox](SAFETY.md#leaving-the-sandbox).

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

Snapshots are filtered, copies are not OS sandboxes, model reviews can miss issues, and redaction is incomplete. Releases ship for macOS and Linux (no Windows build), and `Recodeing.app` is signed ad hoc unless Apple Developer ID secrets are configured. The [safety guide](SAFETY.md) and [full reference](REFERENCE.md#limits) explain the exact boundaries and platform restrictions.
