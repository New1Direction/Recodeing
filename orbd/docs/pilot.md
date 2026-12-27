# Spike 003C: ImOrb Pilot

> **Experimental coordinator, not the recommended paid workflow.** This scripted-model
> prototype has not been qualified with a real model. Its lost-call accounting differs
> from first-party contractor runs; do not infer that the contractor's explicit retry
> authorization protects Pilot spending. Use [coding workflow](coding-workflow.md) for
> bounded paid tasks. The gap analysis below is historical, not a list of current promises.

Pilot is meant to become the natural-language control interface for ImOrb: a personal
coordinator, in the spirit of Amp's Puck, that turns a request into real control-plane
actions and reports verified results.

First vertical slice:

> "Pilot, create an Orb for repo.ing, launch an agent to investigate the failing tests, and
> tell me what happened."

## Status (2026-10-14): first slice implemented, scripted model only

`orbd pilot ask "<request>" --model <openrouter-id> [--wait]`, plus `pilot show|list`, and
`pilot confirm|decline <action>`.

- **Where it runs:** Pilot runs inside agentd, using the host's OpenRouter gateway (its key
  never leaves the host). Sessions, messages and actions are journaled in host.db and resume
  after a crash.
- **Tools:** typed only: `resolve_project`, `list_projects`, `create_orb`,
  `start_investigation`, `wait_for_run`, `run_status`, `search_threads`, `propose_fix`.
- **Refusals:** there is no approve, push, deploy, destroy or credential action, and a model
  asking for one is refused and recorded.
- **Unregistered projects:** Pilot asks the user rather than guessing. Fixes start only through
  `orbd pilot confirm`, a recorded human decision. Each confirmation is single-use.
- **Reports:** a facts block is rendered from records (runs, verification criteria, reports,
  proof bundles, pending decisions). The model's summary comes after it, labelled as
  model-written.

Verified by `pilot_investigates_reports_from_records_and_fixes_only_after_confirmation`. It
covers the unknown project, the slice itself, a refused approve, an agentd crash mid-wait (one
orb and one run afterwards), the confirmation gate, a proven fix, and the single-use
confirmation.

**Not yet verified with a real model.** The OpenRouter path is the same code the live agent test
uses, but no key has been available.

Gaps 1–4 and 6–7 below are now implemented (see [proof.md](proof.md)). Gap 5 is partial: model
calls count turns and cost against a session budget, and a reply that does not say its cost ends
the session. A call lost in a crash is re-asked without recording its cost. Gaps 8 (push notifications) and 9 (Portal chat UI) remain.

The original gap analysis follows.

## 1. What exists today (to reuse, not rebuild)

The control plane is a Rust library over SQLite (`host.db`, plus one `orb.db` per orb). The
`orbd` CLI is a thin client over that library. There is deliberately no network control API.

| Need in the slice | Existing interface | Durable? | Notes |
|---|---|---|---|
| Create an orb from a repo | `Host::create_from(name, source, ref, size, snapshots)` (CLI `host create --repo URL [--ref]`) | Yes: a step machine (Registered → ContainerCreated → SourceCopied → Provisioned → Snapshotted → Started), resumable by calling again | Accepts a local path or a git URL only. Runs setup, reuses snapshots, records the contract digest, creates branch `orb/<name>` |
| Inspect project instructions | `contract::inspect` (CLI `host contract`) | Read-only | AGENTS.md, CLAUDE.md, skills, scripts, problems, digest |
| Launch an agent | `coder::create_run(&Host, &RunSpec)` (CLI `host agent start`) | Yes: `agent_runs` plus journal; agentd supervises, survives crashes | Fields: engine, permissions, budgets, network/egress, `root_goal_id` (groups related runs), `handoff_from`. One active run per orb |
| Follow progress | `agent_events` (CLI `agent watch [--follow] --json`), `agent status` | Yes | Polling only; no push notifications |
| Approvals | `agent_approvals`, `coder::decide_approval` (CLI `agent approvals/approve/deny`) | Yes | Human decisions, recorded with the user |
| Verified result | Independent verification (`verify()`), `agent_verifications`, `receipt.json` | Yes | Tests in the orb plus a fresh sandbox, with criteria |
| Explain what happened | `threads::show/context/search` (CLI `thread …`) | Yes, with provenance | Engine-neutral context: goal, status, failures, changes, recent tools |
| Learn from failure | `learning::investigate/propose/verify/review` | Yes | Human review gate |
| Other machines | `runners` + `delegate_job` | Yes | Fenced, signed jobs |
| Model access | `coder::gateway` (OpenRouter, host-held key); engine gateway (Anthropic, per-run token) | Journaled per agent run | Budgets are enforced only for agent runs |
| Coordinator pattern (Amp) | Amp's Puck / `create_thread` / `read_thread` / subscriptions | n/a | Reference design: threads as the unit of work, messages between them, event subscriptions |

## 2. Gaps the slice exposes

Each gap is ordered by how much it blocks the slice.

1. **Investigation runs cannot succeed** (blocking).
   - A run reaches `Completed` only if the change is non-empty and the verify command
     passes. An agent asked to *investigate* failing tests leaves no change, and the tests
     still fail, so the run ends `Failed` whatever it found.
   - `read-only` permission also forbids `execute_command`, so the agent cannot even run the
     tests.
   - **Needed:** a run *kind* `investigate`:
     - **Permissions:** read and non-destructive exec only. No edits, no effects, no pushes.
     - **Completion criteria:**
       - the host independently reproduces the failing command in a fresh sandbox at the
         base commit and records its output;
       - the workspace has no change;
       - the agent's report cites only failures that appear in that independent output
         (checked mechanically).
