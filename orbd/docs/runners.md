# Remote runners (Spike 003)

Linux orbs delegate bounded build and test jobs to machines you own. The first target is a
macOS ARM64 (M4) runner for Swift and Xcode.

```diagram
┌─────────── control host (Linux, Docker) ──────────────┐        ┌──────── your Mac (M4) ────────┐
│ orb (sandbox) ──export_source──▶ blob store (sha256)  │        │ orbd-runner run               │
│ agentd: delegate_job ─▶ runner_jobs (host.db)         │        │  journal ~/.orbd-runner/jobs  │
│ runnerd 127.0.0.1:7700 ◀─ relay <private IP>:7700 ◀───┼─ HTTP ─┼─ signed requests (Ed25519)    │
│   leases, fences, events, results, artifacts          │ (Tail- │  temp workspace, allowlisted  │
│                                                       │ scale/ │  swift / xcodebuild argv      │
│                                                       │  LAN)  │  verified artifacts back      │
└───────────────────────────────────────────────────────┘        └───────────────────────────────┘
```

## Pieces

| Component | Where | What it does |
|---|---|---|
| `orbd-runner` (`runner/`, pure Rust, no C build steps) | the Mac | Enroll once; then connect outbound, heartbeat, advertise capabilities, lease jobs, execute, deliver results |
| `orbd host runnerd` | control host | The runner protocol on a **private** address (it refuses public binds) |
| `orbd host runner relay` | control host | Exposes runnerd on a private interface. With `--pause-file`, it simulates network partitions |
| `orbd host runner token / list / revoke / submit / jobs / job / cancel / artifact` | control host | Operator CLI |
| `list_runners` and `delegate_job` agent tools | agentd | Let an orb agent find runners, delegate, and continue from results |
| `--verify-runner '{"operation":"swift_test","runner":"m4"}'` | agent runs | The run completes only if that runner job passes on the final code |

## Identity and authentication

- **Enrollment.** `orbd host runner token --name m4` creates a one-time token,
  `orbdrt1.<secret>.<host-key-fingerprint>`, valid for 15 minutes by default.
  - The runner generates an Ed25519 machine key and sends its public half.
  - It accepts the host only if the host's key matches the fingerprint in the token, and the
    response must be signed by that key.
  - The host stores only the runner's public key. Token reuse, expiry and a forged
    fingerprint are refused (tested).
- **Requests.** Every runner request is signed over the method, path, timestamp, nonce and
  sha256(body).
  - The host rejects bad signatures, clock skew over 120 s, and reused nonces.
  - Every host response is signed over (request nonce, status, sha256(body)), so the runner
    detects forged or replayed responses.
- **Revocation.** `orbd host runner revoke m4`: the runner's requests get 403 and it stops
  (exit 4). Its unfinished jobs are requeued with new fencing tokens, or ended if out of
  attempts.
- **Not provided: confidentiality.** The transport is plain HTTP, so source and logs are
  readable on the wire. Use loopback, an SSH tunnel, or a private network such as Tailscale.
  This is why runnerd and the relay refuse to bind to public addresses.

## Durable delegation (exactly-once execution)

- **Submission.** `runner_jobs` rows in host.db, keyed by `client_key`; resubmitting returns
  the same job. Each job carries a job id, `root_goal_id`, run id, deadline, attempt and
  `max_attempts`.
- **Lease = offer, then accept.**
  - A poll *offers* the job with a fresh fencing token.
  - The runner journals it, then calls `accept`. **It executes only after the host has
    recorded the acceptance.**
  - An offer that isn't accepted within 10 s returns to the queue without using an attempt.
    This covers, for example, the poll of a runner that died mid-request; the case was found
    in testing.
- **Partitions.** If the runner stops heartbeating, the job becomes `Stalled`. It is **never
  re-leased** while that runner might still be running it. On reconnect the runner reports
  "running" or "finished", the lease resumes, and its single result is accepted.
- **Runner crash.** The runner's restart kills the orphaned process group and reports the job
  "interrupted". It never re-runs the job itself. The host requeues the job with a new fence
  (attempt + 1) and the old fence can never complete it.
