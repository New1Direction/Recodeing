# Failure matrix

Unless explicitly marked historical or untested, rows are exercised against the real stack: the orbd binary, SQLite
WAL, a Docker container running Bun, and real host processes. Each row lists the test that
proves it. Crashes are real `SIGKILL`s: injected ones are self-delivered via `ORBD_CRASH_AT`,
and external ones come from the test harness or `docker kill`. Tests append one line per row
to `target/failure-matrix.log` when they pass. That file is the raw evidence for this table.

"Executions" counts lines in the worker's execution ledger (`spool/ledger/executions.log`).
The job appends one line when it starts, before it has any effect.

## Native installer (component/API tests and Ubuntu XFCE VM validation)

| Scenario | Outcome |
|---|---|
| Missing consent, active/paused work, workspace creation before host setup, read-only mutation | Real HTTP/SQLite regression `workbench_installation_is_explicit_durable_and_fail_closed`; refused without invoking a privileged helper or provider |
| Workbench restart during host preparation | Same API regression: Running becomes Interrupted, explicit retry required; read-only inspection leaves state untouched |
| Tampered runtime archive, archive traversal entries, foreign config or symlinks, unauthorized helper identity/arguments | `tests/installer_test.py` component tests: existing bytes preserved, fixed member extraction only, authorization refused; no real system configuration performed |
| Official amd64 Bun 1.3.10 download | Separate validation: pinned SHA-256 matched upstream; staged runtime passed all 15 TypeScript tests; no global runtime installation |
| Native amd64 package extraction and Docker group activation | Separate local validation: extracted binary starts; Docker wrapper works from the current session without the Docker supplementary group; no package installed |
| Needed/consented, Running, Failed, Interrupted, Ready, read-only and narrow browser states | Browser/API fixtures; Ready/Running states are seeded, not proof of successful privileged OS configuration |
| Clean Ubuntu 24.04.5 amd64 cloud-image VM with XFCE/Epiphany/GDebi (2026-10-27, QEMU software emulation) | Separate graphical validation of the source-orb package: 15 dependencies resolved, real PolicyKit prompt, denied authorization preserves absent grants, explicit authorized retry reaches Ready; no provider/model calls |
| Original desktop session lacks inherited Docker group after authorization | Direct Docker still denied; packaged wrapper succeeds with Docker 29.1.3, no logout; passwordless nft grant works while general passwordless sudo remains denied |
| Browser creates workspace, then guest reboots and app reopens | Creation completes and container runs before reboot; Bun 1.3.10, Docker service, bridge settings and scoped permission files persist afterward; host setup remains Ready |
| Reboot stops workspace container | **Observed defect:** Docker reports exited/restart=no while SQLite and browser API still report Running; ordinary menu reopening does not restart it. Task-triggered recovery untested without a provider |
| First cold graphical app launch | **Observed defect:** browser reports setup HTTP 401; warm menu reopening connects without token copying. Cause unconfirmed; later delayed-link experiments were inconclusive |
| Stock Ubuntu GNOME/Firefox, upgrade/removal, native ARM64 | **Not end-to-end qualified**; XFCE/cloud-image/software-emulation results are not those platform qualifications or a production release |

## Lock observation (`tests/lifecycle.rs`, `tests/hooks_services.rs`)

| Scenario | Outcome |
|---|---|
| Status observes a running supervisor with a read-only control lock | Still reports the live owner; lifecycle regression fails on the old write-opening probe |
| Real second supervisor starts while the first owns the lease | Refused by the unchanged exclusive flock; service single-instance journey |
| Status paused at its kernel lock query while a supervisor starts | **Separate Linux CLI validation:** before, kernel table identifies status as the exclusive FLOCK holder and startup exits 1; after, status holds no FLOCK and startup reaches Active while status remains paused |
| Supervisor dies | Existing lifecycle/crash journeys still report absence and allow a new owner |
| Missing lock, restricted `/proc`, network filesystems or lock-file replacement during observation | **Not separately qualified**; the query is a Linux kernel snapshot, not admission authority or a filesystem-race guarantee |

## Task path: supervisor crash injection (`tests/crash.rs`)

| Crash point | Durable state at crash | Recovery | Outcome |
|---|---|---|---|
| `claim.before_commit` | Pending (tx rolled back) | normal claim | Completed, 1 execution |
| `claim.after_commit` | Claimed, token T, nothing in spool | `RequeueNeverDispatched`: fence revoked, T retired | Completed with token > T, 1 execution |
| `dispatch.after_fence` | Claimed, fence file only | same as above | Completed with new token, 1 execution |
| `dispatch.after_inbox` (worker took it first) | Claimed; job in `claimed/<t>-<T>@boot` | `Attach` to the live worker boot | Completed with T, 1 execution |
| `dispatch.after_inbox` (worker held) | Claimed; job still in `inbox/` | `RevokeInbox`: atomic rename to `revoked/` wins, T retired | Re-dispatched with new token, 1 execution, T never executed |
| `dispatch.after_commit` | Dispatched | `Attach` / `ProcessReceipt` | Completed, 1 execution |
| `complete.before_commit` | Running; receipt in outbox | `ProcessReceipt` | Completed, 1 execution |
| `complete.after_commit` | Completed, `artifacts_promoted=0` | idempotent promotion on start | artifacts present, digests match |
| `complete.mid_promotion` | Completed, 1 of 2 artifacts promoted | idempotent promotion | both artifacts present, digests match |

## Docker identity (`tests/crash.rs`)

| Crash point | Containers after crash | Recovery | Outcome |
|---|---|---|---|
| `docker.before_create` (generation recorded, `Creating`) | 0 | create with the deterministic name | 1 container, generation 1 |
| `docker.after_create` (container exists, id not recorded) | 1 | adopt by name after verifying `orbd.orb` / `orbd.generation` labels | 1 container, generation 1 |
| `docker.after_start` | 1 | identity verified, reused | 1 container, generation 1 |

Every `ensure` also checks that exactly one container carries the orb's label. If not, it
fails closed.

## Worker and receipts (`tests/faults.rs`)

