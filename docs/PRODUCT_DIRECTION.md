# Product direction: software work people can follow

**Recodeing helps people turn an idea or a problem into a software change they can understand,
review, and use.**

The goal is to make the everyday experience better for **both beginners and experienced
developers**, from the first release. A beginner should be able to start without knowing the
internal machinery. A developer should be able to move quickly, inspect the exact changes and
checks, and use their existing tools.

This page describes the **product direction**, not a claim that it is all built or that Recodeing
has beaten other agents. We have not yet tested these assumptions with users or run an independent
comparison against Amp, Reason, Codex, Claude Code, and Cursor. The current
[competitive roadmap](COMPETITIVE_GAPS.md) focuses on Amp and Reason.

## The job

A person wants to build or fix something. They need a way to explain the goal, follow what is
happening, understand what changed, and decide what to do next. They may be new to code, or they
may already have a project, editor, tests, and preferred workflow.

The agent team is there to help with that job. The person should not need to learn the names of
its internal roles to make progress. When they want more detail, the actual files, tool calls,
checks, and available limits should be easy to inspect.

![The proposed everyday journey: describe a task, choose the project and access, follow work, review the evidence, and decide what to do next.](assets/everyday-journey.svg)

*Product direction, not a screenshot or a description of a complete current flow.*

## One experience, two starting points

| Person and task | What a useful experience should provide |
| --- | --- |
| **Beginner:** “Make me a simple to-do app.” | Help start a project, ask only necessary questions, show how to run or preview it, explain what changed in plain words, and make the next decision understandable. |
| **Developer:** “Fix this failing login test.” | Open the existing project quickly, follow the work, inspect the actual diff and test output, and continue from the editor or terminal without losing control. |

Both need the same truthful task state and evidence. They should be able to choose how much detail
to see. Plain-language explanations should not hide the actual change, and an advanced view should
not be required for every basic action. The right balance is a hypothesis to test, not a finding
from user research.

## What would make it better in practice?

Recodeing should compete on the **whole journey**, not only on how many agents it can start:

1. **Easy to begin.** A clear path to an existing project or a new one, understandable setup and
   provider choices, and helpful errors. Never imply that a readiness check verified a provider
   or model if it did not.
2. **Easy to direct.** One place to describe the task, ask a follow-up, and see when input is
   needed. A beginner gets context; an experienced user gets shortcuts and detail.
3. **Easy to follow.** Show meaningful progress from observed events. Say when work is waiting,
   failed, stopped, or has an unknown outcome; do not invent progress for a quiet model call.
4. **Easy to judge.** Show what actually changed or was proposed, which checks ran and their
   results, and what remains unverified. A passing check is evidence, not proof of correctness.
   If the information is missing or shortened, say so and offer the available detail. When a
   decision needs expertise the person may not have, make that clear rather than suggesting that
   an explanation or test is a substitute for review.
5. **Easy to control.** Make permissions, project access, provider data sharing, and the next
   action understandable. Support reviewing, continuing, and stopping; offer undo or restoration
   only when a verified mechanism exists. Unknown cost stays unknown.

The swarm, local execution, and durable workspaces are ways to support these outcomes. More agents,
a prettier dashboard, or a faster-looking answer do not establish a better result on their own.

## Where to invest first

These are three possible mechanisms, not measured product outcomes:

| Direction | Everyday benefit | Main dependency or uncertainty |
| --- | --- | --- |
| **A complete first task** | Help both audiences get from project selection to a real, understandable result. | Beginner setup and new-project creation are not yet a smooth end-to-end experience; real provider behavior needs validation. |
| **A clear work receipt** | Put changes, checks, failures, and unknowns in one reviewable result, with details available. | Existing events do not always establish complete changes or test provenance. The receipt must not guess. |
| **A larger automated swarm** | Handle more parallel work on difficult tasks. | More coordination can add cost, time, conflicting edits, and review work. We have not shown it improves everyday tasks. |