2. **Project resolution** (blocking for "repo.ing").
   - Orbs are created from a URL or path; there is no project registry or alias.
   - "repo.ing" cannot be resolved today. It is not a known URL in ImOrb, and I do not know
     which repository it means.
   - **Needed:** a `projects` table (name/alias → git URL, default ref, canonical test
     command), or Pilot asks the user for the URL and records the answer.
3. **A canonical test command** (blocking).
   - Investigations need to know how to run the tests. The contract has `scripts/`, but
     nothing records "the test command".
   - **Needed:** discover it from the contract (`scripts/check.sh` or a `test` entry), then
     from the project registry, then by asking the user; never guess silently.
4. **A durable Pilot session and plan** (blocking).
   - Nothing records a coordinator conversation or a multi-step plan.
   - **Needed:** `pilot_sessions`, `pilot_messages` and `pilot_actions`. Actions carry an
     idempotency key, intent → result, and an exactly-once journal like `agent_tool_calls`.
   - A supervisor (inside agentd) must advance plans across crashes. Waiting for a run is a
     durable state, not a sleeping process.
   - The session is a thread (new kind `pilot`), linked to its child orbs and runs through
     `root_goal_id`, and therefore searchable.
5. **Pilot's own model calls** (blocking).
   - Budgets and journaling exist only per agent run.
   - **Needed:** a journaled model gateway with a per-session budget for Pilot's reasoning,
     reusing `gateway::call`, the pricing code and reservations. It must be scriptable for
     tests, as the agent tests are.
6. **A permission boundary for Pilot itself** (blocking).
   - Pilot acts for the user, but it is still an agent.
   - **Needed:** a policy table with three tiers:
     - **Free:** read status, search threads, inspect contracts.
     - **Within quota, no confirmation:** create an orb, start an `investigate` run with
       default caps.
     - **Confirmation required:** start a run that edits code, raise budgets, grant egress,
       destroy an orb, start or stop services.
     - **Never:** approve or deny approvals (including for its own runs), push, change
       credentials or secrets, expand the network, delete anything it did not create.
   - Every Pilot action records who authorized it.
7. **Results report** (needed for "tell me what happened").
   - Today there are raw events and context JSON.
   - **Needed:** a report built from records:
     - **Facts block:** orb, run state, verification and reproduction outcome, failing tests
       from the independent run, cost, links. Rendered from data, not written by the model.
     - **Narrative:** labelled as model-written, grounded only in the thread context.
     - **Unverified claims:** marked as such.
8. **Notifications** (nice to have for the slice).
   - Only `watch --follow` polling exists. **Needed:** a session-level "notify when done"
     (CLI follow first; webhook or email later).
9. **Interface.**
   - **Needed:** `orbd pilot ask "<request>"`, `orbd pilot show|follow <session>`, and
     `orbd pilot confirm <action>`.
   - A chat UI through the Portal comes later, and only after Portal TLS and auth hardening
     (see [security-limitations.md](security-limitations.md)).

## 3. Proposed slice architecture

```diagram
┌──────────── user ────────────┐
│ orbd pilot ask "…"           │
└──────────────┬───────────────┘
               ▼
┌──────────── Pilot (in agentd, Rust-authoritative) ─────────────────────────┐
│ session + messages (thread kind 'pilot')   policy check per action          │
│ model (journaled, session budget) ──► plan of typed actions                 │
│ action journal (idempotency key, intent → result, resumable)                │
│   resolve_project → create_orb → start_run(kind=investigate) → await_run    │
│   → build_report (facts from records + labelled narrative)                  │
└──────┬───────────────────┬──────────────────────┬─────────────────────────┘
       ▼                   ▼                      ▼
  Host::create_from   coder::create_run      threads::context / receipt
  (orb + contract)    (agentd runs it;        (provenance, verification,
                       approvals stay human)   independent reproduction)
```

The actions are typed Rust calls into the same library the CLI uses, never shell commands.
Pilot never holds model credentials for child runs; those stay in the existing gateways.

## 4. Acceptance test for the slice (proposed)

The fixture repo has one failing test, with a scripted model for both Pilot and the agent.

1. `pilot ask` creates exactly one orb through `Host::create_from` and starts exactly one
   `investigate` run, grouped under the session's `root_goal_id`.
2. The agent runs the tests. An edit attempt is refused by the run kind, and the workspace
   diff stays empty.
3. The host's independent reproduction records the failing test. The run completes as an
   investigation only if the agent's report cites a failure that the reproduction shows. A
   report citing a non-existent failure is rejected.
4. The Pilot report's facts block matches the records: orb, run, failing test name, exit
   code, cost.
5. Crash agentd, Pilot or both at each step: on restart there is no duplicate orb or run, the
   plan resumes, and the history is complete.
6. Pilot is denied approve, push and destroy, and the denials are recorded.
7. An unknown project ("repo.ing" with no registry entry) makes Pilot ask the user. It does
   not invent a URL.

## 5. Open questions for the user

- **"repo.ing":** which repository is it (git URL)? Should Pilot keep a project registry of
  aliases?
- **Pilot's model:** should Pilot reason with the existing OpenRouter gateway, or with the
  Claude Code engine (API key)? The slice can be built and tested with the scripted model
  first.
- **Investigation semantics:** is "investigate" (read and run, no edits, a verified finding
  instead of a fix) the right first run kind, with "fix" as the follow-up step that needs
  confirmation?
