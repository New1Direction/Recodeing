# Persistent goals

A goal owns an approved plan, not just a conversation. ImOrb stores the plan,
admits one bounded step at a time, checks each result independently, and recovers
from its journal after the supervisor stops.

**Scope:** one Linux/Docker control host, first-party engine, 1–8 agents in distinct
orbs. The operator supplies the plan. This is not autonomous plan generation, a
distributed scheduler, or permission to deploy anything.

## What happens

```diagram
┌────────────────┐    ┌────────────────┐    ┌────────────────┐
│ Approved goal  │───▶│ Research orb   │───▶│ Builder orb    │
│ Fixed limits   │    │ Read + checks  │    │ Patch + checks │
└────────────────┘    └────────────────┘    └───────┬────────┘
                                                  │
                                          ┌───────▼────────┐
                                          │ Verified result│
                                          │ Diff + receipts│
                                          └────────────────┘
```

Each child run inherits `root_goal_id`. Each dependency edge receives exactly one
host-authored `VerifiedResult` message when its consumer is admitted. It contains
the run ID, receipt/diff/proof hashes, verification outcomes and diff text. Full
logs remain in the proof bundle instead of being repeated on every model turn.
Diff contents are untrusted data, not additional authority.

**A dependency does not apply its patch to another orb.** The receiving agent gets
context and evidence. The final result is a set of verified step artifacts, not
an automatically integrated branch. Acceptance, applying patches, pushing and
deployment remain separate actions.

## Create and start a goal

First prepare two distinct orbs from committed source, as in
[Getting started](getting-started.md). Configure a host-held API key and choose
available model IDs as in [Coding workflow](coding-workflow.md). No key belongs
in the plan or the orbs.

This example assumes a Bun project whose original arithmetic tests already pass.
Save as `goal.json`, replace `YOUR_MODEL_ID`, and adapt the commands to your repo:

```json
{
  "objective": "Inspect the arithmetic, then add clamp in a separate workspace",
  "acceptance": "Keep existing behavior; clamp handles both bounds",
  "max_usd": 1.0,
  "deadline_secs": 600,
  "steps": [
    {
      "id": "inspect",
      "role": "researcher",
      "orb": "research",
      "instruction": "Read src/math.ts without editing. The host runs the checks.",
      "model": "YOUR_MODEL_ID",
      "max_usd": 0.2,
      "verify": "bun test test/math.test.ts",
      "proof": {
        "criteria": [
          {
            "id": "baseline",
            "description": "Original arithmetic passes",
            "command": "bun test test/math.test.ts"
          }
        ]
      }
    },
    {
      "id": "build",
      "role": "builder",
      "orb": "builder",
      "instruction": "Add clamp(value, min, max), reject min > max, and add tests.",
      "model": "YOUR_MODEL_ID",
      "max_usd": 0.8,
      "depends_on": ["inspect"],
      "verify": "bun test",
      "protect": ["test/math.test.ts"],
      "require": ["src/", "test/"],
      "proof": {
        "criteria": [
          {
            "id": "bounds",
            "description": "Interior and asymmetric bounds are correct",
            "command": "bun -e 'const {clamp}=await import(\"./src/math.ts\"); if(clamp(3,-2,8)!==3 || clamp(-9,-2,8)!==-2 || clamp(14,-2,8)!==8) throw Error(\"bounds\"); let threw=false; try { clamp(0,4,-1) } catch(e) { threw=e instanceof RangeError } if(!threw) throw Error(\"range\");'",
            "negative_control": true
          }
        ]
      }
    }
  ]
}
```

```bash
# Stores the immutable plan. This does not dispatch a model.
orbd host goal create --id arithmetic --file goal.json
orbd host goal show arithmetic

# Starts/resumes scheduling within the fixed allocations. This can spend money.
orbd host goal start arithmetic --confirm-spend
# Run the existing supervisor in another process if it is not already running.
orbd host agentd
```

Identical creation with the same ID is idempotent. A changed plan under that ID
is refused. A goal cannot adopt an existing set of runs under a new budget.
Creating a draft starts its wall-clock deadline; waiting in Draft or Paused does
not extend it. To change the plan or limits, authorize a new goal.

## Plan rules

- Dependencies must name distinct earlier steps: an ordered DAG, no cycles or
  recursive delegation. At most eight steps; each uses a distinct orb.
