//! SQLite WAL persistence for Worktree Kanban threads and inline `@file:line` diff review comments
//! (`<data_dir>/worktrees.db`).

use super::WorktreeThread;
use recode_core::Coded;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_COMMENT_BYTES: usize = 4096;
const MAX_COMMENTS_PER_TARGET: usize = 200;

/// Typed, coded error returned by the SQLite worktree & diff-comment store.
#[derive(Debug, thiserror::Error)]
pub(crate) enum WorktreeStoreError {
    #[error("worktree store invalid input: {0}")]
    Invalid(String),
    #[error("worktree store item not found: {0}")]
    NotFound(String),
    #[error("worktree store limit reached: {0}")]
    Limit(String),
    #[error("worktree store IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("worktree store SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("worktree store JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl Coded for WorktreeStoreError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "worktree_store_invalid",
            Self::NotFound(_) => "worktree_store_not_found",
            Self::Limit(_) => "worktree_store_limit",
            Self::Io(_) => "worktree_store_io",
            Self::Sqlite(_) => "worktree_store_sqlite",
            Self::Json(_) => "worktree_store_json",
        }
    }
}

/// One inline `@file:line` diff review comment persisted for `"workspace"` or a worktree thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DiffComment {
    pub(crate) id: String,
    pub(crate) target_id: String,
    pub(crate) file_path: String,
    pub(crate) line_num: u32,
    pub(crate) body: String,
    pub(crate) resolved: bool,
    pub(crate) created_ms: u64,
}

/// Per-data-dir SQLite WAL database persisting worktree threads and inline diff review comments.
pub(crate) struct WorktreeStore {
    conn: Connection,
}

