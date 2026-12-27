//! Taking back and putting forward what a turn did to the project's files, as every front end
//! offers it: the terminal UI, the plain chat, `recode undo` and `recode redo`, and editors over
//! ACP. The steps, the refusals and the words are here once. The copies are
//! [`crate::turn_undo`]'s, and going back to a message is in `going_back.rs`.
//!
//! # Limits
//!
//! - No files move while a turn runs in the project, in any process. A turn of a program started with
//!   `--no-save` leaves no trace, so it is not seen.
//! - A turn whose process was killed goes back up to the call that was running. What that one
//!   changed is not known, and the texts here say so.
//! - What a command did outside the project's files stays done.

use crate::turn_undo::{self, TurnUndoOutcome, TurnUndoStatus, cut_off_text, missed_text};
use crate::{Agent, AgentError};
use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::state_file::StateFileError;
use recode_store::Store;
use recode_tape::redact::redact_string;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod going_back;
mod idle;
pub use going_back::{
    NOTHING_TO_GO_BACK_TO, REWIND_POINTS_SHOWN, REWIND_USAGE, RewindCommand, RewindRequest,
    RewindTo, ago, listed_points, point_line, rewind_command, short, went_back,
};
pub use idle::NotIdle;
pub(crate) use idle::require_idle;

/// Turns that `/undo list` shows in a chat, the newest first. `recode undo --list` shows all.
const LISTED: usize = 6;
/// File names in one sentence.
const NAMED: usize = 5;

/// Why files or a conversation did not go back. The message says what to do about it.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error(transparent)]
    NotIdle(#[from] NotIdle),
    #[error("cannot open `{path}`: {source}")]
    Folder {
        path: String,
        source: std::io::Error,
    },
    /// The list of turns is damaged, or cannot be read. That is not the same as an empty one.
    #[error(transparent)]
    Journal(#[from] StateFileError),
    /// Nothing was recorded, or a file was changed since.
    #[error("{message}")]
    Refused { code: &'static str, message: String },
    #[error("There are {0} messages of yours to go back to in this conversation.")]
    NoSuchMessage(usize),
    /// The files could not go back, so the conversation did not either.
    #[error(
        "{error}\nTo go back in the conversation only and leave your files: /rewind {back} chat"
    )]
    FilesStay { error: Box<AgentError>, back: usize },
    #[error(transparent)]
    Agent(#[from] AgentError),
    #[error(
        "the worker that moves files stopped unexpectedly; look at your files before you go on"
    )]
    Worker,
}

impl Coded for RecoveryError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotIdle(error) => error.code(),
            Self::Folder { .. } => "project_error",
            Self::Journal(error) => error.code(),
            Self::Refused { code, .. } => code,
            Self::NoSuchMessage(_) => "no_such_message",
            Self::FilesStay { error, .. } => error.code(),
            Self::Agent(error) => error.code(),
            Self::Worker => "undo_worker_failed",
        }
    }
}

/// One project's recorded turns.
/// Its functions read and write files, so async code uses the two `_command` ones.
#[derive(Clone)]
pub struct Recovery {
    root: PathBuf,
    copies: PathBuf,
    /// The saved conversations, which say whether a turn of an older version runs. `None` for a chat
    /// that is not saved and for a program without one: they are looked up beside the copies.
    store: Option<Arc<Store>>,
}

impl Recovery {
    /// The project in `folder`, for a program that has no agent. A folder inside a project is a
    /// project of its own, as it is for a turn that starts there.
    pub fn in_folder(folder: &Path, dirs: &Dirs) -> Result<Self, RecoveryError> {
        let unreadable = |path: &Path| {
            let path = path.display().to_string();
            move |source| RecoveryError::Folder { path, source }
        };
        Ok(Self {
            root: folder.canonicalize().map_err(unreadable(folder))?,
            copies: dirs.data.join("undo"),
            store: None,
        })
    }

    /// The turns that can be undone and redone, oldest first.
    pub fn recorded(&self) -> Result<TurnUndoStatus, RecoveryError> {
        Ok(turn_undo::status_with_base(&self.root, &self.copies)?)
    }

    /// Undo the newest recorded turn, or the one called `id`: all of its files or none.
    pub fn undo(&self, id: Option<&str>) -> Result<TurnUndoOutcome, RecoveryError> {
        if id.is_some_and(|id| id.trim().is_empty()) {
            // The same words mean "the newest one" to `turn_undo`, and nobody asked for that.
            return Err(RecoveryError::Refused {
                code: "undo_not_found",
                message: "the ID of the turn to undo is empty".into(),
            });
        }
        self.require_idle("undoing")?;
        let recorded = self.recorded()?.undo_entries;
        let wanted = match id {
            Some(id) => recorded.iter().rfind(|entry| entry.id == id),
            None => recorded.last(),
        };
        let code = match wanted {
            None if id.is_some() => "undo_not_found",
            None => "nothing_to_undo",
            // Only one that was cut off has no files.
            Some(entry) if entry.files.is_empty() => "turn_cut_off",
            Some(_) => "undo_refused",
        };
        turn_undo::undo_with_base(&self.root, &self.copies, id)
            .map_err(|message| RecoveryError::Refused { code, message })
    }

