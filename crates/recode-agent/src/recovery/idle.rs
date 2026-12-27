//! Whether a project's files may move now. Not while a turn works there: its files would change under
//! it, and its own copies would then hold what moved as its work.

use crate::turn_undo::{HoldError, hold_files};
use recode_core::Coded;
use recode_core::names::DATABASE_FILE;
use recode_store::{Store, StoreError};
use std::path::Path;

/// Why the files stay as they are for now.
#[derive(Debug, thiserror::Error)]
pub enum NotIdle {
    #[error(transparent)]
    Held(#[from] HoldError),
    #[error("cannot tell whether a turn is running here, so nothing was changed: {0}")]
    Unknown(#[from] StoreError),
    #[error("cannot tell whether a turn is running here, so nothing was changed: {0}")]
    Database(#[from] std::io::Error),
}

impl Coded for NotIdle {
    fn code(&self) -> &'static str {
        match self {
            Self::Held(error) => error.code(),
            Self::Unknown(error) => error.code(),
            Self::Database(_) => "project_error",
        }
    }
}

/// Refused while a turn runs in the project `root`. `doing` says what for.
///
/// A turn has a record beside the copies of its files, and whoever moves files looks there again when
/// nobody else can move or begin any more. A turn of 1.31.0 or earlier is only in the saved
/// conversations: in `store`, or for a chat that is not saved in the database beside the `copies`.
pub(crate) fn require_idle(
    root: &Path,
    copies: &Path,
    store: Option<&Store>,
    doing: &'static str,
) -> Result<(), NotIdle> {
    drop(hold_files(root, copies, doing)?);
    match store {
        Some(store) => idle_in(store, root, doing),
        None => {
            let database = copies.with_file_name(DATABASE_FILE);
            if !database.try_exists()? {
                return Ok(());
            }
            idle_in(&Store::open(database)?, root, doing)
        }
    }
}

fn idle_in(store: &Store, root: &Path, doing: &'static str) -> Result<(), NotIdle> {
    // From here on a turn that counts as running has a living process.
    store.recover()?;
    if store.is_running_in(&root.to_string_lossy())? {
        return Err(HoldError::TurnRunning(doing).into());
    }
    Ok(())
}
