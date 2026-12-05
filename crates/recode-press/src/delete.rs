//! Deletes. An agent can only ask; the person confirms in the gallery. A confirmed delete hides
//! the pressing for 30 days, during which it can be brought back; then `purge` removes its rows
//! and every blob no remaining version names.

use crate::{Press, PressError, PressingId, publish};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

/// How long a confirmed delete can be undone.
pub const PURGE_AFTER_MS: i64 = 30 * 86_400_000;
/// A blob written this recently is never removed: a publish stores its blobs before it commits
/// the version that names them.
pub const BLOB_GRACE_MS: i64 = 3_600_000;

/// What a purge removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PurgeReport {
    pub pressings: usize,
    pub blobs: usize,
}

impl Press {
    /// Ask the person to delete a pressing. Nothing is hidden until they confirm.
    pub fn request_delete(&self, id: &PressingId, author: &str) -> Result<(), PressError> {
        publish::check_text("author", author, 1, publish::MAX_LABEL_CHARS)?;
        self.update_alive(
            "UPDATE pressings SET delete_requested_by = ?2 WHERE id = ?1 AND deleted_at_ms IS NULL",
            id,
            Some(author.trim()),
        )
    }

    /// Turn down a delete request.
    pub fn keep(&self, id: &PressingId) -> Result<(), PressError> {
        self.update_alive(
            "UPDATE pressings SET delete_requested_by = NULL WHERE id = ?1 AND deleted_at_ms IS NULL",
            id,
            None,
        )
    }

    /// Delete a pressing: it is hidden now and purged 30 days after `now_ms`.
    pub fn confirm_delete(&self, id: &PressingId, now_ms: i64) -> Result<(), PressError> {
        let changed = self.conn().execute(
            "UPDATE pressings SET deleted_at_ms = ?2, delete_requested_by = NULL
             WHERE id = ?1 AND deleted_at_ms IS NULL",
            (id.as_str(), now_ms),
        )?;
        found(changed)
    }

    /// Bring back a deleted pressing that has not been purged.
    pub fn undelete(&self, id: &PressingId) -> Result<(), PressError> {
        let changed = self.conn().execute(
            "UPDATE pressings SET deleted_at_ms = NULL WHERE id = ?1 AND deleted_at_ms IS NOT NULL",
            [id.as_str()],
        )?;
        found(changed)
    }

    /// Remove pressings deleted more than 30 days before `now_ms`, then every blob no remaining
    /// version names, except blobs written in the hour before `now_ms`.
    pub fn purge(&self, now_ms: i64) -> Result<PurgeReport, PressError> {
        let (pressings, named) = self.purge_rows(now_ms)?;
        let blobs = remove_unnamed_blobs(self.dir(), &named, now_ms - BLOB_GRACE_MS)?;
        Ok(PurgeReport { pressings, blobs })
    }

    fn update_alive(
        &self,
        sql: &str,
        id: &PressingId,
        value: Option<&str>,
    ) -> Result<(), PressError> {
        let conn = self.conn();
        let changed = match value {
            Some(value) => conn.execute(sql, (id.as_str(), value))?,
            None => conn.execute(sql, [id.as_str()])?,
        };
        found(changed)
    }

    /// Delete the rows of old deletes, in one transaction, and return how many pressings went
    /// and the hashes every remaining version names.
    fn purge_rows(&self, now_ms: i64) -> Result<(usize, HashSet<String>), PressError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let cutoff = now_ms - PURGE_AFTER_MS;
        let old = "SELECT id FROM pressings WHERE deleted_at_ms IS NOT NULL AND deleted_at_ms < ?1";
        tx.execute(
            &format!("DELETE FROM version_files WHERE pressing_id IN ({old})"),
            [cutoff],
        )?;
        tx.execute(
            &format!("DELETE FROM versions WHERE pressing_id IN ({old})"),
            [cutoff],
        )?;
        let pressings = tx.execute(
            "DELETE FROM pressings WHERE deleted_at_ms IS NOT NULL AND deleted_at_ms < ?1",
            [cutoff],
        )?;
        let named = {
            let mut stmt = tx.prepare("SELECT DISTINCT sha256 FROM version_files")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<HashSet<_>, _>>()?
        };
        tx.commit()?;
        Ok((pressings, named))
    }
}

fn found(changed: usize) -> Result<(), PressError> {
    if changed == 0 {
        Err(PressError::NotFound)
    } else {
        Ok(())
    }
}

/// Remove blob files (and leftover temporary files) that `named` does not hold and that were
/// last written before `written_before_ms`. Runs after the rows are committed.
fn remove_unnamed_blobs(
    dir: &Path,
    named: &HashSet<String>,
    written_before_ms: i64,
) -> Result<usize, PressError> {
    let root = dir.join("blobs");
    if !root.exists() {
        return Ok(0);
    }
    let mut removed = 0;
    for prefix in std::fs::read_dir(&root)? {
        let prefix = prefix?.path();
        if !prefix.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&prefix)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_blob = name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit());
            let is_leftover = name.starts_with(".tmp-");
            if !(is_blob && !named.contains(&name) || is_leftover) {
                continue;
            }
            if written_ms(&entry.path())? >= written_before_ms {
                continue;
            }
            std::fs::remove_file(entry.path())?;
            removed += usize::from(is_blob);
        }
    }
    Ok(removed)
}

fn written_ms(path: &Path) -> Result<i64, PressError> {
    let modified = std::fs::metadata(path)?.modified()?;
    let since = modified
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    Ok(i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}
