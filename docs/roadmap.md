# ImOrb roadmap

Status as of 2026-10-14. "Done" means implemented, covered by the passing suite, and pushed
to `origin/main`. "Unverified" means the code and test exist but the test has never been run
against the real external service.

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
| M0 | Independence from Amp | Hidden Amp dependency removed; CI for outside-Amp runs; verified bundle; clean-room build and test green. **Open:** the GitHub mirror needs the owner to create `New1Direction/ImOrb` ([independence.md](independence.md)) |
| M1–M2 | Proof contracts, proof bundles, project registry, `investigate` and `fix` runs | Done with a scripted model ([proof.md](proof.md)) |
| 003C | **Pilot** first slice | Done with a scripted model ([pilot.md](pilot.md)); **real model unverified** |
| M3 | Amp behavioral research | [research/amp-behavior.md](research/amp-behavior.md) |
| M4 | Proof-first Changes pane | Not started |
| Gate | A real model completes a real task on ImOrb or repo.ing, with no Amp involvement | **Blocked:** no model API key, and it must run off Amp (GitHub Actions or your machine). Candidate task: repo.ing `tests/stock-readiness.test.mjs:466`, which fails in a clean orb (output starts with a `bigint: Failed to load bindings` warning) |