**Recommended first bet:** combine the first two into one small, end-to-end task experience. Keep
the swarm available for work where it helps, and measure whether it improves the outcome before
making it the default. This choice assumes the biggest friction is getting to and understanding
a useful result. If people consistently finish but ask for more autonomy, speed, or editor
integration instead, change the priority.

### Example of a work receipt

This is an **illustrative proposal**, not an output the current dashboard can produce:

> **You asked:** Add a way to see completed tasks.
>
> **Status:** A change is ready to review in a separate copy.
>
> **What changed:** The proposal adds a completed-task filter.
>
> **Checked:** The selected automated test passed in the copy.
>
> **Not checked:** The new filter has not been tested in a browser.
>
> **Next:** Review the change, inspect the test output, or ask for a revision.

For a beginner, the receipt explains what those facts mean in plain words. For a developer, it
offers the actual diff and test output. Each claim must come from available evidence; when a fact
cannot be established, the receipt says it is unknown. A change already made in the original
project must be labeled differently from a proposal in a copy.

### First slice to build

Use the existing live session as a starting point and deliver two real paths through the same
task experience: a beginner starting a small project, and a developer changing an existing one.
The slice should:

- Provide a usable launch and project choice for both, without requiring a beginner to build
  the source. Preserve terminal and editor access for developers.
- Show the selected project, provider and applicable permissions before work begins. Explain what
  can be sent to the provider; report unavailable cost or readiness information as unknown.
- In the guided path, request approval for changing actions by default and require the command
  sandbox; if it is unavailable, stop and explain rather than silently weakening it.
  Experienced users may deliberately choose other settings with their consequences made clear.
- Accept a task, display observed activity, let the person answer a question or permission request,
  and clearly report interruption or failure.
- End with a **work receipt** based on observed information: the outcome, available changes, checks
  that ran and their results, and anything not checked or unknown. Allow inspection of the actual
  diff or logs when available. Distinguish a proposal from a change already made.
- Provide an obvious next action for each path: open a preview when one actually exists, inspect
  the diff and checks, continue the work, or stop. Do not offer an undo that has not been built
  and verified.

The current dashboard is a useful starting point, but it is a single unsaved normal-agent session.
It offers a partial event-based receipt and an offline demo, but not this full receipt, a first-run
installer, a new-project journey, in-editor review, or a live swarm view. Normal terminal mode
currently defaults to allowing edits and commands without asking; the dashboard uses a different
permission and sandbox configuration.
See [the dashboard guide](DASHBOARD.md) and [safety and boundaries](SAFETY.md).

## How to tell if we are winning

Run the two tasks above with real participants from both groups and, separately, compare the same
tasks with the other products. Use comparable project snapshots, task instructions, time and cost
conditions, and models where supported; record differences that cannot be equalized. Do not
cherry-pick successes or treat missing cost and incomplete outcomes as zero.

Look at the full result together: whether the software actually meets the task, how much time and
effort the person spent, whether they understood what happened and could use the controls, which
checks failed or were not run, and observed cost when available. Have someone independent of the
agent inspect the outcome. Include failed starts and abandoned tasks. Report results separately
for beginners and developers, and for each competitor, so a strong average cannot hide that one
group could not use the product.

The cheapest first test is a small, observed run of each journey using the current build and a
representative comparison product. If people can complete the tasks but struggle to judge the
result, prioritize the receipt. If they cannot start, prioritize setup. If they succeed easily but
the underlying changes are wrong, improve task execution and verification before adding polish.
Do not claim an overall win until broader comparisons support it.

## Limits

This direction does not promise that Recodeing is safe, correct, private, cheaper, or better than
another product. The current redaction and isolation controls have limits; model providers may
receive relevant project data and charge for requests. Reviews, checks, and model explanations can
be wrong. No user study, real-provider dashboard trial, or independent competitive benchmark is
claimed by this document.
