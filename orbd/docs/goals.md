# Persistent goals

A goal owns an approved plan, not just a conversation. Recodeing stores the plan,
admits bounded steps in parallel, checks each result independently, and recovers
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

A read-only step may explicitly set `"share_report": true` to include its final
model report in its dependency results. The host checks that the message matches
the transcript hash in the completion receipt, redacts recognized credential
patterns, and marks when redaction occurred. A missing, changed, oversized or
private-key-containing report blocks the goal rather than being guessed or
silently truncated. Reports are untrusted model claims: passing the step's checks
does not establish that the report's observations are correct. The default is
false; builders cannot opt into report sharing.

Dependencies transfer context and evidence by default. A builder can explicitly
opt into applying its dependencies' verified patches with
`"integrate_dependencies": true`. The host checks current receipt/diff/proof
integrity, requires the same source commit, and tests the complete combination in
a temporary Git index before modifying the receiving workspace. The builder then
works on that combination; its complete result still needs fresh independent
verification and its own acceptance proof. This does not authorize pushing or
deployment.

Integration is deliberately conservative: direct dependency diffs total at most
64 KiB, must combine without conflicts, and need a clean target (or the exact
previously applied combination after a crash). Dirty, partially applied,
overlapping or transitively duplicated changes block rather than being reset,
silently dropped or automatically resolved. Resolve the situation explicitly;
there is no automatic merge agent. Imported changes do not gain instruction or
skill authority: the run's instruction snapshot is taken before integration.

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
      "max_tokens": 1000000,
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
      "max_tokens": 1000000,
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
- `max_parallel` defaults to 1 for existing sequential plans. Set it between 1
  and the number of steps to admit that many ready children concurrently.
  Dependencies still wait for verified completion, and parallelism never expands
  the sum of the fixed child allocations. A child failure or goal deadline also
  requests cancellation of already admitted siblings.
- `integrate_dependencies` defaults to false and is allowed only on builders
  with declared dependencies. To combine two parallel builders, use a third
  builder from the same base commit, depend on both step IDs, and enable it.
- `share_report` defaults to false and is allowed only on read-only roles. Its
  report is limited to 8 KiB; transcripts above the transfer bounds are refused.
  Redaction is pattern-based and cannot recognize every secret. Opt in only when
  the dependent agent and its model provider may receive the report.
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
- Each step may set a positive `max_tokens` cumulative input + output allowance,
  for example `1000000` (the standalone agent default). Repeated history counts
  again on each call; this is not the model's context-window size. Omitted values
  retain the legacy 50,000-token allowance, including on older stored plans.
  The allowance is immutable with the plan and does not increase `max_usd`:
  the gateway still reserves each call against the same fixed dollar allocation,
  including uncertain-call reservations. Use a new approved plan to change it;
  resume never silently expands an existing child's authority.
- Other child settings: 20 turns, 80 tool calls, three verifications,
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

The [local workbench](workbench.md) also lists stored goals, their concurrency,
dependencies, child states and evidence. Control mode can start/resume scheduling
with explicit spending confirmation, pause scheduling, or cancel a goal. Open a
child to inspect its chat and proof. Plan creation remains in the CLI.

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

An integration can change files before the run-publication transaction commits.
After a crash in that window the step remains unbound. Recovery rebuilds the
expected Git tree from the current hash-checked dependency evidence and accepts
only an exact index/worktree match; it does not reapply patches or replay completed
parent inference. A partial application blocks for operator reconciliation.
`dependencies_integrated` records the source runs, hashes and resulting tree in
the same transaction that publishes the receiving child.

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
cargo test --test agent parallel_goal_integrates_verified_patches_recovers_and_serves -- --nocapture
```

The sequential Docker journey uses a **scripted local provider**, two real isolated orbs,
real tools, fresh verifier sandboxes and asymmetric clamp inputs. It kills agentd
after admission and before/after the completion commit. It also checks denied
researcher edits, scheduling pause, missing/tampered receipts, explicit recovery,
child pause/cancel, deadline expiry, bounded allocations, one dependency message,
and no duplicate provider requests after recovery. Evidence exports to
`target/goal-evidence/goal-clamp/`; scenario summaries to `target/failure-matrix.log`.

The parallel journey overlaps two builder requests, integrates their separately
verified modules in a third orb, kills the supervisor after patch application,
and recovers without repeating parent inference. The combined result passes a
fresh proof and serves `33` over the authenticated portal (401 with a wrong
token). A second plan makes conflicting additions: combination blocks without
changing the target or dispatching its integrator. No paid provider is involved.

This establishes the single-host orchestration path, not live-model planning
quality, second-machine recovery, external-engine containment or superiority to
another product. See the [audit and next gates](autonomous-work.md).

An operator-authorized Anthropic follow-up on 2026-10-27 independently verified
two real Haiku 4.5 builders and recovered the patch-application crash window with
all 13 parent model-call rows unchanged. The integrator then hit the fixed
50,000-token cumulative limit before verification or service registration, so
the full goal and combined HTTP checks did not pass. This local development
experiment does not qualify the release acceptance driver; see the audit for
retained failures, token-priced cost estimates and remaining context limits.

After making the cumulative allowance explicit, an operator-authorized rerun
changed only disposable orb identities and `max_tokens: 1000000` per child.
The same instructions, checks and $1.50 allocation completed: all three fresh
proofs passed, the integration crash recovered without changing any of the 18
parent call rows, and authenticated HTTP returned computed `{"score":8}` (wrong
token: 401). The integrator used 224,924 cumulative tokens across 17 turns.
Reported tokens imply $0.387876, with no lost/replacement calls. Evidence is in
`target/live-goal-evidence/token-budget-2678a7ef43/`. This is a passing local
development scenario, not exact-head release qualification or a general coding
quality benchmark; earlier failures remain retained.