- Each step needs a role, model, positive finite allocation, verification command
  and at least one executable proof criterion. Allocations must sum to no more
  than the goal's budget. Unused money is not reassigned automatically.
- `builder` uses the existing `change` run kind and standard tool policy.
  `planner`, `researcher`, `reviewer` and `verifier` use `check`: read-only tools,
  no shell or edits, no automatic push. The host executes declared checks.
- A check run must leave the workspace unchanged. A change run must produce a
  nonempty diff. Both retain fresh independent checks, protected-file checks,
  proof criteria and supported test-vacuity auditing.
- Reviewer/verifier model IDs must differ from every builder's model. A named
  reviewer role does not itself provide a semantic review verdict. The existing
  opt-in [different-model review gate](contractor-skills.md) is separate.
- Child run settings: 20 turns, 80 tool calls, 50,000 tokens, three verifications,
  60-second tool timeout, and the earlier of child/goal deadlines. Runner jobs
  are disabled for this slice. Registered project restrictions still apply.
  Existing token accounting checks the threshold before another turn; a returned
  final turn can cross it. This is not a strict vendor-side response token cap.

These checks bound execution; they do not establish that a model's prose is
correct. Good acceptance commands remain essential. Plans and commands are
operator-authorized input, not safe to accept from untrusted users.

## Inspect and control

```bash
orbd host goal list
orbd host goal show arithmetic
orbd host goal pause arithmetic
orbd host goal cancel arithmetic
```

`show` returns schema-versioned JSON: state/reason, completed/total steps, child
run IDs, known cost and lost-cost upper bounds, result messages, and current
evidence validity. Use child IDs with `orbd host agent status`, `receipt`, `diff`
and `proof --json` for the existing detailed inspection surfaces.

| State | Meaning |
|---|---|
| Draft | Stored, no dispatch authorized |
| Running | May admit the next ready step within the plan |
| Paused | Future admission stopped; an already admitted child keeps its authority |
| Blocked | Operator decision or valid evidence required; no automatic child retry |
| Completed | Every step completed with hash-checked, passing evidence |
| Failed | A child failed/cancelled or the goal deadline expired |
| Cancelled | Scheduling stopped and child cancellation requested |

**Pause is scheduling pause, not a stop button for existing work.** Pause the
child run separately if needed. Cancel requests cancellation of active work and
directly cancels a paused child. It cannot undo an already completed external
effect. Stopped supervisors process cancellation when reconciliation resumes.

`start --confirm-spend` resumes goal scheduling but never overrides a paused or
uncertain child. Resolve that child's outcome through existing run controls
first. Goal-owned runs cannot be continued with unplanned follow-up instructions.

## Recovery and evidence

Step binding, child publication and dependency-message delivery commit together
in the existing `BEGIN IMMEDIATE` run transaction. Restarting after admission
finds that run; it does not create a replacement. The contractor's existing tool
fences, model-request journal, reservations and uncertainty rules still govern it.

Before admitting a dependent or marking a goal complete, the host checks the
receipt, diff and proof bundle against hashes anchored in `host.db`. Missing or
changed evidence blocks progress. A dependency diff above 64 KiB also blocks:
it is not silently truncated. An explicit restart after restoring valid evidence
does not rerun completed agents.

Completion is historical: deleting an artifact afterward does not rewrite that
history. `show` rechecks it and reports `evidence_valid_now: false`. Always inspect
that field as well as the goal state. Host database loss/corruption is not covered
by artifact hashing or Docker pause; this slice does not preserve RAM across host
loss or provide replicated state.

## Reproduce the acceptance check

On a disposable Linux/Docker host with the documented isolation prerequisites:

```bash
cargo build --tests
cargo test --test platform goals_
cargo test --test agent persistent_goal_coordinates_isolated_agents_and_survives_crash -- --nocapture
```

The Docker journey uses a **scripted local provider**, two real isolated orbs,
real tools, fresh verifier sandboxes and asymmetric clamp inputs. It kills agentd
after admission and before/after the completion commit. It also checks denied
researcher edits, scheduling pause, missing/tampered receipts, explicit recovery,
child pause/cancel, deadline expiry, bounded allocations, one dependency message,
and no duplicate provider requests after recovery. Evidence exports to
`target/goal-evidence/goal-clamp/`; scenario summaries to `target/failure-matrix.log`.

This establishes the single-host orchestration path, not live-model planning
quality, second-machine recovery, external-engine containment or superiority to
another product. See the [audit and next gates](autonomous-work.md).
