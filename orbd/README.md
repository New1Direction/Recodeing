# Recodeing: durable workspaces

### Durable workspaces for AI coding. Evidence before “done.”

![Conceptual illustration of a coding workspace carried through an interruption, with reusable snapshots and verification receipts](docs/images/imorb-hero.jpg)

**Recodeing gives coding agents a persistent workspace, bounded authority, and a result you can inspect.**
Prepare a repository once, run a bounded task, and review the diff alongside independently
executed checks—not just the agent's summary. If a process crashes, the workspace host consults its durable
records. When the outcome is uncertain, it pauses instead of blindly repeating work or spending.

[Get started](docs/getting-started.md) · [Documentation](docs/README.md) ·
[Coding workflow](docs/coding-workflow.md) · [Security limits](docs/security-limitations.md)

The next release is a [Linux developer-preview candidate](docs/developer-preview.md).
Its release gates, upgrade steps and unsupported features are listed there;
the tag is not published until those gates pass.

> **Developer preview.** Recodeing's workspace runtime is a CLI-first, single-host Linux/Docker system, not a hosted
> service or production-ready multi-tenant platform. Start on a disposable development host
> with trusted repositories. Containers are not VMs. The external Claude Code engine is
> currently disabled; use the first-party `orbd` engine. The image above is conceptual artwork,
> not a product screenshot or evidence of correctness.

## Why durable workspaces?

The hard part of delegating code is not asking for a patch. It is knowing **what actually
happened**, **what happens after an interruption**, and **what evidence supports the result**.

| When you need… | Recodeing provides… | Why it matters |
|---|---|---|
| A prepared place to work | A Docker workspace per orb, setup hooks and reusable snapshots | Start from a recorded environment; runtime changes stay in that orb |
| Work that survives a process crash | SQLite journals, fenced tasks and recorded outcomes | Reconnect to completed work; stop for a decision when replay would be unsafe |
| A bounded coding contractor | Host-held API keys, time/turn/tool/spend limits and approval gates | The model does not own credentials or authorize its own external effects |
| A plan that survives interrupted sessions | [Persistent goals](docs/goals.md), fixed child allocations and verified dependency results | Coordinate isolated agents without granting recursive delegation or replaying uncertain work |
| More than “tests passed” in chat | In-orb checks plus a fresh-sandbox rerun, proof criteria and receipts | Inspect commands, outputs, hashes and the exact diff |
| A fix tied to a real failure | Read-only investigation followed by a linked fix and negative control | A fix must pass its reproduction with the change and fail without it |
| Project-specific working methods | On-demand playbooks and run-pinned project/user Agent Skills | Load the relevant procedure; changed skill content needs admission in a new run |
| Continuity between sessions | Searchable threads, decision provenance and reviewed knowledge proposals | Recover the reason behind a change without inventing history |

These are mechanisms with bounded tests, not guarantees that an agent will solve every task.

## Safeguards against drift and false progress

- **Failure-loop pauses:** three identical tool failures or three alternating failure pairs
  pause before another writer-model request. Successful polling is not classified as failure;
  changing outputs and successful-but-useless work can evade this narrow guard.
- **Resume freshness:** a settled pause records a bounded source observation. Resume compares
  source bytes, branch and staged index; changed or unknown state queues reinspection guidance.
  This is not a process snapshot, atomic filesystem attestation or permission to replay work.
- **Early test-integrity warnings:** edits and shell changes are checked for signals such as
  deleted/skipped tests and swallowed failures. Final warnings reach configured review and
  the proof bundle. They are heuristics, not coverage proof or automatic completion blockers.
- **Pinned skill admission:** run creation records metadata and resource hashes. `load_skill`
  refuses changed or unadmitted content; updating skills requires a new run. This does not
  prevent prompt injection or restrict ordinary workspace file reads.

