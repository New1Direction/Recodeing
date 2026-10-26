# Per-orb supervisor and durable worker

This reference preserves the reliability design originally introduced in the Spike 001
README. For normal use, create a **managed** orb with `orbd host create`; see
[getting started](getting-started.md). Low-level `orbd --orb …` commands are trusted
control-plane tools, **not** a way to run an untrusted repository directly on your host.

## State and ownership

Rust is the authority. SQLite uses WAL and `synchronous=FULL`. A supervisor holds both a
kernel `flock` and a lease epoch; task transitions check the epoch and task fencing token.
There is one worker and one in-flight worker task per orb, not one orb for the whole host.
Managed orbs run their worker locally inside the project container. The older standalone
runtime uses a separately managed Docker worker.

The spool is a filesystem mailbox, not a second authority:

```diagram
┌──────────────┐   atomic claim   ┌─────────────────┐   receipt   ┌───────────────┐
│ inbox/ task  │─────────────────▶│ claimed/ task   │────────────▶│ outbox/ result│
└──────────────┘                  │ + worker boot ID│             └───────┬───────┘
                                  └─────────────────┘                     │
                                                            fenced commit ▼
                                                         ┌────────────────────┐
                                                         │ promote artifacts  │
                                                         └────────────────────┘
```

- Claims allocate increasing fencing tokens transactionally; stale workers cannot finish
  a newer claim. Workers check the fence before running and before publishing success.
- Jobs write under `staging/<task>/<token>/`. Only a committed matching receipt can promote
  checked artifacts into `artifacts/<task>/`; stale receipts are quarantined.
- Atomic rename decides who owns an inbox file. If recovery wins a move to `revoked/`, the
  job did not start. If the worker claimed it, recovery must consider its actual outcome.
- Missing/corrupt receipts, mismatched digests or a dead worker after claim can produce
  **Paused**, never an automatic effectful replay. Operator requeue is a new attempt/token.
- Wall-clock deadlines travel with jobs. The worker kills the job's process group without
  depending on a live supervisor. A worker process that crashes ends its container path.

These guarantees are scoped to the implemented journal/receipt protocol; they do not
make arbitrary network effects exactly-once. Agent-level classification and reconciliation
are described in [agent internals](agent.md).

## Activation, hooks and services

| Event | Setup | Resume | Services / worker |
|---|---|---|---|
| Initial provisioning | Runs until successful; absent hook is skipped | Not during setup-only provisioning | No task dispatch |
| Activation / genuine wake | Already prepared or snapshot restored | New activation epoch | Start/restore; required health gates dispatch |
| Supervisor crash, same live orb boot | Not rerun | Not rerun for mere reconnect | Adopt existing owned processes |
| Failed/interrupted activation | Already prepared | Same epoch is reconciled; successful hook is not duplicated | Fail closed until healthy |
| Deactivation | Not rerun | Not rerun | Drain, stop services and worker |

Hook defaults are 1200 seconds for setup and 60 seconds for resume. Coreutils `timeout`
and supervisor deadlines bound execution; hook sessions are cleaned up. Background servers
belong in the service manager, not hooks. Each run records status, script hash, attempt,
exit/signal, log path and a bounded log tail. Interrupted hook sessions are reconciled
before a retry. Required hook failure or required service-health failure blocks activation.

Static services in `.agents/orbd.toml` hold an inherited per-service `flock`. A replacement
supervisor can adopt the existing service without trusting a PID alone. It restarts owned
services according to policy and uses SIGTERM/grace/SIGKILL for shutdown. Adopted services
have no waitable exit status, so `on-failure` treats their disappearance as failure. A
process deliberately escaping its session can escape session cleanup; this is not a VM boundary.

## Snapshots are a separate layer

Managed host snapshots are real Docker images captured after successful setup and before
activation secrets. Durable state mounts, runtime credentials and tmpfs are excluded. The
standalone supervisor's snapshot manifest is only a planned contract; it does not implement
standalone restore. Read [platform](platform.md) and [snapshot contract](snapshot-contract.md)
before confusing these two modes.

## Failure injection and test payloads

`orbd crash-points` lists supported supervisor crash points. Tests set `ORBD_CRASH_AT` to
kill the process around claims, dispatch, Docker creation, hooks and completion/promotion.
Never set it on an installation whose work you want to preserve.

Worker payload steps in `worker/job.ts` include `write {name,content}`, `sleep {ms}`,
`exit {code}`, `spin`, `ignore_sigterm` and `crash_worker`. The `receipt_fault` setting can
produce `garbage`, `truncate`, `bad_checksum`, `wrong_token` or `artifact_tamper` receipts.
These are fault-fixture tools, not ordinary coding-task procedures.

The CLI/process regression suites are `tests/lifecycle.rs`, `tests/crash.rs`,
`tests/faults.rs` and `tests/hooks_services.rs`. See [development](development.md) for safe
execution prerequisites and [failure matrix](failure-matrix.md) for scenario coverage.

[Documentation index](README.md) · [Architecture](architecture.md)
