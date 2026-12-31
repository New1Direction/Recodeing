//! The Changes panel of a folder without a repository: the files that agents changed, each against how it was before the
//! first change. Recodeing keeps that itself, for the files that were changed and no others ([`recode_ext::turn_undo`]),
//! so nothing is looked through and the size of the folder does not matter. No program is started for it.
//!
//! The person's home folder is shown in this way too, also when it is a repository: Git would look through all of it.
//!
//! # Limits
//!
//! - What a turn changed without a copy is named, not shown: a file over 512 KiB, one beyond the 16 MiB of a turn, a
//!   link, and in a home folder whatever a command changed.
//! - A file over 8 MiB now, and one that is not text, are named and not shown. They can be taken back whole as long as
//!   the file is at most 8 MiB.
//! - The person's own edits of such a file are part of what is shown.

use super::checkpoints::{Answer, refusal};
use super::git::is_git_repo;
use super::part;
use super::view::{
    ChangedFileView, MAX_FILES, MOST_LINES, Seen, Since, Text, Wanted, counts_of, name_of, view_of,
};
use super::{Shared, changes_view, to_the_end};
use crate::{api_authenticated, json_response, status_response};
use axum::{extract::State, http::HeaderMap, http::StatusCode, response::Response};
use recode_core::Coded;
use recode_ext::state_file::StateFileError;
use recode_ext::turn_undo::{self, Changed, ChangedFile, Now, TakeBackError};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// So many of the files without a copy are named; the others are counted.
const MOST_NAMES: usize = 20;

/// Why nobody knows what was changed.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct ChangesUnknown(pub(super) String);

impl Coded for ChangesUnknown {
    fn code(&self) -> &'static str {
        "changes_unknown"
    }
}

/// What there is to show.
#[derive(Default)]
pub(super) struct Plain {
    pub files: Vec<ChangedFileView>,
    /// So many more were changed than `files` has.
    pub more: usize,
    /// What else the person should know, in words.
    pub notes: Vec<String>,
}

/// Whether the panel compares `project` with a repository. Asks the disk and starts no program: on a Mac without
/// developer tools, starting `git` opens a window that offers to install them.
pub(crate) fn has_repository(state: &Shared, project: &Path) -> bool {
    recode_ext::home_folder::wide(project, state.home_folder().as_deref()).is_none()
        && recode_tape::checkout::is_in_repository(project)
}

/// Refuses what writes to a repository or sends from one, when `project` has none or when Git does not get to it. That
/// is so for a project whose place a link has taken: the repository behind it is somebody else's. `what` was not done.
pub(super) async fn refuse_without_repository(
    state: &Shared,
    project: &Path,
    what: &str,
) -> Result<(), Answer> {
    let refused = |error: &str, why: &str| {
        let message = format!("{what}: {why}");
        Err(refusal(StatusCode::BAD_REQUEST, error, &message))
    };
    if !has_repository(state, project) {
        return refused("not_available", "this folder is not kept with commits.");
    }
    if !is_git_repo(project).await {
        return refused("not_git_repo", "Git cannot read this project.");
    }
    Ok(())
}

fn undo_folder(state: &Shared) -> Option<PathBuf> {
    state.resolve_dirs().map(|dirs| dirs.data.join("undo"))
}

/// What agents changed in `project` since the person last kept the changes.
pub(super) async fn changes(
    state: &Shared,
    project: &Path,
    wanted: Wanted,
) -> Result<Plain, ChangesUnknown> {
    let look = move |project: &Path, undo: &Path| {
        if let Wanted::Only(name) = &wanted {
            let file = turn_undo::changed_file(project, undo, name)?;
            return Ok(Plain {
                files: file.iter().map(|file| shown(file, MOST_LINES)).collect(),
                ..Plain::default()
            });
        }
        let found = turn_undo::changed_files(project, undo, MAX_FILES)?;
        let files = found.files.iter().enumerate();
        Ok(Plain {
            files: files
                .map(|(at, file)| shown(file, wanted.lines_of(at)))
                .collect(),
            more: found.more,
            notes: notes(&found),
        })
    };
    read(state, project, look).await.map_err(ChangesUnknown)
}

fn notes(found: &Changed) -> Vec<String> {
    let mut notes = Vec::new();
    if !found.without_a_copy.is_empty() {
        notes.push(without_a_copy(&found.without_a_copy));
    }
    if found.is_cut {
        notes.push(
            "Many files were changed since you last kept the changes. Some are compared with how they were later than that."
                .to_owned(),
        );
    }
    notes
}