    /// Put the turn undone last forward again: all of its files or none.
    pub fn redo(&self) -> Result<TurnUndoOutcome, RecoveryError> {
        self.require_idle("redoing")?;
        let code = if self.recorded()?.redo_entries.is_empty() {
            "nothing_to_redo"
        } else {
            "redo_refused"
        };
        turn_undo::redo_with_base(&self.root, &self.copies)
            .map_err(|message| RecoveryError::Refused { code, message })
    }

    /// `/undo` in a chat, with what was typed after it: an ID, `list` or nothing. What to show.
    pub async fn undo_command(self, arg: Option<&str>) -> Result<String, RecoveryError> {
        let arg = arg.map(str::trim).filter(|arg| !arg.is_empty());
        let arg = arg.map(str::to_owned);
        off_thread(move || match arg.as_deref() {
            Some("list") => Ok(recorded_text(&self.recorded()?, LISTED)),
            id => Ok(undone_text(&self.undo(id)?, "/redo")),
        })
        .await
    }

    /// `/redo` in a chat.
    pub async fn redo_command(self) -> Result<String, RecoveryError> {
        off_thread(move || Ok(redone_text(&self.redo()?))).await
    }

    fn require_idle(&self, doing: &'static str) -> Result<(), RecoveryError> {
        let store = self.store.as_deref();
        Ok(require_idle(&self.root, &self.copies, store, doing)?)
    }
}

impl Agent {
    /// Undo and redo for this agent's project. Between turns only.
    pub fn recovery(&self) -> Result<Recovery, RecoveryError> {
        Ok(Recovery {
            root: self.root.clone(),
            copies: self.undo_folder()?,
            store: self.session.as_ref().map(|s| Arc::clone(&s.store)),
        })
    }
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, RecoveryError> + Send + 'static,
) -> Result<T, RecoveryError> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| RecoveryError::Worker)?
}

/// The recorded turns in words, the newest first and at most `most` of them.
pub fn recorded_text(recorded: &TurnUndoStatus, most: usize) -> String {
    let (undo, redo) = (&recorded.undo_entries, &recorded.redo_entries);
    let missed = missed_text(&recorded.missed);
    if undo.is_empty() && redo.is_empty() {
        let nothing = "No per-turn undo snapshots recorded in this project yet.".to_owned();
        let lines: Vec<String> = std::iter::once(nothing).chain(missed).collect();
        return lines.join("\n");
    }
    let (undos, redos) = (undo.len(), redo.len());
    let head = format!("Undo stack ({undos}) · Redo stack ({redos}):");
    let lines = undo.iter().rev().take(most).map(|entry| {
        let database = if entry.touches_app_db {
            " + App DB"
        } else {
            ""
        };
        let cut_off = entry.cut_off.as_ref().map_or("", |_| ", cut off");
        let (id, files) = (&entry.id, entry.files.len());
        // The label is the start of what the person asked for.
        let label = redact_string(&entry.label).0;
        format!("  {id} — {label} ({files} file(s){database}{cut_off})")
    });
    let lines: Vec<String> = std::iter::once(head).chain(lines).chain(missed).collect();
    lines.join("\n")
}

/// What an undo did, that the command `redo` takes it back, and what is not known.
pub fn undone_text(undone: &TurnUndoOutcome, redo: &str) -> String {
    let files = &undone.files_changed;
    let first: Vec<&str> = files.iter().take(NAMED).map(String::as_str).collect();
    let done = format!(
        "↩ Undid {} ({} file(s) restored: {}). Run `{redo}` to re-apply.",
        undone.id,
        files.len(),
        first.join(", ")
    );
    let cut_off = cut_off_text(undone.cut_off.as_slice());
    let missed = missed_text(&undone.missed);
    let lines = std::iter::once(done).chain(cut_off).chain(missed);
    let lines: Vec<String> = lines.collect();
    lines.join("\n")
}

/// What a redo did.
pub fn redone_text(redone: &TurnUndoOutcome) -> String {
    let files = redone.files_changed.len();
    format!("↪ Redid {} ({files} file(s) re-applied).", redone.id)
}

#[cfg(test)]
mod tests;
