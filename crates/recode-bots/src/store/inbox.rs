//! The `bot_inbox` table: Needs-you items.
//!
//! An approval is bound to the exact action it approves: `action_hash` is the SHA-256 of the
//! canonical JSON of the action (task, repository, branch, base and head commits, patch hash).
//! When the task changes, the hash no longer matches and the item is marked stale.

use super::{clean, clean_json, from_json, opt_int, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::{InboxItem, new_id};
use rusqlite::{Connection, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

const COLUMNS: &str = "id, bot_id, task_id, kind, state, title, why, recommendation, \
    alternatives_json, target_json, action_json, action_hash, evidence_json, after_text, \
    response_text, snooze_until_ms, created_at_ms, resolved_at_ms";

pub const KINDS: &[&str] = &[
    "review_patch",
    "promote_release",
    "decision",
    "approval",
    "access",
    "budget",
    "blocker",
];

/// Serialize with object keys sorted, whatever the map type, so the hash is stable.
pub fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::Value::String(k.clone()),
                        canonical_json(&map[k])
                    )
                })
                .collect();
            format!("{{{}}}", body.join(","))
        }
        serde_json::Value::Array(items) => {
            let body: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", body.join(","))
        }
        other => other.to_string(),
    }
}

/// The hash an approval is bound to.
pub fn action_hash(action: &serde_json::Value) -> String {
    hex::encode(Sha256::digest(canonical_json(action).as_bytes()))
}

struct Raw {
    item: InboxItem,
    alternatives: String,
    target: String,
    action: String,
    evidence: String,
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok(Raw {
        item: InboxItem {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            task_id: row.get(2)?,
            kind: row.get(3)?,
            state: row.get(4)?,
            title: row.get(5)?,
            why: row.get(6)?,
            recommendation: row.get(7)?,
            alternatives: Vec::new(),
            target: serde_json::Value::Null,
            action: serde_json::Value::Null,
            action_hash: row.get(11)?,
            evidence: serde_json::Value::Null,
            after_text: row.get(13)?,
            response_text: row.get(14)?,
            snooze_until_ms: row.get(15)?,
            created_at_ms: row.get(16)?,
            resolved_at_ms: row.get(17)?,
        },
        alternatives: row.get(8)?,
        target: row.get(9)?,
        action: row.get(10)?,
        evidence: row.get(12)?,
    })
}

fn finish(raw: Raw) -> Result<InboxItem> {
    Ok(InboxItem {
        alternatives: from_json(&raw.alternatives)?,
        target: from_json(&raw.target)?,
        action: from_json(&raw.action)?,
        evidence: from_json(&raw.evidence)?,
        ..raw.item
    })
}

/// A new item.
#[derive(Clone, Debug, Default)]
pub struct NewItem<'a> {
    pub bot_id: &'a str,
    pub task_id: Option<&'a str>,
    pub kind: &'a str,
    pub title: &'a str,
    pub why: &'a str,
    pub recommendation: &'a str,
    pub alternatives: Vec<String>,
    pub target: serde_json::Value,
    /// For approvals: the exact action. Its hash is stored with it.
    pub action: Option<serde_json::Value>,
    pub evidence: serde_json::Value,
    pub after_text: &'a str,
}

pub fn create(conn: &Connection, new: &NewItem<'_>) -> Result<InboxItem> {
    if !KINDS.contains(&new.kind) {
        return Err(BotsError::invalid(format!("inbox kind `{}`", new.kind)));
    }
    if new.title.trim().is_empty() {
        return Err(BotsError::invalid("a Needs-you item needs a title"));
    }
    let id = new_id("ask");
    let action = new.action.clone().unwrap_or_else(|| serde_json::json!({}));
    let hash = new.action.as_ref().map(action_hash);
    conn.execute(
        &format!(
            "INSERT INTO bot_inbox ({COLUMNS}) VALUES (?1,?2,?3,?4,'open',?5,?6,?7,?8,?9,?10,?11,?12,\
             ?13,NULL,NULL,?14,NULL)"
        ),
        params![
            id,
            new.bot_id,
            new.task_id,
            new.kind,
            clean(new.title.trim()),
            clean(new.why),
            clean(new.recommendation),
            to_json(&new.alternatives.iter().map(|a| clean(a)).collect::<Vec<_>>())?,
            to_json(&clean_json(&new.target))?,
            to_json(&action)?,
            hash,
            to_json(&clean_json(&new.evidence))?,
            clean(new.after_text),
            now_ms(),
        ],
    )?;
    get(conn, &id)
}

pub fn get(conn: &Connection, id: &str) -> Result<InboxItem> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_inbox WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(raw.ok_or_else(|| BotsError::not_found("Needs-you item", id))?)
}

