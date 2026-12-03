# Bots

A bot is a persistent coding agent that owns one project responsibility, such as "keep this
application healthy and bring me fixes to review". You talk to it in one conversation that
survives restarts. It plans work, hands bounded tasks to isolated workers, checks their evidence,
and asks you when a decision or approval is needed.

Bots are behind a flag. Start the dashboard with `RECODE_BOTS=1 recode dashboard` to see them.
Without the flag no bot table is opened, no route answers and nothing in the sidebar changes.

## How it works

| Part | What it does | Where |
| --- | --- | --- |
| Bot | Durable identity: name, responsibility, project, instructions, success criteria, policy, limits | `bots` table |
| Conversation | Your messages and the bot's replies, kept as events with a durable cursor | `bot_events` |
| Lead agent | Reads the evidence, plans, creates tasks, reviews results, talks to you. One short `recode -x --gate ask` run per wake: it can read the project but cannot change anything | `recode-bots/src/lead.rs` |
| Execution controller | Deterministic. Leases, dispatch, limits, worker processes, verification, cancellation, restart recovery, publishing | `recode-bots/src/controller*.rs` |
| Worker | One bounded task in its own worktree, branch, temp dir and process group. Runs `recode -x --gate dev --booth required --no-push` | `recode-bots/src/worker.rs` |
| Needs you | Decisions, patch reviews and approvals, bound to the exact patch and base commit | `bot_inbox` |
| Memory | Facts, decisions, preferences and open questions, each with its kind, status and evidence references | `bot_memory` |
| Triggers | Schedules, one GitHub poll (issues with a label), a signed webhook endpoint, worker results | `bot_schedules`, `bot_deliveries` |

The lead agent never touches the controller's state directly. It ends each run with one JSON
block (`recode-bot-actions@v1`) that lists what it wants: reply text, new tasks, decisions to ask,
memories to record, tasks to accept or reject. The controller validates every action against the
bot's policy and limits before anything happens. Repository text, issue bodies and tool output are
task data: they cannot add permissions.

A bot sleeps when it has nothing to do. It wakes for a message from you, a worker result, an
answer in Needs you, a schedule or a repository event.

### Task states and outcomes

`queued → provisioning → running → verifying → reviewing → awaiting_approval → publishing →
succeeded`, or `failed`, `cancelled`, `blocked`. Outcomes are recorded separately, because each one
is a different fact: `patch_prepared`, `checks_passed`, `pr_opened` (with the URL) and `merged`
(only when GitHub reports it).

### Storage

Bots use their own SQLite file, `<data>/bots/bots.db`, with the same conventions as `recode.db`:
WAL, `synchronous=FULL`, `application_id`, numbered migrations, and refusal of a file written by a
newer build. A separate file keeps `recode.db` at its current schema version, so turning bots off
or going back to an older Recodeing never affects existing conversations. Worker files live in
`<data>/bots/<bot>/tasks/<task>/` (worktree, logs, patch, verification output, result).

Text is redacted with `korg-redact@v1` before it is stored.

## Recovery

- **One controller at a time.** A controller lease with an epoch in the database. A second
  dashboard does not run a second controller.
- **Workers outlive the controller.** Each worker writes its output and exit code to files. After a
  restart the controller finds the process by its recorded process ID and command line, waits for
  it, or collects the files it left. A worker that is gone without a result is marked lost; it is
  never started again silently.
- **Publishing is reconciled.** Before opening a pull request the controller records the
  operation. After a crash it asks GitHub whether a pull request for that branch already exists
  before it tries again.
- **Triggers are deduplicated** by delivery ID.

## Limits

- **Isolation on macOS is a worktree plus Recodeing's sandbox jail.** Each worker has its own
  checkout, branch, temp dir and process group. Commands the worker runs are confined by the jail
  (writes only inside the worktree, no network for verification). There is no CPU or memory cap:
  the UI shows these as unavailable. Execution time is capped by the controller. The recode process
  itself uses your normal home folder so that provider sign-in works.
- **No Apple `container` provider yet.** The provider is behind a trait so one can be added. The
  imported `orbd` runtime only isolates on Linux with Docker.
- **GitHub cannot reach a laptop.** The live repository event is a poll through `gh` for open
  issues with a label. A webhook endpoint with `X-Hub-Signature-256` checks exists, but it needs a
  public tunnel to receive real deliveries.
- **Bots run only while `recode dashboard` runs.** Schedules missed while it was closed follow
  their catch-up setting (`skip` or `run_once`) at the next start.
- **Cost is not metered in dollars.** Limits count model requests. Token counts come from the
  provider when it reports them; an unreported count is shown as unknown.
- **Merging is never automatic.** `merged` is recorded only when GitHub reports it.
