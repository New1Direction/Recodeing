# orbd: Spike 001, The Immortal Orb (+ Spike 002, your own orb platform and coding agent)

> **Status:** see [docs/roadmap.md](docs/roadmap.md) (delivered spikes, unverified live tests,
> next: Pilot) and [docs/security-limitations.md](docs/security-limitations.md).
>
> **Proof-driven runs and Pilot:** a project registry (`projects/*.toml`) and
> `investigate`/`fix` runs. Investigations never edit, and their reports are checked against an
> independent reproduction. Fixes must pass with the change and fail without it (negative
> control). Every attempt writes a hashed proof bundle (`orbd host agent proof`).
> `orbd pilot ask "…"` coordinates this in natural language and fixes only after you confirm.
> See [docs/proof.md](docs/proof.md) and [docs/pilot.md](docs/pilot.md).
>
> **Threads:** `orbd thread search|show|context|why` and the agent tools `search_threads`,
> `read_thread`, `find_related_changes`, `get_decision_history` make past work searchable
> (FTS5, secrets redacted) and answer "why does this exist?" with cited evidence.
> See **[docs/threads.md](docs/threads.md)**.
>
> **Malleable orbs:** agents install dependencies inside the orb through a scoped, audited
> egress proxy (`--allow-egress registry.npmjs.org`). They start live services with
> `register_service` and hand back an authenticated Portal URL (`orbd host portal-open`).
> The base snapshot is never modified. See **[docs/malleable-orbs.md](docs/malleable-orbs.md)**.
>
> **Engines:** `--engine claude-code` runs the unmodified Claude Code CLI behind the same
> authority. It authenticates only with an API key held by the host, through a loopback gateway
> and a per-run token. Its only tools come from the ImOrb MCP broker (journal, approvals,
> exactly-once orb execution). `--handoff-from` moves work between engines. See
> **[docs/engines.md](docs/engines.md)**.
>
> **Shared knowledge:** every orb gets the project contract and its own branch. The contract is
> `AGENTS.md`, `CLAUDE.md`, `.agents/`, `scripts/` and `docs/`, and its digest is recorded.
> Only one agent may work in a tree at a time. Failed runs become structured investigations.
> Proposed regression tests must fail on the broken change and pass on the fix. Changes reach
> shared instructions only through human review. See **[docs/knowledge.md](docs/knowledge.md)**.
>
> **Remote runners:** `orbd-runner` (`runner/`) connects machines you own, starting with an
> M4 Mac, to the control host (`orbd host runnerd`). It uses signed Ed25519 identities and runs
> durable, fenced jobs for allowlisted Swift, Xcode and bun builds and tests. Orb agents
> delegate through `delegate_job`. See **[docs/runners.md](docs/runners.md)**.
>
> **Coding agent:** `orbd host agentd` and `orbd host agent start <orb> --goal "…"` run an
> autonomous coding agent in an orb. A first-party Bun loop does the reasoning. Rust is the
> authority: it is the OpenRouter gateway, keeps the journal, enforces budgets and approvals,
> and runs independent verification. The four tools run sandboxed. See
> **[docs/agent.md](docs/agent.md)**.

> **Spike 002:** `orbd host …` runs many sandboxed orbs on one machine. It covers per-orb
> containers with resource limits, a base template, real snapshots (`docker commit` after
> setup, restored on a key hit), suspend and wake, an authenticated portal proxy that wakes
> orbs on access, and a host secret store. See **[docs/platform.md](docs/platform.md)**. The
> rest of this README describes the per-orb supervisor that runs inside each sandbox.

A single-host control plane that keeps an "orb" (a project environment plus a persistent
worker) correct across crashes, worker death, and deactivate/wake cycles.

- **Rust** (`orbd`) is the only authority.
- **SQLite (WAL, `synchronous=FULL`)** is the only durable task state.
- Work runs in **one persistent Docker container** running a **Bun** worker.

