//! The `bot_artifacts` table: files a run produced (patch, logs, verification output, summary).
//! The content lives in the task folder; the row records where, its hash and its size.

use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::new_id;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Artifact {
    pub id: String,
    pub bot_id: String,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    /// `patch`, `summary`, `verification`, `stdout`, `stderr`, `conflict`.
    pub kind: String,
    pub label: String,
    pub path: String,
    pub sha256: String,
    pub bytes: i64,
    pub created_at_ms: i64,
}

const COLUMNS: &str =
    "id, bot_id, task_id, run_id, kind, label, path, sha256, bytes, created_at_ms";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Artifact> {
    Ok(Artifact {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        task_id: row.get(2)?,
        run_id: row.get(3)?,
        kind: row.get(4)?,
        label: row.get(5)?,
        path: row.get(6)?,
        sha256: row.get(7)?,
        bytes: row.get(8)?,
        created_at_ms: row.get(9)?,
    })
}

/// Where an artifact comes from.
#[derive(Clone, Copy, Debug)]
pub struct Owner<'a> {
    pub bot_id: &'a str,
    pub task_id: Option<&'a str>,
    pub run_id: Option<&'a str>,
}

/// Write `content` (already redacted by the caller) to `path` and record it.
pub fn write(
    conn: &Connection,
    owner: Owner<'_>,
    kind: &str,
    label: &str,
    path: &Path,
    content: &str,
) -> Result<Artifact> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    let id = new_id("art");
    conn.execute(
        &format!("INSERT INTO bot_artifacts ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)"),
        params![
            id,
            owner.bot_id,
            owner.task_id,
            owner.run_id,
            kind,
            label,
            path.to_string_lossy(),
            hex::encode(Sha256::digest(content.as_bytes())),
            content.len() as i64,
            now_ms(),
        ],
    )?;
    get(conn, &id)
}

pub fn get(conn: &Connection, id: &str) -> Result<Artifact> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM bot_artifacts WHERE id = ?1"),
        [id],
        from_row,
    )
    .optional()?
    .ok_or_else(|| BotsError::not_found("artifact", id))
}

/// Artifacts of a task, newest first.
pub fn list_for_task(conn: &Connection, task_id: &str) -> Result<Vec<Artifact>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_artifacts WHERE task_id = ?1 ORDER BY created_at_ms DESC, id"
    ))?;
    let rows = stmt.query_map([task_id], from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The newest artifact of `kind` for a task.
pub fn latest(conn: &Connection, task_id: &str, kind: &str) -> Result<Option<Artifact>> {
    Ok(list_for_task(conn, task_id)?
        .into_iter()
        .find(|a| a.kind == kind))
}

/// Read an artifact's content, at most `max` bytes, and check it was not changed on disk.
pub fn read(artifact: &Artifact, max: usize) -> Result<String> {
    let bytes = std::fs::read(&artifact.path)?;
    if hex::encode(Sha256::digest(&bytes)) != artifact.sha256 {
        return Err(BotsError::Conflict(format!(
            "artifact {} changed on disk since it was recorded",
            artifact.id
        )));
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.len() <= max {
        return Ok(text.into_owned());
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(format!(
        "{}\n[cut: {} more bytes]",
        &text[..end],
        text.len() - end
    ))
}

/// Read an artifact preserving both the command/status header and the failing tail.
///
/// Verification logs (TAP, cargo test, pytest) list passing tests first and put the actual
/// assertion error and stack trace at the end; keeping the tail lets reviewers diagnose failures
/// directly instead of only seeing early passing lines.
pub fn read_head_and_tail(artifact: &Artifact, max: usize) -> Result<String> {
    let bytes = std::fs::read(&artifact.path)?;
    if hex::encode(Sha256::digest(&bytes)) != artifact.sha256 {
        return Err(BotsError::Conflict(format!(
            "artifact {} changed on disk since it was recorded",
            artifact.id
        )));
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.len() <= max {
        return Ok(text.into_owned());
    }
    let mut head_end = (max / 4).min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let tail_budget = max.saturating_sub(head_end);
    let mut tail_start = text.len().saturating_sub(tail_budget).max(head_end);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let cut = tail_start.saturating_sub(head_end);
    Ok(format!(
        "{}\n[cut: {cut} middle bytes]\n{}",
        &text[..head_end],
        &text[tail_start..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_and_tail_preserves_exit_header_and_failure_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("verify.log");
        let mut content = String::from("$ node --test\nexit code 1\n\n");
        for i in 1..=120 {
            content.push_str(&format!("ok {i} - passing test line number {i}\n"));
        }
        content.push_str("not ok 121 - assertion mismatch in demo path\nAssertionError: boom\n");
        std::fs::write(&path, &content).unwrap();
        let artifact = Artifact {
            id: "art_test".into(),
            bot_id: "bot_1".into(),
            task_id: Some("task_1".into()),
            run_id: None,
            kind: "verification".into(),
            label: "Checks failed".into(),
            path: path.to_string_lossy().into_owned(),
            sha256: hex::encode(Sha256::digest(content.as_bytes())),
            bytes: content.len() as i64,
            created_at_ms: 0,
        };
        let excerpt = read_head_and_tail(&artifact, 400).unwrap();
        assert!(excerpt.contains("$ node --test"));
        assert!(excerpt.contains("exit code 1"));
        assert!(excerpt.contains("[cut:"));
        assert!(excerpt.contains("not ok 121 - assertion mismatch"));
        assert!(excerpt.contains("AssertionError: boom"));
    }
}
