# Agent instructions for orbd (ImOrb)

Shared by every engine (CLAUDE.md defers here). Changes to this file go through a reviewed
merge; agents propose them with `propose_improvement`, never by editing this file directly.

## Build and verify

- `scripts/check.sh`: build, unit tests, TypeScript tests (fast; no Docker needed for the units).
- `scripts/check.sh --full`: the whole suite, including the Docker end-to-end tests.
  It takes several minutes; run it in the background and read the log.
- Rust owns authoritative state; SQLite (host.db / orb.db) is the control-plane store;
  migrations are append-only (`migrations/host/NNNN_*.sql`, registered in `src/host.rs`).

## Safety rules (each one was learned from a real incident)

- Never delete Docker containers or images by label in bulk. Delete by explicit name or id
  only; a label-wide delete once destroyed a user's live demo orb.
- Never `pkill -f` with a pattern that also matches your own shell's command line; kill by
  PID after checking `/proc/<pid>/environ` for the expected `ORBD_HOME`.
- Never push, deploy or publish without an explicit human yes for that action.
- Never read, store or forward Claude.ai/consumer OAuth credentials. Model access is by API
  key held by the host (credential store), never inside an orb.
- Do not mask a failing command behind a pipe in tests (`set -o pipefail`).
- Long-lived test daemons must die with their home (`util::exit_when_home_gone`).
- Allocate per-run sequence numbers inside the INSERT (`INSERT … SELECT max(seq)+1 …`),
  never read-then-write: the CLI, agentd and the gateway write the same run concurrently.
  Regression test: `coder::tests::concurrent_event_writers_never_collide`.
- Write transactions use `BEGIN IMMEDIATE`
  (`Transaction::new_unchecked(conn, TransactionBehavior::Immediate)`); a deferred
  read-then-write can fail with BUSY immediately under concurrent writers (docs/incidents.md).
- Anything an agent's commands need must exist in the same environment the verifier uses:
  same HOME, same snapshot. Never set up tools only inside a live orb.
- Apply isolation (network restriction, egress grants, tokens) before work becomes visible
  to a supervisor. Make it visible in the same transaction that records the isolation
  events. Regression check: the ordering assertion in Test 3.

## Conventions

- Every bug fix gets a regression test that fails without the fix.
- Prefer extending existing tests in `tests/*.rs` over new files; e2e tests are serialized
  with `serial()` and clean up only what they created.
- Document behaviour changes in `docs/` and add failure scenarios to
  `docs/failure-matrix.md`, marking untested code paths as such.