This covers Spike 001B/001C (reliability and orb lifecycle) and the 001D snapshot contract.
It follows the Amp orb model: `.agents/setup` once at provisioning, `.agents/resume` on every
activation or wake, and supervised long-running services
([customizing](https://ampcode.com/docs/orbs/customizing), [portals](https://ampcode.com/docs/orbs/portals)).

> **Provenance.** When this work started, the repository was empty: one empty commit and no
> baseline code or tests. The described baseline (Rust supervisor, SQLite leases and fencing,
> Docker Bun worker, 6 unit tests, SIGKILL recovery test) was **rebuilt from scratch** here, not
> preserved. The SIGKILL recovery and "one container, one completion, no duplicate" checks are
> part of `tests/lifecycle.rs` and `tests/crash.rs`.

## Architecture

```diagram
┌──────────────────────────────── host (orb) ─────────────────────────────────────┐
│  orbd up  (supervisor, holds supervisor.lock flock + lease epoch in SQLite)     │
│   ├─ activation: epoch++ → worker ensure → .agents/resume → services → Active   │
│   ├─ tick (100ms): lease renew · worker liveness · receipts · in-flight         │
│   │               decisions · artifact promotion · service supervision ·        │
│   │               claim+dispatch (1 in flight)                                  │
│   └─ services: bash -c <command>, own session, inherit services/<n>.lock flock  │
│                                                                                 │
│  orb.db (WAL)          spool/ (bind mount)                 artifacts/<task>/    │
│  tasks, fence_counter  inbox/ → claimed/<t>-<k>@<boot>     (promoted only after │
│  supervisor_lease      outbox/  fence/<task>  staging/      a fenced commit)    │
│  worker, orb,          revoked/ quarantine/ done/ ledger/                       │
│  activations,               ▲                                                   │
│  hook_runs, services        │ atomic rename / atomic write only                 │
│                    ┌────────┴─────────────────────────────────┐                 │
│                    │ docker: orbd-<orb>-w<gen> (tini, --network none)           │
│                    │  bun worker.ts → per-job process group → job.ts            │
│                    │  enforces wall-clock deadline itself (SIGKILL the group)   │
│                    └──────────────────────────────────────────┘                 │
└─────────────────────────────────────────────────────────────────────────────────┘
```

### Safety rules (Phase A)

- **Fencing tokens.** Each claim draws `fence_counter + 1` inside the claim transaction, so
  tokens strictly increase and are never reused. Every transition of an in-flight task matches
  `fence_token`, and every state-changing transaction also checks the supervisor lease epoch.
  A stale token or a zombie supervisor cannot complete, fail, pause, or requeue anything.
- **Effects are gated by the token.**
  - Before running, and again before publishing success, the worker re-reads
    `fence/<task>`. It must equal its token.
  - Jobs write only to `staging/<task>/<token>/`. The supervisor promotes those files to
    `artifacts/` only after a fenced commit whose recorded digests match.
  - Receipts for any other token are quarantined.
- **Ownership moves by `rename(2)`.**
  - The worker takes a job with `inbox/ → claimed/<t>-<k>@<boot>.json`. This is the commit
    point, and the new name records which worker boot owns the job.
  - Recovery revokes with `inbox/ → revoked/`. Only one rename can win, so a won revoke proves
    the job never started.
- **Ambiguity pauses.** A task is Paused, never re-run automatically, if a worker took it and
  then died or restarted (new boot id), if it has no spool record, if its receipt is corrupt
  or its digests mismatch, or if a live worker holds it past deadline + 5 s with no receipt.
  Only `orbd task requeue <id>` re-runs it, with a new token.
- **Deadlines are wall-clock and travel with the job** (`deadline_at`, fixed at claim). The
  worker SIGKILLs the job's process group at the deadline with no help from the supervisor.
  If the worker itself dies, tini exits and Docker stops the container.
- **Crash injection.** `ORBD_CRASH_AT=<point>` makes the supervisor SIGKILL itself at a
  named point. Run `orbd crash-points` to list them:
  - Claim: `claim.before_commit`, `claim.after_commit`.
  - Docker creation: `docker.before_create`, `docker.after_create`, `docker.after_start`.
  - Dispatch: `dispatch.after_fence`, `dispatch.after_inbox`, `dispatch.after_commit`.
  - Completion commit: `complete.before_commit`, `complete.after_commit`, `complete.mid_promotion`.
  - Hooks and activation: `setup.running`, `resume.running`, `activate.after_resume`,
    `service.after_spawn`.
  - Worker-execution faults use payload steps (`crash_worker`, `spin`, `ignore_sigterm`), a
    `receipt_fault` setting, or a real `docker kill`.
- **Docker identity.** The generation and the deterministic name `orbd-<orb>-w<gen>` are
  committed before `docker create`. A crash after create is repaired by adopting the container
  by name once its `orbd.orb` and `orbd.generation` labels check out. Each `ensure` requires
  exactly one container with the orb label. Deactivation stops the container and reactivation
  starts the same one.

### Lifecycle (Phase B)

| Event | Setup | Resume | Services | Worker |
|---|---|---|---|---|
| `orbd create` / `orbd provision` | runs until it succeeds once, then never again | – | – | – |
| `orbd up`, orb Inactive | – | runs (new epoch) | started; required ones must be healthy | created or started |
| `orbd up` after supervisor SIGKILL (Active, same boot id) | – | **not run** (reconnect) | adopted via flock | same container verified |
| `orbd up`, boot id changed (host restart) | – | runs (new epoch, "wake") | restored | same container started |
| `orbd up` after failed or interrupted activation | – | re-run for the **same** epoch only if it did not already succeed | started | ensured |

- **Bounded.** Each hook runs under coreutils `timeout --kill-after=3s`, which holds even if
  the supervisor dies. The supervisor also enforces its own hard deadline.
  - Defaults: setup 1200 s, resume 60 s.
  - When a hook exits, its whole session is killed. Long-lived processes belong to the
    service manager.
- **Observable.** Each run is a `hook_runs` row: status, exit code, signal, script sha256,
  attempt, log path, and a 4 KiB log tail. Full logs are in `<orb>/hooks/`.
- **Idempotent at the control plane.** Partial unique indexes allow at most one successful
  setup per orb and one successful resume per activation epoch. A run left `Running` by a dead
  supervisor is marked `Crashed`, and its session is killed before anything re-runs.
- **Fail closed.**
  - A failed, timed-out, or non-executable required setup gives `ProvisionFailed`; `up`
    refuses to start and no container is created.
  - A failed required resume, or a required service that never becomes healthy, gives
    `ActivationFailed`: services are stopped and no task is dispatched.
- **Secrets.**
  - Setup gets a scrubbed environment (allowlist plus `ORB_*` metadata).
  - Only resume receives `ORB_SECRET_*`, and orbd never writes those values to the DB or to disk.

### Services (Phase C)

Declared in the project's `.agents/orbd.toml`:

```toml
[hooks.setup]
timeout_secs = 1200     # required = true by default
[hooks.resume]
timeout_secs = 15

[services.web]
command = "exec bun server.ts"   # bash -c, own session
cwd = "app"                       # relative to project root
env = { GREETING = "hi" }         # PORT, ORB_ID, ORB_SERVICE, ORB_ACTIVATION_EPOCH are managed
port = 4000                       # optional; otherwise allocated once and persisted
health = "/healthz"               # optional; 2xx/3xx = healthy, else "port accepts"
restart = "on-failure"            # always | on-failure | never
max_restarts = 5
required = true                   # gates activation and dispatch
startup_timeout_secs = 30
health_interval_ms = 1000
unhealthy_threshold = 3
stop_grace_ms = 3000
```

- **One instance.** Each service process inherits an exclusive `flock` on
  `services/<name>.lock`. The kernel releases it only when the last holder exits, so a held
  lock means an instance is alive, regardless of PID reuse or supervisor crashes. A start
  that cannot take the lock adopts the running instance instead.
- **Owned by the control plane.** Services are spawned, health-checked, restarted (with
  backoff), and stopped (SIGTERM, grace, SIGKILL of the session) only by `orbd`. Deactivation
  stops them. Activation, including a genuine wake, restores them.

### Snapshot contract (Phase D)

The contract is in [docs/snapshot-contract.md](docs/snapshot-contract.md). For sandboxed orbs
it is **implemented in Spike 002** with `docker commit` (see docs/platform.md). For the
standalone `orbd up` mode below, it is still design only:

- Provisioning computes a content-addressed key over: the repo tree, the setup digest
  (including mode bits), lockfile digests, the base image id, the hook config, and the platform.
- Provisioning also records a `Planned` manifest. No snapshot data is captured, and `restore`
  is unimplemented by design.
- `orbd snapshot-key` prints the key and its components.

## Usage

```bash
cargo build
orbd --orb ./.orb create --project path/to/project   # runs .agents/setup once
orbd --orb ./.orb up &                                # activate + supervise
orbd --orb ./.orb submit '{"steps":[{"op":"write","name":"out.txt","content":"hi"}]}' --timeout-ms 30000
orbd --orb ./.orb status            # or --json for everything (hooks, services, tasks, events)
orbd --orb ./.orb task events 1
orbd --orb ./.orb deactivate        # drain, stop services, stop container (kept)
orbd --orb ./.orb task requeue 3    # operator-only replay of a Paused task
```

Job payload steps (in `worker/job.ts`):

- `write {name, content}` (into staging)
- `sleep {ms}`
- `exit {code}`
- `spin` (never yields)
- `ignore_sigterm`
- `crash_worker`

`receipt_fault` (`garbage | truncate | bad_checksum | wrong_token | artifact_tamper`) makes
the worker publish a faulty receipt.

## Tests

```bash
cargo test          # 36 unit + 33 end-to-end tests (+5 ignored live/remote tests); needs Docker
scripts/check.sh    # fast: build, unit and TypeScript tests (--full for everything)
```

The end-to-end tests use the real binary, real Docker (`oven/bun:1-alpine`, pinned by digest
at provisioning), and real processes. They run one at a time within each test binary. Each
passing failure scenario appends a row to `target/failure-matrix.log`. The human-readable
version is [docs/failure-matrix.md](docs/failure-matrix.md).

Last verified in an Amp orb (Debian 12, Docker 29.9, Bun 1.4.3, Rust 1.99). Spike 001 had
three consecutive green runs. After Spike 002 the full suite runs in about 91 s and produces
50 matrix rows, with no leaked containers.

| Binary | Tests | Covers |
|---|---|---|
| `lib` (unit) | 15 | fencing, epoch fencing, recovery decision table, receipt validation, rename race, idempotent promotion, config validation, activation plan, env key, manifest checks, portal routing and token handling |
| `tests/lifecycle.rs` | 1 | the required end-to-end flow |
| `tests/crash.rs` | 4 | all supervisor crash points, deterministic inbox revoke, Docker create crashes, hook and activation crashes |
| `tests/faults.rs` | 4 | worker crash, corrupt receipts, deadlines without a supervisor, stale tokens |
| `tests/hooks_services.rs` | 5 | fail-closed setup and resume, bounded hooks, service restart, health, single instance, boot-id wake |
| `tests/agent.rs` | 15 (+2 ignored) | coding-agent acceptance with supervisor kills, exactly-once effects with approvals, budgets, permissions, fail-closed ambiguity, cancel/deadline, orb from GitHub, TypeScript tool and loop tests; 002C Tests 1–5 (history, shared knowledge, malleable orbs, crash recovery, Claude Code engine isolation + crash/resume) and failure learning; live OpenRouter and live Claude Code ignored (unverified) |
| `tests/platform.rs` | 2 | sandboxed create, limits, portal auth and routing, supervisor crash in the sandbox, suspend and stop with portal wake, snapshot restore, snapshot content audit, host crash resume, setup failure, credential audit, key invalidation |

In an Amp orb, `.agents/setup` installs Rust (and Docker if missing) and builds the tests.
`.agents/resume` starts `dockerd` as the supervised orb service `docker-daemon`.

## Layout

```
src/        runners.rs (runner service: enrollment, auth, leases, blobs, relay)
            coder.rs (agent supervisor: gateway, journal, tools, approvals, effects, verification)
            host.rs (registry, sandboxes, snapshots, lifecycle)  portal.rs (auth proxy)  agent.rs (sandbox entrypoint)
            supervisor.rs (activation, loop, deactivation)  tasks.rs (state machine, fencing, decisions)
            spool.rs (mailbox, receipts, promotion)  worker.rs (Docker identity)  hooks.rs  services.rs
            snapshot.rs  orb.rs (create/provision/lease)  config.rs  docker.rs  procs.rs  crash.rs  db.rs
migrations/ 0001_baseline 0002_lifecycle 0003_services 0004_snapshots 0005_platform   (per orb)
            host/0001_host   (host registry)
worker/     worker.ts (persistent loop), job.ts (one execution), agent_tools.ts (sandboxed tools) — embedded
agent/      loop.ts (the agent loop, run by agentd on the host) — embedded
tests/      common/ harness, fixtures/project (setup, resume, orbd.toml, Bun web service)
docs/       threads.md, runners.md, agent.md, platform.md, failure-matrix.md, snapshot-contract.md
runner/     orbd-runner crate (pure Rust; protocol, daemon, allowlisted ops, strict tar)
```

## Limitations (honest list)

- One host, one worker, one in-flight task. The design assumes Linux: it uses `flock`,
  `/proc` start times and session ids, and `setsid`.
- "Activation" and "wake" are orbd's own lifecycle. A real Amp pause/resume restores memory,
  so the supervisor and services are still running after it. orbd treats that as a reconnect;
  only a boot id change counts as a wake. Wiring orbd into a project's real
  `.agents/resume` is not done.
- Adopted services, meaning ones not spawned by this supervisor process, have no exit status,
  so `on-failure` treats their exit as a failure.
- A hook or service that calls `setsid` itself escapes session cleanup.
- Hook and service bookkeeping is not epoch-fenced; the supervisor flock alone ensures a
  single writer. Task transitions are fenced by both the flock and the epoch.
- No TUI, dashboard, model integration, Kubernetes, or multi-host scheduling, as required.
- Platform limits (container isolation, plaintext 0600 secrets and tokens, no portal TLS,
  single host) are listed in docs/platform.md.
