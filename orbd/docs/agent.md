# Coding agent reference

For the operator walkthrough, start with [Coding workflow](coding-workflow.md). This page
describes the first-party agent's authority, tools, recovery and verification. Model-driven
commands execute inside managed orbs; the first-party reasoning loop runs on the host.
There is no agent framework or additional control plane.

| Layer | What it does |
|---|---|
| **Bun/TypeScript** `agent/loop.ts` (on the host, no credentials) | The reasoning loop. It loads the task, conversation and tool schemas, calls the model through the gateway, validates calls, requests execution through the supervisor, feeds back results and continues until the model stops calling tools. Task playbooks load on demand. |
| **Rust** `orbd host agentd` (`src/coder.rs` and `src/coder/`) | The authority. It holds provider credentials, journals model requests/responses, tool intent, results, usage and cost, enforces policy/budgets, gates effects and independently verifies completion. Uncertain effects pause for reconciliation rather than a universal exactly-once promise. |
| **Docker orb** | Tools run in the orb sandbox as fenced orb tasks on the existing worker (`worker/agent_tools.ts`). |
| **SQLite** `~/.orbd/host.db` | Runs, messages (the session), model calls, tool calls, approvals, effects, verifications, events. The sandbox cannot write it. |

```diagram
┌──────────────── host ─────────────────────────────────────────────────────────────┐
│ bun agent-loop.ts ──unix socket──▶ orbd host agentd (Rust)                         │
│   prompt, schemas, parse,            ├─ /v1/model → journal → budget → OpenRouter  │
│   validate, iterate                  ├─ /v1/tool  → intent → policy/approval →     │
│                                      │              orb task (fenced) → result     │
│                                      ├─ /v1/finish → independent verification      │
│                                      └─ host.db (runs, messages, model_calls,      │
│                                         agent_tool_calls, approvals, effects,      │
│                                         verifications, events)                    │
│   effect broker: git push / connectors (credentials stay on the host)             │
└──────────────────────────────────────┬────────────────────────────────────────────┘
                                        │ orb tasks (client_key, fence tokens)
┌──────────── orb container ────────────▼────────────────────────────────────────────┐
│ orbd up → worker → job.ts → agent_tools.ts: list_files · read_file · edit_file ·     │
│ execute_command, confined to /workspace/project                                     │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

## Use it

```bash
# Install the key privately via stdin; see coding-workflow.md for hidden-input handling.
# In a separate host shell, with the same ORBD_HOME and PATH:
orbd host agentd
# Original shell; substitute a real trusted repo and supported model:
orbd host create calc --repo https://github.com/owner/repo --ref main
orbd host agent start calc --model <openrouter-model-id> \
    --goal "Add clamp(value,min,max) to src/math.ts with tests; make bun test pass" \
    --verify "bun test" --protect test/math.test.ts --require src/,test/ \
    --max-turns 30 --max-usd 0.50 --deadline-secs 1800
orbd host agent watch <run> --follow        # model messages, tool calls, diffs, test results
orbd host agent approvals                   # pending pushes / payments / destructive commands
orbd host agent approve <apr-id>   |   orbd host agent deny <apr-id> --reason "…"
orbd host agent pause|resume|cancel <run>  # resume --resolve <call>=retry|fail|applied
orbd host agent retry-model <run> --turn <turn> --attempt <lost-attempt> --reason 'Authorize one replacement'
orbd host agent continue <run> "also handle NaN"   # persistent session
orbd host agent receipt <run>              # evidence receipt (JSON)
```

`ORBD_MODEL_BASE_URL` points the gateway at any OpenAI-compatible endpoint. The default is
`https://openrouter.ai/api/v1`. The tests point it at a scripted server.
Requests omit OpenRouter's deprecated `usage.include` extension, which strict
compatible endpoints reject. Usage still comes from the response; missing USD
cost requires configured token prices, not an assumption that inference is free.

### Anthropic API acceptance

