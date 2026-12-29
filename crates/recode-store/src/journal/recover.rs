//! What a start does about processes that died: their unfinished work is marked and reported.

use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};

impl Store {
    /// Find what crashed processes left behind, mark it, and report it.
    ///
    /// For every open store that started work and is no longer alive:
    ///
    /// - its `sent` model calls become `lost`, and each counts against its take's totals as a
    ///   request of unknown cost;
    /// - its `running` runs become `interrupted`, and their takes are set to `error` (unless
    ///   another run of the take is running);
    /// - its unfinished background helpers become `lost`. Committed reports await delivery;
    /// - the tool calls of those runs that have an intent and no result are reported, and left
    ///   open for the caller to resolve;
    /// - its open spend claims end: a journaled request's claim is released, as its call is
    ///   counted as lost, and any other is settled at an unknown cost.
    ///
    /// Work belonging to a store that is still open, in this process or another, is not touched.
    /// Calling this again reports nothing new. It is cheap when there is nothing to do, so call
    /// it at startup and before resuming a take.
    pub fn recover(&self) -> Result<Recovery> {
        let owners: Vec<String> = self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT owner FROM runs WHERE state = 'running' \
                 UNION SELECT owner FROM model_calls WHERE state = 'sent' \
                 UNION SELECT owner FROM spend_claims WHERE state = 'open'",
            )?;
            let owners = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(owners)
        })?;
        // The liveness check touches lock files, so it is done outside any transaction. An owner
        // name is never reused, so an owner found dead here cannot come back before the write.
        let dead: BTreeSet<String> = owners
            .into_iter()
            .filter(|owner| !self.owner_is_alive(owner))
            .collect();
        if dead.is_empty() {
            return Ok(Recovery::default());
        }

        let now = self.now_ms();
        self.write(|tx| {
            let mut recovery = Recovery::default();
            // Each is read once and not for every owner or run: when the computer stops, every agent that
            // had a process leaves a dead owner, and there can be a great many.
            let of_dead = |owner: &String| dead.contains(owner).then(|| owner.clone());
            let running = format!(
                "SELECT {RUN_COLUMNS} FROM runs WHERE state = 'running' ORDER BY started_ms, id"
            );
            let read = |row: &Row<'_>| read_run_row(row);
            let mut runs_of = by_key(
                tx,
                &running,
                read,
                |run| of_dead(&run.owner),
                RunRow::into_record,
            )?;
            let sent =
                format!("SELECT {CALL_COLUMNS} FROM model_calls WHERE state = 'sent' ORDER BY id");
            let read = |row: &Row<'_>| read_call_row(row);
            let mut calls_of = by_key(
                tx,
                &sent,
                read,
                |call| of_dead(&call.owner),
                CallRow::into_record,
            )?;
            let ended: HashSet<String> = runs_of
                .values()
                .flatten()
                .map(|run| run.id.to_string())
                .collect();
            let open = format!(
                "SELECT {TOOL_COLUMNS} FROM tool_calls WHERE outcome IS NULL ORDER BY run_id, seq"
            );
            let of_ended = |tool: &ToolRow| ended.contains(&tool.run).then(|| tool.run.clone());
            let read = |row: &Row<'_>| read_tool_row(row);
            let mut tools_of = by_key(tx, &open, read, of_ended, ToolRow::into_record)?;
            let claimed = crate::claims::owners_with_open_claims(tx)?;
            let mut interrupt = tx.prepare_cached(
                "UPDATE runs SET state = 'interrupted', ended_ms = ?2 \
                 WHERE id = ?1 AND state = 'running'",
            )?;
            let mut another = tx.prepare_cached(
                "SELECT 1 FROM runs WHERE take_id = ?1 AND state = 'running' LIMIT 1",
            )?;
            let mut lose_helpers = tx.prepare_cached(
                "UPDATE background_helpers SET state = 'lost'
                 WHERE run_id = ?1 AND state = 'running'",
            )?;
            for owner in &dead {
                recovery.lost_calls.extend(lose_calls(
                    tx,
                    calls_of.remove(owner).unwrap_or_default(),
                    now,
                )?);
                if claimed.contains(owner) {
                    recovery.unsettled_claims = recovery
                        .unsettled_claims
                        .saturating_add(crate::claims::recover_claims(tx, owner, now)?);
                }

                for mut run in runs_of.remove(owner).unwrap_or_default() {
                    interrupt.execute(params![run.id.as_str(), now])?;
                    lose_helpers.execute([run.id.as_str()])?;
                    run.state = RunState::Interrupted;
                    run.ended_ms = Some(now);
                    recovery
                        .open_tool_calls
                        .extend(tools_of.remove(run.id.as_str()).unwrap_or_default());
                    let still_running = another.exists([run.take.as_str()])?;
                    if !still_running {
                        touch_state(tx, run.take.as_str(), TakeState::Error, now)?;
                    }
                    recovery.interrupted_runs.push(run);
                }
            }
            Ok(recovery)
        })
    }
}

/// The rows of `sql`, as records, by what `key` says of a row. Those it says nothing of are left out before
/// they are read as records: work of a newer version that is still running may not be readable here.
fn by_key<R, T>(
    conn: &Connection,
    sql: &str,
    read: impl Fn(&Row<'_>) -> rusqlite::Result<R>,
    key: impl Fn(&R) -> Option<String>,
    record: impl Fn(R) -> Result<T>,
) -> Result<HashMap<String, Vec<T>>> {
    let mut statement = conn.prepare(sql)?;
    let mut groups: HashMap<String, Vec<T>> = HashMap::new();
    for row in statement.query_map([], read)? {
        let row = row?;
        if let Some(key) = key(&row) {
            groups.entry(key).or_default().push(record(row)?);
        }
    }
    Ok(groups)
}
