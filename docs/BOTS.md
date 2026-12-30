# Bots

A bot is a persistent coding agent that owns one project responsibility, such as "keep this
application healthy and bring me fixes to review". You talk to it in one conversation that
survives restarts. It plans work, hands bounded tasks to isolated workers, checks their evidence,
and asks you when a decision or approval is needed.

Bots are on by default in live dashboard sessions (and off in `--demo` / `--mock` runs). Set
`RECODE_BOTS=0` (or `bots=off` in `launch.conf`) to disable them; when off, no bot table is
opened, no route answers, and the sidebar button stays hidden.

With no project (the demo or a mock run), the **Bots** button still shows, greyed out, so you can
find it. Its view says that Bots need a folder; in the Mac app it has an **Open a folder…** button,
and in a browser it shows the `recode dashboard --project` command. `/api/bots/status` tells the
two cases apart with `reason`: `no_project` or `turned_off`.

## Using a bot

1. Open the **Recodeing** Mac app (on a project) or run `recode dashboard --project PATH`
   (or `recode desktop --project PATH`). A **Bots** button appears in the sidebar. Its badge
   counts what waits for you across every bot.
2. **Start one by typing.** With no bot selected, the message box works as it does in Chat: your
   first message starts a bot for the dashboard's project, named from its opening words, with the
   dashboard's provider and model, and the message becomes its first instruction. Or use
   **New bot** to give it a name, what it looks after, the GitHub repository its pull requests go
   to, and a check command (for example `cargo test`) that runs after each change.
3. **Talk to it.** The conversation and its composer look like Chat's, and follow the same
   Appearance settings. Your messages and its replies stay in one conversation. Planned tasks, worker
   results, checks and refusals appear in the same feed as short notes, so you can see why it did
   something.
4. **Work** shows each task with its state, its outcomes (changes ready, checks passed, reviewed,
   pull request opened, merged), its runs, logs and changes, and today's usage against the limits.
   An open task can be cancelled.
5. **Needs you** holds what the bot cannot do alone. A review offers *Approve and open the pull
   request*, *Ask for changes* (with what should change) and *Reject*; other items offer a reply,
   the recommendation, or *Ask again in an hour*. An approval is bound to the exact patch and base
   commit: if either changes, approving is refused and the item is marked out of date.
6. **Memory** lists what the bot remembers, with its kind, its status (*Your instruction*,
   *Checked* or *A guess*) and where it came from; *Sources* reopens the messages, tasks or files
   it rests on. You can add a note, correct an entry (the old one is kept as replaced), mark it as
   doubtful, delete it, or export everything as JSON.
7. **Settings** holds the profile, the model, what the bot may do, its limits, where its tasks run,
   what they may spend, how a change is published, alerts, schedules, events from outside, and
   pause, resume and archive. Pausing lets running workers finish but starts nothing new. Archiving
   cancels open tasks for good.