`ORBD_MODEL_PROVIDER=anthropic` keeps ImOrb's first-party loop and uses Anthropic's
[OpenAI-compatible API](https://platform.claude.com/docs/en/cli-sdks-libraries/libraries/openai-sdk)
at `https://api.anthropic.com/v1`. It reads only `ANTHROPIC_API_KEY` from the host environment
or host credential store. OpenRouter remains the default provider for existing users.
For a key not scoped to one workspace, set `ANTHROPIC_WORKSPACE_ID` to the intended
workspace ID. Free preflight and the Anthropic gateway both send `anthropic-workspace-id`;
OpenRouter requests never receive this header. Omit it for a workspace-scoped key.
This evaluation API supports function tools but not prompt caching; it is not a claim of
production readiness for all Anthropic features. Claude Code and subscription OAuth are not
used by this acceptance path.

The GitHub acceptance workflow uses repository secret `ANTHROPIC_API_KEY` and pins
`claude-haiku-4-5-20251001`. Its [standard prices](https://platform.claude.com/docs/en/about-claude/pricing)
are $1/M input and $5/M output tokens, configured through `ORBD_PRICE_IN_PER_MTOK` and
`ORBD_PRICE_OUT_PER_MTOK`. Calls without both prices are refused. Anthropic reports tokens,
not USD cost; evidence labels calculated costs separately from provider-reported dollars.
Reservations also allow 1024 tokens for the tool-system overhead (up to 588 on Haiku 4.5).

Free preflight checks model access and submits a tool schema to the token-count endpoint;
it does not generate output or confirm account balance. Fixture and self-development each
retain the separate $0.50 ceiling, 15 turns, 30 tool calls, and 15-minute deadline. No paid
run starts before the secret is confirmed and independent CI passes. Bounded real Anthropic
fixture/self-development results and preserved failures are recorded in
[independence.md](independence.md#verification-log); they do not qualify every task or model.
Scripted tests additionally check credential selection, accounting, independent verification
and refusal of unpriced/underfunded calls. Recheck current provider prices before new work.

Task playbooks, project/user Agent Skills, generated verification declarations,
undefined-returning test audits, and opt-in different-model review are described
in [Contractor task procedures and verification](contractor-skills.md).
Set `ORBD_REVIEW_MODEL` on the start command to enable the review completion gate.

## Tools

These follow the [How to Build an Agent](https://ampcode.com/notes/how-to-build-an-agent)
tools, hardened.

| Tool | Behavior |
|---|---|
| `load_skill(name, resource?)` | Loads a bundled task procedure or scoped project/user Agent Skill. Optional resources are relative to the skill directory; discovery never executes scripts or MCP configuration. |
| `list_files(path?)` | JSON array; directories end in `/`; `.git` and `node_modules` are not descended into; capped at 2000 entries; symlinks that leave the workspace are marked. |
| `read_file(path)` | Contents up to 256 KiB, with the file's sha256. |
| `edit_file(path, old_str, new_str)` | `old_str` must match **exactly once**: zero matches gives "not found", more than one gives "matches N times". An empty `old_str` only creates a missing file. Writes are atomic (temp file plus rename). An intent record with pre- and post-edit sha256 is written to staging **first**. |
| `execute_command(command, timeout_secs?)` | `bash -c` in the repo root, in its own process group. Wall-clock timeout (capped by the run), `ulimit -t` (CPU) and `-f` (1 GiB files), container cgroup limits, scrubbed environment, stdout and stderr capped at 32 KiB each. |

Every path is resolved inside `/workspace/project`. Absolute paths, `..` escapes, NUL bytes,
symlinks leading outside, writes through symlinks, and writes under `.git` are all rejected
(`worker/agent_tools.test.ts`).

## Durability and the journal

- **Model calls.** A `model_calls` row is written as `Sent` before the request leaves, and
  becomes `Completed` with the response, usage and cost.
  - A turn that already has a completed response is replayed from the journal, never re-asked.
  - A `Sent` row found after a supervisor crash becomes `Lost` and is counted in
    `lost_model_calls`; the run **pauses**, with its reservation retained and actual cost
    unknown. HTTP errors and missing/invalid response usage also pause; the Bun loop never
    automatically retries a model error. Legacy `Failed` calls are recovered conservatively.
  - Only `retry-model` authorizes one successor to the exact latest lost attempt. It requires
    a reason and enough remaining cumulative budget, binds the original request hash, and
    allocates a new attempt identity. Repeated recovery cannot reuse an old grant. Queued
    steering waits until the authorized turn completes. `resume`, tool `--resolve`, and
    `continue` cannot authorize uncertain model spending or clear historical reservations.
  - The gateway rejects a request whose history does not match the journal. Tool-call ids
    are normalized.
- **Tool calls.** The intent is recorded first, keyed by `(run, call_id)`. Only calls present
  in the latest journaled assistant turn are accepted, and arguments come from the journal,
  not from the loop.
  - Dispatch uses a deterministic `client_key` (`agent:<run>:<call>:<attempt>`), so "submit,
    crash, submit again" yields the same orb task.
  - Results are read from the orb task's fenced receipt artifact. Their sha256 is checked
    against the receipt and recorded with the fence token.
- **The loop holds no state.** After any restart (loop, agentd, or the in-orb supervisor) it
  reloads the conversation. Completed tool calls return their recorded result. In-flight ones
  re-attach to the same orb task.
- **Interrupted calls.** When the sandbox loses a call (worker killed), the outcome is decided
  by effect class:
  - `read`: retried.
  - `edit_file`: the intent is checked against the file's hash. The post-edit hash means it
    was applied and is completed; the pre-edit hash means it was not and is retried; anything
    else is **ambiguous**.
  - Commands: only test and read-only commands are retried. Anything else is **ambiguous**.
  - An ambiguous outcome sets the run to **Paused**, and no model turn runs until an operator
    resolves it with `resume --resolve <call>=retry|fail|applied`.
- **Supervisor lease.** agentd holds an `flock` plus an epoch in `agent_lease`, and every
  write checks the epoch. Every run, event and orb-task payload carries the `root_goal_id`.

## Budgets and limits

The gateway enforces these before each model call. A run that hits one is **Failed** with the
budget named:

- `--max-turns`
- `--max-tokens` (also caps `max_tokens` per call)
- `--max-usd` (from OpenRouter's `usage.cost`)
- `--deadline-secs` (also checked every 500 ms)

The tool-call path enforces `--max-tool-calls`. `pause`, `resume` and `cancel` are explicit
operator flags, and they stop the loop process.

Before another writer-model request, the Rust gateway also pauses **nonproductive
failure cycles**: three consecutive identical failures, or three alternating pairs
of failures (A B A B A B). Equality uses tool name, parsed JSON arguments, full
recorded output and exit code; per-call timing and task identities are ignored.
Nonzero command exits count even when tool transport succeeded. Successful reads
and polling are not failures; a successful tool breaks the failure window, and
changed arguments or output do not constitute an identical cycle. This is a narrow
guard, not a general proof of progress: changing timestamps or successful-but-useless
actions can evade it and remain bounded by the existing budgets.

The gateway derives at most six results from SQLite, after the latest explicit
resume/continuation. The pause is durable and occurs before reserving or dispatching
another model request; it neither replays tools nor changes cumulative charges,
ceilings or deadlines. Inspect the results and steer a different approach before
resuming. Cross-model verification requests are not classified as writer loops.

### Resume freshness

Settled operator/loop-guard pauses journal a bounded `workspace_checkpoint` in
host.db. It binds HEAD/branch, Git index/status, tracked and nonignored untracked source bytes,
file modes, deletions and symlink targets. Explicit resume compares a fresh
observation outside the write transaction, then revalidates the journal before
recording `workspace_freshness`: `unchanged`, `changed`, or `unknown`.
Changed/unknown observations queue host guidance to reinspect relevant files
before trusting old output; delivery waits until all pending tool results are in
history. No tool replay, spending authorization or budget extension is implied.
Interrupted tools still require explicit resolution; uncertain model calls still
require the separate hash-bound retry authorization.

This is source-observation freshness, not process checkpointing or an atomic
filesystem/security attestation. Ignored build/cache files are excluded. The scan
is limited to 20,000 files, 256 MiB, a 4 MiB manifest and 15 seconds. Unavailable
containers, limits, unsupported entries, legacy pauses or unsettled execution
produce `unknown`, never an assertion of freshness. Concurrent external filesystem
mutation is not frozen; detected races are inconclusive, not safe replay evidence.

Workspace ownership is checked again inside the run-publication `BEGIN IMMEDIATE`
transaction, before dependency integration or new grants. Concurrent starts cannot
both acquire one working tree; a paused run retains ownership. Separate orbs remain
independently admissible. This governs ImOrb agent runs, not arbitrary manual edits.

## Approvals and irreversible effects

| Request (via `execute_command`) | Handling |
|---|---|
| `git push origin <src>:<branch>` | The sandbox bundles the commit; a human approves the exact commit, branch and remote; the **host** pushes with host credentials. The remote is fixed per run (`--push-remote`) and the branch must start with `--push-prefix`. Pushes with flags or inside compound commands are rejected. |
| `orb-effect <kind> '<json>'` (deploy, payment, …) | The connector is configured on the host in `~/.orbd/connectors.toml` (`command`, optional `status`). It is approved, then run once with `ORBD_IDEMPOTENCY_KEY`. |
| Destructive commands (`rm -r`, `git reset --hard`, `git clean -f`, `DROP TABLE`, …) | Approved, then run in the sandbox. Under `--permissions autonomous` they run without approval. |
| Commands that destroy the whole project, the home folder or the system (`rm -rf *` in the project, `rm -rf ~`, `mkfs`, a fork bomb, …) | Refused under every permission. |

Which commands are destructive is decided by the coding agent's own guard (`crates/recode-gate`) and by a
list of patterns in `orbd/src/coder_rules.rs`, whichever is stricter. `orbd/tests/shared_rules.rs` holds orbd
to the agent's test cases and names each one that it answers differently. Limits: the guard reads the command
and nothing that a script does once it runs; publishing with a tool other than `git push` (`npm publish`,
`gh pr create`) and a change to a file such as `.env` in the orb's copy of the project need no approval.

An effect is recorded as `Executing` before it runs.
- If the supervisor dies after the effect but before recording it, recovery **reconciles**
  instead of repeating it: `git ls-remote` for pushes, the connector's `status` command for
  others.
- A push that breaks off is looked up in the same way: it counts as done when the branch is at the approved
  commit, whatever `git push` said.
- With no way to reconcile, or when a push was stopped on its way and has not arrived, the effect is
  ambiguous and the run is Paused. `--resolve <call>=retry` does it again under the approval that it has.

The test crashes agentd at `effect.after_execute` for both a push and a payment. The remote
received one push and the connector was invoked once.

## Verification (completion is never the agent's word)

When the model stops calling tools, the run enters `Verifying`:

1. The project's tests run **inside the orb**, with exit code and bounded log recorded.
2. The **diff and modified files** relative to the base commit are exported, with the diff's
   sha256 recorded.
3. **Independent re-run.** A fresh container is created from the orb's prepared snapshot,
   using the same default-deny network and capability profile. Its separate, short-lived
   proxy credential permits only the parent run's grants. It checks out the base commit,
   applies the diff, restores protected paths (`--protect`), and runs the verify command.
4. **Criteria:**
   - the tests pass in both places;
   - supported tests do not survive undefined-returning imported-function mutation (unsupported cases are listed, not proven);
   - when configured, the different-model interrogate review has no blocking findings;
   - the diff is non-empty;
   - protected files are unchanged;
   - every `--require` path is touched.

If verification fails, the findings are sent to the model as a new message and the loop
continues, up to `--max-verifications`. If it passes, the **evidence receipt** is
written to `~/.orbd/agent/<run>/receipt.json` before **Completed**, its path and sha256
become visible in one SQLite commit. A crash before that commit leaves the run
Verifying; recovery can repeat verification, but does not ask the model again.
Receipt repair for older Completed runs is serialized and idempotent. The receipt
includes usage, every model call (request hash), every tool call (orb
task, fence token, result hash), approvals, effects, verification criteria, the diff hash and
path, the transcript hash, and the worker identity.

## Events

These are streamed through `agent_events` and `orbd host agent watch --follow`:

- Run lifecycle: `run_started`, `run_paused`, `run_resumed`, `run_failed`, `run_cancelled`,
  `run_completed`.
- Provenance/freshness: `skills_admitted`, `workspace_checkpoint`, `workspace_freshness`.
- Model: `model_request`, `model_response`, `model_error`, `model_call_lost`, `model_retry_authorized`.
- Tools: `tool_call`, `tool_dispatched`, `tool_result`, `tool_retry`, `tool_ambiguous`,
  `diff`, `test_result`.
- Approvals and effects: `approval_requested`, `approval_decided`, `effect_started`,
  `effect_executed`.
- Verification: `final_message`, `verification_started`, `test_vacuity_audit`,
  `test_integrity`, `cross_model_review`, `review_skipped`, `verification`.
- Supervision: `supervisor_attached`, `operator_resolved`.

Events are at message granularity, not token-by-token streaming.

## Evidence (tests/agent.rs)

| Test | What it proves |
|---|---|
| `agent_acceptance_survives_supervisor_kill` | The orb is created from a git URL. The agent lists, reads, makes a non-unique edit (rejected) and retries it, writes tests, sees `bun test` fail, fixes the bug, and re-runs. While `sleep 6 && bun test` runs, **both agentd and the in-orb supervisor are SIGKILLed** and agentd is restarted. Result: Completed. Each of the 9 tool calls ran once in the sandbox. The provider was asked each of the 10 turns exactly once. Tokens and cost equal the provider's numbers. 20 messages survived. Same worker identity. Independent verification passed in the snapshot sandbox. Diff and receipt are produced. |
| `agent_effects_need_approval_and_happen_exactly_once` | An approved push and an approved payment each survive a crash at `effect.after_execute` with exactly one execution. A push to `main` is denied by policy, a chained push is rejected, and `rm -rf` is denied by a human. |
| `agent_budgets_permissions_and_fail_closed` | Turn, tool-call and spend budgets each fail the run (no provider call beyond the limit). In a read-only run the edit is denied, the false "All done" is rejected twice by verification, and the run fails. A worker killed mid-command gives Paused (ambiguous) and no model turns until resolved. Cancel and the deadline stop the loop. |
| `agent_concurrent_starts_have_one_workspace_owner` | Two real CLI clients are held after the early owner check; exactly one is admitted, the loser names its owner, no provider is called, and a different workspace still admits. The unchanged binary admits both. |
| `agent_repeated_failures_pause_without_resetting_budgets` | Identical failures pause after three requests and survive restart; unchanged resume preserves freshness, source/deletion/untracked/symlink drift changes identity, ignored cache does not, and changed observations reach the model before more work. Costs, ceilings and deadline are retained. |
| `agent_integrity_warnings_and_immutable_skill_admission` | Edit skips and shell deletions warn before inference and reach review/hashed proof; changed skill metadata/resources and new resources are refused without returning their content. |
| `agent_progress_and_alternating_failure_cycles` | Successful polling, changed arguments, changed failure output and an intervening successful read are not paused. Alternating missing-file errors pause after six requests, before a seventh. |
| `orb_from_github_repository` | A real `https://github.com/octocat/Hello-World` orb, with `origin` set to the GitHub URL. |
| `typescript_unit_tests` | Sandbox path and symlink rules, edit uniqueness, command bounds, loop schema validation. |
| `agent_credentials_stay_on_host` | The provider key lives in the host credential store and is refused by the orb secret store. It is absent from the sandbox's environment and files (`grep -r /`), the orb's runtime secrets and the loop process. Only the host gateway sends it, and never to a non-OpenRouter base URL without opt-in. |
| `agent_interrupted_model_requests_are_charged_conservatively` | Real Rust/Bun processes with scripted HTTP and an isolated Docker Orb: crash before dispatch, while outstanding, after response before commit, and missing usage. Pauses across repeated restarts, refuses ordinary/tool resume and direct gateway retries, retains unknown costs/reservations, rejects insufficient budget and stale identities; only explicit authorization permits a hash-bound replacement; completed replay makes no provider call. Returned commands wait for approval, never granted. |
| `agent_completion_publishes_receipt_atomically` | SIGKILL before/after writing the receipt cannot expose Completed without its evidence. Recovery publishes a matching hash once without another model call; a later restart preserves the receipt bytes. |
| `agent_tool_barrier_survives_supervisor_reconnect` | A bounded worker command fsyncs its start marker and waits at a barrier. The controller checks its live PID, worker heartbeat, task, attempt and fence before killing agentd. Reconnect preserves container/start time and worker identity. Release produces exactly one fenced receipt/result with verified artifact hashes. Missing/stale markers, changed identity and barrier timeout are negative controls. |
| `agent_sandbox_network_restricted_during_runs` | Default-deny before, during and after the run, while offline `bun test` passes. `--network full` and the external engine are refused. |
| `live_openrouter_coding_task` (ignored) | Spike 002B live validation: a real model, a host-only key, a lost real call, both supervisors killed mid-command, strict budgets, independent verification, and evidence in `target/live-evidence/<run>/`. **Not run against a real model: no key on this machine.** Its harness was rehearsed with `ORBD_LIVE_MODEL=rehearsal` (scripted provider), which proves the test code works, not that a real model does. |

## Spending, interruption and network (Spike 002B)

- **Strict ceiling.** Before each call the gateway computes an upper bound: every request byte
  counted as a prompt token (tokens ≤ bytes), plus `max_tokens` completion tokens, at the
  model's prices. Prices come from OpenRouter's public `/models` list, or from
  `ORBD_PRICE_{IN,OUT}_PER_MTOK`. The call's `max_tokens` is shrunk to fit the remaining
  budget, or the run fails with "could exceed the spend ceiling". So known-price runs cannot
  overspend. With unknown prices, the whole remaining budget is reserved per call.
- **Interrupted calls.** A first-party model call in flight when agentd dies is marked `Lost`
  and the run pauses. Its reservation remains in `lost_cost_upper_usd`; this is an upper
  bound, **not a confirmed charge**. `cost_usd` holds completed-response costs (reported USD
  or reported tokens at configured prices); uncertain calls retain NULL actual cost.
  A replacement needs `retry-model`, is counted in addition to all previous reservations,
  and never increases the run's limits. Tool-call resolution is a separate decision.
  This recovery policy covers first-party `agent` runs, not Pilot or the unsandboxed
  external engine; neither is qualified for paid cutover work.
- **Credentials.**
  - Provider keys go in `orbd host credential set` (`~/.orbd/credentials.env`, 0600), or in
    agentd's environment.
  - The orb secret store refuses them, because orb secrets are delivered into sandboxes. An
    earlier version of this doc wrongly said to use it.
  - The loop runs with a scrubbed environment.
- **Network.** Orbs always use the internal `orbd-isolated` bridge and verified host
  firewall boundary, including setup and idle periods. Host services, other Orbs and
  metadata are blocked. Start `host egress serve` and use `--allow-egress` on `host create`
  (setup only) or `host agent start` (run and verifier) for HTTPS dependencies. Unrestricted
  networking and external engines are unavailable; see [security-limitations.md](security-limitations.md).

## Live validation status

**Provider-specific evidence.** The dedicated OpenRouter live crash/recovery test remains
ignored/unverified. Separate real Anthropic fixture/self-development runs are recorded in
[independence.md](independence.md), including their failures and limits. To run the OpenRouter
test requires fresh explicit spending authorization, host-held credentials and disposable-host
prerequisites; it is not part of routine verification:

```bash
# After explicit authorization and private credential setup:
read -r -s -p 'OpenRouter API key for the isolated live test: ' OPENROUTER_API_KEY; printf '\n'
export OPENROUTER_API_KEY
ORBD_LIVE_MODEL=<openrouter-model-id> ORBD_LIVE_MAX_USD=0.50 \
  cargo test --test agent live_openrouter -- --ignored --nocapture
unset OPENROUTER_API_KEY
```

It fails (rather than passing quietly) in any of these cases:
- the model does not complete the task;
- no failing test run is observed;
- a tool runs twice;
- the provider cost is missing;
- spend exceeds the ceiling;
- the fresh sandbox did not run the new clamp tests.

## Limitations

- **Most acceptance uses scripted models.** The dedicated OpenRouter live test remains
  unverified; historical real Anthropic results are bounded evidence, not a universal
  autonomy/review-quality benchmark. See the provider-specific status above.
- **No subscription OAuth.** Consumer plans (Claude, ChatGPT) are not used as model
  backends. Only API keys are supported (OpenRouter, or an OpenAI-compatible base URL).
- **Linux host prerequisites.** Isolation requires nftables privilege and bridge netfilter;
  create/wake/dispatch fail closed without them. Existing legacy containers cannot be
  adopted. See [security-limitations.md](security-limitations.md) for tested boundaries and
  remaining host/container trust assumptions.
- **Destructive-command detection is pattern-based.** It is advisory: an agent can obfuscate a
  command. The real boundary is the sandbox, which has no host credentials, no Docker socket,
  and is a disposable snapshot-backed workspace. External effects are only possible through
  the broker.
- **Tool results come from the orb's own receipt store.** Untrusted code in the sandbox runs
  as the orb user, which can write `orb.db` and the spool, so it could feed the agent forged
  tool results. That can mislead the agent, but it cannot fake completion, approvals, budgets
  or external effects: those are decided on the host and by the independent verifier.
- **Dependency networking needs explicit grants.** Setup and the independent verifier have
  no direct egress. Only granted public IPv4 HTTPS destinations work through the proxy.
- **One tool call executes at a time per run.** Runs are independent of each other.
- **No token-level streaming.** Events are emitted per message, tool call, diff and test result.
- **Cost of lost calls is unknown.** A model call lost in a crash is counted (`lost_model_calls`)
  and its upper reservation remains in the cumulative budget. The actual provider charge
  stays unknown; do not label the reservation as money confirmed spent.
- **The loop runs on the host as the host user.** It is first-party code with a scrubbed
  environment. It never executes model output; tools run only in the sandbox.
