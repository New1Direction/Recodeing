//! Pressings: pages agents publish, kept with every version, served sandboxed on this Mac.
//!
//! The design is `docs/design/2026-12-04-pressings.md`; the contract agents use is
//! `spec/recode-pressing-v1.md`.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`db`] | The database file and its migrations |
//! | [`ids`] | Pressing ids |
//! | [`blobs`] | File contents, stored once each by hash |
//! | [`files`] | Rules for paths, sizes, media types and HTML |
//! | [`publish`] | Publishing and versions |
//! | [`edit`] | Text edits of one file |
//! | [`read`] | Lists, details, reading and restoring |
//! | [`delete`] | Delete requests, confirmed deletes and purging |
//! | [`contract`] | The tools of `recode-pressing@v1` |
//! | [`ops`] | The JSON operations behind the tools |
//! | [`csp`] | The page sandbox and the guide for writing pages |
//! | [`panel`] | What a page that Home shows asks to read |
//! | [`instance`] | One server per data folder: port, lock, token, start-up |
//! | [`serve`] | `recode press serve`: content, gallery and API |
//! | [`mcp`] | `recode press mcp`: the tools over MCP |

pub mod blobs;
pub mod contract;
pub mod csp;
pub mod db;
pub mod delete;
pub mod edit;
mod error;
pub mod files;
pub mod ids;
pub mod instance;
pub mod mcp;
pub mod ops;
pub mod panel;
pub mod plugin;
pub mod plugin_store;
#[cfg(feature = "labs")]
pub mod proof_card;
#[cfg(feature = "labs")]
pub mod proof_png;
pub mod publish;
pub mod read;
pub mod serve;

pub use delete::PurgeReport;
pub use error::PressError;
pub use ids::PressingId;
pub use publish::{Kind, NewFile, PublishRequest, Published};
pub use read::{Detail, FileInfo, FileRef, Summary, TextPart, VersionInfo};

use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// The pressings store of one data folder.
pub struct Press {
    dir: PathBuf,
    conn: Mutex<Connection>,
}

impl Press {
    /// Open the store under `data_dir` (Recodeing's data folder), creating
    /// `<data_dir>/pressings/` with mode `0700` if needed.
    pub fn open(data_dir: &Path) -> Result<Press, PressError> {
        let dir = data_dir.join("pressings");
        create_private_dir(&dir)?;
        let conn = db::open(&dir.join("pressings.db"))?;
        Ok(Press {
            dir,
            conn: Mutex::new(conn),
        })
    }

    /// The pressings folder, `<data_dir>/pressings`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// SQLite's `data_version`: it changes when another connection commits.
    pub fn data_version(&self) -> Result<i64, PressError> {
        Ok(self
            .conn()
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves the connection usable: SQLite rolls back any
        // open transaction when it is dropped, and no Rust state lives beside it.
        self.conn
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

pub(crate) fn create_private_dir(dir: &Path) -> Result<(), PressError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