/// Items, newest first. `bot_id = None` lists every bot. `pending_only` keeps items that still
/// need an answer (open, or snoozed).
pub fn list(conn: &Connection, bot_id: Option<&str>, pending_only: bool) -> Result<Vec<InboxItem>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_inbox WHERE (?1 IS NULL OR bot_id = ?1) \
         AND (?2 = 0 OR state IN ('open', 'snoozed')) ORDER BY created_at_ms DESC LIMIT 500"
    ))?;
    let rows = stmt.query_map(params![bot_id, pending_only as i64], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Items that need an answer now: open, or snoozed until a time that has passed.
pub fn count_needing_you(conn: &Connection, bot_id: Option<&str>, now: i64) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bot_inbox WHERE (?1 IS NULL OR bot_id = ?1) AND \
         (state = 'open' OR (state = 'snoozed' AND COALESCE(snooze_until_ms, 0) <= ?2))",
        params![bot_id, now],
        |r| r.get(0),
    )?)
}

/// Pending items attached to a task.
pub fn pending_for_task(conn: &Connection, task_id: &str) -> Result<Vec<InboxItem>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_inbox WHERE task_id = ?1 AND state IN ('open', 'snoozed') \
         ORDER BY created_at_ms"
    ))?;
    let rows = stmt.query_map([task_id], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Close a pending item with `state`. Fails if it was already answered.
pub fn resolve(conn: &Connection, id: &str, state: &str, response: Option<&str>) -> Result<()> {
    let changed = conn.execute(
        "UPDATE bot_inbox SET state = ?2, response_text = ?3, resolved_at_ms = ?4 \
         WHERE id = ?1 AND state IN ('open', 'snoozed')",
        params![id, state, response.map(clean), now_ms()],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(BotsError::Conflict(format!(
            "Needs-you item {id} was already answered"
        )))
    }
}

pub fn snooze(conn: &Connection, id: &str, until_ms: i64) -> Result<()> {
    let changed = conn.execute(
        "UPDATE bot_inbox SET state = 'snoozed', snooze_until_ms = ?2 \
         WHERE id = ?1 AND state IN ('open', 'snoozed')",
        params![id, opt_int(Some(until_ms))],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(BotsError::Conflict(format!(
            "Needs-you item {id} was already answered"
        )))
    }
}

/// Withdraw every pending item of a task (it was cancelled or replaced) with `state`
/// (`stale` or `withdrawn`). Returns how many changed.
pub fn close_for_task(conn: &Connection, task_id: &str, state: &str, why: &str) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE bot_inbox SET state = ?2, response_text = ?3, resolved_at_ms = ?4 \
         WHERE task_id = ?1 AND state IN ('open', 'snoozed')",
        params![task_id, state, clean(why), now_ms()],
    )?)
}

/// Whether an open item of `kind` with the same title already exists (avoid duplicates from
/// a controller that notices the same problem on every pass).
pub fn has_pending(conn: &Connection, bot_id: &str, kind: &str, title: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_inbox WHERE bot_id = ?1 AND kind = ?2 AND title = ?3 \
         AND state IN ('open', 'snoozed'))",
        params![bot_id, kind, clean(title.trim())],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;
    use serde_json::json;

    #[test]
    fn hash_ignores_key_order_and_changes_with_content() {
        let a = json!({"task": "t", "patch": "p1", "base": "b"});
        let b = json!({"base": "b", "patch": "p1", "task": "t"});
        let c = json!({"base": "b", "patch": "p2", "task": "t"});
        assert_eq!(action_hash(&a), action_hash(&b));
        assert_ne!(action_hash(&a), action_hash(&c));
    }

    #[test]
    fn items_resolve_once_and_count() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let item = create(
            &conn,
            &NewItem {
                bot_id: &bot.id,
                task_id: Some("task_1"),
                kind: "review_patch",
                title: "Review the README fix",
                action: Some(json!({"task": "task_1"})),
                ..NewItem::default()
            },
        )
        .unwrap();
        assert!(item.action_hash.is_some());
        assert_eq!(count_needing_you(&conn, None, now_ms()).unwrap(), 1);
        snooze(&conn, &item.id, now_ms() + 60_000).unwrap();
        assert_eq!(count_needing_you(&conn, None, now_ms()).unwrap(), 0);
        assert_eq!(
            count_needing_you(&conn, None, now_ms() + 120_000).unwrap(),
            1
        );
        resolve(&conn, &item.id, "approved", None).unwrap();
        assert!(resolve(&conn, &item.id, "rejected", None).is_err());
        assert_eq!(close_for_task(&conn, "task_1", "stale", "x").unwrap(), 0);
    }
}