| Failure | Outcome |
|---|---|
| `docker kill` of the worker container mid-task, after a partial effect | Task **Paused** ("worker boot A took the job but worker is now boot B; outcome unknown"). Partial artifact **not** promoted. The **same** container is restarted. The task is never replayed |
| Worker process crashes itself after an effect | Paused, never replayed. Only `orbd task requeue` re-runs it, with a new token |
| Receipt: garbage bytes | Paused (`corrupt receipt: envelope`), quarantined, nothing promoted |
| Receipt: truncated | Paused, quarantined, nothing promoted |
| Receipt: checksum mismatch | Paused, quarantined, nothing promoted |
| Receipt: body names a different token than its file | Paused, quarantined, nothing promoted |
| Receipt OK but staged artifact tampered after digest | Paused (`artifact verification failed`), nothing promoted |
| Receipt truncated on disk while the supervisor is dead | Paused on recovery, nothing promoted |

## Fencing (`tests/faults.rs`, unit tests)

| Failure | Outcome |
|---|---|
| Stale job file for a retired token reaches the worker | Worker reads `fence/<task>`, rejects **before executing** (executions unchanged), receipt quarantined |
| Forged success receipt plus staged artifact for a never-current token | Quarantined as stale; artifact **not** promoted; task row untouched |
| Stale token tries complete, pause, or requeue (unit) | Every transition returns false and the row is unchanged |
| Superseded supervisor epoch tries to write (unit) | `FencedError`; the row is unchanged |
| Tokens across requeue (unit) | Strictly increasing |

## Deadlines (`tests/faults.rs`)

| Failure | Outcome |
|---|---|
| Job ignores SIGTERM and spins forever; supervisor SIGKILLed right after dispatch | With **no supervisor running**, the worker SIGKILLs the job's process group at the wall-clock deadline (receipt `finished_at` within 2 s of `deadline_at`); `docker top` shows no job process. The restarted supervisor commits **TimedOut** |
| Deadline passes before any worker takes the job (worker held) | Inbox revoked, **TimedOut**, 0 executions |
| A live worker holds a job past deadline + 5 s grace with no receipt (unit, decision table) | Paused, not replayed |

## Hooks and activation (`tests/hooks_services.rs`, `tests/crash.rs`)

| Failure | Outcome |
|---|---|
| Setup exits 3 | `ProvisionFailed`; exit code and stderr tail persisted; `up` refuses (fail closed); no container created; `orbd provision` re-runs it after the fix |
| Setup present but not executable | `NotExecutable` → `ProvisionFailed` |
| Setup exceeds its 1 s timeout and backgrounds a child in its own process group (`set -m`) | `TimedOut` after ~1.2 s; the whole **session** is killed, so no survivor (group-only cleanup leaks both children; verified) |
| Supervisor dies during setup (`setup.running`) | Run marked `Crashed`, orphaned hook session killed; `up` refuses; `provision` re-runs (attempt 2) |
| Resume exits 7 | `ActivationFailed`; services stopped; tasks stay Pending; next `up` continues the **same** epoch (attempt 2) |
| Resume hangs past its 1 s timeout | `TimedOut` → `ActivationFailed` |
| Supervisor dies during resume (`resume.running`) | Same epoch continued; resume re-run once |
| Supervisor dies after resume succeeded (`activate.after_resume`) | Same epoch continued; resume **not** re-run |
| Host restart / wake (boot id changed, all processes gone, container stopped) | New epoch; resume runs; service restored; same container restarted |

## Services (`tests/hooks_services.rs`, `tests/crash.rs`)

| Failure | Outcome |
|---|---|
| Supervisor dies right after spawning a service (`service.after_spawn`) | Next supervisor adopts it through the service flock (same PID); no second instance |
| A second `orbd up` while one is running | Refused by the supervisor flock |
| Service process SIGKILLed | Restarted (on-failure), `restarts=1`, one instance |
| Health endpoint returns 503 | Unhealthy after 3 probes; restarted |
| More than `max_restarts` crashes | `Failed`; a required service blocks dispatch (task stays Pending); reactivation restores it and the task completes |

## Required test (`tests/lifecycle.rs`)

Create → setup (once) → activate (resume epoch 1, service healthy) → task on worker →
SIGKILL supervisor (worker and service survive) → reconnect (same container, same service
PID, **no** resume) → task Completed (1 execution, artifact digest verified) → deactivate
(drain, service stopped, container stopped but kept) → reactivate (epoch 2, resume ran,
service restored on the same port with a new PID, same container) → second task Completed →
all artifacts verified. Setup still ran only once. The secret given to resume is absent from
the DB, the WAL, the logs, and `prepared/`.

## Platform: sandboxed orbs (`tests/platform.rs`)