8. **Cloud** has what waits for you across every bot, preview links, always-on apps and Macs for
   builds ([Recodeing Cloud](CLOUD.md#preview-links-what-needs-me-always-on-apps-and-build-macs)).

On a narrow screen the three columns become tabs: Chat, Cloud, Work, Needs you, Memory, Settings.

### Permissions

| Action | Default | Choices |
| --- | --- | --- |
| Prepare: read the project, edit inside worker sandboxes, run checks | Allow | Allow, Ask, Deny |
| Push the branch and open a pull request | Ask | Allow, Ask, Deny |
| Start work from an outside event (GitHub, Linear, Slack) without a message from you | Allow | Allow, Ask, Deny |
| Merge | Deny | Fixed. You merge. |

In Settings, under *What it may do*, Allow is *Without asking*, Ask is *Ask me first* and Deny is
*Never*.

The controller enforces these. The lead agent can only ask for actions; it cannot grant itself
one, and nothing in repository text, issues or tool output changes the policy.

With publishing set to Allow, a bot opens the pull request on its own only when its checks ran
and passed. A patch whose checks failed, or **didn't run** (the bot has no verification command,
or it could not run), waits in Needs you marked "checks didn't run" or "Checks FAILED".
Approving it there is the manual override: the controller then publishes that exact patch.

### Default limits

| Limit, by its name in Settings | Default |
| --- | --- |
| Tasks at the same time (workers of one bot) | 2 |
| Open tasks | 8 |
| Model requests in a day (UTC, lead and workers) | 300 |
| Model requests for a task (each attempt) | 30 |
| Model requests to plan once (each wake of the lead) | 12 |
| Tries for a task | 2 |
| Minutes for a task (each attempt) | 20 |
| Minutes for the checks | 10 |

All of them can be changed per bot in Settings. An optional price per request turns request
counts into an estimated cost; without it, cost is shown as unknown.

### Schedules and triggers

A schedule sends the bot a prompt on a timetable: `every 30m`, `every 2h`, `daily 09:00`,
`weekdays 09:00` or `weekly mon 09:00`, in a time zone you choose. *If Recodeing was closed then*
decides what happens to runs missed while the dashboard was closed: they are skipped, or one of
them runs when it is open again.

Triggers:

- **New GitHub issues with a label** polls a repository through `gh` for open issues with a label
  (every five minutes by default) and wakes the bot once per new issue.
- **A GitHub webhook** receives deliveries at `/api/bots/webhook/{trigger}`. The secret is read from
  an environment variable whose name you give (the value is never stored); a delivery without a
  valid `X-Hub-Signature-256` is refused with 403, and a repeated `X-GitHub-Delivery` is ignored.
- **What happens on its pull requests**, **Linear issues with a label or given to someone** and
  **Slack messages that mention it** let you hand work to the bot from where you already are. Each
  is described below.

Issue, comment, webhook and chat text reaches the lead agent as untrusted event data. Every trigger
follows the permission *Act on events from GitHub, Linear and Slack*: Allow starts work, Ask puts
the event in Needs you first, Deny records it and does nothing. Each event is acted on once
(deduplicated by its ID), anything carrying the bot's own marker is ignored, and *Minutes between
two events* can cap how many events a bot gets. A trigger that cannot reach its service shows why
after *Last result* in Settings and tries again at its next check.

Secrets are never stored. For Linear and Slack you give the **name** of an environment variable
(such as `LINEAR_API_KEY`); the value is read when needed from the dashboard's environment or from
`~/.config/recode/cloud.env`, sent to the service in a request header, and never logged, put on a
command line or written to the database.

### Follow up on its pull requests

Add **What happens on its pull requests** in Settings (the bot needs its GitHub repository set). Every
five minutes by default it reads, through `gh`, each open pull request this bot opened: checks that
failed on its latest commit, and review comments, line comments and conversation comments written
since the trigger was added. New findings wake the bot with one event per pull request naming the
task that opened it. The bot can then plan a fix that *follows* that task: the worker starts from
the commit the pull request last received, on its own branch, and the controller pushes the result
to the pull request's branch as a plain push. The publishing permission applies as for any pull
request: with Ask, the fix waits in Needs you ("Approve to push the fix to its open pull request").
Nothing is ever merged, and a fix goes out only while the pull request is still open.

**Limits.** Feedback arrives within one check interval, not instantly. Approvals and comments from
apps and bots are skipped. One fix per pull request runs at a time; feedback that arrives meanwhile
waits for the next check after it ends. If someone else pushed to the pull request's branch, the
push is refused (never forced) and the task stops in Needs you. At most 100 check runs, reviews
and comments of each kind are read per pull request, and the ten newest pull requests per check.
Pull requests opened by hand or by another bot are not followed.

### Linear issues

Add **Linear issues with a label or given to someone** with the name of the variable holding a
Linear personal API key, and an assignee (`me`, meaning the key's owner, or an email address), a
label, or both. Every five minutes by default the bot reads the 20 most recently updated open
issues that match (not completed or cancelled) and wakes once per new issue with its title, description
and link. With *Write the link of the pull request on the issue* chosen, it comments once on the
issue when a pull request opens for the work that issue started.

**Limits.** Polling only: Linear webhooks are not supported, so an issue is seen within one check
interval. Each issue wakes the bot once; edits, new comments and reassignments after that are not
read. Only the issue's description is passed on, not its comments or attachments. The comment is
sent at most once: if Linear refuses it, the failure is recorded as the *Last result* and in the
conversation, and it is not retried. Personal API keys only (no OAuth app).

### Slack messages that mention it

Create a Slack app for your workspace with a bot token (`xoxb-…`) that has `channels:history`
(`groups:history` for a private channel) and `chat:write`, invite it to the channel, and put the
token in an environment variable. Then add **Slack messages that mention it** with the variable's
name and the channel's ID (like `C0123ABCD`, from the channel's details in Slack). Every minute by
default the bot reads the channel's new messages and wakes once for each one written by a person
that mentions the app (`@yourapp fix the flaky test`). It answers in that message's thread three
times at most: when it starts (or that it waits for approval), with the link of each pull request
the work opens, and when the work ends (what each task came to, or the bot's answer if it planned
no work).

**Limits.** Polling only: no Socket Mode and no Events API, so a mention is seen within one check
interval and the dashboard must be running. One channel per trigger. Only top-level messages are
read: mentions inside threads, edits and direct messages are not. Each check reads at most the
newest 100 messages (15 for Slack apps installed outside their own workspace and not in the Slack
Marketplace, which Slack also limits to one read a minute), so in a busy channel older mentions
between two checks can be missed. Messages from apps and bots are ignored. Each reply is sent at
most once; a reply Slack refuses is recorded and not retried. Threads are followed for 14 days.
Everyone in the channel can read the bot's replies, and anyone there can ask it for work, so use a
channel whose members may see the project (or set the outside event permission to Ask).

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
| Triggers | Schedules, GitHub polls (issues with a label, follow-ups on its own pull requests), Linear and Slack polls, a signed webhook endpoint, worker results | `bot_schedules`, `bot_triggers`, `bot_deliveries`, `bot_links` (which Slack thread or Linear issue started which tasks) |

The lead agent never touches the controller's state directly. It ends each run with one JSON
block (`recode-bot-actions@v1`) that lists what it wants: reply text, new tasks, decisions to ask,
memories to record, tasks to accept or reject. The controller validates every action against the
bot's policy and limits before anything happens. Repository text, issue bodies and tool output are
task data: they cannot add permissions.

A bot sleeps when it has nothing to do. It wakes for a message from you, a worker result, an
answer in Needs you, a schedule or an outside event (GitHub, Linear or Slack).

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

A newer Recodeing changes `bots.db` when it first opens it, and an older one then refuses the file
with `bots_store_too_new`. No copy is made for you. To be able to go back, close every Recodeing
before you update and copy `bots.db`, with `bots.db-wal` if there is one. To go back, close
Recodeing, delete `bots.db`, `bots.db-wal` and `bots.db-shm`, and put your copy in their place. What
the bots did since then is not in it, including what they spent that day.

Text is redacted with `recode-redact@v1` before it is stored.

## Recovery

- **One controller at a time.** A controller lease with an epoch in the database. A second
  dashboard does not run a second controller.
- **Workers outlive the controller.** Each worker writes its output and exit code to files. After a
  restart the controller finds the process by its recorded process ID and command line, waits for
  it, or collects the files it left. A run that `orbd` took is found again by its submission key. A
  worker that is gone without a result is marked lost; it is never started again silently.
- **Publishing is reconciled.** Before opening a pull request the controller records the
  operation. After a crash it asks GitHub whether a pull request for that branch already exists
  before it tries again.
- **Triggers are deduplicated** by delivery ID.

## HTTP API

Every route lives under the dashboard and needs its private link token
(`Authorization: Bearer …`). Writes also need a same-origin `Origin` header and a body of at most
64 KiB. With the flag off every route answers 404 with code `bots_off`. Errors are
`{"error": "...", "code": "..."}` with 400 (invalid), 403 (denied), 404 (not found), 409
(conflict or stale), 429 (limit) or 500.

| Route | Method | What it does |
| --- | --- | --- |
| `/api/bots/status` | GET | Whether bots are on, the jail probe, `gh` availability, the Needs-you count |
| `/api/bots` | GET, POST | List bots with counts; create a bot |
| `/api/bots/{id}` | GET, POST | Read a bot; update its profile, policy, limits or state |
| `/api/bots/{id}/events` | GET, POST | The conversation after a cursor (`?after=&limit=`); send a message |
| `/api/bots/{id}/work` | GET | Tasks with runs, artifacts and operations; lead runs; usage today |
| `/api/bots/{id}/artifacts/{artifact}` | GET | One log, patch or result (up to 512 KiB) |
| `/api/bots/{id}/tasks/{task}/cancel` | POST | Cancel a task |
| `/api/bots/inbox` | GET | Needs-you items (`?bot=&all=`) |
| `/api/bots/inbox/{item}/answer` | POST | `approve`, `reject`, `request_changes`, `reply` or `snooze` |
| `/api/bots/{id}/memory` | GET, POST | List memory; add a note |
| `/api/bots/{id}/memory/{mem}` | POST | `correct`, `dispute` or `delete` |
| `/api/bots/{id}/memory/{mem}/sources` | GET | Each source resolved to the message, task or artifact it names (missing ones say so) |
| `/api/bots/{id}/memory/export` | GET | Everything not deleted, as `recode-bot-memory@v1` |
| `/api/bots/{id}/automation` | GET | Schedules and triggers |
| `/api/bots/{id}/schedules`, `/api/bots/{id}/triggers` | POST | Add one |
| `/api/bots/{id}/schedules/{sched}`, `/api/bots/{id}/triggers/{trig}` | POST | `pause`, `resume` or `delete` |
| `/api/bots/webhook/{trigger}` | POST | GitHub deliveries. Checked by signature, not by the dashboard token |

## Development fixtures

A bot's model settings can name `lead_mock` and `worker_mock` files in the `recode-mock@v1`
format instead of a provider. The bot then runs the real `recode` binary with `--mock`, which
makes the whole loop reproducible without a model or network. The page marks such a bot *Scripted,
not a model*. `crates/recode/tests/bots_e2e.rs` uses this to drive a message to an approved pull
request, once with a plain worktree and once inside the sandbox jail.

## Turning bots off and rolling back

- **Off:** start the dashboard with `RECODE_BOTS=0` (or set `bots=off` in the Mac app's
  `launch.conf`). The controller does not start, no bots route answers and the sidebar button
  stays hidden. Bots and their data are kept for next time.
- **Rollback:** nothing outside `<data>/bots/` changes, so going back to a build without bots needs
  no migration. To remove bots completely, delete `<data>/bots/` (the database, worktrees and logs)
  and the local `recode-bot/*` branches in each project (`git branch --list 'recode-bot/*'`).
  Pull requests that were opened stay on GitHub until you close them.

## Limits

- **Isolation on macOS is a worktree plus Recodeing's sandbox jail.** Each worker has its own
  checkout, branch, temp dir and process group. Commands the worker runs are confined by the jail
  (writes only inside the worktree, no network for verification). There is no CPU or memory cap:
  the UI shows these as unavailable. Execution time is capped by the controller. The recode process
  itself uses your normal home folder so that provider sign-in works.
- **No Apple `container` provider yet.** The provider is behind a trait so one can be added. The
  imported `orbd` runtime only isolates on Linux with Docker.
- **GitHub, Linear and Slack cannot reach a laptop.** Live events are polls: `gh` for issues
  with a label and for feedback on the bot's pull requests, Linear's API for issues and Slack's
  Web API for mentions, each on a timer. A GitHub webhook endpoint with `X-Hub-Signature-256`
  checks exists, but it needs a public tunnel to receive real deliveries. There are no Linear
  webhooks and no Slack Socket Mode or Events API.
- **Bots run only while `recode dashboard` runs.** Schedules missed while it was closed follow
  their catch-up setting (`skip` or `run_once`) at the next start.
- **The default limits count model requests, not dollars.** Dollar caps for workers are off until
  you set them ([Spend caps](CLOUD.md#spend-caps)), and never cover the lead agent. Token counts
  come from the provider when it reports them; an unreported count is shown as unknown.
- **Merging is never automatic.** `merged` is recorded only when GitHub reports it.
- **Workers run with the `dev` gate.** It allows reads, edits inside the worktree and a fixed list
  of common development commands ([what is on it](SAFETY.md#the-dev-list---gate-dev)). Anything
  else is denied, including shell redirects, a read-only tool told to write a file (`sort -o`)
  and a linter told to fix (`eslint --fix`), so a task that needs another tool fails and says so. A worker must read an existing file with `read_file`
  before it can overwrite it.
- **A worker's files in a Git repository of their own cannot be committed**, nor can what is only in a submodule. Git
  would keep only a link to them, so the task fails and names the folder. Its worktree, with everything the worker
  did, stays in `<data>/bots/<bot>/tasks/<task>/` until you commit it there by hand or delete it. Once nothing in it
  would be lost, the next start of the dashboard removes it.
- **Publishing needs `gh` signed in** on this machine. The page only checks that `gh` is installed,
  and says *GitHub CLI is not installed* when it is not; a missing sign-in shows up as a failed
  publish with `gh`'s own message.

- **The lead agent works from a summary.** Each wake gets the recent conversation, open tasks,
  pending decisions and active memory, not the full history.
- **A task key is used once.** When the lead reuses the key of a finished task, the controller
  refuses it out loud and the lead has to plan new work under a new key.
