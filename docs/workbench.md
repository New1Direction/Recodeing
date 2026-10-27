# Local workbench: chat, controls and evidence

The workbench connects your browser to ImOrb's existing coding contractor. Chat,
run controls, saved diffs and verification results share the same host journal.
It is a local browser app, not a native desktop app or a complete Amp replacement.

## Start it

On the Linux machine running your initialized ImOrb host, use the same home as agentd:

```bash
export ORBD_HOME="$HOME/.orbd"
orbd host workbench --bind 127.0.0.1:7800
```

This is read-only. To send instructions and start tasks, add `--control`:

```bash
orbd host workbench --control --bind 127.0.0.1:7800
```

Keep `orbd host agentd` running separately with the same home and provider settings.
The workbench does not start agentd, configure API keys or create orbs. Use the
[coding workflow](coding-workflow.md) to set those up first.

The command prints its local listening address and the path to a private
`workbench.token` file. Open that address in a browser **on that machine** and paste
the file's contents into the password field. Do not paste it into a chat, URL,
repository or screenshot. The token grants inspection of all runs in this home.
It is not an orb's Portal token. In control mode it also authorizes task starts,
steering and approval decisions, including their potential costs and effects.
A missing/uninitialized host is an error. Read-only mode never migrates the host;
control mode applies the normal append-only host migrations for its command ledger.

For a remote host, use an SSH local-port forward with the **same port at both ends**
and open the forwarded loopback address on your computer. Non-loopback binds and
foreign Host/Origin headers are refused. This is not a public hosting service;
do not put it behind the orb-service Portal proxy or expose it through a generic
reverse proxy. Serve one workbench per home. Run it through your service manager
for persistent operation; stop that exact service when finished.

## Working in chat

- **New task:** choose an existing orb, model, goal, verification command and USD
  ceiling. Leave verification blank to use the registered project's checks.
  Protected paths are optional. Confirm API spending before starting. The initial
  limits are 15 turns, 30 tool calls, 100,000 tokens, three verifications and 15 minutes;
  networking is restricted, and push remotes and runner jobs are disabled.
- **Follow-ups:** write an instruction and press Send or Ctrl/⌘+Enter. It queues
  for the next safe model-turn boundary, including while paused. Drafts are kept
  per run in this page's memory, not across reloads. Delivered messages and queued
  instructions come from SQLite and survive reloads.
  The input grows with your draft up to a scrollable six-line area; Shift+Enter
  adds a line. Send stays disabled for blank text, and Continue also waits for
  spending confirmation. Run controls are in the header's Run menu, not the composer.
- **Replies:** saved user/assistant text and fenced code blocks. Replies appear
  after a model turn finishes; this is not token streaming.
  The conversation retains the latest 1,000 loaded messages; API clients can page
  through the saved history. The initial user bubble shows the task goal rather
  than the internal generated instructions.
- **Recent tools:** chat shows the six latest tool calls in its loaded event window.
  Status updates automatically from the journal, including queued, dispatched,
  completed, failed and uncertain outcomes. Expand a row for its path/command and
  bounded recorded output excerpt, not a live stdout stream. Nonzero command exits
  and timeouts show Failed. Older command events without an exit code show Finished,
  not a successful exit.
  Expanded rows and keyboard focus survive incoming events. A paused or finished
  run never makes an unfinished tool look successful. Activity retains the raw events.
- **Pause, Resume, Stop:** these use the contractor's existing control path.
  Pause/Stop request a safe transition; accepting the request does not mean an
  in-flight operation has already stopped. Resume is separate from sending a
  message. An uncertain model outcome still requires the CLI's explicit retry
  decision; the browser cannot authorize an inference replay.
- **Continue:** Completed/Failed runs can take another instruction, with explicit
  confirmation to use their remaining cumulative budget. Spend, token, turn and
  tool limits stay unchanged; the existing continuation path extends the deadline
  to at least 15 minutes from now. It refuses if another active/paused run occupies
  the orb.
- **Approvals:** inspect the exact payload and hash, enter a reason, then deny or
  explicitly confirm approval. A stale hash or an approval from another run is
  refused. Approval is not permission to push or deploy beyond the action shown.

### If delivery is uncertain

Before sending a command, the tab saves its request ID and body in session storage.
The host records intent before taking action and saves the result afterward.
**Check delivery** sends the same ID/body: a saved result is returned without doing
the action again. A reused ID with different content is refused.

If the host crashed between recording intent and saving the result, the outcome
is unknown. The host will **not** replay it. Inspect the CLI journal before deciding
what to do; the UI blocks further commands while that delivery is unresolved. A
restart changes the token, so reconnect with the new one. Auth loss keeps the saved
pending request for that host; an explicit Disconnect warns before discarding it.
There is no automatic paid retry, claim of exactly-once execution, or promise that
an accepted command has already finished its work.