All remain inside the existing approval, accounting and verification boundaries: pausing or
resuming never raises a budget or authorizes an uncertain effect. See
[agent recovery](docs/agent.md#resume-freshness),
[skills and integrity warnings](docs/contractor-skills.md) and
[security limits](docs/security-limitations.md#source-freshness-and-skill-provenance).

## The workflow in one minute

```diagram
┌──────────────┐   ┌──────────────┐   ┌────────────────┐   ┌──────────────┐
│ Your repo    │──▶│ Prepared orb │──▶│ Bounded task   │──▶│ You review   │
│ + its checks │   │ + snapshot   │   │ + fresh checks │   │ diff + proof │
└──────────────┘   └──────────────┘   └────────────────┘   └──────────────┘
```

1. **Prepare:** create an orb from committed Git source. Optional hooks install dependencies.
2. **Delegate:** choose a goal, verification command, model and explicit limits.
3. **Verify:** the host checks the patch in a fresh environment. Supported Bun tests also
   receive an undefined-return mutation audit; an optional different model reviews the diff.
4. **Decide:** inspect the diff, receipt and proof bundle. Human acceptance records a decision;
   it does **not** merge, push or deploy.

## Try an orb without an API key

You need a Linux Docker host with the isolation prerequisites in the
[installation guide](docs/getting-started.md#1-prepare-the-host). Image downloads and builds
need host network access; no model is called in this example.

```bash
# From the root of the combined Recodeing checkout:
cargo build --locked
export PATH="$PWD/target/debug:$PATH"

orbd host init
# Use a small trusted local Git repo. Only committed HEAD is copied.
orbd host create demo --repo /absolute/path/to/your/repo --size small
orbd host exec demo git status --short
orbd host status demo
orbd host suspend demo
orbd host wake demo
```

The [full walkthrough](docs/getting-started.md) includes a tiny local test project, expected
results, a durable task, lifecycle checks and cleanup. The
[coding guide](docs/coding-workflow.md) adds API-key setup and your first bounded paid task.

![Actual no-key walkthrough output: the Bun test passes before and after a cold restart, and the durable task remains completed](docs/images/walkthrough.png)

*Real CLI output from the documented local fixture, arranged for readability. This is a
small lifecycle demonstration, not a live-model benchmark.*

## Task procedures, not prompt overload

The contractor loads the relevant playbook when needed:

| Procedure | What it emphasizes |
|---|---|
| [bug-fix](agent/skills/bug-fixing/SKILL.md) | Reproduce first; prove the regression |
| [feature](agent/skills/feature-building/SKILL.md) | Acceptance criteria and a complete user journey |
| [refactoring](agent/skills/refactoring/SKILL.md) | Pin behavior before changing structure |
| [perf](agent/skills/optimizing-performance/SKILL.md) | Measure a baseline; compare the same workload |
| [investigation](agent/skills/investigating/SKILL.md) | Evidence-backed findings without edits |
| [session-pickup](agent/skills/resuming-session/SKILL.md) | Reconcile durable history and current state |
| [pause-safely](agent/skills/pausing-safely/SKILL.md) | Leave an honest, actionable checkpoint |

Also included: [create verification](agent/skills/creating-verification-skill/SKILL.md),
[maintain verification](agent/skills/maintaining-verification-skill/SKILL.md), and
[interrogate review](agent/skills/interrogating/SKILL.md). Adapted from
[Lauren Tan's pstack](https://github.com/backnotprop/pstack), with its
[MIT attribution retained](agent/skills/LICENSE).

Project skills use `.agents/skills/<name>/SKILL.md`; user skills are supported too. A generated
verify skill maps features to runnable journeys and declares checks for the independent
verifier. Each run pins its admitted skill metadata and resource hashes; existing runs do
not silently adopt later changes. See [skills, feature maps and review](docs/contractor-skills.md).

## Work with your agent in one place

Run `orbd host workbench --control` on your initialized host to **chat with your coding
agent**. Start tasks in existing orbs, send follow-ups, pause/resume or stop a run, and
review approval requests. Keep `orbd host agentd` running separately. Starting or continuing
paid work needs explicit confirmation; follow-ups never raise a run's budget.

Chat shows recent tool status and expandable recorded output alongside the conversation;
Activity keeps the raw journal. Verification diffs, proof and receipts are available from
the Run menu. Replies appear after each model turn, not token by token. Recorded costs
and uncertain-call reservations stay separate. Without `--control`, the workbench is
read-only. There is no push or deployment
button. Rust and a dependency-free JavaScript client can read the same journal.
See [workbench setup, API and limits](docs/workbench.md).

## What is proven—and what is not

- **Deterministic coverage:** crash recovery, isolation, approvals, verification and contractor
  skills have scripted integration tests. The contractor adoption eval improved **0/8 → 8/8**
  on its fixed capability checks; that is **not** a model-quality score.
- **Bounded real-model evidence exists:** earlier Anthropic fixture and self-development
  runs on GitHub retained their failures, costs and proof. This does not establish general
  autonomous reliability. [Evidence and accounting](docs/independence.md).
- **Still limited:** Pilot's natural-language workflow, live cross-model review quality and
  real Mac runner operation are not established by those results. External Claude Code is
  unavailable. The local workbench has chat and run controls, but no shared browser terminal,
  attachments, token streaming, preview annotations, hosted/mobile
  interface, Kubernetes, multi-host scheduler or automatic deployment.
- **Linux installer:** a locally built [Debian/Ubuntu package](docs/installation.md)
  opens the browser journey with explicit host-permission setup. It is not yet a
  signed release or a clean-desktop installation qualification.
- **Security is scoped:** default-deny managed-orb networking and authenticated HTTPS grants
  are implemented. Host root/Docker remain trusted; secrets are plaintext in private host
  files; portals need loopback or an independently configured TLS proxy.

Read the [security boundaries](docs/security-limitations.md),
[eval methodology](docs/contractor-evals.md) and [failure matrix](docs/failure-matrix.md).
Published-head CI must pass before treating a revision as independently validated.

## Explore the docs

| I want to… | Read |
|---|---|
| Install and try a no-key demo | [Getting started](docs/getting-started.md) |
| Delegate code and review the result | [Coding workflow](docs/coding-workflow.md) |
| Connect my repository and checks | [Project setup](docs/project-setup.md) |
| Understand the trust and recovery model | [Architecture](docs/architecture.md) |
| Run services, inspect failures or recover work | [Operations and troubleshooting](docs/operations.md) |
| Build, test or contribute | [Development guide](docs/development.md) |
| Find every reference and evidence record | [Documentation index](docs/README.md) |

**Naming:** Recodeing is the project; `orbd` is the workspace host command; an **orb** is a
managed project workspace. Some existing commands, files and historical references retain the
earlier ImOrb name. The workspace runtime does not require Amp. See [independence](docs/independence.md).
