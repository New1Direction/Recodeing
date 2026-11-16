# How Recodeing workspaces work

**The model proposes work; the Rust host decides what may run and whether the result verifies.**
The workspace and its worker can restart without making the model's memory the source of truth.

## The ownership boundary

```diagram
┌──────────────────── Trusted Linux host ─────────────────────┐
│ orbd CLI + agentd                                           │
│ Rust policy, journal, API gateway, approvals and verifier   │
│ host.db + host-only provider credentials                    │
└────────────┬─────────────────────────┬──────────────────────┘
             │ fenced tasks            │ export diff + checks
             ▼                         ▼
┌────────────────────────┐  ┌────────────────────────────────┐
│ Managed project orb    │  │ Disposable verification orb    │
│ source + tools + worker│  │ base snapshot + proposed diff  │
│ orb.db + task artifacts│  │ protected checks restored      │
└────────────────────────┘  └────────────────────────────────┘
```

Both containers use the managed isolation profile. The host owns `host.db`; project code
does not get the host's provider key or Docker socket. The first-party Bun reasoning loop
runs on the host with a scrubbed environment; model-requested commands run in the orb.
This is not a claim that the orb's writable files or tool output are trustworthy.

## What happens during a coding task

1. **Record the contract.** The host captures the base commit, project instructions, skill
   admission manifest, verification command, restrictions and resource budgets. Skill metadata
   and resource hashes are pinned; runtime loading cannot silently adopt updates. Workspace
   ownership is checked in the same write transaction that publishes the run.
2. **Journal a model request.** Reserve its maximum accounted cost before dispatch. Keep the
   returned response and usage. A completed response can be replayed from the journal.
3. **Authorize a tool call.** Accept calls from the recorded model response, classify them,
   apply policy, and request a human decision where needed. Dispatch into the orb with a
   stable task identity and fencing token.
4. **Verify independently.** When the agent proposes completion, run the declared checks in
   the working orb and again on base + diff in a fresh snapshot-backed container. Apply
   proof criteria, protected paths, supported test mutation checks and configured review.
5. **Publish evidence.** Write the receipt durably before exposing `Completed`; commit its
   pointer and hash with completion. Failed verification can return findings to the writer
   within the original limits.

An investigation completes differently: it must leave source unchanged and its report must
match an independent reproduction, which may intentionally fail. A linked fix must reverse
that failure, including a failing unchanged-base control. See [proof contracts](proof.md).

The host also derives a narrow failure-cycle guard from durable tool results, emits bounded
test-integrity warnings before more inference and at final verification, and compares a
settled pause's source observation on resume. Changed/unknown freshness queues reinspection
guidance; it does not authorize replay. These signals supplement, not replace, approval and
verification boundaries. See [agent internals](agent.md) and [skill provenance](contractor-skills.md).

## Why “immortal” does not mean “retry everything”

| After an interruption… | Recovery behavior |
|---|---|
| A completed response/tool result is in the journal | Reuse recorded evidence |
| A fenced task is still live | Reattach to that task rather than submit another |
| An edit's pre/post hashes identify its outcome | Reconcile whether it was applied |
| A potentially effectful command's outcome is uncertain | Pause for an explicit operator decision |
| A model request may have been billed but its result was lost | Pause, retain the reservation, require an identity-bound replacement authorization |
| Verification crashed before publication | Verification may repeat; do not claim exactly-once verification |

A **fencing token** is an increasing ownership number. A stale worker cannot publish a valid
completion for a newer claim. Atomic file moves and fenced SQLite transitions resolve task
ownership; hashes bind receipts to artifacts. These mechanisms constrain the tested failure
cases—they do not make arbitrary external systems transactional.

## Setup, snapshots and activation

`.agents/setup` prepares dependencies before activation. A successful, cacheable setup can
be committed into a Docker snapshot. Its key includes environment inputs such as source,
setup, lockfiles, image and hook configuration. Runtime state mounts and secrets are excluded.
`.agents/resume` runs at activation/wake, not on a mere supervisor reconnect.

Snapshots speed up environment preparation; **they are not continuous workspace backups**.
Runtime installs and edits do not modify the reusable base. See [snapshot contract](snapshot-contract.md)
and [supervisor details](supervisor.md).

## Network and trust

Managed orbs stay on a default-deny internal Docker bridge during setup, idle periods and
runs. The host installs and reads back its nftables rules. Missing isolation prerequisites
fail closed. Granted HTTPS traffic passes through an authenticated, destination-scoped,
time-bounded CONNECT proxy. Host/cross-orb/metadata destinations are denied by the profile.

The boundary is still a shared Linux kernel. Host root/Docker can defeat it; secrets are
plaintext in private host files; portal transport has no built-in TLS; tool receipts inside
the orb can be influenced by code there. The independent verifier reduces reliance on that
workspace, but finite checks do not prove general correctness or malicious-code safety.
Read the [complete security limitations](security-limitations.md).

## Glossary

| Term | Meaning |
|---|---|
| Recodeing / `orbd` | Project name / workspace-host executable name |
| Orb | A managed project container, its workspace and durable per-orb state |
| Run | One bounded agent task with a model, goal, limits and recorded history |
| Task | A lower-level fenced worker execution, such as running a test command |
| Supervisor / agentd | Per-orb process manager / host coding-agent supervisor |
| Activation | A recorded start/wake epoch; distinct from reconnecting a crashed supervisor |
| Receipt | A host-produced record binding a run to its usage, journal, diff and verification |
| Proof bundle | Checks, logs, criteria, manifest and diff retained for reinspection |
| Negative control | A check run without the proposed fix that must detect the original failure |
| Thread | Searchable history derived from authoritative run records and linked evidence |
| Portal / egress | Authenticated access into a service / controlled HTTPS access out of an orb |

[Documentation index](README.md) · [Agent internals](agent.md) · [Platform reference](platform.md)
