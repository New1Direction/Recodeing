# Searchable threads & shared knowledge (Spike 002C.1)

A **thread** is the durable record of a unit of work: user requests, model requests and
responses (with engine identity), tool calls and results, files and commits, test results,
approvals, decisions, and links to other threads and external context. For an agent run the
thread id **is** the run id; threads can also be `imported` (external) or `manual` (seeded).

This slice adds search and retrieval over the history ImOrb already records. It does **not**
duplicate authoritative state: the sources of truth stay `agent_runs`, `agent_events`,
`agent_messages`, `runner_jobs`, `agent_approvals` and git. Everything here is a derived FTS5
index, provenance, decisions, or links. Each index row carries a `provenance` object pointing
back to the authoritative record.

## Schema (`migrations/host/0005_threads.sql`)

- `threads` — one row per thread, with index watermarks into the event/message logs.
- `search_docs` + `search_fts` (FTS5, porter/unicode61) — the derived index; triggers keep
  the FTS table in sync; `provenance` locates the authoritative row.
- `decisions` — summary, rationale, evidence (`[{kind, ref}]`), and a `verified` flag
  (default 0). A decision is never a shared rule until verified and reviewed.
- `thread_commits` — commits linked to the thread that produced or discussed them.
- `thread_links` — external context: `github_commit`, `github_pr`, `github_issue`, `doc`.
  Slack is intentionally rejected until authorized access exists.

## Indexing

`threads::reindex(run_id)` pulls new rows from `agent_messages` and `agent_events` since the
thread's watermarks and upserts `search_docs`. It is idempotent and runs for every known run
on each `agentd` reconcile pass, so the index stays current without a separate daemon.

**Known shapes of secrets are not indexed.** All text passes through `redact` first. It uses the coding
agent's shared rules in their strict form (`crates/recode-tape/src/redact/strict.rs`): keys of the common
providers and services, JWTs, whole PEM blocks, values beside names such as `password`, `Bearer` tokens and
logins in addresses. For the index alone it also masks any value of twelve characters beside such a name,
and long hex blobs, commit ids among them. A text is cut to its excerpt only after that. Tests check that a
command whose output contains a key leaves nothing searchable, and the shared cases
(`orbd/tests/shared_rules.rs`). Limits: a secret of no known shape that stands beside no such name is
indexed, and text that was indexed by an older version stays as it was.

## CLI

```bash
orbd thread list
orbd thread show <id>            # metadata, timeline, decisions, commits
orbd thread context <id>         # engine-neutral context export (basis for cross-engine handoff)
orbd thread search "why clamp"   # FTS over the whole history, with provenance
orbd thread why <path-or-sha>    # commits + threads + decisions for a location ("why does this exist?")
orbd thread ingest-git --orb-name <orb> --thread <id>   # index an orb's git history
orbd thread decision --thread <id> --summary … --rationale … --evidence '[…]'
orbd thread link --kind github_issue --id owner/repo#42 --thread <id> --title … --body …
orbd thread reindex <id>
```

## Agent tools

Read-only, host-class (they read `host.db`; they never touch the sandbox or credentials):

- `search_threads(query, limit?)`
- `read_thread(thread_id, full?)` — engine-neutral context by default, full timeline with `full=true`
- `find_related_changes(target, limit?)` — the "why does this exist?" primitive
- `get_decision_history(query? | thread_id?)`

The system prompt tells the agent to cite the real commit, thread or decision, and to say so
when there is no recorded history rather than invent a reason.

## "Why did we do this?"

`find_related_changes(path-or-sha)` returns the commits touching the target, the threads that
produced them, the decisions recorded in those threads, and any external links mentioning the
target. It returns **real evidence only** — empty when there is no recorded history, so an
agent cannot fabricate a reason from it.

## Acceptance (`tests/agent.rs::historical_reasoning_cites_real_evidence_and_refuses_to_fabrication`)

A real orb gets a real commit adding `parseAmount` (rejects negatives). The history is
recorded: `ingest-git`, a decision with evidence (`commit` + `issue #42`), and a GitHub issue
link. Then a scripted agent (no API key) is asked two questions:

- **Positive:** "Why does parseAmount reject negative inputs?" The agent calls
  `find_related_changes("src/math.ts")` (gets the real commit + thread `t-ledger`),
  `get_decision_history` (gets the underflow rationale), and answers citing the decision id.
  The test asserts the tool results contain the real commit and rationale, and the answer
  cites `dec-…`.
- **Negative:** "Why does the ghost subsystem exist?" Retrieval returns empty, and the agent
  answers "No recorded reason …" with no fabricated citation. The test asserts the retrieval
  tools returned nothing to invent from.

## Limitations

- **GitHub ingestion is thin.** `thread link` records a commit/PR/issue with provenance, but
  there is no automatic `gh`-driven fetch of PR/issue bodies yet; the body is supplied by the
  caller. Slack is not implemented.
- **No vector search.** FTS5 only, as instructed; add embeddings only if a real retrieval test
  shows FTS is insufficient.
- **Decisions are agent- or operator-asserted.** `verified` stays 0 until something verifies
  them; nothing here promotes a decision into `AGENTS.md` or shared rules (that is slice
  002C.4, gated on human review).
- **Thread relationships** (`parent_id`) exist in the schema but are not yet populated for
  delegated jobs or continued runs beyond `root_goal_id` grouping.
- The index is per control host; there is no cross-host federation.
