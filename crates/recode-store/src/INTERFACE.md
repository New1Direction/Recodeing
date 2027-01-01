# recode-store: the interface in a page

Durable storage for takes on SQLite, and the reel. One file (`Dirs::db_file()`, `recode.db`).
Depends on `recode-core` only. Everything below is re-exported from the crate root.

## Rules for callers

- **Every method blocks.** On an async thread wrap each call in `tokio::task::spawn_blocking`.
  `Store` is `Send + Sync`; hold one in an `Arc` and clone it into the closure.
- **Keep one `Store` open for the life of the process.** Its lifetime is what tells other
  processes that its in-flight runs and model calls are not abandoned (see Recovery).
- **Redact first.** The store saves and indexes exactly what it is given. It never redacts.
- Errors are `StoreError` (`recode_core::Coded`). Only `store_busy` is retryable.
- Times are `u64` milliseconds since the Unix epoch. Costs are micro-dollars.
- `None` means unknown. A count or cost that was never reported is stored as NULL, never 0.
- **Nothing is stored that could not be read back.** `TakeId`, `MessageId` and `RunId` accept
  any text when deserialized, and `ModelRef::new` checks nothing. The store refuses an id that
  is not in `recode-core`'s written form (prefix, 26 lowercase base32 characters) and a model
  that does not read back as itself (`bad_take`, `bad_message`, `bad_call`, `bad_export`).
  Numbers above `i64::MAX` are refused too. Treat these as bugs in the caller or a bad file.

## Open

| Call | Returns | Notes |
| --- | --- | --- |
| `Store::open(path)` | `Store` | Creates the file and its directory, sets WAL and `synchronous=FULL`, applies migrations. A new or empty file is set to mode 0600 (its `-wal` and `-shm` follow); a database that already holds data keeps its mode. `NewerSchema` if a newer build wrote it, `NotAStore` if it is not ours; neither changes the file |
| `Store::open_in_memory()` | `Store` | Private, for tests |
| `store.keep_at_most(kib)` | `()` | How much of the database this store keeps in memory, 16 MiB unless told otherwise |
| `.with_clock(fn() -> u64)` | `Store` | Replace the clock (tests) |
| `.path()`, `.owner()`, `.now_ms()`, `.schema_version()`, `.applied_migrations()` | | |

Constants: `SCHEMA_VERSION` (4), `APPLICATION_ID`, `BUSY_TIMEOUT_MS` (10 000).

## Takes

`Take { id, title, cwd, project_root, gain, model, kind, parent, tags, pinned, shelved, hold,
share, state, created_ms, updated_ms, message_count, totals }` (serde).

- `TakeKind`: `Main | Alt | Splice | Overdub | Crosstalk`. `parent: Option<ParentLink { take, message }>` is `None` exactly for `Main`.
- `TakeState`: `Idle | Running | Waiting | Error`. `Share`: `Private | Studio | Link`.
- `Hold`: `Time { ms } | Activity`. `take.is_held(now_ms)`. An `Activity` hold ends when the state changes to anything but `Running`.
- `Totals { usage: Usage, known_cost_micro_usd: Option<u64>, unpriced_calls: u64 }`. `totals.cost_micro_usd()` is `None` when nothing is known **or any request's cost is unknown**.
- `updated_ms` moves on messages, runs and state changes; not on pin, shelve, tag, title, hold, share.

| Call | Returns |
| --- | --- |
| `create_take(&NewTake)` | `Take`. `NewTake::new(cwd, project_root, gain, model)` then `.with_id/.with_title/.with_tags/.child_of(kind, parent, message)`. `bad_take` for an empty directory, a kind that does not fit its parent, a malformed id, or a model that is not `connection/model` |
| `create_take_for_request(&NewTake)` | The same, for a take that a request is about to run in: it is on disk with that request's `sent` row (or `end_run`), not before. Not for an empty take that may wait before a turn starts |
| `take(&id)` / `find_take(&id)` | `Take` / `Option<Take>` |
| `resolve_take("01jab")` | `Take` by id prefix, with or without `tk_`. `NoSuchTake`, `AmbiguousTake` |
| `children(&id)` | `Vec<Take>`, every kind, oldest first |
| `overdub_totals(&id)` | `Totals` of the direct overdub children added together; a figure none reported stays unknown |
| `set_title`, `add_tag`, `remove_tag`, `set_tags`, `set_pinned`, `set_shelved`, `set_hold`, `set_share`, `set_state` | `()` |
| `tags_in_use()` | `Vec<(String, u64)>`, most used first |
| `alt_take(&source, &upto_message, title)` | `Take` of kind `Alt` holding a copy of the history up to that message (same ids, numbers, bytes, bounce points, index text) |
| `branch_take(&source, Option<&upto_message>, folder, title, tag)` | `Take` of kind `Main` without a parent, whose directory is `folder`, a copy of the project: a copy of the history up to that message as in `alt_take`, then one harness message that says where the work goes on; empty without a message. Its totals and its ceiling begin at nothing. `bad_take` for a relative folder or a history that would end between a call and its result |
| `is_answered(&take, &upto_message)` | Whether the history of a branch can end with that message: every call until there has its result |
| `take_before(&source, &message)` | `Take` of kind `Alt` holding a copy of the history before that message; empty when it is the first |