- **Results and artifacts** are accepted only for the current fence.
  - Each artifact must already be stored with the exact sha256 and size.
  - A repeated result is acknowledged idempotently; stale ones get 409.
  - The host keeps the runner's request signature over the result bytes as a **result
    receipt**.
- **Events.** `runner_job_events` records `queued`, `leased`, `accepted`, `log`,
  `runner_unreachable`, `runner_reconnected`, `retry`, `offer_expired`,
  `stale_result_rejected`, `result`, `timed_out` and `cancelled`. Agents see the non-log
  events mirrored into their own stream as `runner_event`.
- **Limits.** Concurrency is bounded per runner (`--max-concurrent`, default 1). Source
  bundles are capped at 256 MiB, logs at 4 MiB, and each artifact at 64 MiB.

## Source bundles and identity

- **Export.** The orb exports its working tree (tracked plus untracked, honoring `.gitignore`)
  as a **deterministic ustar archive**: sorted, mtime 0, uid 0, and modes 644 or 755 only.
  The same tree always gives the same sha256. It is stored content-addressed in
  `~/.orbd/blobs/`.
- **Identity.** Each bundle records the git `HEAD`, the tree id of the exported content and
  whether the tree is dirty.
- **Extraction.** The runner downloads the bundle and checks its size and sha256. Its own
  extractor rejects absolute paths, `..`, symlinks, hardlinks and special files.

## Execution on the runner

- **Allowlisted operations only.** Each is a fixed argv with no shell. Arguments are validated
  against identifier patterns and checked again on the host.
  - `swift_build {configuration?, product?}`
  - `swift_test {filter?}`, which returns the xunit and Swift Testing XML reports
  - `xcodebuild_build` / `xcodebuild_test {project|workspace, scheme, configuration?}`, always
    with `CODE_SIGNING_ALLOWED=NO`, `-destination platform=macOS` and DerivedData inside the
    workspace
  - `bun_test {filter?}`
- **Workspace.** Every job runs in a fresh `~/.orbd-runner/work/<job>-<fence>/`, deleted
  after delivery.
- **Environment.**
  - Scrubbed: only `PATH`, `HOME` (pointing inside the workspace), `TMPDIR`, `LANG`, `CI`,
    `NO_COLOR` and `TERM`, plus `DEVELOPER_DIR` if set.
  - CPU and file-size rlimits apply. The wall-clock limit is the job timeout or deadline,
    whichever comes first, and kills the whole process group.
- **macOS sandbox.** `swift_*` and `bun_test` run under a `sandbox-exec` profile: no network;
  writes only to the workspace and temp; the home directory unreadable except the workspace
  and developer toolchains. SwiftPM runs with `--disable-sandbox`, because sandboxes can't
  nest. `xcodebuild_*` is **not** wrapped, since Xcode's own sandboxing conflicts with it, so
  it is less isolated.
- **What comes back:**
  - exit code, duration and test counts (XCTest, Swift Testing, bun);
  - `file:line:col` diagnostics with ANSI codes stripped (Swift 6.4 colours its output even
    without a terminal; found in testing);
  - a log tail, and verified artifacts (`log.txt`, `diagnostics.json`, xunit reports).
- **Paths are redacted** to `<src>` and `<ws>`, so the runner's filesystem layout isn't
  revealed.

## Mac acceptance (run this on your M4)

Everything below except steps 3 and 4 runs on the control host: a Linux machine you own, with
Docker and this repository.