/// Looks at `project` and at what Recodeing keeps of it, away from the threads that answer.
async fn read<T: Send + 'static>(
    state: &Shared,
    project: &Path,
    look: impl FnOnce(&Path, &Path) -> Result<T, StateFileError> + Send + 'static,
) -> Result<T, String> {
    let Some(undo) = undo_folder(state) else {
        return Err("Recodeing has no data folder, so it does not know what changed.".to_owned());
    };
    let project = project.to_path_buf();
    match tokio::task::spawn_blocking(move || look(&project, &undo)).await {
        Ok(found) => found.map_err(|error| error.to_string()),
        Err(error) => Err(format!("Recodeing stopped in the middle: {error}.")),
    }
}

/// `./` stands for the folder itself, of which nobody knows what a command changed in it.
fn without_a_copy(names: &[String]) -> String {
    let (folders, files): (Vec<&String>, Vec<&String>) =
        names.iter().partition(|name| name.ends_with('/'));
    let mut said = Vec::new();
    if !files.is_empty() {
        let first: Vec<String> = files
            .iter()
            .take(MOST_NAMES)
            .map(|name| format!("`{name}`"))
            .collect();
        let more = match files.len().saturating_sub(MOST_NAMES) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        said.push(format!(
            "Also changed, but there is no copy of how it was (over 512 KB, too many files at once, or a link): {}{more}.",
            first.join(", ")
        ));
    }
    if folders.iter().any(|name| *name == "./") {
        said.push(
            "Commands ran in this folder. What they changed is not known here: the folder is too large to look through after each one."
                .to_owned(),
        );
    } else if !folders.is_empty() {
        let first: Vec<String> = folders
            .iter()
            .take(MOST_NAMES)
            .map(|name| format!("`{name}`"))
            .collect();
        said.push(format!(
            "Whether something changed in {} is not known: it could not be looked through.",
            first.join(", ")
        ));
    }
    said.join(" ")
}

/// A text that a diff can be made of.
fn as_text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

/// How a file differs from another version of it, each `None` when there is none. It is only shown: nothing of it can be
/// taken back.
pub(crate) fn between(path: &str, before: Option<&[u8]>, now: Option<&[u8]>) -> ChangedFileView {
    let file = ChangedFile {
        path: path.to_owned(),
        before: before.map(<[u8]>::to_vec),
        now: now.map_or(Now::Gone, |now| Now::File(now.to_vec())),
    };
    let mut view = shown(&file, MOST_LINES);
    view.shown = None;
    view
}

/// As the page shows it, with the first `lines` of its change.
fn shown(file: &ChangedFile, lines: usize) -> ChangedFileView {
    let path = &file.path;
    let before = file.before.as_deref();
    let (code, now, instead) = match &file.now {
        Now::Gone => ("D", Some(&[][..]), None),
        Now::File(bytes) if before.is_none() => ("??", Some(&bytes[..]), None),
        Now::File(bytes) => ("M", Some(&bytes[..]), None),
        Now::TooLarge(size) => (
            "M",
            None,
            Some(format!(
                "(this file has {} MB now, too large to show)",
                size / 1_000_000
            )),
        ),
        Now::Unreadable => (
            "M",
            None,
            Some("(this file cannot be read, or something else has its name)".to_owned()),
        ),
    };
    let texts = now.and_then(|now| Some((as_text(before.unwrap_or_default())?, as_text(now)?)));
    let diff = match (instead, texts) {
        (Some(instead), _) => Err(instead),
        (None, None) => Err("(not text, so the change cannot be shown)".to_owned()),
        (None, Some((before, now))) => diff_of(path, code, before, now),
    };
    // Whoever takes something back says this name again, so it stands for both sides.
    let name = now.and_then(|now| {
        let both = [before.unwrap_or_default(), &[0], now].concat();
        name_of(
            &format!("{code} {}", before.map_or(0, <[u8]>::len)),
            &both[..],
        )
        .ok()
    });
    let seen = Seen {
        counts: diff.as_ref().ok().map(|diff| counts_of(diff)),
        is_cut: false,
        shown: name.ok_or("is not a file that can be put back as it was"),
        raw: diff
            .as_ref()
            .map_or_else(|_| Vec::new(), |diff| diff.clone().into_bytes()),
        diff: diff.unwrap_or_else(|instead| instead),
        since: Since::Nothing,
    };
    let file = Text {
        path: path.clone(),
        code: code.to_owned(),
        untracked: code == "??",
        seen,
    };
    view_of(file, lines)
}

