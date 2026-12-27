# Build, test and contribute

ImOrb is Rust-authoritative: TypeScript drives the reasoning/worker loops, while Rust and
SQLite own state, budgets, permissions and verification. Read [AGENTS.md](../AGENTS.md)
before changing code. Its safety rules reflect real incidents.

## Source map

| Path | Responsibility |
|---|---|
| `src/main.rs` | CLI parsing and dispatch |
| `src/host.rs`, `src/isolation.rs`, `src/egress.rs`, `src/portal.rs` | Managed orbs, snapshots, network boundary, outbound proxy and previews |
| `src/coder.rs` and `src/coder/`, `src/proof.rs`, `src/projects.rs`, `src/skills.rs` | Agent authority/journal, proof, project registry and skill discovery |
| `src/goals.rs` | Immutable bounded plans, transactional child admission and evidence-gated progress |
| `src/supervisor.rs`, `src/tasks.rs`, `src/spool.rs` | Per-orb lifecycle, fenced execution and receipt/artifact recovery |
| `src/hooks.rs`, `src/services.rs`, `src/snapshot.rs` | Project hooks, declared services and environment cache contract |
| `src/threads.rs`, `src/learning.rs` | Searchable evidence and reviewed improvement proposals |
| `src/inspection.rs`, `src/workbench.rs`, `src/workbench/` | Read-only inspection API and opt-in browser chat/control, backed by the contractor |
| `agent/` | First-party Bun reasoning loop and attributed bundled procedures |
| `worker/` | Fenced worker, bounded project tools, skill reader and mutation auditor |
| `runner/`, `src/runners.rs` | Signed delegation protocol and machine runner |
| `migrations/`, `migrations/host/` | Append-only orb/host SQLite schema changes |
| `tests/` | CLI/process/Docker acceptance, crash and negative-control tests |
| `scripts/acceptance/` | Separate, authorization-gated real-model campaign tooling |

## Fast checks: no Docker or model key required

With Rust, C build tooling and Bun installed:

```bash
scripts/check.sh
```

This builds test binaries, runs Rust unit tests, the Docker-free workbench/goal CLI/API journeys
and both TypeScript suites. It does not run the Docker end-to-end suite. Use
`cargo build --locked` when checking lockfile reproducibility.

For focused work, use the existing test name/file rather than creating another harness.
For example, the contractor contract probes can run without a provider:

```bash
bun test agent/loop.test.ts worker/agent_tools.test.ts worker/skills.test.ts \
  --test-name-pattern 'undefined mutation|task procedures|discovers project'
```

## Full suite: disposable Linux Docker host only

```bash
ORBD_ISOLATION_DISPOSABLE=1 scripts/check.sh --full
```

**Do not run this on a shared/production host or a machine holding a valued demo orb.**
Isolation fixtures create live host/peer/controlled destination canaries and require
nftables privilege, bridge netfilter, iproute2, jq and non-root Docker access. The platform
fixture needs to bind port 443. On a fresh GitHub runner the [Docker workflow](../../.github/workflows/orbd-docker.yml)
grants that permission to the platform test binary alone when needed, then removes it. The host's
port policy stays in place. Review that workflow and the
[isolation guide](security-limitations.md) before running. The disposable flag is an
acknowledgment, not a privilege setup command or a runtime security bypass.

If cloud policy routing intercepts the controlled `169.254.170.0/24` metadata fixture,
diagnose routes on the disposable host; never probe cloud-owned metadata or disable the
boundary. The [integration evidence](contractor-evals.md#github-integration) records one
environment-specific routing conflict and its bounded validation workaround.

The suite runs real Docker/process recovery scenarios. Inspect explicit ignores: live-model,
external-engine and real-hardware cases are not green evidence merely because ordinary
tests passed. Successful failure scenarios append to `target/failure-matrix.log`; preserve
failed attempts as well as successes. See [failure matrix](failure-matrix.md).

## Evaluation and CI

- [Contractor eval](contractor-evals.md): fixed before/after capability checks and methodology.
- [Source CI](../../.github/workflows/ci.yml) checks the build, Rust and Bun. The [Docker workflow](../../.github/workflows/orbd-docker.yml) tests the pull request commit on a disposable machine.
- [Acceptance workflow](../.github/workflows/acceptance.yml): separately authorized provider
  preflight/paid work, **not** something to dispatch or rerun as a routine docs/code check.
- [Real-model evidence](independence.md): limited historical results, failures and accounting.

Local success does not satisfy the independent exact-head CI gate. A GitHub billing failure
before any test step is not a test failure or a test pass; report the blocking annotation.

## Contribution expectations

Keep changes inside their ownership boundary and use existing patterns. Add one meaningful
regression check for a bug: it must fail without the fix and assert behavior a caller relies
on. Preserve behavior during refactors. Prefer asymmetric inputs and negative controls over
“nothing crashed” tests. Never mask a failing command behind a pipeline without pipefail.

Document behavior changes and add failure scenarios, marking untested paths honestly.
Do not edit shared `AGENTS.md` directly; use the reviewed improvement process described in
[knowledge](knowledge.md). Keep pstack attribution/license with adopted procedures. No
routine check grants permission to push, deploy, raise budgets or retry a paid request.

[Documentation index](README.md) · [Architecture](architecture.md)
