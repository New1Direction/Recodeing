# Autonomous work: audit and next gates

Audit date: 2026-10-26. The goal is persistent, bounded work—not an Amp skin.
Keep existing mechanisms unless a replacement demonstrably removes complexity,
improves a measurement or supplies a missing capability.

## Follow-up: coordinated work (2026-10-27)

The [goal follow-up](goals.md) adds opt-in bounded parallel children, verified
dependency-patch integration and workbench inspection/control. It supersedes
the original sequential-only and no-goal-UI scope statements below; the audit
and release/hardware gates remain historical evidence, not new qualification.
Integration still refuses conflicts and independently verifies the final result.

The Nakama source review pinned `ahmadrosid/nakama` at
`84b96c8bf5694af2cd9509f749e7e93c016e1b94` (MIT). Useful mechanisms are separate
replay-safe action classification, bounded handoffs, invocation-time grant
revalidation, approval of exact executable skill bytes, and structured receipts
before summaries. Retain ImOrb's transactional host authority and fresh-sandbox
proof rather than importing Nakama's process-local queues or its Bun/PM2/provider
dependency stack. No Nakama source or dependencies were copied. Any future
substantial copying must retain its MIT copyright and permission notice.

## What was already here

| Capability | Existing owner | Decision |
|---|---|---|
| Workspaces, snapshots, pause/wake | `host`, `snapshot`, `supervisor` | Reuse. Suspension preserves a live container's memory, not memory after host loss |
| Durable tools, fencing, recovery | `tasks`, `spool`, `coder` | Reuse. Unknown outcomes require reconciliation, never blind replay |
| Conversation and lineage | `threads`, `agent_runs.root_goal_id` | Reuse. A lineage label alone was not a durable plan |
| Spend/turn/token limits, approvals | `coder`, host-held credentials | Reuse for every child; do not create another spending authority |
| Independent checks and evidence | `proof`, receipts, test-vacuity audit, optional cross-model review | Reuse; model success prose is insufficient |
| Remote machines | `runners`, `runner/` | Registration, identities, capabilities, leases, fencing and reconnect already exist. Real Mac qualification remains open |
| Investigation-first coordination | `pilot` | Keep separate. Do not start a second natural-language reasoning loop |
| Engine adapter | `engine` | Historical adapter exists but is disabled. Tool flags alone are not OS containment |
| Local review/control surface | `inspection`, `workbench` | Reuse later; no new goal UI in this slice |

The missing piece was a durable owner above individual runs: an immutable plan
with dependencies, fixed aggregate allocation, progress and a final evidence
gate. [Persistent goals](goals.md) adds that piece and delegates execution to the
existing contractor. It does not replace the contractor or runner protocol.

## Public references, not measured competitors

These are source/documentation observations, not hands-on comparative results.
No benchmark against a hosted product was run, no private implementation was
reverse-engineered, and no dependency was added from these projects.

