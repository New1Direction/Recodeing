//! The `bot_releases` table: immutable release ledger for the serialized release queue.

use super::{clean, clean_json, from_json, opt_int, to_json};
use crate::cloud_model::{DeliveryMode, Release, ReleaseState};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::new_id;
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLUMNS: &str = "id, bot_id, task_id, state, delivery_mode, target, base_commit, \
    source_commit, integrated_commit, deployment_id, staged_url, production_url, \
    previous_deployment_id, health_json, evidence_json, failure, attempts, created_at_ms, \
    updated_at_ms, promoted_at_ms, rolled_back_at_ms";

struct RawRelease {
    release: Release,
    state: String,
    delivery_mode: String,
    health: String,
    evidence: String,
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<RawRelease> {
    Ok(RawRelease {
        release: Release {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            task_id: row.get(2)?,
            state: ReleaseState::Queued,
            delivery_mode: DeliveryMode::PrOnly,
            target: row.get(5)?,
            base_commit: row.get(6)?,
            source_commit: row.get(7)?,
            integrated_commit: row.get(8)?,
            deployment_id: row.get(9)?,
            staged_url: row.get(10)?,
            production_url: row.get(11)?,
            previous_deployment_id: row.get(12)?,
            health: serde_json::Value::Null,
            evidence: serde_json::Value::Null,
            failure: row.get(15)?,
            attempts: row.get(16)?,
            created_at_ms: row.get(17)?,
            updated_at_ms: row.get(18)?,
            promoted_at_ms: row.get(19)?,
            rolled_back_at_ms: row.get(20)?,
        },
        state: row.get(3)?,
        delivery_mode: row.get(4)?,
        health: row.get(13)?,
        evidence: row.get(14)?,
    })
}

fn parse_mode(raw: &str) -> Result<DeliveryMode> {
    match raw {
        "pr_only" => Ok(DeliveryMode::PrOnly),
        "staged_promote" => Ok(DeliveryMode::StagedPromote),
        "auto_deploy" => Ok(DeliveryMode::AutoDeploy),
        other => Err(BotsError::invalid(format!(
            "unknown delivery mode `{other}`"
        ))),
    }
}

fn finish(raw: RawRelease) -> Result<Release> {
    Ok(Release {
        state: ReleaseState::parse(&raw.state)?,
        delivery_mode: parse_mode(&raw.delivery_mode)?,
        health: from_json(&raw.health)?,
        evidence: from_json(&raw.evidence)?,
        ..raw.release
    })
}

/// Parameters to enqueue a new release for an accepted task.
#[derive(Clone, Debug)]
pub struct NewRelease<'a> {
    pub bot_id: &'a str,
    pub task_id: &'a str,
    pub delivery_mode: DeliveryMode,
    pub target: &'a str,
    pub base_commit: &'a str,
    pub source_commit: &'a str,
    pub evidence: serde_json::Value,
}

/// Create a release record for `task_id`, or return the existing one (idempotent per task).
pub fn create_or_get(conn: &Connection, new: &NewRelease<'_>) -> Result<Release> {
    if let Some(existing) = find_by_task(conn, new.task_id)? {
        return Ok(existing);
    }
    let id = new_id("rel");
    let now = now_ms();
    conn.execute(
        &format!(
            "INSERT INTO bot_releases ({COLUMNS}) VALUES (?1,?2,?3,'queued',?4,?5,?6,?7,\
             NULL,NULL,NULL,NULL,NULL,'{{}}',?8,NULL,0,?9,?9,NULL,NULL)"
        ),
        params![
            id,
            new.bot_id,
            new.task_id,
            new.delivery_mode.as_str(),
            clean(new.target),
            new.base_commit,
            new.source_commit,
            to_json(&clean_json(&new.evidence))?,
            now,
        ],
    )?;
    get(conn, &id)
}

pub fn get(conn: &Connection, id: &str) -> Result<Release> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_releases WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(raw.ok_or_else(|| BotsError::not_found("release", id))?)
}

pub fn find_by_task(conn: &Connection, task_id: &str) -> Result<Option<Release>> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_releases WHERE task_id = ?1"),
            [task_id],
            from_row,
        )
        .optional()?;
    raw.map(finish).transpose()
}

