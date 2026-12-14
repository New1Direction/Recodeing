//! The `bot_tasks` table. State changes go through [`transition`], which refuses moves the state
//! machine does not allow and moves that race with another writer.

use super::{clean, clean_json, from_json, opt_int, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::{BotLimits, Outcomes, Task, TaskSpec, TaskState, new_id};
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLUMNS: &str = "id, bot_id, key, kind, mode, origin, title, objective, acceptance_json, context, \
    evidence_json, write_scope_json, depends_json, inputs_json, state, outcomes_json, base_commit, \
    branch, head_commit, patch_sha256, changed_files_json, attempt, max_attempts, max_requests, \
    max_runtime_ms, next_attempt_at_ms, failure, correlation, created_at_ms, updated_at_ms";

struct RawTask {
    task: Task,
    json: [String; 7],
    state: String,
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<RawTask> {
    Ok(RawTask {
        task: Task {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            key: row.get(2)?,
            kind: row.get(3)?,
            mode: row.get(4)?,
            origin: row.get(5)?,
            title: row.get(6)?,
            objective: row.get(7)?,
            acceptance: Vec::new(),
            context: row.get(9)?,
            evidence: Vec::new(),
            write_scope: Vec::new(),
            depends_on: Vec::new(),
            inputs: Vec::new(),
            state: TaskState::Queued,
            outcomes: Outcomes::default(),
            base_commit: row.get(16)?,
            branch: row.get(17)?,
            head_commit: row.get(18)?,
            patch_sha256: row.get(19)?,
            changed_files: Vec::new(),
            attempt: row.get(21)?,
            max_attempts: row.get(22)?,
            max_requests: row.get(23)?,
            max_runtime_ms: row.get(24)?,
            next_attempt_at_ms: row.get(25)?,
            failure: row.get(26)?,
            correlation: row.get(27)?,
            created_at_ms: row.get(28)?,
            updated_at_ms: row.get(29)?,
        },
        json: [
            row.get(8)?,
            row.get(10)?,
            row.get(11)?,
            row.get(12)?,
            row.get(13)?,
            row.get(15)?,
            row.get(20)?,
        ],
        state: row.get(14)?,
    })
}

fn finish(raw: RawTask) -> Result<Task> {
    let [
        acceptance,
        evidence,
        scope,
        depends,
        inputs,
        outcomes,
        changed,
    ] = raw.json;
    Ok(Task {
        acceptance: from_json(&acceptance)?,
        evidence: from_json(&evidence)?,
        write_scope: from_json(&scope)?,
        depends_on: from_json(&depends)?,
        inputs: from_json(&inputs)?,
        outcomes: from_json(&outcomes)?,
        changed_files: from_json(&changed)?,
        state: TaskState::parse(&raw.state)?,
        ..raw.task
    })
}

/// Where a task came from and what kind of work it is.
#[derive(Clone, Copy, Debug)]
pub struct TaskOrigin<'a> {
    /// `lead`, `user`, `schedule`, `repo_event` or `controller`.
    pub origin: &'a str,
    /// `change` (a worker edits code) or `integration` (the controller combines branches).
    pub kind: &'a str,
    pub correlation: Option<&'a str>,
}

/// Insert a task. `depends_on` must already be resolved to task ids of the same bot. A task
/// with a `key` that already exists is returned unchanged, so a repeated request is idempotent.
pub fn create(
    conn: &Connection,
    bot_id: &str,
    spec: &TaskSpec,
    inputs: &[String],
    origin: TaskOrigin<'_>,
    limits: &BotLimits,
) -> Result<Task> {
    if spec.title.trim().is_empty() || spec.objective.trim().is_empty() {
        return Err(BotsError::invalid("a task needs a title and an objective"));
    }
    if let Some(key) = &spec.key
        && let Some(existing) = find_by_key(conn, bot_id, key)?
    {
        return Ok(existing);
    }
    let mode = spec.mode.as_deref().unwrap_or("change").trim();
    if !matches!(mode, "change" | "investigate") {
        return Err(BotsError::invalid(format!(
            "unknown task mode `{mode}` (expected `change` or `investigate`)"
        )));
    }
    let max_requests = spec
        .max_requests
        .unwrap_or(limits.max_requests_per_task)
        .clamp(1, limits.max_requests_per_task);
    let now = now_ms();
    let id = new_id("task");
    let evidence: Vec<serde_json::Value> = spec.evidence.iter().map(clean_json).collect();
    conn.execute(
        &format!(
            "INSERT INTO bot_tasks ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,\
             'queued','{{}}',NULL,NULL,NULL,NULL,'[]',0,?15,?16,?17,NULL,NULL,?18,?19,?19)"
        ),
        params![
            id,
            bot_id,
            spec.key,
            origin.kind,
            mode,
            origin.origin,
            clean(spec.title.trim()),
            clean(&spec.objective),
            to_json(&spec.acceptance.iter().map(|a| clean(a)).collect::<Vec<_>>())?,
            clean(&spec.context),
            to_json(&evidence)?,
            to_json(&spec.write_scope)?,
            to_json(&spec.depends_on)?,
            to_json(&inputs)?,
            limits.max_attempts,
            max_requests,
            limits.max_task_runtime_ms,
            origin.correlation,
            now,
        ],
    )?;
    get(conn, &id)
}

pub fn get(conn: &Connection, id: &str) -> Result<Task> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_tasks WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(raw.ok_or_else(|| BotsError::not_found("task", id))?)
}