Tags: lowercase, at most `MAX_TAGS` (20) per take, `MAX_TAG_CHARS` (64) each, no spaces, colons,
commas or quotes. `normalize_tag(raw)`.

## Messages and bounce

Append-only; the schema refuses UPDATE and DELETE. Sequence numbers run 1, 2, 3 per take with no
gaps, allocated inside the INSERT under `BEGIN IMMEDIATE`.

| Call | Returns |
| --- | --- |
| `append_message(&take, &Message)` | `StoredMessage { seq, message }`. Fills `meta.created_ms` when it is 0. Indexes `Message::text()`. `duplicate_message` if the take holds that id; `bad_message` if the id is not a message id |
| `append_message_for_request(&take, &Message)` | The same, for a message the next request carries: it is on disk with that request's `sent` row, not before. Not for a message that may be followed by a long wait |
| `append_message_indexed(&take, &Message, &IndexText)` | Same, with `IndexText::Default | None | Custom(text)` |
| `append_messages(&take, &[Message])` | `Vec<StoredMessage>`, all or none |
| `append_if_unchanged(&take, last_seq, &[Message])` | `bool`: appends all of them only if the newest message is still `last_seq` and no run of the take is running. For adding to a take whose run died |
| `messages(&take)` | The whole history |
| `first_message(&take)` | How a conversation began: its first message by the person, or `None`. |
| `recent_messages_bounded(&take, max_messages, max_bytes)` | A contiguous recent suffix, oldest first, plus an omission flag. Stored JSON byte lengths are checked before bodies are loaded; caller chooses practical bounds. |
| `project_messages_after_bounded(&take, root, after_seq, max_messages, max_bytes)` | A forward page from an exactly matching visible project take, with a continuation flag. Visibility and message reads share one transaction; callers redact and filter message kinds. |
| `messages_after(&take, after_seq, limit)`, `message(&take, &id)`, `last_message(&take)` | |
| `context(&take)` | What the model should see: the latest bounce summary first, then every message from its `from_seq` on **except the summaries of earlier bounces**; the whole history if there is no bounce |
| `bounce(&take, &summary, keep_from_seq, before_tokens, after_tokens)` | `BouncePoint { n, from_seq, summary_seq, created_ms, .. }`. Stores the summary (kind must be `BounceSummary`, not indexed) and the point in one transaction |
| `compaction_snapshot(&take)` | `CompactionSnapshot { revision, context_messages, guidance }` in one read transaction. Guidance is unredacted, bounded by `MAX_COMPACTION_GUIDANCE_MESSAGES` and `MAX_COMPACTION_GUIDANCE_BYTES`, and must be checked by the caller. Active, failed or unresolved work and unsupported guidance are refused. |
| `compaction_source(&take, max_messages, max_bytes)` | `CompactionSource { snapshot, messages }`, the entire effective context and revision in one read transaction. Refuses to truncate; stored JSON size and message count are checked before loading. Messages and guidance are unredacted and can contain sensitive provider and tool data. |
| `compaction_source_page(&take, expected, offset, max_messages, max_bytes)` | `CompactionSourcePage { snapshot, messages, offset, next_offset }`, a bounded effective-context page. A supplied revision must still match; one oversized next message fails rather than being skipped. The offset is in context order, not sequence order. Messages and guidance are unredacted. |
| `bounce_if_unchanged(&take, &revision, &summary)` | Atomically rechecks the revision and idle state, then appends the text-only summary, bounce point and fresh copies of effective guidance. Summary and guidance are not indexed. Original messages remain intact and token counts are unknown. Caller must redact first. |
| `bounce_keeping(&take, &summary, &Keeping { run, context, keep_from, copies, before_tokens, after_tokens })` | `BouncePoint`. For whoever works in the take: the summary stands for everything before the message `keep_from`, what comes from there on stays as it is, and `copies` (guidance, in new messages) stand after it, all in one transaction. `context` has to be what `context_message_ids` still gives (`context_changed`). With `run`, that run has to be the only one at work and every call answered; without it, the take has to be idle (`context_not_idle`). Pictures and documents may stand beside the summary's text. Nothing of it is indexed. Caller must redact first. |
| `bounces(&take)` | `Vec<BouncePoint>` |