## What you can inspect

- **Runs:** newest 200, with goal/orb/status filtering and automatic refresh.
- **Desktop layout:** a dark, compact sidebar grouped by orb, a selected-run header
  and a centered reading column. The sidebar button hides/restores the run list;
  Find focuses its filter. The bottom bar contains only the message field and Send.
  The header's Run menu holds Chat, Activity, Changes, Proof & receipt, and the
  available Pause/Resume/Stop actions. Arrow keys, Home and End switch views inside
  the open menu; selecting a view closes it. Escape or clicking outside closes it too.
  Long drafts grow up to 144px and then scroll. Finished runs still require budget
  confirmation before Continue becomes available.
  Narrow windows stack the run list above the reading area; hide the list for more room.
- **Activity:** journal events, expandable payloads and per-run sequence numbers.
  Polling resumes after the last delivered event during a connection interruption;
  reloading the page reads history again. The UI retains the latest 1,000 delivered
  events; API clients can page through the full journal.
- **Changes:** the recorded verification diff, only after its bytes match the
  host-recorded digest. This is not a live working-tree diff or editor.
- **Proof & receipt:** recorded verification attempts, criteria, independently
  executed exit codes, a checked proof manifest and a checked completion receipt.
  Missing evidence stays missing, even when a run is labelled Completed.
- **Recovery and cost:** unresolved lost model/reviewer attempts, pending approvals,
  recorded response cost and lost-call reservation **shown separately**. The actual
  lost-call charge remains unknown; the displayed response cost is not an invoice.

Use the existing [CLI workflow](coding-workflow.md) for uncertain model retries,
orb lifecycle, configuration and recovery. The workbench has **no** arbitrary
shell, apply, push or deployment endpoint. External coding engines remain disabled;
Pilot remains unqualified for paid use.

## API and clients

All data endpoints require `Authorization: Bearer <workbench-token>`; query-string
tokens and cookies are not accepted. There is no CORS opt-in. Static UI/client
assets contain no run data and are available without authentication.

| GET endpoint | Result |
|---|---|
| `/api/v1/config` | Control-mode flag, host identity and existing orb choices |
| `/api/v1/runs?limit=100` | Newest runs, maximum 200 |
| `/api/v1/runs/RUN` | Run, limits, costs, unresolved attempts and approvals |
| `/api/v1/runs/RUN/events?after=0&limit=100` | `events`, `next_cursor`, `has_more`, `run` |
| `/api/v1/runs/RUN/messages?after=0&limit=100` | Saved user/assistant messages, exclusive cursor, lookahead and queued instructions |
| `/api/v1/runs/RUN/evidence` | Diff, receipt, proof integrity and verification attempts |

In control mode, `POST /api/v1/commands` accepts `start`, `message`, `continue`,
`pause`, `resume`, `cancel` and `approval` actions. It requires the bearer token,
the exact same Origin, a unique `Idempotency-Key`, and length-delimited JSON of
at most 64 KiB. Unknown command fields are refused. No CORS or cookie auth is
enabled. The JavaScript client's `command(body, requestId)` sends the required
headers and exposes `deliveryUnknown` on uncertain outcomes; callers must retain
their request ID and body. It never automatically retries commands.

When rejecting an upload, the server sends its error and half-closes the response
before draining incoming bytes. Draining stops after 100ms or 1 MiB, whichever
comes first, so a stalled or unbounded upload cannot hold a worker indefinitely.
This fixes resets that previously hid HTTP 413 for a 66,000-byte command. Bodies
beyond the drain bounds may still end in a reset; never retry a command under a
new ID merely because its response was lost.

`after` is exclusive and **belongs to a particular run**. Store the sequence of
each event after processing it. Reconnect with that cursor; an empty page preserves
the supplied cursor. `has_more` uses lookahead, not an assumption that a full page
means more events exist. There is no server-side subscription or new event store.
If processing an event and saving a cursor are not atomic in your application,
make your consumer idempotent: transport recovery is not exactly-once side effects.
Changing runs requires a different cursor. Poll when `has_more` is false.

The dependency-free JavaScript client is `src/workbench/client.js` (served at
`/client.js`). It works in browsers and modern Node/Bun. Import it into a client
you control; supply credentials privately. It does not automatically retry errors:

```js
import { ImOrbClient } from './client.js'

// baseUrl and token come from the local operator, never committed literals.
const client = new ImOrbClient(baseUrl, token)
const page = await client.events(runId, { after: savedCursor, limit: 100, signal })
for (const event of page.events) {
  await processIdempotently(runId, event)
  await saveCursor(runId, event.seq)
}
```

Rust applications can inspect an existing host without an HTTP server:

```rust
use orbd::inspection::Inspector;
use std::path::Path;

let reader = Inspector::open(Path::new("/private/path/to/orbd-home"))?;
let page = reader.events("run-id", 0, 100)?;
let evidence = reader.evidence("run-id")?;
```

This is an **inspection client boundary**, not a general agent SDK. It does not
implement Nanocode's custom tools, Code Mode, WASM runtime, harnesses or subagents.

## Trust and limits

The inspector opens SQLite with `SQLITE_OPEN_READ_ONLY`, performs no schema writes
and never calls Docker or the model gateway. Read-only serving adds only a process
lock and a 256-bit random access-token file, mode 0600; restarting rotates its token.
Control mode writes the command ledger and invokes the existing contractor. Its
token is an **operator credential**, not a read-only sharing link. Disconnect clears
browser-held data, the token and (after a warning) any pending request; closing a
tab clears its session storage. A browser is not the durable store for accepted work.

The token is not a redaction mechanism: logs/diffs/receipts can contain sensitive
project data. Only trusted host operators should use this view. Source strings
are rendered as text, never interpreted as HTML. CSP disallows external resources,
inline scripts and framing; responses use `no-store`. A hostile browser extension,
compromised host or someone with access to your unlocked browser is not contained.

Evidence is constrained to the recorded run directory, with canonical-path checks
that reject escaping symlinks. Manifest hashes are checked against **host.db**
before checking listed files; rewriting both a file and its manifest is insufficient.
Each artifact is capped at 4 MiB; manifests at 200 entries. Oversized, unreadable,
missing or corrupt evidence is marked unavailable/failed, not truncated into a
success. Files changing during inspection may produce a transient integrity failure;
wait for publication and refresh. This is finite input verification, not a signature
against a hostile host administrator. Large-history performance is not benchmarked.

## Borrowed ideas, not dependencies

- **Hallmark:** [Nutlope/hallmark](https://github.com/Nutlope/hallmark), MIT,
  revision `7ec868225c6caa040558c321ee0fefa0e73f83a8`, was used to audit and
  polish the workbench. Its checks informed the simpler wording, readable labels,
  shared colour tokens and control states. No upstream code or runtime dependency
  was added. Its static audit does not cover the JavaScript-generated run panels;
  those need separate browser checks.
- **Amp:** the documented [Changes/Terminal workflow](https://ampcode.com/docs/orbs)
  and [Portal review experience](https://ampcode.com/docs/orbs/portals) inform a
  unified inspection surface. The owner's desktop screenshot supplies the dark
  palette, 248-pixel sidebar, 36-pixel header, compact rows and reading-column
  proportions. This is a reference-based browser implementation, not a native
  desktop clone or a claim of exact interaction parity. ImOrb groups runs by orb,
  not Amp's project/thread hierarchy. It uses system fonts and its own controls.
  Amp's proprietary implementation was not accessed or copied. The composer and
  task controls call real ImOrb backends. There are no fake macOS window buttons,
  Share or Ship actions. A shared terminal, attachments, token streaming, native
  window integration and preview annotations are not implemented.
- **Nanocode:** the public [SDK](https://github.com/gakonst/nanocode) and
  `crates/runtime/agent/src/session_log.rs` at revision
  `2412ae56b47535db40cac0b7254027112ff82744` were studied for client/runtime
  separation and cursor-based journal pages. ImOrb uses its existing per-run
  SQLite journal and fresh implementations; no upstream source or dependency was
  incorporated. Nanocode's subscription-login paths are not adopted.

## Verification

Run `scripts/check.sh`; its fast checks include these real CLI/HTTP journeys:

```bash
cargo test --test platform workbench -- --nocapture
```

They cover per-run pagination, restart/reconnect and token rotation, the real
JavaScript client, origin/method/identifier rejection, read-only non-mutation,
missing/tampered/escaping artifacts, steering, spending confirmation, approval
scope/hash, pause/resume/stop and a genuine server SIGKILL after command execution.
The crash case checks that a saved instruction is not repeated. They use synthetic
host records, not paid model tasks.

The full suite's `agent_acceptance_survives_supervisor_kill` starts a task through
the command API twice with one request ID, checks it is the same run, then exercises
real Docker tools, scripted model turns, verification and supervisor recovery.
It proves orchestration, not live-model coding quality.

Browser checks must separately exercise sending/reloading, per-run drafts, approval
decisions, continuation confirmation, uncertain delivery/auth loss, new-task form,
run switching, keyboard tabs, read-only mode and narrow layout. Inspect screenshots
and an interaction recording. Live-provider recovery, production traffic, browser
matrix coverage and performance superiority remain **unverified**.

[Documentation index](README.md) · [Security boundaries](security-limitations.md)