pub fn find_by_key(conn: &Connection, bot_id: &str, key: &str) -> Result<Option<Task>> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_tasks WHERE bot_id = ?1 AND key = ?2"),
            params![bot_id, key],
            from_row,
        )
        .optional()?;
    raw.map(finish).transpose()
}

/// Every task of a bot, newest first.
pub fn list(conn: &Connection, bot_id: &str) -> Result<Vec<Task>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_tasks WHERE bot_id = ?1 ORDER BY created_at_ms DESC, id"
    ))?;
    let rows = stmt.query_map([bot_id], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Tasks of a bot in one of `states`, in the order they were created.
pub fn list_in(conn: &Connection, bot_id: &str, states: &[TaskState]) -> Result<Vec<Task>> {
    if states.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders: Vec<String> = (0..states.len()).map(|i| format!("?{}", i + 2)).collect();
    let sql = format!(
        "SELECT {COLUMNS} FROM bot_tasks WHERE bot_id = ?1 AND state IN ({}) ORDER BY created_at_ms, rowid",
        placeholders.join(", ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(states.len() + 1);
    values.push(&bot_id);
    let state_strs: Vec<&'static str> = states.iter().map(|s| s.as_str()).collect();
    for s in &state_strs {
        values.push(s);
    }
    let rows = stmt.query_map(rusqlite::params_from_iter(values), from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Tasks that are not finished.
pub fn count_open(conn: &Connection, bot_id: &str) -> Result<u32> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bot_tasks WHERE bot_id = ?1 AND state NOT IN ('succeeded', 'failed', 'cancelled')",
        [bot_id],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Move a task from `from` to `to`. Fails when the move is not allowed or when the task is no
/// longer in `from` (someone else moved it first).
pub fn transition(conn: &Connection, id: &str, from: TaskState, to: TaskState) -> Result<()> {
    if !from.can_move_to(to) {
        return Err(BotsError::Conflict(format!(
            "task {id} cannot move from {} to {}",
            from.as_str(),
            to.as_str()
        )));
    }
    let changed = conn.execute(
        "UPDATE bot_tasks SET state = ?3, updated_at_ms = ?4 WHERE id = ?1 AND state = ?2",
        params![id, from.as_str(), to.as_str(), now_ms()],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(BotsError::Conflict(format!(
            "task {id} is no longer {}",
            from.as_str()
        )))
    }
}

/// Record a failure reason (redacted) alongside a transition.
pub fn fail(conn: &Connection, id: &str, from: TaskState, reason: &str) -> Result<()> {
    transition(conn, id, from, TaskState::Failed)?;
    set_failure(conn, id, Some(reason))
}

pub fn set_failure(conn: &Connection, id: &str, reason: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE bot_tasks SET failure = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, reason.map(clean), now_ms()],
    )?;
    Ok(())
}

pub fn set_outcomes(conn: &Connection, id: &str, outcomes: &Outcomes) -> Result<()> {
    conn.execute(
        "UPDATE bot_tasks SET outcomes_json = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, to_json(outcomes)?, now_ms()],
    )?;
    Ok(())
}

/// Record the environment a worker attempt got.
pub fn set_workspace(
    conn: &Connection,
    id: &str,
    base_commit: &str,
    branch: &str,
    attempt: u32,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_tasks SET base_commit = COALESCE(base_commit, ?2), branch = ?3, attempt = ?4, \
         next_attempt_at_ms = NULL, updated_at_ms = ?5 WHERE id = ?1",
        params![id, base_commit, branch, attempt, now_ms()],
    )?;
    Ok(())
}

/// Record which attempt this is without changing the workspace.
pub fn set_workspace_attempt(conn: &Connection, id: &str, attempt: u32) -> Result<()> {
    conn.execute(
        "UPDATE bot_tasks SET attempt = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, attempt, now_ms()],
    )?;
    Ok(())
}

/// Record the patch a worker produced.
pub fn set_patch(
    conn: &Connection,
    id: &str,
    head_commit: Option<&str>,
    patch_sha256: Option<&str>,
    changed_files: &[String],
) -> Result<()> {
    conn.execute(
        "UPDATE bot_tasks SET head_commit = ?2, patch_sha256 = ?3, changed_files_json = ?4, \
         updated_at_ms = ?5 WHERE id = ?1",
        params![
            id,
            head_commit,
            patch_sha256,
            to_json(&changed_files)?,
            now_ms()
        ],
    )?;
    Ok(())
}

/// Ask for another attempt after `at_ms` (environment failures only).
pub fn schedule_retry(conn: &Connection, id: &str, at_ms: Option<i64>) -> Result<()> {
    conn.execute(
        "UPDATE bot_tasks SET next_attempt_at_ms = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, opt_int(at_ms), now_ms()],
    )?;
    Ok(())
}

/// Add reviewer feedback to a task before it runs again.
pub fn append_context(conn: &Connection, id: &str, note: &str) -> Result<()> {
    let task = get(conn, id)?;
    let context = if task.context.is_empty() {
        clean(note)
    } else {
        clean(&format!("{}\n\n{note}", task.context))
    };
    conn.execute(
        "UPDATE bot_tasks SET context = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, context, now_ms()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;

    fn origin() -> TaskOrigin<'static> {
        TaskOrigin {
            origin: "lead",
            kind: "change",
            correlation: None,
        }
    }

    #[test]
    fn keyed_create_is_idempotent_and_transitions_are_guarded() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let spec = TaskSpec {
            key: Some("fix-readme".into()),
            title: "Fix README".into(),
            objective: "Correct the typo".into(),
            ..TaskSpec::default()
        };
        let a = create(&conn, &bot.id, &spec, &[], origin(), &bot.limits).unwrap();
        let b = create(&conn, &bot.id, &spec, &[], origin(), &bot.limits).unwrap();
        assert_eq!(a.id, b.id);
        transition(&conn, &a.id, TaskState::Queued, TaskState::Provisioning).unwrap();
        // A stale writer that still thinks the task is queued loses.
        assert!(transition(&conn, &a.id, TaskState::Queued, TaskState::Provisioning).is_err());
        // Skipping verification is refused.
        assert!(transition(&conn, &a.id, TaskState::Provisioning, TaskState::Succeeded).is_err());
        fail(&conn, &a.id, TaskState::Provisioning, "git broke").unwrap();
        let failed = get(&conn, &a.id).unwrap();
        assert_eq!(failed.state, TaskState::Failed);
        assert_eq!(failed.failure.as_deref(), Some("git broke"));
    }
}