/// Every release of a bot, newest first.
pub fn list(conn: &Connection, bot_id: &str) -> Result<Vec<Release>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_releases WHERE bot_id = ?1 ORDER BY created_at_ms DESC, rowid DESC"
    ))?;
    let rows = stmt.query_map([bot_id], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Releases of a bot currently in any of `states`, FIFO order.
pub fn list_in(conn: &Connection, bot_id: &str, states: &[ReleaseState]) -> Result<Vec<Release>> {
    if states.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders: Vec<String> = (0..states.len()).map(|i| format!("?{}", i + 2)).collect();
    let sql = format!(
        "SELECT {COLUMNS} FROM bot_releases WHERE bot_id = ?1 AND state IN ({}) ORDER BY created_at_ms, rowid",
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

/// Count of active releases across all bots (used for cloud status).
pub fn count_active(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bot_releases WHERE state IN \
         ('queued','integrating','staging','awaiting_promote','promoting','checking_health','rolling_back')",
        [],
        |r| r.get(0),
    )?)
}

/// Guarded state transition.
pub fn transition(conn: &Connection, id: &str, from: ReleaseState, to: ReleaseState) -> Result<()> {
    if !from.can_move_to(to) {
        return Err(BotsError::Conflict(format!(
            "release {id} cannot move from {} to {}",
            from.as_str(),
            to.as_str()
        )));
    }
    let changed = conn.execute(
        "UPDATE bot_releases SET state = ?3, updated_at_ms = ?4 WHERE id = ?1 AND state = ?2",
        params![id, from.as_str(), to.as_str(), now_ms()],
    )?;
    if changed != 1 {
        return Err(BotsError::Conflict(format!(
            "release {id} changed before moving from {} to {}",
            from.as_str(),
            to.as_str()
        )));
    }
    Ok(())
}

pub fn set_integrated(conn: &Connection, id: &str, integrated_commit: &str) -> Result<()> {
    conn.execute(
        "UPDATE bot_releases SET integrated_commit = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, integrated_commit, now_ms()],
    )?;
    Ok(())
}

pub fn set_staged(
    conn: &Connection,
    id: &str,
    deployment_id: &str,
    staged_url: &str,
    previous_deployment_id: Option<&str>,
    health: &serde_json::Value,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_releases SET deployment_id = ?2, staged_url = ?3, \
         previous_deployment_id = ?4, health_json = ?5, attempts = attempts + 1, \
         updated_at_ms = ?6 WHERE id = ?1",
        params![
            id,
            clean(deployment_id),
            clean(staged_url),
            previous_deployment_id.map(clean),
            to_json(&clean_json(health))?,
            now_ms(),
        ],
    )?;
    Ok(())
}

pub fn set_live(
    conn: &Connection,
    id: &str,
    production_url: &str,
    health: &serde_json::Value,
    promoted_at_ms: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_releases SET state = 'live', production_url = ?2, health_json = ?3, \
         promoted_at_ms = ?4, failure = NULL, updated_at_ms = ?5 WHERE id = ?1",
        params![
            id,
            clean(production_url),
            to_json(&clean_json(health))?,
            opt_int(Some(promoted_at_ms)),
            now_ms(),
        ],
    )?;
    Ok(())
}

pub fn set_rolled_back(
    conn: &Connection,
    id: &str,
    reason: &str,
    health: &serde_json::Value,
    rolled_back_at_ms: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_releases SET state = 'rolled_back', failure = ?2, health_json = ?3, \
         rolled_back_at_ms = ?4, updated_at_ms = ?5 WHERE id = ?1",
        params![
            id,
            clean(reason),
            to_json(&clean_json(health))?,
            opt_int(Some(rolled_back_at_ms)),
            now_ms(),
        ],
    )?;
    Ok(())
}

pub fn fail(conn: &Connection, id: &str, from: ReleaseState, reason: &str) -> Result<()> {
    transition(conn, id, from, ReleaseState::Failed)?;
    conn.execute(
        "UPDATE bot_releases SET failure = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, clean(reason), now_ms()],
    )?;
    Ok(())
}