Bounce notes for the agent:

- A later summary replaces every earlier one. Write it from `context()`, which starts with the
  previous summary; that summary is never shown to the model again, even when `keep_from_seq`
  reaches back past it.
- `keep_from_seq: None` cuts at the moment the bounce is written. If anything else may append to
  the take while the summary is being composed, pass `Some(last_seq_summarized + 1)` so a
  message that arrived meanwhile stays in the context.
- A `BounceSummary` message appended with `append_message` (a splice's first message) is an
  ordinary message: no bounce point, and it stays in the context.
- `ContextRevision` contains the last message, bounce and run sequence counters. It detects
  supported appends and new runs, not external database modification or the truth of a summary.
  `MAX_COMPACTION_SUMMARY_BYTES` bounds summary text; SQLite I/O and memory are not bounded by
  these limits. `context_changed` and `context_not_idle` require a fresh inspection or resolution.
  These are new `StoreError` variants, so exhaustive Rust matches must handle them.

## Run journal

Intent before effect. Hashes are opaque strings the caller makes after redaction.

| Call | Returns | Notes |
| --- | --- | --- |
| `start_run(&take, &RunId)` | `RunRecord` | Take becomes `Running`. `TakeBusy` if the take already has a running run, in any process. Its commit waits for the next synced write (`model_call_sent`, an effectful `tool_intent` or `end_run`) |
| `end_run(&run, &RunOutcome)` | `RunRecord` | `Finished { stop }` sets the take `Idle`; `Failed { code, message }` sets `Error`. Model calls still `sent` become `lost` |
| `model_call_sent(&run, &ModelCallStart { channel, model, request_hash })` | `ModelCallId` | **Call before the request leaves**. `bad_call` if the model is not `connection/model` |
| `model_call_completed(id, &ModelCallDone { usage, stop, cost_micro_usd, served_by }, Some(&reply))` | `Option<StoredMessage>` | Appends the reply and adds to the take's totals in the same transaction. `ModelCallDone::from_completion` |
| `model_call_failed(id, &ModelCallFailure { code, message, retryable, cost_micro_usd })` | `()` | `ModelCallFailure::from_error(&LlmError)`: cost is `Some(0)` only for retryable (no-work) errors |
| `tool_intent(&run, &ToolIntent { call_id, tool, input_hash, effect })` | `ToolCallRecord` | **Call before the tool runs** |
| `tool_result(&run, call_id, &ToolResult { is_error, output_hash, duration_ms })` | `()` | |
| `resolve_tool_call(&run, call_id, Resolution::Retry | Applied | Failed)` | `()` | Closes an interrupted call |
| `open_tool_calls(Option<&take>)` | `Vec<ToolCallRecord>` | Intent, no result. Includes calls running right now |
| `run`, `runs`, `model_call`, `model_calls`, `model_calls_with_hash`, `tool_calls` | records | |
| `recover()` | `Recovery { lost_calls, interrupted_runs, open_tool_calls, unsettled_claims }` | See below |
| `is_running_in(root)` | `bool`: whether a run of any take of the project at `root` is `running` | Call `recover()` first, or the runs of dead processes count |

States: `RunState` `Running | Finished | Failed | Interrupted`; `ModelCallState`
`Sent | Completed | Failed | Lost`; `ToolOutcome` `Ok | Error | Retry | Applied | Failed`.

**Recovery.** Each open `Store` holds an OS file lock at `<db>.owners/<owner>.lock` (beside the
real database file: symbolic links in the path are resolved, so stores that open one file under
different names see each other) and writes its owner name on the runs and calls it starts. `recover()` looks only at owners whose lock is free
(the process is gone): their `sent` calls become `lost` (cost unknown from then on), their runs
become `interrupted`, the takes go to `Error`, and their open tool calls are returned with their
effect class, still open. A live store's work is never touched. Call it at startup and before
resuming a take. An open call of an `interrupted` run may stay open for good: that is the record that
nobody knows how it ended. It does not keep the take from being compacted once a later run has
finished, and it is not counted as in flight. A completed call or result arriving for a `lost` call fails with `CallNotOpen`.
A dead owner's open spend claims end too: its journaled ones are released, as their calls are now
`lost`, and the rest are settled at an unknown cost (`unsettled_claims` counts them).

## Spend claims

A request claims its worst-case cost against a take's spend ceiling before it is sent, so every
process that sends requests for the take counts them together.

| Call | Returns | Notes |
| --- | --- | --- |
| `claim_spend(&SpendClaim { take, ceiling_micro_usd, worst_case_micro_usd, journaled })` | `Result<SpendClaimId, ClaimRefused>` | Granted only when the take's known spend and open claims are below the ceiling and this worst case still fits. One `BEGIN IMMEDIATE` write. `ClaimRefused::Reached { .. }` or `Unknown` writes nothing. `no_such_take` |
| `release_claim(id)` | `()` | The request was never sent, or it is journaled as a model call and its cost is in the totals |
| `settle_claim(id, Option<u64>)` | `()` | The request is journaled nowhere else, such as a helper's: the claim keeps its cost, `None` when unknown |
| `track_spend(&take)` | `SpendClaimId` | A claim of nothing for a request journaled nowhere else and sent with no ceiling; settled like any claim, so the take keeps its cost |
| `ceiling_spend(&take)` | `CeilingSpend { spent_micro_usd, claimed_micro_usd }` | Spent: the take's totals, its overdubs' totals and its settled claims, `None` if any is unknown. For a take of kind `Alt`, those of the takes it came from as well |
| `settled_spend(&take)` | `SettledSpend { known_cost_micro_usd, unknown_costs }` | What the take's settled claims cost: its requests journaled nowhere else |

Ending a claim that is not open fails with `claim_not_open`. A request for an overdub claims
against the take above it.

**Limits.** A take's export carries its settled claims' costs and times, not their worst cases;
an imported claim was opened when it was settled. A claim counts as its owner's until `recover()`
finds the owner gone.

## The reel

`ReelQuery::parse(text, QueryClock { now_ms, utc_offset_seconds })` → `ReelQuery` (all fields
public, `Default` is the plain reel) or `QueryError`.

| Written | Meaning |
| --- | --- |
| `word`, `wor*`, `"a phrase"` | Full text over titles and indexed message text. Every term must appear somewhere in the take |
| `tag:x` (`label:`) | Has the tag; repeat for several |
| `repo:x` | Project root ends with that path |
| `dir:/abs` / `dir:rel` | Working directory is that directory or inside it / ends with that path |
| `gain:`, `state:`, `kind:` | Any of the values given; `kind:any` |
| `id:`, `parent:` | Id prefix, with or without `tk_` |
| `pinned:yes|no`, `shelved:yes|no|any` (`archived:`), `held:yes|no|any` (`snoozed:`) | |
| `after:`, `before:` | Creation time: `2026-11-10`, `2026-11-10T14:30[Z|+02:00]`, `36h`, `7d`, `2w`, `today`, `yesterday` |

Hidden unless asked for: shelved takes, takes on hold, and overdubs (`kind:`, `parent:` or `id:`
shows overdubs).

A query holds at most `MAX_QUERY_TERMS` (64) words, phrases and list filters (`tag:`, `repo:`,
`dir:`, `id:`, `parent:`) counted together; a quoted phrase counts once. More is
`query_too_many_terms`, from `parse` and, for a query built in code, from `reel` and `count`
(`ReelQuery::check_size()`). Any text can be searched for: no input reaches SQLite as syntax, and
a NUL separates words like other punctuation.

| Call | Returns |
| --- | --- |
| `reel(&ReelQuery, &ReelPage { order, limit, offset })` | `Vec<ReelEntry { take, snippet, score }>`. No text: pinned first, then most recently updated. With text: best BM25 first (title hits weigh 8x), each with `Snippet { text, highlights: Vec<(start, end)>, seq, message }` |
| `search_project_index(&query, root, exclude, limit, max_text_bytes)` | Exact-root matches with whole indexed text only when it fits the caller's byte limit. Results are unredacted and ranking uses the database-wide FTS index. |
| `count(&ReelQuery)` | `u64` |
| `search(text, limit)` | Parse (UTC, store clock) and list |

`ReelOrder`: `Auto | Recent | Relevance | Created`. `ReelPage::first(n)`.

## Export and import

| Call | Returns |
| --- | --- |
| `export_take(&take)` | `TakeExport` (`recode-take@v2`; shape documented in `src/export.rs`). `settled_claims` holds what each request journaled nowhere else cost; a `recode-take@v1` document reads as v2 with none |
| `export_json(&take)` / `TakeExport::to_json()` / `TakeExport::from_json(text)` | `String` / `TakeExport` |
| `import_take(&TakeExport, ImportMode::KeepId | NewId)`, `import_json(text, mode)` | `Take`. All or nothing. Export of the imported take is identical. `bad_export` for anything the store itself could not have written: unknown fields, ids that are not ids, numbers above `i64::MAX`, gaps in the numbering, tags or a title not in stored form, a bounce whose summary is not a `BounceSummary` message or that does not follow the one before |
| `export_markdown(&take)` | `String`: header table, one section per message, tool calls and results one line each. Its tokens and cost count the take's overdubs; its cost also counts the settled claims |

Import checks form, not truth: a file can claim any totals, times, share level or pin. Import
only files you trust, and decide in the caller whether an imported `share` above `private`
should stand. Markdown keeps names from models and files (tool names, call ids, model ids, file
names) to one line, but copies message text as written, so text that looks like a transcript
heading is shown as one. The JSON export is the record.

## Key-value

`kv_get(key)`, `kv_set(key, value)`, `kv_delete(key)`, `kv_list(prefix)`, `kv_get_json::<T>(key)`,
`kv_set_json(key, &value)`. Keys are 1 to 200 bytes; prefix them with your crate (`tui.last_gain`).
Not for secrets.

## Error codes

`store_busy` (retryable), `store_failed`, `store_io`, `not_a_store`, `store_too_new`,
`store_corrupt`, `no_such_take`, `ambiguous_take`, `take_exists`, `bad_take`, `take_busy`,
`no_such_message`, `duplicate_message`, `bad_message`, `bad_bounce`, `context_changed`,
`context_not_idle`, `bad_tag`, `too_many_tags`,
`no_such_run`, `run_exists`, `run_not_running`, `no_such_call`, `call_not_open`, `bad_call`,
`claim_not_open`,
`duplicate_tool_call`, `bad_key`, `bad_export`, `unsupported_export`, and from the query parser
`query_unterminated_quote`, `query_unknown_filter`, `query_empty_value`, `query_bad_value`,
`query_bad_date`, `query_duplicate_filter`, `query_empty_term`, `query_too_many_terms`.

`store_corrupt` for a message that cannot be read names the take, the sequence number and the
position in the stored JSON. It never quotes the stored text.

## Not done

- No async API. No connection pool: one connection per `Store`, behind a mutex.
- Takes cannot be deleted. Shelve them.
- Totals are per take. `overdub_totals` sums a take's direct overdubs, not deeper ones, and not
  the take itself.
- The journal does not store requests or replies, only that they happened, their hashes and their
  cost. Replaying a completed turn is the caller's job, using `model_calls_with_hash` and the
  stored reply message.
- `recover()` marks and reports; it never retries, re-runs or resumes anything.
- The run journal is not part of `recode-take@v2`; an imported take has totals but no runs.
- Query language: no `OR`, no negation, no grouping; `after:`/`before:` are creation time only.
- Search has no stemming and does not segment scripts written without spaces.
- No Remaster (importing other agents' transcripts); that needs a reader per foreign format.
- Linux was not exercised: tests ran on macOS only. File locks use `std::fs::File::try_lock`.
- Five kinds of commit are not synced themselves but with the next one that is: a take created with
  `create_take_for_request`, `start_run`, a message appended with `append_message_for_request`, the
  intent and the result of a read-only tool call, and the claim of a journaled request with its
  release. The log is written in order, so a power cut or a system crash takes only the newest of
  them, and a request or an effect that got out always has its row. A crash of the process alone
  loses nothing. `commit_counts()` says how many of each kind an open store has made.
- Power loss on macOS: `synchronous=FULL` syncs every other commit, but macOS only makes the drive
  flush its own cache with `PRAGMA fullfsync`, which is not set (it slows every commit). A
  `sent` row survives a process or system crash; a power cut can still lose the last commits.
- Hard links to the database file are not handled: each name gets its own `.owners` directory
  (and SQLite its own log). Symbolic links are fine.
- A run id that is not a run id makes `start_run` fail with `store_corrupt` rather than a code
  of its own. Nothing is stored.