| Reference | Public evidence | Useful lesson and boundary |
|---|---|---|
| [Amp](https://ampcode.com/docs) | Multi-model coding agent, threads, orbs and clients | Compare complete user journeys eventually. Public feature descriptions do not establish either product's reliability or cost on the same workload |
| [Shiitake](https://github.com/fungi-computer/shiitake) | MIT; durable SQLite sessions, admission identities, uncertain-send fences, host authority and bounded delegated settlement | Keep host ownership and explicit uncertain outcomes. ImOrb already implements analogous journals/fences; adding a second durable runtime would duplicate them |
| [Oyster](https://github.com/oyster-to/oyster) | AGPL-3.0 with separate trademark restrictions; workspace/session aggregation, MCP and memory synchronization | Useful interface reference, not a drop-in dependency. No code copied or adopted |
| [Fungi](https://fungi.computer/) | Hosted agent computers, inbox and cross-device/automation descriptions | Evaluate the persistent-work experience through permitted public interfaces. Website descriptions are not evidence of crash safety or superior performance |

Primary source READMEs used for the open-source audit:
[Shiitake](https://raw.githubusercontent.com/fungi-computer/shiitake/main/README.md)
and [Oyster](https://raw.githubusercontent.com/oyster-to/oyster/main/README.md).
These links can change; the claims above describe the audit, not a pinned vendor
contract. Existing pstack-derived skills keep their original MIT attribution.

## Dependency order

1. **Single-host goal slice — implemented; qualification is local/scripted.**
   Store an operator-approved plan, run two isolated agents sequentially, send
   verified dependency results, independently check the outcome, and survive
   process interruption without duplicate work. The goal acceptance journey
   includes three real SIGKILL boundaries and negative evidence controls.
   Close the [preview release gates](developer-preview.md#release-checks) first;
   local tests do not waive exact-head CI or live-provider acceptance.
2. **Real Mac→Linux persistent goal — first after release qualification.**
   Start and inspect a Linux-owned goal from a real Mac over a private connection.
   Disconnect, interrupt the supervisor separately, reconnect to the same work,
   and reconcile spending and independent proof. If native Mac work is needed,
   qualify existing runner enrollment, leases and stale-fence rejection on
   hardware before extending goal delegation. Current goal children cannot
   delegate runner jobs; an ordinary runner test is not goal acceptance. See the
   [two distinct journeys and evidence requirements](research/infrastructure-audit.md#mac-milestone-what-must-actually-run).
3. **Additional engines.** Only after the previous stage passes: isolate one
   adapter at the OS boundary, prove host/cross-orb/credential denial, bind every
   action to Rust approvals and budgets, then test crash/uncertain usage recovery.
   Amp, Codex and Claude Code are not enabled by naming them in a plan.
4. **Scheduling and triggers.** Persist occurrence identity, duplicate delivery
   controls, missed-event policy, cancellation and fixed spend authority. Restart
   must neither lose an occurrence nor pay for it twice. Do not add an unbounded
   polling agent to approximate this.
5. **Goal interface.** Expose existing goal state through authenticated controls;
   show child work, approvals, costs, evidence and explicit unknown outcomes. Add
   the terminal/diff/preview experience without putting authority in the client.
   Design around tested workflows rather than copying a competitor's chrome.

Read-only MCP is a small independent inspector improvement, not the next main
milestone. Evaluate MadSim and cargo-crap as testing aids, not replacements for
the scheduler; the [tool assessment](research/infrastructure-audit.md#testing-tools-not-a-runtime-replacement)
states what was actually run and what remains unmeasured.

This order is deliberate. A planner role currently inspects within a supplied
plan; it does not write an executable roster and grant it authority. The final
goal result is not an automatic multi-branch merge. Free-form inter-agent chat,
recursive spawn, concurrent child execution, automatic patch integration,
replicated host state and recovery after physical host loss remain out of scope.

## Before and after

Before this slice, runs could share `root_goal_id`, but there was no durable goal
record, approved dependency plan, atomic step admission or aggregate allocation
contract. Now these have CLI and Docker acceptance coverage. Existing uncertain
request handling and independent proof machinery remain the authority.

Validation caught two implementation errors rather than hiding them:

- A researcher initially used a change contract and failed the nonempty-diff
  gate. An explicit check-only kind now requires an unchanged workspace; the
  original change and investigation contracts were not weakened.
- Passing nested mutation logs in every dependency message exhausted the
  50,000-token ceiling. Messages now pass compact outcomes and hashes; full
  evidence stays available in the proof bundle. The ceiling was not increased.

Neither scripted-provider accounting nor local elapsed time is an actual vendor
bill or a comparative performance benchmark. Initially live-provider goal recovery
was unverified. An operator-authorized local experiment on 2026-10-27 used Haiku 4.5
and GPT-4.1-mini through OpenRouter, then GPT-OSS 120B/20B through Groq's compatible
endpoint. It found and fixed a deprecated request-field compatibility error, but
OpenRouter credit exhaustion and Groq's 8,000-token/minute limit blocked completion.
GPT-4.1-mini also omitted required tool paths, then claimed completion; independent
proof rejected its empty change. These are retained failures, not live acceptance.
The initial temporary controller was automatically restarted by the managed
service; two additional OpenRouter attempts were rejected. A one-shot controller
guard prevented further automatic experiments. Accounting retains all rejected or
unsettled reservations, not just completed calls. No release guards were waived.

The strict-provider regression also exposed the obsolete field in Pilot's
separate request path; both callers now omit it. The broader agent run passed 24
tests with one Pilot failure and four ignored tests. After that fix, the Pilot
crash scenario failed once with a paused child, then passed on diagnostic rerun;
the intermittent failure's cause remains unverified. Final fast checks passed.

### Anthropic follow-up (local development, not release qualification)

The operator supplied an API key through masked secret entry. Free model/tool
preflight passed. Two bounded Haiku 4.5 experiments cost an estimated $0.274772
from reported tokens at configured prices; no model attempt was lost or retried.
The first failed its fixed 50,000-token child limit. The second kept all checks
and limits, but requested concise tests and batched independent work:

- Both isolated builders completed with independent proofs and valid digests;
  real provider calls overlapped for up to 5.544 seconds.
- SIGKILL after dependency patch application rolled back integrator publication.
  Restart published one integration event; all 13 parent model-call rows remained
  unchanged. This is live evidence for that specific recovery window.
- The integrator failed at 56,261 cumulative tokens against the 50,000-token
  limit, before independent verification or service registration. The goal did
  **not** complete, and the combined HTTP/portal checks were not reached.

This exposes a context-efficiency gap, not a lack of API access or dollar budget.
Context handling needs work before claiming reliable end-to-end live goals; the
limits and completion gates were not relaxed to obtain a passing result. Evidence
is retained under `target/live-goal-evidence/anthropic-68700d4eb3/`, including the
failed integrator. Temporary credentials, test orbs and controllers were cleaned
up. The operator's personal Amp secret remains available for authorized testing.

### Explicit token-budget rerun

Goal steps now accept an immutable positive `max_tokens` allowance. Omitted
values keep the old 50,000-token authority; no stored plan silently expands.
This separates cumulative-token allocation from dollars, not context compaction.
The gateway's per-call dollar reservation, uncertain-call accounting, fixed child
allocations, turn/tool/deadline limits and independent completion gates remain.

The operator authorized a rerun of the same three-orb Haiku scenario. Only orb
identities and explicit 1,000,000-token allowances changed; instructions, models,
acceptance commands, injected crash point and the $1.50 goal allocation
($0.45/$0.45/$0.60) were unchanged. The result was **Completed**:

- Both builders ran concurrently (provider overlap 5.411 seconds). All three
  children passed fresh independent checks, negative controls and bundle hashes.
- The integrator used 224,924 cumulative tokens over 17 turns, passed 35 tests in
  its fresh verifier, and registered the service. Authenticated HTTP returned
  computed `{"score":8}`; a wrong token returned 401. The generated application
  was inspected to confirm it calls `score`, not a hard-coded response.
- SIGKILL at `goal.dependencies_after_apply` recovered with one integration
  event and all 18 parent model-call rows unchanged. All 35 calls completed on
  attempt one; none were lost or replaced.
- Reported tokens imply $0.387876 at configured prices, not a billing receipt.
  Conservative campaign accounting including earlier providers is $0.86463615,
  leaving approximately $4.13536 of the original $5. Paid testing stopped.

Evidence: `target/live-goal-evidence/token-budget-2678a7ef43/`. Temporary host
credentials, orbs and controller were removed; the actual key was absent from
retained evidence. Fast checks and three targeted Docker journeys passed,
including a regression crossing 50,000 tokens and the strict $0.02 spend gate.
This validates this local scenario, not exact-head release qualification,
general autonomous reliability or superiority over another agent.

### Local qualification result

`ORBD_ISOLATION_DISPOSABLE=1 scripts/check.sh --full` finished with **90 Rust tests
and 15 TypeScript tests passed, 7 explicitly ignored**. The ignored cases still
include live providers, disabled external engines and unavailable runner hardware
or toolchains. The no-Docker plan check is also part of `scripts/check.sh`.

The run used this E2B orb's existing Docker group/port-443 fixture prerequisites
and a temporary exact-address route for the controlled `169.254.170.2` fixture;
the route was removed afterward. No production boundary or provider was changed.

An earlier full attempt failed `crash_after_inbox_write_revokes_unstarted_job`
before activation: the first supervisor reported its lock held. The unchanged
test passed in isolation and in the full rerun. Follow-up reproduced the same
failure by pausing the real status CLI immediately after its successful exclusive
flock: `/proc/locks` identified the status PID as the holder, and startup exited 1.
Lock observation now reads that kernel table without taking the lock. With status
paused at its new query, startup reaches Active and status holds no FLOCK. The
lifecycle regression also verifies observation with a read-only lock file; the
existing second-supervisor rejection remains enforced. The original failed run's
holder was not captured; its log is retained, not retroactively declared passing.

## Comparison protocol to run later

Use identical committed repositories, tasks, independent acceptance commands and
starting environments. Record versions/model IDs, permission settings, allocated
and actual spend, failures and operator interventions. Run repeated attempts and
retain every failed attempt—not only successful receipts.

Measure verified completion rate; recovery correctness and duplicate external
effects at declared interruption points; denied isolation probes with allowed
controls; total paid cost per independently successful task; execution overhead;
and the number/time of manual interventions. Do not substitute subjective visual
similarity for ease-of-use measurements. A product whose public interface cannot
exercise a particular fault gets **not measured**, not an invented zero or a win
for ImOrb. No claim that ImOrb beats Amp or Fungi is supported yet.