impl WorktreeStore {
    pub(crate) fn open(data_dir: &Path) -> Result<Self, WorktreeStoreError> {
        fs::create_dir_all(data_dir)?;
        let path: PathBuf = data_dir.join("worktrees.db");
        let conn = Connection::open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS worktree_threads (
                 id TEXT PRIMARY KEY,
                 project_root TEXT NOT NULL DEFAULT '',
                 payload_json TEXT NOT NULL,
                 updated_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_wt_updated ON worktree_threads(updated_ms DESC);
             CREATE TABLE IF NOT EXISTS diff_comments (
                 id TEXT PRIMARY KEY,
                 target_id TEXT NOT NULL,
                 file_path TEXT NOT NULL,
                 line_num INTEGER NOT NULL,
                 body TEXT NOT NULL,
                 resolved INTEGER NOT NULL DEFAULT 0,
                 created_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_dc_target ON diff_comments(target_id, resolved, created_ms);",
        )?;
        // Safe migration for DBs created before `project_root` was added.
        let _ = conn.execute(
            "ALTER TABLE worktree_threads ADD COLUMN project_root TEXT NOT NULL DEFAULT ''",
            [],
        );
        Ok(Self { conn })
    }

    pub(crate) fn save_thread_for_project(
        &self,
        project_root: &str,
        thread: &WorktreeThread,
    ) -> Result<(), WorktreeStoreError> {
        let payload = serde_json::to_string(thread)?;
        let updated = i64::try_from(thread.updated_at_ms).unwrap_or(i64::MAX);
        self.conn.execute(
            "INSERT INTO worktree_threads (id, project_root, payload_json, updated_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
               project_root = excluded.project_root,
               payload_json = excluded.payload_json,
               updated_ms = excluded.updated_ms",
            params![thread.id, project_root, payload, updated],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn save_thread(&self, thread: &WorktreeThread) -> Result<(), WorktreeStoreError> {
        self.save_thread_for_project("", thread)
    }

    pub(crate) fn delete_thread(&self, id: &str) -> Result<(), WorktreeStoreError> {
        self.conn
            .execute("DELETE FROM worktree_threads WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub(crate) fn load_threads_for_project(
        &self,
        project_root: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorktreeThread>, WorktreeStoreError> {
        let cap = i64::try_from(limit.clamp(1, 200)).unwrap_or(50);
        let mut out = Vec::new();
        let mut push_row = |proj_root: String, json_str: String| {
            if let Ok(mut thr) = serde_json::from_str::<WorktreeThread>(&json_str) {
                if !proj_root.is_empty() {
                    thr.project_root = PathBuf::from(proj_root);
                }
                // A thread left in `running` from a previous process is no longer live.
                if thr.status == "running" {
                    thr.status = "interrupted".to_owned();
                    thr.error =
                        Some("Previous server exited while this thread was running.".to_owned());
                }
                out.push(thr);
            }
        };
        if let Some(root) = project_root {
            let mut stmt = self.conn.prepare(
                "SELECT project_root, payload_json FROM worktree_threads
                 WHERE project_root = ?1
                 ORDER BY updated_ms DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![root, cap], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for (proj, json_str) in rows.flatten() {
                push_row(proj, json_str);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT project_root, payload_json FROM worktree_threads ORDER BY updated_ms DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![cap], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for (proj, json_str) in rows.flatten() {
                push_row(proj, json_str);
            }
        }
        Ok(out)
    }

    #[cfg(test)]
    pub(crate) fn load_threads(
        &self,
        limit: usize,
    ) -> Result<Vec<WorktreeThread>, WorktreeStoreError> {
        self.load_threads_for_project(None, limit)
    }

    pub(crate) fn add_comment(
        &self,
        target_id: &str,
        file_path: &str,
        line_num: u32,
        body: &str,
    ) -> Result<DiffComment, WorktreeStoreError> {
        let target = target_id.trim();
        let path = file_path.trim();
        let text = body.trim();
        if target.is_empty() || target.len() > 80 {
            return Err(WorktreeStoreError::Invalid("invalid target_id".to_owned()));
        }
        if path.is_empty() || path.len() > 512 || path.contains("..") {
            return Err(WorktreeStoreError::Invalid("invalid file_path".to_owned()));
        }
        if text.is_empty() || text.len() > MAX_COMMENT_BYTES {
            return Err(WorktreeStoreError::Invalid(
                "comment body must be 1..=4096 bytes".to_owned(),
            ));
        }
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM diff_comments WHERE target_id = ?1",
            params![target],
            |r| r.get(0),
        )?;
        if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_COMMENTS_PER_TARGET {
            return Err(WorktreeStoreError::Limit(format!(
                "at most {MAX_COMMENTS_PER_TARGET} comments per target"
            )));
        }
        let mut nonce = [0u8; 6];
        let _ = getrandom::fill(&mut nonce);
        let id = format!("cmt_{}", hex::encode(nonce));
        let now = now_ms();
        let now_i64 = i64::try_from(now).unwrap_or(i64::MAX);
        self.conn.execute(
            "INSERT INTO diff_comments (id, target_id, file_path, line_num, body, resolved, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![id, target, path, i64::from(line_num), text, now_i64],
        )?;
        Ok(DiffComment {
            id,
            target_id: target.to_owned(),
            file_path: path.to_owned(),
            line_num,
            body: text.to_owned(),
            resolved: false,
            created_ms: now,
        })
    }

    pub(crate) fn list_comments(
        &self,
        target_id: Option<&str>,
        only_unresolved: bool,
    ) -> Result<Vec<DiffComment>, WorktreeStoreError> {
        let mut out = Vec::new();
        let sql = match (target_id, only_unresolved) {
            (Some(_), true) => {
                "SELECT id, target_id, file_path, line_num, body, resolved, created_ms
                 FROM diff_comments WHERE target_id = ?1 AND resolved = 0
                 ORDER BY created_ms ASC LIMIT 200"
            }
            (Some(_), false) => {
                "SELECT id, target_id, file_path, line_num, body, resolved, created_ms
                 FROM diff_comments WHERE target_id = ?1
                 ORDER BY created_ms ASC LIMIT 200"
            }
            (None, true) => {
                "SELECT id, target_id, file_path, line_num, body, resolved, created_ms
                 FROM diff_comments WHERE resolved = 0
                 ORDER BY created_ms DESC LIMIT 200"
            }
            (None, false) => {
                "SELECT id, target_id, file_path, line_num, body, resolved, created_ms
                 FROM diff_comments ORDER BY created_ms DESC LIMIT 200"
            }
        };
        let mut stmt = self.conn.prepare(sql)?;
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(DiffComment {
                id: r.get(0)?,
                target_id: r.get(1)?,
                file_path: r.get(2)?,
                line_num: u32::try_from(r.get::<_, i64>(3)?.max(0)).unwrap_or(0),
                body: r.get(4)?,
                resolved: r.get::<_, i64>(5)? != 0,
                created_ms: u64::try_from(r.get::<_, i64>(6)?.max(0)).unwrap_or(0),
            })
        };
        let rows = match target_id {
            Some(t) => stmt.query_map(params![t], map_row)?,
            None => stmt.query_map([], map_row)?,
        };
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub(crate) fn set_comment_resolved(
        &self,
        id: &str,
        resolved: bool,
    ) -> Result<(), WorktreeStoreError> {
        let changed = self.conn.execute(
            "UPDATE diff_comments SET resolved = ?2 WHERE id = ?1",
            params![id, i64::from(resolved)],
        )?;
        if changed == 0 {
            return Err(WorktreeStoreError::NotFound(id.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn resolve_all_for_target(
        &self,
        target_id: &str,
    ) -> Result<usize, WorktreeStoreError> {
        let changed = self.conn.execute(
            "UPDATE diff_comments SET resolved = 1 WHERE target_id = ?1 AND resolved = 0",
            params![target_id],
        )?;
        Ok(changed)
    }

    pub(crate) fn delete_comment(&self, id: &str) -> Result<(), WorktreeStoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM diff_comments WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(WorktreeStoreError::NotFound(id.to_owned()));
        }
        Ok(())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_thread(id: &str, status: &str) -> WorktreeThread {
        WorktreeThread {
            id: id.to_owned(),
            title: "Fix bug".to_owned(),
            prompt: "Fix the bug".to_owned(),
            branch: "recode/fix-1".to_owned(),
            worktree_path: "/tmp/wt".to_owned(),
            project_root: PathBuf::from("/tmp/project"),
            isolated_worktree: true,
            status: status.to_owned(),
            model: "mock".to_owned(),
            mode: "smart".to_owned(),
            strategy: "single".to_owned(),
            verify_command: None,
            verify_status: "passed".to_owned(),
            verify_output: String::new(),
            review_status: "clean".to_owned(),
            review_findings: Vec::new(),
            model_findings: Vec::new(),
            attempts: Vec::new(),
            human_verdict: None,
            preference_pairs_recorded: 0,
            base_commit: None,
            created_at_ms: 1000,
            updated_at_ms: 2000,
            diff_added: 12,
            diff_removed: 3,
            diff_files: 2,
            output_tail: String::new(),
            error: None,
            access_note: None,
            copy_note: None,
        }
    }

    #[test]
    fn threads_and_inline_diff_comments_persist_across_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let store = WorktreeStore::open(tmp.path()).unwrap();
            store
                .save_thread(&sample_thread("thr-1", "verified_ready"))
                .unwrap();
            store
                .save_thread(&sample_thread("thr-2", "running"))
                .unwrap();
            let c = store
                .add_comment("thr-1", "src/lib.rs", 42, "Handle empty input here")
                .unwrap();
            assert!(!c.resolved);
        }

        // Reopen fresh connection (simulating server restart).
        let store = WorktreeStore::open(tmp.path()).unwrap();
        let threads = store.load_threads(20).unwrap();
        assert_eq!(threads.len(), 2);
        let t1 = threads.iter().find(|t| t.id == "thr-1").unwrap();
        let t2 = threads.iter().find(|t| t.id == "thr-2").unwrap();
        assert_eq!(t1.status, "verified_ready");
        assert_eq!(t2.status, "interrupted");

        let comments = store.list_comments(Some("thr-1"), true).unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].file_path, "src/lib.rs");
        assert_eq!(comments[0].line_num, 42);

        store.set_comment_resolved(&comments[0].id, true).unwrap();
        assert!(store.list_comments(Some("thr-1"), true).unwrap().is_empty());
    }
}
