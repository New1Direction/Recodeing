# Recodeing and its swarm

Recodeing brings a local-first AI coding agent, full-stack **App Studio** (`/recode-app-sdk.js`), **remote agents**, **QR Phone Pairing**, **two models working together in one click (Opus + Gemini Neon)** with automatic **`Second Ear` diff reviews**, **Interactive Multi-Agent Swarms (`/swarm`)**, isolated **CLI Swarm Proposals (`--swarm`)**, persistent **Bots**, and an OS-sandboxed terminal + Mac desktop app to your machine. You can inspect every diff, check receipt, E2E video, and worker branch before deciding what lands.

![The original project branches into a frozen investigation copy and a builder's work copy; an optional check uses a further copy.](assets/copy-boundaries.svg)

For a hands-on walkthrough, open [the interactive field guide](explorer.html) in a browser after cloning or downloading the repository. It is a simulation, not a live view of an agent.

## What makes it different?

Recodeing offers two complementary ways to organize multi-agent work:
- **Interactive Swarms (`/swarm` in the Dashboard & Mac app):** A Coordinator dynamically spawns specialist workers onto shared or isolated Git worktrees (`share`/`branch`), coordinates via a public `@mention` board and reactive wakeups, streams tool progress live over SSE into a Flow & Mentions Graph, and lets you diff and merge finished branches in one click.
- **CLI Swarm Proposals (`--swarm`):** A deterministic pipeline where two read-only investigators inspect code and tests in parallel, a builder edits a separate copy, an optional check runs in an OS sandbox or VM, and a reviewer examines the proposal before you apply it.

Recodeing coordinates work on your machine and lets you bring any supported model provider (Anthropic, OpenAI, Gemini, OpenRouter, local OpenAI-compatible servers, ChatGPT plan, Claude plan via Claude Code, or Gemini plan via Gemini CLI). A model request sends the conversation and relevant project context to the provider you choose. Using Rust, C, and C++ keeps local tooling fast and predictable; it does not by itself make the underlying model smarter. See [`RESULTS_2026-12-20.md`](../RESULTS_2026-12-20.md) for measured trial data and caveats.

## Two models together

```mermaid
flowchart LR
    pick["Composer / CLI (`--pair opus+neon`)"] --> lead["Lead Model (Opus or Gemini Neon)"]
    lead --> tools["Gate + OS Sandbox Tools & Checks"]
    tools --> ear{"Second Ear Diff Audit (`Channel::Ear`)"}
    ear -- "READY" --> receipt["Verified Turn Receipt"]
    ear -- "CHANGES REQUIRED (once)" --> lead
```

When you select the pair, either way round, from the composer, `/pair`, or `--pair`, Recodeing configures Lead, Helper, Escalation, and automatic cross-model `Second Ear` diff review (whenever Lead and Helper are not the same model; `RECODE_SECOND_EAR=0` turns it off). Plans drafted on one model also offer an **`Execute on <partner>`** button right on the approval bar. The page takes the newest Opus and the newest Gemini Neon that your accounts have. `--pair` on the command line takes the two that your version of Recodeing knows, now Opus 5.6 (with a Claude plan, its newest Opus) and Gemini 4 Neon.

## How the local swarm works

```mermaid
flowchart TD
    task["Your coding task"] --> copy["Separate project copies"]
    copy --> code["Code investigator"]
    copy --> tests["Test scout"]
    code --> builder["Builder edits a copy"]
    tests --> builder
    builder --> choice{"Run a check?"}
    choice -- Yes --> check["Check runs in a separate copy"]
    choice -- No --> reviewer["Reviewer checks the changes"]
    check --> reviewer
    reviewer --> you["You review and decide"]
```

The investigators work at the same time. Both are read-only: one looks for the relevant code, while the other looks for tests and risks. The builder uses their findings to work on its own copy. The reviewer then examines the proposed changes and reports any concerns.

You can also request one round in which the builder considers the review and the reviewer looks again. A review is another perspective, not proof that the code is correct.

## How you stay in control

- **Your project starts untouched.** Swarm edits happen in a separate working copy. Recodeing shows the workspace location and a diff, a summary of the changes. A diff can be shortened or redacted, so inspect the actual files too.
- **Checks are your choice.** Supply a test command with `--swarm-check` when you want one. It runs in a separate copy with a required OS sandbox, or in an explicitly configured VM. No check runs automatically.
- **You review before applying.** On Linux, `--swarm-plan` checks the proposal against the original project and shows a plan. After reviewing it, you can use `--swarm-apply` with the exact plan ID. You can also inspect and apply changes yourself.
- **Work has limits.** The swarm has a shared limit on model requests, which you can set with `--max-requests`. Token counts are reported when available. An estimated cost reservation is available, but it is not a provider billing cap.
- **You can inspect it later.** `recode --swarm-inspect WORKSPACE` reads the phase journal and, for completed runs, a small summary of tool-error counts and check status. The summary contains no conversation or project text, and the local records can be edited.
- **You can request a stop.** Ctrl-C asks an active swarm to stop. In-flight outcomes can be unknown, so inspect the retained workspace before deciding what to do next.

Keep the original project still while applying a plan: checks can race other processes, and an interrupted multi-file apply can leave only some changes in place. The [review and apply instructions](REFERENCE.md#review-and-apply-a-swarm-proposal) explain how to inspect the journal and handle conflicts.

## The three parts under the hood

```mermaid
flowchart TD
    person["You"] --> rust["Rust coordinates"]
    model["AI model"] <--> rust
    rust --> native["C: system work"]
    rust --> engine["C++: search and text"]
```

In the local agent, Rust brings the pieces together. C handles operating-system work such as
process management and sandbox interfaces. C++ provides text-processing components, including
search and diffs. The workspace runtime retains existing Rust operating-system calls; see
the [merge notes](MERGE_NOTES.md). The project uses operating-system features from a normal
program; it does not require modifying your kernel.

## Workers and parallel tasks

There is also a separate worker-batch feature. It sends a small list of read-only jobs, such as listing files, finding filenames by pattern, reading a file, or searching code, to two named workers. It returns one report with an individual result for each job.

```mermaid
flowchart TD
    jobs["A list of read-only jobs"] --> dispatch["Worker dispatcher"]
    dispatch --> a["Local worker A"]
    dispatch --> b["Local worker B"]
    a --> report["One report with each result"]
    b --> report
```

Today both local workers run on the same machine, using separate copies of the same filtered
project snapshot. A normal conversation or swarm can opt in with `--local-workers`. The workspace
runtime also has an optional remote runner; the `recode imorb` goal workflow does not yet
dispatch runner jobs. [Explore example worker outcomes](explorer.html#workers) in the interactive
field guide; it is a simulation, not a live search. See the [workspace guide](IMORB.md).

## Try the swarm without an AI account

From the Recodeing checkout, build the program and run the scripted demo:

```sh
cargo build -p recode
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --swarm \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" \
  -x "Update hello.txt"
cat "$RECODE_DEMO/hello.txt"
```

The output shows the team phases and the location of the swarm workspace. The proposal changes `hello.txt` in the working copy; the final command prints `before` from the original demo file. The workspace and its diff remain available to inspect.

This demo uses fixed, scripted responses and does not contact an AI model. Cargo may need network access to download build dependencies. To use a real model, follow the provider and API-key instructions in the [README](../README.md#models-and-plans); model calls can incur charges.

## What is built and what comes next

| Area | Today | Direction |
| --- | --- | --- |
| Swarm | Local investigators, builder, reviewer, and optional repair | Improve results using measured comparisons |
| Checks | An explicit sandboxed command or an experimental configured VM | Broaden useful, repeatable verification |
| Workers | Bounded read-only batches on one machine, available to swarm roles | Improve local batches and explore authenticated remote workers |
| Evaluation | Small single-file and multi-file comparisons, plus behavioral C exercises in an explicit VM | Add real project tasks and measure quality, time, and usage |

The existing evaluation is a starting point, not proof that the swarm is faster or better. The [remote execution note](REMOTE_EXECUTION.md) describes the proposed cross-machine work and its open questions.

## Limits

Project copies are filtered: ignored files, binaries, symlinks, files over 8 MiB, and some sensitive content may be left out. The separate worker batches use a 256 KiB per-file limit. The copies are not an operating-system sandbox. The optional check's OS sandbox restricts writes and network, not reads; the VM has its own prerequisites and limits. A model review, test result, or redaction rule cannot guarantee safety or correctness.

In ordinary, non-swarm use, the default permission mode works inside the project without asking and asks before writing outside it or running destructive or outward-facing commands. Commands run in the OS sandbox, which restricts writes and network, not reads. A run that cannot ask refuses the actions that need a question unless you choose a mode such as `--gate free`. See the [README](../README.md) for setup, permissions, workspace cleanup, and the full feature limits.