/// As Git writes it, which is what the rest of the panel reads.
fn diff_of(path: &str, code: &str, before: &str, now: &str) -> Result<String, String> {
    let (old, new) = match code {
        "??" => ("/dev/null".to_owned(), format!("b/{path}")),
        "D" => (format!("a/{path}"), "/dev/null".to_owned()),
        _ => (format!("a/{path}"), format!("b/{path}")),
    };
    recode_ffi::diff_unified(before.as_bytes(), now.as_bytes(), &old, &new)
        .map(|diff| format!("diff --git a/{path} b/{path}\n{}", diff.text))
        .map_err(|error| format!("(the change cannot be shown: {error})"))
}

/// Takes back what the page `showed` of the file `name`: all of it, or one hunk, or one line of that.
pub(super) async fn take_back(
    state: &Shared,
    project: &Path,
    name: &str,
    showed: Option<&str>,
    hunk: Option<(usize, Option<usize>)>,
) -> Result<Value, Answer> {
    let conflict = |error: &str, said: &str| {
        let message = format!("`{name}` {said} Nothing was done.");
        refusal(StatusCode::CONFLICT, error, &message)
    };
    let failed = |said: &str| refusal(StatusCode::INTERNAL_SERVER_ERROR, "revert_failed", said);
    let of_it = name.to_owned();
    let look = move |project: &Path, undo: &Path| turn_undo::changed_file(project, undo, &of_it);
    let file = read(state, project, look).await;
    let file = file.map_err(|said| failed(&said))?;
    let file =
        file.ok_or_else(|| conflict("changed_since_shown", "is not on the list any more."))?;
    let view = shown(&file, MOST_LINES);
    if view.shown.is_none() {
        return Err(conflict("no_copy", &format!("{}.", view.not_whole)));
    }
    if view.shown.as_deref() != showed {
        return Err(conflict(
            "changed_since_shown",
            "has changed since the page showed it.",
        ));
    }
    let now = match file.now {
        Now::File(bytes) => Some(bytes),
        _ => None,
    };
    let part = match (hunk, &now) {
        (Some((hunk, line)), Some(now)) => {
            let hunks = part::hunks(&view.raw).unwrap_or_default();
            let hunk = hunks.get(hunk).ok_or_else(super::revert::no_such_hunk)?;
            let old = file.before.as_deref().unwrap_or_default();
            let without = part::without(now, old, hunk, line).ok_or_else(|| {
                conflict(
                    "part_does_not_fit",
                    "is not what its changes show, line by line. Revert the whole file instead.",
                )
            })?;
            // A new file without all that was added to it is not there.
            (!without.is_empty() || file.before.is_some()).then_some(without)
        }
        // A file that is gone comes back as a whole.
        _ => None,
    };
    let undo = undo_folder(state).ok_or_else(|| failed("Recodeing has no data folder."))?;
    let (project, path) = (project.to_path_buf(), name.to_owned());
    let taken = tokio::task::spawn_blocking(move || {
        turn_undo::take_back(&project, &undo, &path, now.as_deref(), part.as_deref())
    });
    match taken.await {
        // Undoing the turn with this id brings it back.
        Ok(Ok(turn)) => Ok(json!({ "safety_checkpoint": null, "undo": turn })),
        Ok(Err(error @ TakeBackError::Refused(_))) => {
            let status = StatusCode::CONFLICT;
            Err(refusal(status, error.code(), &error.to_string()))
        }
        Ok(Err(error)) => Err(refusal(
            StatusCode::CONFLICT,
            "changed_since_shown",
            &error.to_string(),
        )),
        Err(error) => Err(failed(&format!(
            "Recodeing stopped in the middle: {error}."
        ))),
    }
}

/// `POST /api/changes/keep`: the files as they are now are what later changes are compared with.
pub(crate) async fn keep_changes(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let shared = state.clone();
    let (status, answer) = to_the_end(async move {
        match keep(&shared).await {
            Ok(()) => changes_view(&shared).await,
            Err(refused) => refused,
        }
    })
    .await;
    json_response(&state, status, answer)
}

async fn keep(state: &Shared) -> Result<(), Answer> {
    let project = state.current_project();
    let refused = |error: &str, said: &str| refusal(StatusCode::CONFLICT, error, said);
    if has_repository(state, &project) {
        let said = "This project's changes are kept with a commit.";
        return Err(refused("not_available", said));
    }
    let Some(undo) = undo_folder(state) else {
        return Err(refused(
            "no_data_folder",
            "Recodeing has no data folder to note this in.",
        ));
    };
    let kept = tokio::task::spawn_blocking(move || turn_undo::keep_changes(&project, &undo)).await;
    match kept {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(refused(error.code(), &error.to_string())),
        Err(error) => Err(refused(
            "stopped",
            &format!("Recodeing stopped in the middle: {error}."),
        )),
    }
}
