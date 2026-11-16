# Recodeing workspace documentation

**Start with a workspace. Add a bounded coding task. Review evidence before accepting it.**

Recodeing's workspace runtime is a Linux/Docker developer preview. The host CLI is `orbd`. You do
not need a model API key to explore workspaces, snapshots or lifecycle behavior. Some commands,
files, and historical references retain the earlier ImOrb name.

## Start here

| Guide | What you will learn |
|---|---|
| [Developer preview](developer-preview.md) | Candidate scope, install/upgrade steps, release checks and remaining blockers |
| [Getting started](getting-started.md) | Host requirements, build, a no-key demo, expected output and cleanup |
| [Coding workflow](coding-workflow.md) | Credentials, budgets, a first task, diff/proof review and safe recovery |
| [Persistent goals](goals.md) | Fixed multi-agent plans, dependency evidence, budgets and crash recovery |
| [Local workbench](workbench.md) | Chat, task limits, approvals, run controls, diffs, proof and reconnectable clients |
| [Project setup](project-setup.md) | Hooks, project registry, protected checks, Agent Skills and feature maps |
| [Architecture](architecture.md) | Who owns state, where code runs and why uncertain work pauses |
| [Operations](operations.md) | Daemons, services, networking, lifecycle, backup cautions and troubleshooting |
| [Development](development.md) | Source layout, fast checks, disposable-host acceptance and contribution rules |

New to the vocabulary? Start with the [glossary](architecture.md#glossary).
Before using a real repository, read [security limitations](security-limitations.md).

## Technical references

| Topic | Reference |
|---|---|
| Managed workspace lifecycle, snapshots and portals | [Platform](platform.md) |
| Per-orb leases, fencing, hooks and worker recovery | [Supervisor](supervisor.md) |
| Agent journal, failure-loop pauses, resume freshness, approvals and accounting | [Agent internals](agent.md) |
| Playbooks, immutable skill admission, integrity warnings, mutation audit and review | [Contractor skills](contractor-skills.md) |
| Independent reproduction, proof contracts, integrity findings and admission records | [Proof-driven runs](proof.md) |
| Dynamic services and scoped HTTPS access | [Malleable orbs](malleable-orbs.md) |
| Search, context exports and decision provenance | [Threads](threads.md) |
| Reviewed shared instructions and failure-learning proposals | [Knowledge](knowledge.md) |
| Signed delegation to machines you own | [Runners](runners.md) — real Mac acceptance remains unverified |
| Environment cache keys and exclusions | [Snapshot contract](snapshot-contract.md) |
| Natural-language coordinator | [Pilot](pilot.md) — scripted prototype, not qualified for paid cutover |
| Disabled external adapter and historical design | [Engines](engines.md) — not an installation guide |

## Evidence, limits and history

- [Security boundaries and release gates](security-limitations.md): implemented controls and
  what they do not establish.
- [Contractor before/after eval](contractor-evals.md): fixed capability probes, not a model
  leaderboard. Historical local results do not substitute for current-head CI.
- [Independence and model evidence](independence.md): recovery without Amp, bounded real-model
  runs, accounting and preserved failed attempts.
- [Failure matrix](failure-matrix.md): tested failure paths and explicitly untested cases.
- [Incidents](incidents.md): lessons from actual failures.
- [Roadmap](roadmap.md): historical milestones and current caveats; dated campaign budgets
  are records, never permission to dispatch another paid task.
- [Autonomous-work audit](autonomous-work.md): existing capabilities, public reference comparison,
  the single-host goal slice and dependency-ordered qualification gates.
- [Infrastructure adoption audit](research/infrastructure-audit.md): pinned source review of
  13 projects, KEEP/REUSE/IMPROVE/REJECT decisions and acceptance gates before integrations.
- [Behavioral research](research/amp-behavior.md): reference material, not a workspace runtime dependency.

## How to read these docs

The start-here guides describe the current first-party managed-orb workflow. Older references
retain historical design details and dated evidence; their status notes identify superseded
behavior. The CLI's `--help` is the source for exact flags. Do not equate a scripted-model
test with a live provider result, a Linux runner test with a real Mac run, or a passing finite
suite with production readiness.

[Back to the README](../README.md)