```bash
# 1. control host: build, start runnerd on loopback and a relay on a private IP
cargo build --release
export ORBD_HOME=~/.orbd-acceptance
target/release/orbd host runnerd --bind 127.0.0.1:7700 &
target/release/orbd host runner relay --listen <tailscale-or-LAN-IP>:7700 --to 127.0.0.1:7700 \
    --pause-file /tmp/orbd-pause &
target/release/orbd host runner token --name m4      # copy the token

# 2. Mac: Xcode or the Swift toolchain installed, then build the runner natively
git clone <this repo> && cd <repo> && cargo build --release -p orbd-runner
# 3. Mac: enroll (one-time token) and run
./target/release/orbd-runner enroll --control http://<control-host-private-IP>:7700 --token orbdrt1.… --name m4
./target/release/orbd-runner run                      # keep it running

# 4. control host: the acceptance test (create orb, transfer, native build and test,
#    diagnostics, mid-job disconnect, reconnect, agent continuation, evidence)
ORBD_REMOTE_HOME=$ORBD_HOME ORBD_REMOTE_RUNNER=m4 ORBD_REMOTE_PAUSE_FILE=/tmp/orbd-pause \
  cargo test --release --test runners remote_runner_acceptance -- --ignored --nocapture
# evidence: target/runner-evidence/remote/{01-runner.json … 06-receipt.json}
```

The test requires:
- the runner to report `macos`/`aarch64` and support `swift_test`;
- a `swift_build` with a compile error to return a structured diagnostic;
- a `swift_test` cut off mid-job (relay paused for longer than the 30 s lease) to end with
  one lease, attempt 1, `runner_unreachable` then `runner_reconnected`, and a successful,
  verified result;
- an agent run that delegates to `m4`, gets the compile error back, fixes it, survives a
  partition plus an `agentd` SIGKILL during the second job, and completes only after
  `--verify-runner` passes on the Mac.

A cross-built binary (`cargo zigbuild --target aarch64-apple-darwin`, built without Apple's
SDK) was produced and has an ad-hoc signature, but **it has not been run on a Mac**. Prefer
the native build.

## Evidence produced here (Linux only)

| Test | Result |
|---|---|
| `enrollment_identity_and_request_authentication` | Token reuse, expiry and forged-fingerprint refusals; replay, tampering, unsigned and revoked requests get 401/401/401/403; a revoked runner exits; public bind refused |
| `delegation_survives_partition_crash_and_offline` | Partition longer than the lease while running: job Stalled, then reconnected, then one result, with the journal showing one execution. Stale fence gets 409. Runner SIGKILL: orphan killed, interrupted, re-leased with a higher fence. Offline queueing; idempotent submit; at most one concurrent lease |
| `swift_build_and_test_on_a_runner` (ignored; needs Swift) | **Swift 6.4.1 on Linux**: the compile error comes back as `Sources/Calc/Broken.swift:1:38 error`; `swift test` gives 1 passed plus a Swift Testing xunit artifact; paths redacted |
| `agent_delegates_swift_tests_to_a_runner_and_survives_disconnect` (ignored; needs Swift) | The orb agent lists runners, delegates `swift_test`, gets the diagnostic, fixes it, re-delegates. A partition plus an agentd SIGKILL mid-job end with attempt 1; each of the 8 model turns ran once; runner verification passed; 3 runner jobs, 3 executions |
| `remote_runner_acceptance` (ignored; needs the Mac) | **Rehearsed** through the real relay with a local Linux runner standing in for the Mac (`ORBD_REMOTE_EXPECT_OS=linux`). Passed. Not yet run on a Mac |

## Limitations

- **No macOS execution has been observed.**
  - `sandbox-exec` profiles, `xcodebuild` handling, `sw_vers`, and the Xcode and Swift
    toolchain probes are written for macOS, but they are only type-checked
    (`cargo check --target aarch64-apple-darwin`) and cross-linked.
  - Seatbelt rule precedence and Xcode's behaviour under a scrubbed `HOME` may need
    adjustment on a real Mac.
- **`xcodebuild_*` jobs aren't sandboxed.** They rely on the scrubbed environment and
  workspace-local DerivedData. Project build scripts can read your files.
- **Build code is untrusted.** Package manifests, build plugins and test code run with the
  runner user's permissions; only the sandbox (where applied) limits them. Run the runner as
  a dedicated macOS user.
- **No transport encryption**, so use a private network. There's no automatic artifact
  garbage collection, and `xcresult` bundles (directories) are not returned.
- **One host.** Jobs are matched by runner name, OS, architecture and operation. There's no
  cross-host scheduling or priorities.
- **Test-only toolchain.** The Swift toolchain used here was downloaded for testing; its
  signature file was fetched but not checked.
