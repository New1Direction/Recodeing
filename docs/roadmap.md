# ImOrb roadmap

> **Current reader note (2026-10-26):** the dated milestones and campaign records below are
> historical. Managed-orb default-deny host/cross-orb/metadata isolation is now implemented
> and locally tested; the external Claude Code engine is disabled, not delivered as an
> available hardened engine. Contractor playbooks, Agent Skills, declared verification,
> mutation auditing and opt-in different-model review are integrated. See
> [security limitations](security-limitations.md), [contractor evals](contractor-evals.md)
> and the [documentation index](README.md). Historical spending ceilings are not new
> dispatch authorization. Independent exact-head CI remains a separate release gate.

## Current direction: persistent autonomous work

The latest mission is not an Amp clone. The [audit and dependency order](autonomous-work.md)
supersede the interface-first ordering below. The first [persistent-goal slice](goals.md)
adds durable operator-approved plans above the existing contractor: isolated agents,
fixed allocations, dependency evidence and crash recovery. Qualification is single-host
and scripted-provider only. Close the [preview release gates](developer-preview.md#release-checks)
first. Then prove a real Mac controlling a persistent Linux goal through disconnection,
fencing, recovery, spending reconciliation and independent checks. Native Mac delegation,
if needed, must reuse the existing runner and be qualified separately. Read-only MCP is
a small independent improvement, not this milestone. MadSim and cargo-crap are being
evaluated as testing aids, not a reason to replace the runtime or scheduler. The
[current acceptance plan](research/infrastructure-audit.md#dependency-ordered-implementation-plan)
records the evidence required before later engine, scheduling or interface work.

## Earlier replacement-work priorities

The goal is a coding environment people can rely on, not visual parity or an
unmeasured claim to be better than Amp. Keep the existing contractor, journal and
isolation boundary. Each addition must simplify the product, improve a measurement,
or enable a missing workflow.

1. **Reliable delivery:** repeated rejected uploads receive their HTTP error;
   duplicate/lost-response commands do not repeat work; the full disposable-host
   suite passes. Preserve failed runs. Live-provider recovery remains a separate
   gate requiring an explicitly authorized provider/budget and retained usage.
2. **Useful chat feedback:** show real tool status and recorded output in chat,
   including failed/uncertain outcomes. Preserve expanded rows, keyboard focus,
   drafts and reconnect behavior. Do not animate saved replies and call it streaming.
3. **True streaming:** expose provider deltas with explicit partial/uncommitted
   status, bounded buffering and safe reconnect semantics. An interrupted stream
   must not complete a turn, invent usage, or automatically repeat inference.
4. **Shared terminal:** connect to the same isolated project workspace with explicit
   authority and lifecycle handling. Prove read-only users cannot send input and
   reconnect never repeats a command. A host shell is not an acceptable shortcut.
5. **Review in context:** readable file-level diffs, proof beside the change, and
   preview annotations tied to the correct run/revision. Keep acceptance separate
   from applying changes, pushing or deployment.
6. **Compare actual work:** run the same authorized task set, repository revisions,
   checks and budgets; report human acceptance, first-attempt success, total cost
   including failures, elapsed time and interventions. Until then, comparative
   coding quality and performance remain unknown.

These are acceptance gates, not a claim that all six are delivered. External
engines stay disabled until their OS isolation boundary has independent evidence.

## Historical record

Status as of 2026-10-15. The published cutover baseline is GitHub `main` at
[2aa2241](https://github.com/New1Direction/ImOrb/commit/2aa2241398f607703e9aa9312633db78f0d88ce4).
The Amp-hosted `origin` is unchanged. "Unverified" means no real external-service or hardware
result exists. The paid campaign is suspended; blocker repairs require review before push.

## Delivered

| Spike | Scope | Status | Evidence |
|---|---|---|---|
| 001 (A–D) | Immortal Orb: supervisor, fencing, crash recovery, hooks, services, snapshot contract | Done | `tests/lifecycle.rs`, `crash.rs`, `faults.rs`, `hooks_services.rs` |
| 002 | Own orb platform: sandboxed orbs, snapshots, portals; first-party coding agent | Done | `tests/platform.rs`, `tests/agent.rs` |
| 002B | Live-validation readiness, credential isolation, cost and network safety | Done; **live OpenRouter test unverified** | `tests/agent.rs` (ignored live test) |
| 003 | Remote runners (macOS ARM64 target), orb delegation | Done on Linux; **real Mac unverified** | `tests/runners.rs` (ignored remote tests) |
| 002C.1 | Searchable threads, git linkage, "why does this exist?" | Done | Test 1 `historical_reasoning_cites_real_evidence_and_refuses_to_fabrication` |
| 002C.2 | Malleable orbs: installs, live services, Portals, scoped egress | Done | Test 3 `malleable_orb_installs_builds_serves_and_previews_without_contaminating_base` |
| 002C.3 | Claude Code engine behind the ImOrb authority; engine-neutral handoff | Done; **real Claude Code against the real API unverified** | Test 5 `claude_code_engine_is_isolated_brokered_and_hands_off`, `claude_code_engine_resumes_after_crash_without_reexecuting`; Test 6 ignored |
| 002C.4 | Shared knowledge contract, failure learning | Done | Test 2 `shared_knowledge_is_inherited_isolated_and_updated_only_by_reviewed_merge`, Test 4 `crash_during_task_reconciles_services_and_keeps_history_complete`, `failure_learning_investigates_and_verifies_a_regression_test_before_review` |

## Unverified (kept as ignored tests until actually executed)

| Test | Needs |
|---|---|
| `tests/agent.rs` live OpenRouter test | `OPENROUTER_API_KEY` |
| `live_claude_code_engine_completes_a_real_task` (002C Test 6) | `ORBD_LIVE_ANTHROPIC_KEY`, an Anthropic **API key** (never a Claude.ai login) |
| `tests/runners.rs` remote tests (3) | A real macOS runner (M4 Mac) |

None of these may be reported as passing until someone runs them with real credentials or
hardware.

## Open security limitations

See [security-limitations.md](security-limitations.md). The two largest are:

- the Claude Code engine runs unsandboxed on the control host;
- the host network is reachable from orbs.

## Next

| Spike | Scope | Status |
|---|---|---|
| M0 | Independence from Amp | GitHub mirror exists; independent CI green: 75 Rust + 7 Bun passed, 5 explicitly ignored. Recovery evidence preserved ([independence.md](independence.md)) |
| M1–M2 | Proof contracts, proof bundles, project registry, `investigate` and `fix` runs | Done with a scripted model ([proof.md](proof.md)) |
| 003C | **Pilot** first slice | Done with a scripted model ([pilot.md](pilot.md)); **real model unverified** |
| M3 | Amp behavioral research | [research/amp-behavior.md](research/amp-behavior.md) |
| M4 | Proof-first Changes pane | Deferred: use the CLI, not a new UI platform |
| Gate | A real model completes a real task on ImOrb, outside Amp | **Passed:** Anthropic Haiku 4.5, fixture + ImOrb self-development on GitHub; fresh-sandbox checks, negative controls, and supervisor recovery. Amp prepared/dispatched the harness, but did not execute or repair the successful agent task |

## Cutover sprint: reliable trusted use before more features

No new platform features beyond the minimum operator workflow. The CLI supports start,
watch, queued first-party steering, pause/resume/cancel, verified diff/proof inspection,
and recorded human accept/reject. Acceptance does not apply a patch or authorize a push.
See [independence.md](independence.md#trusted-coding-workflow).

The first cohort is defined in `scripts/acceptance/dogfood.py`: six synthetic fixture
faults (sum, mean, median, stable uniqueness, chunking, slug normalization), then four
ImOrb defects (empty verification commands, HTTP project resolution, masked pipeline
failures, unpinned proof manifests). No task creates a broader platform feature.

**Campaign suspended: 2/10 dispatched, 1 reached inference, 0 accepted campaign results.** Fixture #1's
behavior was independently verified, but crash-recovery acceptance failed: the historical
dispatch trigger killed inference instead of an active tool, and the run automatically
retried a paid model request. Human review is pending; no genuine ImOrb task has run.
Completed-response cost is $0.024906, lost-call upper reservation $0.031755, conservatively
accounted total $0.056661. The lost request's actual charge is unknown. Preserve this failed
attempt and its costs; never replace it with a clean rerun or reset accounting.
See [the accounting record](independence.md#campaign-suspended-after-fixture-1).

The owner accepted the separate first-party recovery gate (run 38765812255). Task #7 then
failed preparation before inference: its detached-SHA bare source lacked the registered
`main` branch. It produced no candidate and added $0 model cost. Review the source-preparation
repair before publication and independent CI; redispatch requires separate authorization.
Do not repeat fixture #1 or substitute another task. Each authorized task remains capped
at $0.50, 15 turns, 30 tools and 900 seconds. The owner raised the total Anthropic campaign
ceiling to $40, including the preserved **$0.242334**; **$39.757666** remains. This is a credit
ceiling, not permission for further dispatches, retries, pushes, merges or deployments.
No automatic reruns or silent budget resets. Stop on a failed security boundary,
ambiguous execution, or untrustworthy budget accounting.
Every job retains `ledger.json`, raw usage, failures/retries, elapsed time, interventions,
diffs and proof. Missing evidence is unknown, never a zero-cost success. Synthetic results
must be reported separately from ImOrb results; neither proves general everyday reliability.

Migration gates, in order:

1. The bounded first-party recovery gate is accepted. Resolve task #7's preparation blocker,
   review and independently validate the repair, then obtain a new dispatch authorization.
   Preserve both campaign failures and the consumed model-retry grant.
2. Human-review all ten results and evidence. Report completion and acceptance rates,
   first-attempt success, total spend (including failures), elapsed time and interventions.
   Amp-assisted repair disqualifies that attempt; do not replace its failure in the ledger.
3. Before using a persistent host with sensitive services, fix host-network isolation:
   deny orb-to-host access except authenticated broker paths, and test forbidden and
   permitted paths on a disposable host. This remains **blocking**, not implemented here.
4. Before remote or untrusted use, sandbox the external engine away from `ORBD_HOME`
   and enforce its network boundary. Until then use `--engine orbd`; do not treat disabling
   Claude Code tools as a sandbox. No broader remote rollout before both security gates pass.

Amp remains a fallback for platform maintenance, not a benchmark task executor or rescuer.
`orbd-demo` is excluded; no recovery, restart or cleanup is authorized by this sprint.

## Sequential post-gate hardening: planned tests, not new features

Start only after the bounded recovery gate is audited. Review and pass one stage before
starting the next; do not execute benchmark tasks in parallel with platform repairs.

| Order | Boundary | Required tests / exit condition |
|---|---|---|
| 1 | Host-network and external-engine isolation | Disposable host canaries: deny orb-to-host IPv4/IPv6 and metadata, cross-orb grant spoofing, engine reads of host credentials, and unauthorized engine egress. Keep authenticated broker/proxy paths working. Extend `tests/platform.rs` and `tests/agent.rs`; no untrusted rollout before denied and allowed cases pass |
| 2 | Accounting across every model entry point | Crash before dispatch, during response and before commit; missing usage, repeated restart, stale grant and insufficient budget. Preserve all reservations, unknown costs and task denominators, including Pilot/engine paths before enabling paid use there |
| 3 | Persistent scheduling | Specify durable occurrence IDs and missed-run policy before implementation. Test duplicate delivery, restart, overdue work, cancellation and America/Edmonton DST gaps/folds. A schedule never supplies missing spending/retry authorization |
| 4 | Remote runners | Extend `tests/runners.rs` on real authorized hardware: partition/reconnect, revocation, stale fencing, exact process-group termination, forged/duplicate results, artifact hashes and protected source boundaries. Linux substitutes do not qualify macOS |
| 5 | Bounded soak/recovery | Scripted providers first: repeated crashes, disk pressure and reconnects; sample RSS, disk, file descriptors and processes. Reconcile every attempt, reservation, result and intervention. Any unexplained duplicate, lost reservation or resource growth blocks release |

These stages do not authorize deployments, production access, additional paid tasks,
or recovery of `orbd-demo`. Each paid expansion requires a separate owner decision.
