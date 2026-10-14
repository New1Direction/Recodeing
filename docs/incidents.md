# Incidents and bugs found

Each entry records the symptom, the root cause, the fix and the regression check that pins
it. Rules that came out of an entry live in [AGENTS.md](../AGENTS.md), which changes only by
reviewed merge.

## 2026-10-14: duplicate event sequence numbers (since Spike 002)

- **Symptom:** in the full suite, `agent start` failed with
  `UNIQUE constraint failed: agent_events.run_id, agent_events.seq`. It hit two unrelated
  tests and depended on timing.
- **Root cause:**
  - `emit()` and `append_msg()` read `max(seq)+1`, then inserted, in two statements.
  - The CLI (`create_run`) and agentd's loop could write events for the same run at the same
    moment on different SQLite connections, so both picked the same seq.
  - The same pattern existed for `engine_calls` (Claude Code can make parallel calls) and
    `runner_job_events`. There, an `ON CONFLICT DO NOTHING` could silently drop a log line.
- **Fix:** the sequence number is allocated inside the INSERT
  (`INSERT … SELECT coalesce(max(seq),0)+1 … RETURNING seq`), and SQLite serializes writers.
  Commit `1fac444`.
- **Regression test:** `coder::tests::concurrent_event_writers_never_collide`. Four
  connections × 150 events and messages; the sequences must be contiguous. Against the old
  code the test fails with the original error.

## 2026-10-14: restricted run could execute before isolation was applied

- **Symptom:** in the full suite, Test 3's `bun add` failed with `DNSResolveFailed`. The
  first tool call ran without the egress proxy settings.
- **Root cause:** `create_run` committed the run as `Running` first, and only then moved the
  orb to the restricted network and created the egress grant. agentd could start the loop and
  dispatch a tool in that window. The tool ran without its grant, or before the network
  restriction, which is a security-relevant race.
- **Fix:**
  - the restriction and grant are applied before the run row is committed;
  - their events are written in the same transaction;
  - a guard restores the network if creation fails.

  Commit `1fac444`.
- **Regression check:** Test 3 asserts that `network_restricted` and `egress_granted` precede
  the first `tool_dispatched`.

## 2026-10-14: stale egress proxy from a killed test run

- **Symptom:** Test 3's `bun add` was denied (403), yet the test reported success.
- **Root cause:**
  - A proxy from an earlier, interrupted test run still held port 7720, and its home had
    been deleted. The new proxy failed to bind; the stale one denied every orb.
  - The test piped the install through `tail`, which masked the failure.
- **Fix:** the proxy and portal exit when their `host.db` is gone
  (`util::exit_when_home_gone`); the test uses `pipefail` and checks the daemons started.
  Commit `72cd882`.
- **Regression check:** Test 3 fails fast if the proxy or portal exits at startup.

## Earlier: bulk Docker cleanup destroyed a live demo orb

- **Cause:** a label-wide container delete.
- **Rule:** delete by explicit name or id only (AGENTS.md).
