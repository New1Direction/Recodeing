# Contractor skills: before / after evaluation

## Scope and method

This is a deterministic **contract/integration eval**, not a benchmark of model
coding ability. The baseline was the initial checkout (`git archive HEAD`) in a
separate temporary directory, with the same new evaluation tests copied in
unchanged. Its production code was not modified. The after run used this thread's
implementation. Bun 1.4.4 ran the seven contract probes; the eighth scenario used
the real Rust supervisor, Docker orbs, CLI, fenced worker, SQLite journal, and
fresh-sandbox verifier with scripted OpenAI-compatible writer/reviewer endpoints.

The baseline has no `load_skill` tool, no `audit_tests` operation, no user-skill
reader, and accepts a configured same-model reviewer. These are missing capability
failures, **not** evidence that existing coding quality was zero. The integration
baseline stops at its first failed assertion (same-model start accepted), so it
does not independently measure each remaining integration assertion before adoption.

## Fixed eval set

| Case | Before | After | Decisive observation |
|---|---|---|---|
| On-demand task procedure tool | Fail | Pass | Valid playbook/resource calls accepted; invalid resource type refused |
| Vacuous imported-function test | Fail | Pass | Test survives undefined mutation and is flagged |
| Concrete-output control | Fail | Pass | Test expecting calculate(7) = 21 rejects undefined |
| Mixed strong/weak tests | Fail | Pass | Weak neighbor flagged individually despite a strong test failing |
| Async result control | Fail | Pass | Awaited concrete-result assertion rejects undefined |
| Broken baseline / unsupported language | Fail | Pass | Inconclusive and unsupported reported separately, not fabricated passes |
| Project/user skills and resource confinement | Fail | Pass | Discovery, relative feature map, traversal/symlink refusal, no MCP execution |
| Real contractor verification/review lifecycle | Fail | Pass | Same-model refused; project/orb-user/host-user skills loaded; outside host resource refused; declared checks run independently; blocking different-model review repaired and rerun; weak test fails completion |
| **Total** | **0/8** | **8/8** | **Seven contract probes plus one Docker integration scenario** |

Commands used on both checkouts:

```bash
bun test agent/loop.test.ts worker/agent_tools.test.ts worker/skills.test.ts \
  --test-name-pattern 'undefined mutation|task procedures|discovers project'
cargo test --test agent contractor_skills_declared_checks_vacuity_and_cross_model_review -- --nocapture
```

The orb user was not initially in the Docker group. Docker tests ran with the
existing Docker group via `sudo -u user -g docker env PATH="$PATH" …`; daemon
permissions and shared infrastructure were not changed.

## Additional verification and limits

`scripts/check.sh --full` covers unit tests, Docker acceptance/crash/fault tests,
engine-neutral tool/gateway checks, runner/platform checks, and TypeScript tests. The generated
verifying-imorb skill's three mapped journeys (contractor, shared knowledge,
durability) were all exercised. The contractor journey specifically records two
completed review calls in the ordinary model journal, with a blocking verdict
followed by a clean verdict, and uses a failing user-skill declaration to prove
that user skills cannot change project checks.

An initial fast-suite run hit `database is locked` in the unchanged
`db::tests::concurrent_first_opens_migrate_once`. Its isolated rerun and subsequent
full/fast runs passed. No database implementation was changed to hide this failure.

Runtime mutation supports Bun JS/TS static project-function imports. Other runners,
languages, dynamic imports, provider outages during review, and actual model
review quality are not established by these results. Configured review is opt-in
via `ORBD_REVIEW_MODEL`; absent configuration emits review_skipped, not approval.
Live-provider tests remain ignored, as do platform tests requiring unavailable
environments. The Claude Code executable is absent: its two CLI integration tests
return early, so they are not evidence of a live Claude Code session. Shared
schemas and gateway units are covered. See failure-matrix.md for tested versus
untested paths.

## Files changed

| Area | Files |
|---|---|
| Dependency | `Cargo.toml`, `Cargo.lock` (YAML parsing) |
| Authority | `src/coder.rs`, `src/skills.rs`, `src/lib.rs` |
| Engine-neutral tools | `agent/loop.ts`, `agent/loop.test.ts` |
| Sandbox execution and discovery | `worker/agent_tools.ts`, `worker/agent_tools.test.ts`, `worker/skills.ts`, `worker/skills.test.ts` |
| Integration regression | `tests/agent.rs` (new contractor journey; existing add fixture strengthened to reject undefined) |
| Adopted procedures | Ten `agent/skills/<name>/SKILL.md` files listed in contractor-skills.md, plus `agent/skills/LICENSE` |
| Generated verify skill | `.agents/skills/verifying-imorb/SKILL.md`; `features/README.md`, `features/contractor.md`, `features/knowledge.md`, `features/durability.md` beneath it |
| Documentation | `docs/agent.md`, `docs/contractor-skills.md`, `docs/contractor-evals.md`, `docs/failure-matrix.md` |

At evaluation time, all implementation was local to this thread. No commit, push,
merge, deployment, global skill publication, or external provider call had been
performed. These results do not establish deployment or live-provider validation.

## GitHub integration

The table above records the original Amp-checkout evaluation, not a new baseline
score for GitHub's newer history. Integration preserves GitHub's hardened
first-party isolation, investigation/fix proof contracts, explicit model retry
authorization, and atomic completion/receipt publication. External-engine tests
remain explicitly ignored by that profile, not evidence of live Claude Code use.

The extended contractor journey exposed a real integration failure: ordinary
resume accepted an unresolved negative-turn reviewer request. The same journey
passes after including reviewers in the unresolved-call guard and explicit retry
path. It proves restart leaves the run Paused; ordinary resume and wrong-turn
retry are refused; one authorized replacement keeps the request hash and lost
reservation and completes with the review in its receipt. Logs are retained as
`contractor-github-recovery-before.txt` and `contractor-github-recovery-after.txt`.

The first combined full run reached the isolation fixture but failed its live
destination positive control. A standalone probe confirmed the fixture served
locally while this orb's policy rule routed 169.254.170.2 through cloud table 2052
instead of its Docker bridge. The unchanged isolation test passed with a temporary
rule scoped to the controlled 169.254.170.0/24 fixture and the same non-root port
443 prerequisite used by CI. Both environment changes were restored; no product
check or isolation boundary was weakened. The generated verify skill records these
disposable-host prerequisites. The first full log is retained as
`contractor-github-full-first-attempt.txt`; the focused isolation log is
`contractor-github-isolation-check.txt`, under `.amp/in/artifacts/` in this thread.

The final combined `ORBD_ISOLATION_DISPOSABLE=1 scripts/check.sh --full` exited 0:
85 Rust tests passed, 7 explicitly ignored; all 15 TypeScript tests passed.
The seven selected contract probes also passed on the integrated tree. The full
log is `contractor-github-full-check.txt`. Temporary routing/port prerequisites
were restored and no test containers remained after the run. No paid acceptance
workflow or deployment was triggered by this validation.
