# Shared knowledge and failure learning (Spike 002C.4)

Knowledge builds up in two places, and the boundary between them matters:

| Where | What | Who changes it |
|---|---|---|
| **Git** | Reviewed rules (`AGENTS.md`), skills, scripts, regression tests, docs | People, through reviewed merges |
| **ImOrb** | Execution history, decisions, failure evidence, investigations, proposals, linked threads | Recorded automatically, with provenance |

Agents can read both. Agents can *propose* changes to the Git side, but never apply them.

## The project contract

| Path | Purpose |
|---|---|
| `AGENTS.md` | Shared agent instructions, for every engine |
| `CLAUDE.md` | Claude Code entry point; must refer to `AGENTS.md` |
| `.agents/setup` | One-time environment preparation (content-addressed snapshot) |
| `.agents/resume` | Activation and wake behaviour |
| `.agents/skills/<name>/SKILL.md` | Reusable skills (`name:` and `description:` frontmatter) |
| `scripts/` | Canonical build and verification commands |
| `docs/` | Architecture, decisions, failures, incidents |

`orbd host contract --orb-name O` inspects an orb's workspace. It reports:

- every contract file with its hash and exec bit;
- the skills index;
- the orb's branch;
- problems, such as a missing `AGENTS.md`, a `CLAUDE.md` that does not refer to it, a
  non-executable `setup` or `scripts/*.sh`, or a skill without frontmatter;
- a **contract digest** over the instruction-bearing files.

When an orb is created:

- **Own branch:** it gets its own branch, `orb/<name>`. The workspace is the orb's own copy,
  either a clone or restored from the shared snapshot.
- **Contract recorded:** its digest is stored, so two orbs of the same commit provably start
  with identical instructions, and orbs created after a reviewed merge provably get the
  update.
- **One agent per tree:** only one agent run may be active on an orb's working tree at a
  time. A second `agent start` on the same orb is refused.

Every run, with either engine, starts with the same project instructions: `AGENTS.md`
(bounded) and the skills index, read from the orb. The run records the contract it saw in
`run_started` (`contract.digest`, `agents_md_sha256`).

## Failure learning

```diagram
┌─────────────┐  investigate  ┌───────────────┐  propose  ┌─────────────────┐
│ failed run  ├──────────────►│ investigation ├──────────►│ proposal        │
│ (thread)    │  facts with   │ 1-6, linked   │           │ Proposed        │
└─────────────┘  provenance   └───────────────┘           └────────┬────────┘
                                                                   │ regression_test | script:
                                                                   │ verify in fresh sandboxes
                                                                   ▼
               human merge ◄── patch ◄── Approved ◄── human review ◄── Verified (fails on broken,
               (Git)                                                    passes on fixed)
```

`orbd thread investigate <run> [--assumption "…"]` builds the record from the journal:

1. **What failed:** failing test results and verifications, ambiguous or refused calls, each
   with an `agent_events` pointer.
2. **Which change introduced it:** the run's changed paths, its edits, the final diff (path
   and sha) and earlier commits on those paths (`find_related_changes`).
3. **What the agent was trying to do:** the goal.
4. **What context it had:** engine, model, permissions, the contract digest it was given, and
   any handoff.
5. **Which assumption was wrong:** stated by a person (`--assumption`, or
   `thread assume <id> "…"`). It is never generated; until stated it reads "not determined
   (requires review)".
6. **What would prevent a repeat:** the proposals linked to the investigation.

The investigation is indexed into the run's thread and can be found with `thread search`.

### Proposals

There are two ways to create a proposal:

- **Operator:** `thread propose --investigation <id> --kind regression_test|agents_rule|skill|script|doc --path … --mode create|append|replace --file … --rationale …`.
- **Agent:** the `propose_improvement` tool. These proposals are recorded as
  `created_by = agent:<run>`.

Paths are restricted by kind: rules go to `AGENTS.md` or `CLAUDE.md`, skills under
`.agents/skills/`, scripts under `scripts/`, docs under `docs/`. A proposal is written against
the **committed** version of the file.

**Trusted verification** applies to regression tests and scripts:

```
thread proposal-verify <id> --broken-run <failed run> --fixed-run <fixing run> --command "bun test test/x.test.ts"
```

The command runs twice, in fresh sandboxes from the snapshot, each time with the proposal
applied:

- on the **broken** run's final diff, where it must **fail**;
- on the **fixed** run's final diff, where it must **pass**.

A test that passes on the broken change proves nothing, so it ends up `VerificationFailed`.

**Human review:** `thread proposal-approve <id>` or `proposal-reject`.

- Regression tests and scripts can only be approved after they reach `Verified`.
- Rules, skills and docs need a person's review; there is no execution check for prose.
- Approval only **exports a patch** (`$ORBD_HOME/proposals/<id>.patch`, `git apply`-able).
  Nothing is applied to a workspace and nothing is pushed. Merging is a normal reviewed Git
  change.
- Agents have no approve tool.

## Tests

| Test | Proves |
|---|---|
| `shared_knowledge_is_inherited_isolated_and_updated_only_by_reviewed_merge` (Test 2) | Two orbs: same contract digest and setup (the second restored from the snapshot), separate branches. A second agent on one tree is refused. The agent's rule stays a proposal and `AGENTS.md` is untouched. After approval and a reviewed merge, a recreated orb has the new rule and regression test, and a new digest |
| `failure_learning_investigates_and_verifies_a_regression_test_before_review` | A failed run is investigated (all six parts; linked; searchable). A real regression test fails on the broken change ("Expected: 5, Received: 10") and passes on the fix. A tautological test fails verification. Unverified or failed proposals cannot be approved. Approval exports an applicable patch and changes no workspace |
| `crash_during_task_reconciles_services_and_keeps_history_complete` (Test 4) | agentd SIGKILLed and the orb container killed mid-command. The service is reconciled. The interrupted command is paused, not replayed, then resolved by a human and verified. Events are contiguous and unchanged; the thread timeline is complete |
| `learning::tests` (unit) | Whole-file patches apply with `git apply`, including a missing final newline. Path scoping by kind |

## Limits

- The contract is checked and recorded, not enforced. An orb without `AGENTS.md` still works
  and the missing file is reported as a problem.
- Verification is by execution only, so only tests and scripts get it. Rules and skills rely
  on human review.
- The broken and fixed states are runs' final diffs. Verifying against arbitrary commits is
  not implemented.
- "Which change introduced it" lists the run's change and earlier history of the touched
  paths. It does not bisect.