| Scenario | Outcome |
|---|---|
| Create from a repo | Setup runs inside the sandbox; the snapshot is committed from the stopped provision-only container; limits are 1 CPU, 1 GiB, 512 pids; no secret in container env |
| Portal auth | 401 with no token, a wrong token, or another orb's token; `?orb_token` gives 302 plus a cookie; the token is stripped before the service; host and path routing both work |
| `pkill -KILL` of the supervisor inside the sandbox mid-task | The agent restarts it; same worker; epoch unchanged; resume not run; 1 execution; artifact promoted |
| Suspended orb receives a portal request | Warm wake: same service PID, new epoch, resume ran with secrets from the host store |
| Stopped orb receives a portal request | Cold start: same container, new epoch, workspace disk and artifacts persisted |
| Second orb from the same repo | Restored from the snapshot (no setup row; setup output present; previous orb's runtime state absent); separate container and token |
| Snapshot image contents | Secret value absent (grep; a negative control finds a planted copy); `.state` absent; `/orb/state` empty; setup output present |
| Host crash at `host.after_container_create` / `host.after_provision` | Re-running `create` resumes from the recorded step: 1 sandbox, setup once |
| Setup exits 4 inside the sandbox | Orb Failed, exit code and log persisted, no snapshot |
| Setup leaves `~/.netrc` | Snapshot rejected by the credential audit; orb still runs |
| Setup script changed and committed | New key, snapshot miss, setup ran, second snapshot |

## First-party isolation (`tests/platform.rs::isolation_gate_real_requests_and_lifecycle`)

Run only on a disposable Linux Docker host with `ORBD_ISOLATION_DISPOSABLE=1`.
The fixture uses a controlled public-address subnet inside that host; do not run it
on a demo/shared machine. See [security-limitations.md](security-limitations.md).

| Scenario | Outcome |
|---|---|
| Orb requests a live host HTTP service through its bridge gateway | Denied; authorized host client gets the marker both before and after the negative request; setup also cannot reach it |
| Orb A requests Orb B's live service directly | Denied; B's local client gets 200; authenticated host Portal still gets 200, wrong token gets 401 |
| Direct IPv4 metadata requests / IPv4-mapped IPv6 request | Denied; native IPv6 disabled by enforced container/network profile |
| Root opens raw IPv4 or packet socket | Both syscalls denied; sudo development workflow remains usable |
| Missing/wrong credential, or B presents A's valid credential | CONNECT denied; A's authorized request to the live controlled public fixture succeeds |
| Granted loopback/private/metadata/shared-address destination | 403 before connect; host fixture connection counter unchanged, positive control still succeeds |
| Grant revoked with an active streaming connection / expired grant | Stream closes; later CONNECT denied / CONNECT denied after expiry |
| Suspend/wake with an existing grant | Runtime credential withdrawn and rotated; old token denied, new token reaches fixture |
| In-container supervisor recovery / warm wake / cold start | Host, peer, metadata, raw-socket and IPv6 checks repeated; authorized Portal remains functional |
| nft privilege unavailable during execution | Command refused, existing container frozen; no command marker; operator start reconciles and boundary checks pass again |
| Adopt a privileged or host-network container | Refused before start |
| SIGKILL after authorized setup but before grant cleanup | Create recovery retires setup authority before snapshot/start; copied token cannot regain authority through a later grant; restored download remains, runtime token/image proxy env absent |

## Coding agent (`tests/agent.rs`)

| Scenario | Outcome |
|---|---|
| Supervisor reconnects while a tool is running | Read the live Docker worker heartbeat in the container and require the same boot, fence, task, command marker and ledger row. Missing or inconsistent evidence blocks release. |
| The scripted fix has to restore a protected test it removed | Pause for operator approval of the exact checkout. The verifier must still detect the removed test and distinguish the fix from its negative control. |
| agentd **and** the in-orb supervisor SIGKILLed during `sleep 6 && bun test` | The loop and worker survive; the new agentd attaches; the command ran once; the provider was asked each of the 10 turns once; tokens and cost equal the provider's; 20 messages intact; same worker identity; independently verified; receipt written |
| Non-unique `edit_file` anchor | Rejected ("matches 2 times"); the agent retried with a unique anchor |
| Approved `git push`, crash at `effect.after_execute` | Reconciled via `git ls-remote`, not re-pushed; the remote received one push |
| Approved payment, crash at `effect.after_execute` | Reconciled via the connector's `status`; connector invoked once |
| Push to `main` / push chained after `&&` / `rm -rf build` | Denied by branch policy / rejected as not standalone / denied by a human |
| Turn, tool-call and spend budgets | Run Failed naming the budget; no provider call beyond the turn limit |
| Concurrent agent starts for one workspace | `agent_concurrent_starts_have_one_workspace_owner`: two real CLI clients pass the early check before either publishes; exactly one wins the immediate transaction, loser names active owner, another orb still admits; unchanged code admits both |
| Identical failed commands consume the whole budget | `agent_repeated_failures_pause_without_resetting_budgets`: unchanged code spends eight scripted requests then fails; gateway guard pauses after three, restart sends none, explicit resume permits another bounded window without resetting costs/limits/deadline |
| Alternating missing-file failures A B A B A B | `agent_progress_and_alternating_failure_cycles`: pauses before request seven; successful polling, changing arguments/output and intervening success remain governed by existing hard budgets |
| General semantic stalls, changing timestamp noise, multi-tool batches and crash at each failure-window boundary | **Not separately qualified by the new loop tests**; narrow failure classifier is not a productivity proof. Existing wall-clock/token/tool/dollar limits remain authoritative |
| Read-only run edits; the model claims "All done, tests pass!" | Permission denied; two failed independent verifications; run Failed |
| Worker killed mid `sleep 5 && echo > out.txt` | Run Paused (ambiguous); no model turns; resume refused until resolved; then Completed |
| Cancel mid-command or reach the 4 s deadline | The loop exits before the supervisor commits `Cancelled` or `Failed`, its finish time and its event. The shutdown tests read the journal from the loop on receipt of SIGTERM. |
| A restarted supervisor sees a held loop lock with no PID file | Reconciliation reports the error and leaves the run active. It cannot certify exit or publish a failure. |
| SIGKILL at `agent.receipt.before_write` / `agent.receipt.after_write` | Remains Verifying, not Completed without evidence; recovery publishes receipt and matching hash once; no new provider call; later restart preserves receipt bytes |

Agent crash points: `agent.model.before_upstream`, `agent.model.after_upstream`,
`agent.tool.after_intent`, `agent.tool.after_dispatch`, `agent.verify.running`,
`effect.before_execute`, `effect.after_execute`. The model and effect points have dedicated
tests. The tool/verification points lack individual fault-point tests; the controlled
worker barrier below tests an actual in-flight tool across an agentd crash.

## Remote runners (`tests/runners.rs`, `runner/` unit tests)

| Scenario | Outcome |
|---|---|
| Enrollment token reused / expired / pinned to a different host key | Refused / refused / refused by the runner |
| Replayed nonce, tampered body, unsigned request, revoked runner | 401, 401, 401, 403; a revoked runner exits; jobs requeued |
| Network partition longer than the lease while a job runs | Stalled (never re-leased) → reconnect → one result; attempt 1; one execution in the runner journal |
| Runner SIGKILL mid-job | Restart kills the orphaned process group and reports interrupted; host re-leases with a higher fence; old fence gets 409 |
| Runner dies during a long-poll and is offered a job | Offer never accepted → expires → requeued without using an attempt (bug found and fixed: accept-before-run) |
| Jobs submitted while no runner is online; duplicate client key | Queued, then each runs once; the duplicate returns the same job; at most `max_concurrent` leases |
| Stale-fence result or artifact; artifact digest mismatch; oversized artifact | 409 / 400 / 413 |
| Two processes opening a fresh host.db at once | Migrations serialized with BEGIN IMMEDIATE (bug found in the rehearsal; regression test fails on the old code) |
| Swift 6.4 colour codes in non-TTY output | Stripped before parsing; diagnostics extracted (bug found with a real `swift build`) |
| Agent delegates swift_test; partition plus agentd SIGKILL mid-job | Continues from both results; runner verification passes; each runner job runs once |

## Malleable orbs and scoped egress (`tests/agent.rs` Test 3, `egress` unit tests)

| Scenario | Outcome |
|---|---|
| A verifier joins, leaves or reuses an address between two requests | Check current Docker ownership on each CONNECT. An empty or failed inspection gives no access. The registry test requires separate allow entries for the workspace and its verifier. |
| Restricted run fetches a host outside its grant (`example.com`) | 403 from the proxy; logged `deny` |
| CONNECT to a private/loopback target with a valid credential/grant | 403 before connect; exercised by the isolation test above. Unknown-source branch remains without a dedicated test |
| Package install via the allowlisted registry | Succeeds; logged `allow`; the base snapshot is unchanged (a second orb from it has no package, file or service) |
| Install fails behind a shell pipe | The test uses `pipefail` (bug found: `\| tail` had masked a failed install as exit 0) |
| Stale proxy from a killed test holds port 7720 | New proxy fails loudly on bind; proxy and portal now exit when their `host.db` is gone (bug found) |
| Service crashes or never becomes healthy | `register_service` returns `healthy: false` with the log tail (seen while debugging Test 3, no dedicated test) |
| Orb stopped, then a Portal request arrives | Portal wakes the orb; reconcile restarts the desired-Running service; 200 again |
| Portal request with a wrong token | 401 |

## Claude Code engine (`tests/agent.rs` engine tests, `engine` unit tests)

**Historical engine evidence, not supported by the hardened profile.** The external-engine
acceptance tests are explicitly ignored; new external-engine runs are refused. Unit tests
for the retained historical protocol still run. No live model calls are part of this gate.

| Scenario | Outcome |
|---|---|
| Model asks for a built-in tool (`Bash`) | Claude Code refuses it (built-ins disabled); the gateway records `engine_tool_refused`; nothing runs on the host |
| A request offers a non-broker tool (built-in, server tool, other MCP) | Gateway refuses the request (unit test) |
| A non-broker tool reports success | Run fails closed (code path; no dedicated test) |
| Broker call the model never made (forged or replayed) | Refused, `engine_tool_unattested`; not executed |
| Consumer OAuth bearer, forged engine token, the real key used as an engine token | 401 |
| Engine token after the run ends / after a driver restart | Revoked / rotated |
| agentd + driver + claude SIGKILLed during an approval wait | Approved call settled exactly once; same session resumed with `--resume`; verified |
| Broker not connected at engine start | Driver kills the engine and fails the run (code path; no dedicated test) |
| No prices configured for engine calls | Gateway fails the run rather than spend without a ceiling (code path) |
| Real Claude Code against the real Anthropic API | **Unverified**: no API key available (ignored Test 6) |

## Shared knowledge and failure learning (`tests/agent.rs`, `learning` unit tests)

| Scenario | Outcome |
|---|---|
| Second agent run started on an orb whose tree has an active run | Refused ("one agent per working tree") |
| Agent proposes an AGENTS.md rule | Recorded as Proposed; AGENTS.md untouched; needs human approval, which only exports a patch |
| Regression test that passes on the broken change | VerificationFailed; cannot be approved |
| Regression test approved before verification | Refused |
| agentd SIGKILLed + orb container killed mid-command | Command not replayed; run Paused (outcome unknown); human resolves; service reconciled on start; events contiguous and unchanged; thread complete |
| A restricted run's first tool call arrives before isolation is applied | Bug found in the earlier full suite: the run was visible as Running before isolation. Boundary is now permanent and verified first; grant, run visibility and isolation events commit together. Failure never restores unrestricted networking |
| CLI and agentd append events for one run at the same moment | Bug found (since Spike 002): both picked the same seq, `UNIQUE constraint failed`. Seq is now allocated inside the INSERT for events, messages, engine calls and runner job events. The unit regression test fails on the old code |

## Proof-driven runs and Pilot (`tests/agent.rs`, `proof`/`projects` unit tests)

| Scenario | Outcome |
|---|---|
| Investigation tries to edit a file or run a destructive command | Refused ("an investigation never changes code"); the workspace is checked unchanged at verification |
| Command matches a project's forbidden pattern; push or effect on a project that forbids it | Refused before reaching the orb |
| Investigation report names a failure the independent run did not show, cites non-existent evidence, or misstates reproduction | Verification fails with the reason; the agent must correct the report |
| Fix "passes" by deleting the failing test | Caught: protected files unchanged, plus independent and proof checks fail (protected paths restored) |
| Proof check passes with the change; negative control fails without it | Required for a fix run (`reported-failure-fixed`) |
| A proof bundle file modified after the fact | `agent proof` reports MISMATCH (re-hashed against the manifest) |
| Pilot asked about an unregistered project | Asks the user; nothing created |
| Pilot model calls a non-existent "approve" action | Refused and recorded |
| agentd killed while Pilot waits on a run | Resumes; exactly one orb and one run |
| Fix proposed by Pilot | Starts only on `orbd pilot confirm`; the confirmation is single-use |

## Independent acceptance workflow

| Scenario | Outcome |
|---|---|
| Self-acceptance requests a four-CPU `large` container on a two-CPU GitHub runner | Docker rejects creation before agent startup or model spending (run `38641478805`). The self gate uses `medium` (two CPUs, 2 GiB); the existing self-acceptance workflow is the end-to-end regression check |
| Rust installed by setup is absent from non-login command PATH | Self run `38643147688` consumed its 15 turns diagnosing `cargo: command not found`; it passed unit tests only after sourcing Cargo's environment and never reached independent verification. Setup now snapshots Rust tool links in `/usr/local/bin`. Retry `38645205767` passed with a $0.31 cap; total historical self spend $0.329257. New runs have fresh bounded budgets, not the historical retry override |
| `runner.temp` referenced in job-level `env` | GitHub rejects the workflow before creating jobs. Initialize paths in a step using `RUNNER_TEMP` and `GITHUB_ENV` instead. Regression check: `actionlint -shellcheck='' .github/workflows/*.yml` fails on the original and passes after the correction; subsequent fixture and self acceptance ran successfully on GitHub |
| Anthropic compatibility response has token counts but no `usage.cost` | Account from explicit input/output prices; never interpret missing USD as free. `anthropic_compat_uses_host_key_and_accounts_token_cost` uses asymmetric prices and checks the journal total |
| Strict compatible provider rejects top-level `usage.include` | Groq returned HTTP 400 in local live validation. Requests now omit the deprecated OpenRouter extension; the scripted provider rejects its reintroduction, and real Groq GPT-OSS 20B/120B calls subsequently completed with token-based accounting |
| Anthropic selected with both providers' credentials stored | Only the Anthropic host credential is sent; the same test checks the upstream Authorization header |
| Anthropic prices absent or next request cannot fit the spend ceiling | No request reaches the scripted provider; same test. Live authentication, inference, and supervisor recovery passed in fixture run `38640926651` and self retry `38645205767`; real provider billing remains unverified |
| Anthropic free preflight returns an HTTP error or an unexpected model | Fail without generation and retain the raw API response in the credential-scanned evidence. A simulated HTTP 401 regression check lost the response before the fix and preserved it afterward; success and model-mismatch controls were also checked |
| Anthropic personal/service-account key is not workspace-scoped | Real preflight returned HTTP 400 requiring `anthropic-workspace-id`. `ANTHROPIC_WORKSPACE_ID` now supplies the header in preflight and inference; existing provider tests check the selected workspace and absence on OpenRouter requests |

## Trusted cutover workflow

| Scenario | Outcome |
|---|---|
| An approved project test command is empty or whitespace-only | Registration fails instead of approving a no-op verification command. `reject_empty_and_whitespace_only_test_commands` covers empty, spaces, tabs and valid commands with surrounding whitespace. Task #7 run 38791827787 independently proves the protected check fails on the unchanged base and passes the candidate in a fresh sandbox; the owner subsequently accepted that result |
| A human steers while multiple tool calls are outstanding | Queue durably; deliver once, in order, only after all tool results and in-flight model responses are journaled. `operator_steering_waits_for_all_tools_and_review_binds_evidence` covers partial results, pause/resume, repeated reads and unchanged budget; real-model steering is not yet exercised |
| Human accepts a failed run or a changed receipt, diff or proof manifest | Refused. The same regression test covers each boundary, including an empty rewritten manifest; rejection remains recordable and neither decision creates an external effect |
| Campaign setup fails before creating an agent run | Retain `SetupFailedOrEvidenceMissing`, unknown usage, pending human review; never invent a completed task |
| A paid Actions job is rerun, the source commit lacks green CI, or a budget exceeds its bound | Refuse before inference. This workflow guard was insufficient: fixture #1 retried inside the gateway. The campaign is suspended pending Rust-enforced recovery and a separately authorized acceptance |
| Amp repairs a candidate task or evidence is incomplete | The attempt cannot count toward independent cutover; retain failure, spending and interventions. Human review and provenance audit are separate from automated completion |

## Cutover recovery repair (scripted providers only)

`agent_interrupted_model_requests_are_charged_conservatively` exercises the real Rust
gateway, CLI and Bun loop without Docker. `agent_tool_barrier_survives_supervisor_reconnect`
uses an actual Docker worker. Local validation is not the independent GitHub delivery gate.

| Scenario | Required outcome / regression coverage |
|---|---|
| Crash before provider dispatch | Sent intent becomes Lost; Paused, zero provider requests, full reservation retained |
| Crash while request is outstanding | Scripted provider holds response; supervisor restart pauses without another request |
| Crash after provider response but before durable completion | Paused, actual cost NULL, original request/hash/attempt/reservation unchanged |
| Missing usage or invalid upstream response | Paused; no automatic retry, cost remains unknown; incomplete response evidence retained when available |
| Explicit replacement authorization | Exact latest attempt plus reason required; new attempt with same request hash; queued steering cannot change it |
| Authorized replacement is itself uncertain | New operator grant required; the original grant cannot be reused; both reservations survive restart |
| Repeated recovery, direct gateway request, ordinary/tool resume | No additional provider dispatch or duplicated reservation; completed responses replay free |
| Insufficient cumulative budget | Replacement refused; earlier reservations and Paused state remain intact |
| Legacy Failed request after upgrade | Conservatively recovered once; original error/request preserved, no automatic spending |
| Supervisor reconnect with a real active tool | Durable command-start marker, live PID and worker heartbeat before crash; same container/start time, boot, task, attempt and fence after reconnect; one execution and one successful hashed result |
| Barrier absent, timed out, completed, or identity changed | Test fails without an arbitrary crash or barrier release; historical dispatch alone is insufficient |
| Combined recovery acceptance | One injected model loss must pause before the owner-authorized identity-bound replacement; then a real active tool survives supervisor reconnect in the same run. `agent_tool_barrier_survives_supervisor_reconnect` and the read-only model checkpoint verifier cover this with a scripted provider. An absent injected-retry grant refuses before inference; an additional uncertain call fails acceptance |
| Coding fails after successful in-flight tool recovery | `agent_tool_barrier_exports_receipt_when_coding_fails` deterministically exhausts the turn budget after the barrier completes. The actual gate finalizer must still export the hashed worker receipt/artifacts and one completed result, make no model calls, and exit nonzero with Failed state. The Completed control still passes. Historical paid run 38670100067 lacks this final receipt; it remains failed and cannot be retroactively repaired |
| Model chooses control-plane directory instead of source | `agent_workspace_grounding_corrects_wrong_directory` replays `cd /orb && bun test ./test/clamp.test.ts`, then uses explicit task/tool root context to run in `/workspace/project`, fix clamp and pass fresh-sandbox verification. Without that context it repeats the wrong command and exhausts its turn cap. Scripted contract coverage, not a claim about future real-model behavior |
| Acceptance source absent, wrong revision, unreadable, modified or symlinked outside checkout | The same regression exercises the gate's read-only `workspace-check.py`: require physical `/workspace/project`, matching registered/live/prepared revision and expected source hashes before inference; fail without repair. Barrier preparation must leave the source clean and expose only its helper command name to the model |
| SHA-only Actions checkout has no registered branch | `acceptance_source_pins_registered_branch_from_detached_checkout` reproduces `Remote branch main not found in upstream origin` using a detached shallow fetch. The gate's source preparer creates the registered main/non-main branch only in its disposable bare copy at the exact pin; fresh clones contain the pinned bytes. Newer branch tips cannot override the pin, source refs stay unchanged, and mismatched/symbolic pins fail before preparation. The existing Docker grounding test consumes this prepared source and runs fresh-sandbox verification. Task #7 run 38784622493 remains a pre-inference setup failure with $0 added model cost; independent CI for this repair is pending publication |
| Bun receives a model error or HTTP 502 | One request then exit; published-code negative control retries instead |
| Fixture #1 history | Behavior verified, crash-recovery acceptance failed, automatic paid retry violation; human review pending. $0.024906 completed-response cost + $0.031755 upper reservation = $0.056661 conservative total; lost-call actual charge unknown |
| Engine crash test terminates its runner | Locally reproduced: procps-ng 4.0.2 parses `kill -9 -<pid>` as `kill(-1, SIGKILL)`, not the intended process group. A no-op signal interceptor proves the bad target without sending signals; cgroup `oom_kill=0`. The test now verifies driver ownership/session, uses `procs::kill_group`, and asserts the exact driver died. The repaired real-engine test passes. This does not establish the cause of the earlier GitHub runner loss, whose logs are unavailable |

The first repair passed independent GitHub CI on `f94af65` (77 Rust + 8 Bun, 5 ignored).
The new combined harness and paid recovery acceptance require their own validation; do
not treat the earlier green CI or historical paid fixture as that result.
Pilot and external-engine paid recovery are outside this first-party repair and remain
unqualified for the campaign; host-network isolation and engine sandboxing are still blockers.

## Contractor skills and review (`tests/agent.rs`, skills units, worker units)

| Scenario | Outcome |
|---|---|
| Task index would preload every playbook body | Metadata only; load_skill reads the selected playbook; exercised through the real contractor |
| Project/user SKILL.md with folded/quoted YAML and relative feature-map resources | Parsed and loaded; project takes precedence; malformed frontmatter fails creation |
| Resource traversal, absolute path, or escaping symlink | Refused; no outside content returned (worker units) |
| Admitted skill metadata/resource bytes change, or a resource is added | Real contractor refuses mutable/unknown content without returning replacement bytes; admission remains unchanged in host.db |
| Stale skill policy/built-in content, malformed manifest, duplicate names or bounded resource overflow | Admission/load fail closed (skills/worker units); legacy runs require new admission rather than silent upgrade |
| Skill description contains a Markdown fence and instruction-like text | Rendered as escaped JSON; duplicate raw contract index removed; this is **not prompt-injection immunity** |
| Deleted tests via shell or added Rust ignore via file tool | Warnings appear before next inference; final warnings reach scripted reviewer and hashed proof; existing independent checks still decide completion |
| Test-integrity binary/malformed/oversized diff or unsupported syntax | Scan incompleteness is explicit; multiline, alias/macro and semantic coverage changes remain heuristic gaps, not guaranteed detections |
| Settled pause, restart, unchanged source, then resume | `workspace_freshness=unchanged`; no stale-observation message; cumulative ceilings/deadline unchanged (real CLI/Docker, scripted model) |
| Source edit/deletion, untracked file, branch/index or changed symlink target while paused | Identity differs; drift after restart produces `changed` and durable reinspection guidance before more inference; ignored cache output is a negative control |
| Interrupted tool, no safe/legacy checkpoint, unavailable/oversized workspace | `unknown`, never fresh; ambiguous effects still need operator resolution. Interrupted-tool path covered in Docker; FIFO/oversized identity probes refuse; unavailable-container and racing filesystem variants **not separately integration-qualified** |
| User skill declares failing project checks | Ignored as a declaration; only project skills can add authoritative checks |
| Operator command passes but declared project check fails | Composed command fails (unit); real declared checks also exercised in the independent sandbox |
| A tautology compares two imported function calls | Ordinary tests green, undefined mutation survives; contractor fails completion |
| One strong test shares a file with a vacuous test | Weak test identified individually from mutant JUnit outcomes |
| Baseline test fails or mutation times out/does not report | Inconclusive and audit fails; baseline failure covered by units, timeout path **not separately tested** |
| Reviewer equals writer, including provider prefix/transport suffix variant | Refused before run publication; no same-model fallback |
| Cross-model reviewer returns blocking finding | Writer receives evidence, repairs, and is reviewed again; only the clean verdict completes |
| Malformed review JSON or missing evidence | Verdict rejected (units) |
| Reviewer response has unknown usage; agentd restarts | Run stays Paused; ordinary resume and wrong-turn retry refused; one explicitly authorized replacement uses the original request hash, retains lost reservation, and completes with review in the atomic receipt (contractor integration) |
| Investigation baseline intentionally fails | Audit recorded but not a change/fix completion gate; independent reproduction/report checks remain authoritative (existing investigation/fix and Pilot journeys) |
| Review unconfigured | Explicit review_skipped event; no fabricated model approval |
| Actual model quality, alternate test runners/languages, dynamic imports | **Unverified/unsupported**; scripted provider tests establish orchestration, not real model capability or universal mutation coverage |

## Workbench (`tests/platform.rs`, no Docker/inference unless noted)

| Scenario | Outcome |
|---|---|
| Missing host or non-loopback bind in manual workbench mode | Refused without creating a host; `app` explicitly initializes a missing host but still rejects public binds |
| Control flag absent | POST refused; read-only inspection never mutates runs |
| Setup inspection before/after an orb or daemon heartbeat is recorded | Config exposes current orb choices, nullable heartbeat and host observation time, not credentials; read-only schema and command ledger remain unchanged |
| Empty host, read-only setup, or absent/stale/future heartbeat | Guided host setup, no task action without an orb/control access; heartbeat warnings never claim provider readiness (**Chromium browser check**, no provider calls) |
| Orb added or selected orb removed while drafting | Choices refresh without reconnect; additions retain selection, removal clears it and disables Start without losing the draft; Setup round-trip retains the draft (**Chromium browser check**) |
| Task spending unconfirmed or pending command restored into empty setup | Start remains disabled until orb selection and confirmation; pending delivery stays visible and blocks new tasks without automatic replay (**Chromium browser check**, fixture journals remained empty) |
| New-home app connection, invalid/used launch code, foreign/missing Origin | Private single-use launch exchange succeeds once; invalid/replayed/cross-origin exchanges refused; restart rotates token, keeps saved setup |
| Provider setup auth/redirect errors or unavailable/unpriced model | Local metadata fixture: key validation before public model list; redirects refused; upstream secrets never echoed; invalid models/rates not saved; no inference calls |
| Provider save while active/paused/approval/verifying work exists | Refused without changing keys or metadata; admission rechecked under immediate write transaction after metadata lookup (concurrent lookup/admission race not separately injected) |
| Setup key persistence | Key saved privately to host store; config and command ledger contain no key; provider/rates survive app restart; no browser persistence of provider requests |
| Browser-created workspace, saved provider, automatic agentd and verified task | Full Docker acceptance creates a new host/workspace through real JavaScript setup APIs, starts agentd only on confirmed spending, returns same job/run on repeated IDs; survives both supervisor kills and passes fresh verification (`tests/agent.rs`, scripted provider only) |
| Interrupted workspace creation or failed provisioning | Startup marks queued/running setup Interrupted; explicit retry only; failed provisioning files preserved and new-name recovery offered; real crash mid-provision **not separately fault-tested** |
| Provider billing readiness or live-provider setup-to-task journey | **Not established by metadata validation or scripted fixtures**; no new paid qualification claim |
| Command missing exact Origin, bearer, known fields, or bounded JSON body | Refused before execution |
| Same request ID/body arrives twice | Saved result returned; exactly one queued instruction |
| Same request ID with a different body | Conflict; no second action |
| SIGKILL after instruction commits, before HTTP result is saved | Restart returns unknown outcome; instruction remains queued exactly once, never replayed |
| Start/continue without spending confirmation, blank follow-up, or continuation into occupied orb | Refused; budget never raised |
| Approval belongs to another run or has a stale payload hash | Refused; exact scoped denial succeeds |
| Resume, pause and stop commands | Existing contractor state/intent updated, not a parallel execution system |
| API starts the same task twice, then supervisor crashes during real tool work | Same run returned; original Docker/scripted-model recovery, tool, verification and evidence assertions still pass (`tests/agent.rs`, full suite) |
| Interleaved runs, page boundary and empty page | Exclusive per-run cursor; correct ordered payloads, exact lookahead, cursor retained on empty page |
| Server killed, journal advances, client reconnects | New token required; next event delivered without replay of earlier events; real JavaScript client also checked |
| Missing/wrong token, query-string token, foreign Origin, cross-site request, duplicate Host | Refused; no run data returned |
| Read-only POST, invalid cursor/limit, duplicate query parameter or encoded traversal | Refused; no model dispatch, retry or run state change |
| Oversized command body through TCP or the JavaScript client | A 66,000-byte body receives HTTP 413 without executing a command. Before the graceful-close fix, the TCP regression failed with `ConnectionReset`; earlier JavaScript probes reset 2/20 times. The existing command-delivery test now includes ten TCP uploads. Rejection drains are bounded to 100ms/1 MiB, not an unbounded-body guarantee |
| Lost reviewer replaced successfully | Historical reservation stays separate; superseded attempt no longer presented as unresolved |
| Completed run lacks receipt | Missing evidence, never inferred success |
| Diff, evidence log or manifest modified | Integrity failure anchored to host.db digest; untrusted diff text withheld |
| Diff symlink or manifest path escapes its directory | Refused even with a matching recorded hash |
| Sidebar hidden, filter has no matches, keyboard changes evidence tab | Main view remains usable; selected detail retained; tab focus, selection and panel agree (**Chromium browser check**, not cross-browser coverage) |
| Narrow window or long activity history | No horizontal page overflow; independent history scroll leaves the header's Run menu accessible (**Chromium browser check**) |
| Long draft, cleared draft, or narrow composer | Input grows to 144px, then scrolls; clearing shrinks it. Caret/scroll survive polling; the footer has only one button and does not overlap at 320px. Blank Send and unconfirmed Continue stay disabled (**Chromium browser check**) |
| Run menu opened, view selected, Escape pressed, or outside clicked | Menu closes after selection or dismissal; arrow keys keep it open while selecting views. Read-only access retains evidence views but hides run actions (**Chromium browser check**) |
| Tool result arrives while chat is open | Recent tool status and recorded output update without switching views; failed and uncertain outcomes never become Done. Open rows and keyboard focus survive polling (**Chromium browser check**) |
| Oversized artifacts, resource-exhaustion traffic, filesystem race | Bounded readers/worker queue implemented; **not separately stress/race tested** |
| Live-provider reliability or comparative performance | **Unverified**; this inspection surface does not close those release gates |

## Persistent goals (`tests/platform.rs`, `tests/agent.rs`)

Report transfer for the Recodeing bridge has focused unit coverage for transcript
digest mismatch, changed final messages, missing data, private-key markers,
redaction, size bounds and opt-in validation. The existing scripted Docker goal
test also asserts that an opted-in research report reaches the builder as untrusted
data. That Docker regression and a live-provider run have not yet been rerun for
this change; do not treat the unit checks as end-to-end qualification.

| Scenario | Outcome |
|---|---|
| Oversubscribed budget, cyclic/duplicate dependencies, duplicate orb, empty proof, unknown role/engine or same-model reviewer | Plan refused before dispatch |
| Identical goal ID/plan repeated; changed plan or existing run lineage reused | Same plan replays; conflicting identity refused; creation makes no model call |
| Reopen stored paused goal | Scheduling state retained in SQLite |
| Two isolated agents, research then build | Research edit refused, workspace unchanged; builder gets verified result hashes, makes patch; both pass independent checks; asymmetric clamp criterion fails on unchanged base |
| Two builders with `max_parallel:2`, then an opt-in integrating builder | Provider requests overlap; source workspaces remain isolated; complete combined result passes fresh proof and serves HTTP 200 with body `33`; wrong portal token gets 401 (`parallel_goal_integrates_verified_patches_recovers_and_serves`, scripted provider) |
| `goal.dependencies_after_apply` SIGKILL | Applied files remain staged but child publication rolls back; restart recognizes the exact expected tree, delivers each dependency once and does not replay parent inference |
| Independently verified dependencies add different contents at the same path | Validation caught concatenated Git patches silently choosing the last addition; sequential temporary-index checks now block before touching the target or making an integrator model request |
| Invalid parallel limit or integration on a read-only/dependency-free step | Plan refused before dispatch; omitted parallel limit retains sequential behavior |
| Workbench goal reads/controls | Authenticated read-only list/detail; child state and evidence validity; confirmed start, scheduling pause and cancellation use the same idempotency ledger; replaying an earlier start does not resume a subsequently paused goal |
| `goal.after_admission` SIGKILL | Child and step remain bound; restart finds the same run, no duplicate provider request |
| `goal.before_completion` SIGKILL | Completion transaction rolls back; restart rechecks evidence without rerunning completed work |
| `goal.after_completion` SIGKILL | Completed persists; restart admits no extra child |
| Scheduling paused while admitted child runs | Existing child completes; dependent is not admitted until explicit goal restart |
| Completed child's receipt removed before goal completion | Goal Blocked, no automatic replay; restore valid receipt and explicitly restart to complete |
| Receipt changed after goal completion | Historical state retained; current evidence validity becomes false |
| Child paused, then goal restarted | Goal blocks again; child remains Paused; explicit goal cancellation cancels paused child |
| Deadline expired before admission | Goal Failed, no child/provider dispatch |
| Goal-owned child continued or undeclared child started under managed root | Refused; immutable allocations/plan cannot be expanded through ordinary run commands |
| Result transfer includes large nested logs | Validation initially exhausted the token budget; compact outcomes/hashes now pass the same journey without increasing the ceiling |
| Standalone goal acceptance driver: missing live approval or reuse of an admitted home | Refused with zero new inference; unique evidence paths retain prior attempts |
| Standalone driver: admission crash and paused researcher→builder handoff | Same CLI/two real Docker orbs, observed zero-call admission crash, SIGKILL after completed research before builder admission; original research journal unchanged, exactly one checked dependency message, both proofs valid; **scripted provider only** |
| Standalone driver: exact-head live CI, real provider, controller loss, credential scan under hostile output | Live approval/CI/binary guards implemented; **not live-executed or separately fault-tested**; no qualification claim or new paid grant |
| Local bounded real-model goal validation (2026-10-27) | OpenRouter Haiku 4.5/GPT-4.1-mini and Groq GPT-OSS 120B/20B were exercised. OpenRouter HTTP 402 and Groq TPM HTTP 429 paused model work and blocked scheduling; GPT-4.1-mini's missing-path tool calls and empty change failed independent proof. **No completed live goal or live integration/crash-recovery qualification**; these failures are not passing acceptance |
| Anthropic follow-up: real parallel builders and integration crash | Two Haiku 4.5 builders passed independent proof; real model calls overlapped. `goal.dependencies_after_apply` SIGKILL rolled back integrator publication; recovery published one integration event and left all 13 parent model-call rows unchanged. Local development evidence, not release qualification |
| Anthropic follow-up: fixed cumulative token limit | First attempt failed at the builder; concise instructions let both builders finish in the next attempt, but the integrator failed at 56,261 tokens against the unchanged 50,000-token limit, before service registration or independent verification. **Those attempts did not pass full goal/combined HTTP acceptance**; dollar allocation was not exhausted |
| Explicit cumulative-token allocation with unchanged dollar caps | Positive immutable per-step `max_tokens`; omitted/legacy plans retain 50,000. Fast API tests reject zero/negative values and plan mutation; Docker regression completes past 50,000, strict $0.02 spend gate still refuses unaffordable calls. Same real Haiku scenario with explicit 1,000,000-token allowances completed all three fresh proofs and computed HTTP score=8 (wrong token 401); 18 parent call rows unchanged after integration SIGKILL, one integration event, $0.387876 token-priced estimate within the unchanged $1.50. **Local development evidence, not release qualification or context-compaction coverage** |
| Diff above 64 KiB, concurrent controls, active-child deadline/cancel race, disk exhaustion, physical host loss | Refusal/transaction logic implemented where applicable; **not separately fault-tested**; no replicated-state or RAM-recovery claim |
| Dirty/partially applied target, mismatched source commit, oversized combined patch, integration interrupted between individual file writes | Refusal logic implemented; **not separately fault-tested**; partial effects require reconciliation, never an automatic reset |
| Live provider, automatic plan generation, second physical machine, external engines or schedules | **Not qualified by this slice**; no competitive benchmark or autonomous-planning claim |

## Concurrent child cleanup (`tests/hooks_services.rs`, `tests/agent.rs`)

Session termination leaves child exit statuses to their owners. Agent loops have
dedicated waiters; agentd does not reap arbitrary children while Docker commands
are running on its verification and request threads.

| Scenario | Outcome |
|---|---|
| Session terminated while an unrelated child has exited with code 37 | Regression fails with ECHILD before the fix; afterward both child owners can collect their statuses and no session member survives |
| Concurrent contractor verification and persistent-goal recovery | Covered by the full Docker suite; the initial release-candidate run exposed ECHILD and a paused container; retain the run logs when qualifying a candidate |

## Known gaps (not covered)

- Docker daemon restart while a task runs. Expected to follow the worker-crash path (container
  stops, task Paused), but not tested.
- Disk full and SQLite I/O errors.
- A hook or service that calls `setsid` itself escapes session cleanup.
- Multiple concurrent in-flight tasks. The supervisor dispatches one at a time.
- Runners: no test on real macOS (no Mac was available); `sandbox-exec` and `xcodebuild` are
  untested; there are no host crash points inside runnerd itself.
- Platform: a host crash during `docker commit`, a portal connection storm, a Docker daemon
  restart with suspended orbs, and disk exhaustion from snapshots.
