# ImOrb roadmap

Status as of 2026-10-14. Delivered platform work is tested and published; the independent
acceptance baseline is GitHub `main` at [2c326e4](https://github.com/New1Direction/ImOrb/commit/2c326e45dd9c7af5b05bcfce8b2622e8f748d551).
The Amp-hosted `origin` is unchanged. "Unverified" means no real external-service or hardware
result exists. Cutover publication is authorized; paid tasks require green source CI.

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

**Campaign status at publication: 0/10 started, 0/10 accepted.** Harness and operator changes need
independent CI before dispatch. Prior acceptance tasks are
not counted again. Each fresh task is capped at $0.50, 15 turns, 30 tools and 900 seconds;
the cohort is capped at $5 including failures. Dispatch tasks individually: fixture 1,
then ImOrb 7, report evidence and infrastructure problems before the remaining eight.
No automatic reruns or silent budget resets. Stop on a failed security boundary,
ambiguous execution, or untrustworthy budget accounting.
Every job retains `ledger.json`, raw usage, failures/retries, elapsed time, interventions,
diffs and proof. Missing evidence is unknown, never a zero-cost success. Synthetic results
must be reported separately from ImOrb results; neither proves general everyday reliability.

Migration gates, in order:

1. Publish/check the CLI and campaign harness, then run the cohort on disposable GitHub
   runners using the first-party engine and no production credentials.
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
