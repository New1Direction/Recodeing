//! Checkpoints of the project's files, and going back to one.
//!
//! A checkpoint holds the files Git tracks and the new ones, byte for byte ([`snapshot`] has the
//! limits), and in a folder without a repository all files there up to a limit. It is kept in Recodeing's data folder ([`Store`]), one list for each project, and is there
//! again after a restart. The newest 20 that somebody saved are kept, and apart from them the newest 20
//! copies that rewinds made, and the newest 20 that reverts made ([`super::revert`]).
//!
//! [`carry_out`] is how all of them change files. It first saves the files as they are in such a copy, so
//! that a rewind can be undone. It is
//! refused when that is not possible and while the agent is working, and a message to the agent waits
//! until it is done. It runs to its end when the tab that asked is closed. It removes no files, except
//! that going back to a copy removes those which that rewind had brought, if they are unchanged, and the
//! folders this leaves empty.
//!
//! # Limits
//!
//! - Turns, undos and rewinds of every Recodeing are held off, except a turn of a program started with
//!   `--no-save` or of 1.31.0 and earlier. A turn elsewhere that begins during a rewind waits five seconds
//!   for it. An editor, or a program started from the dashboard, can write to the same folder at any time:
//!   what it saves stays and stops the rewind ([`snapshot`]).
//! - When Recodeing is killed in the middle of a rewind, some files are put back and others are not. The
//!   copy is at the top of the list, marked, and going back to it brings back what was there.
//! - A project that is moved starts with an empty list. The copies of a deleted project stay in the data
//!   folder until somebody deletes them.

mod gate;
mod list;

use super::snapshot::{self, Plan, SnapshotError, Store};
use super::{MAX_BODY_BYTES, changed_files, changes_view, plain};
use crate::{Shared, api_authenticated, debugger_api, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
pub(crate) use gate::{FilesGate, tell_refused};
pub(super) use list::commit;
use list::{CheckpointEntry, Unreadable};
use recode_core::Coded;
use recode_ext::turn_undo::{FilesHeld, HoldError, hold_files};
use recode_tape::redact::redact_string;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub(crate) type Answer = (StatusCode, Value);

#[derive(Debug, Default, Deserialize)]
struct CheckpointRequest {
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RewindRequest {
    checkpoint_id: String,
}

pub(super) fn refusal(status: StatusCode, error: &str, message: &str) -> Answer {
    (status, json!({ "error": error, "message": message }))
}

pub(super) fn files_busy() -> Answer {
    let message = "The project's files are being put back, saved in a checkpoint or committed. Nothing was \
                   changed. Try again when that is done.";
    refusal(StatusCode::CONFLICT, "files_busy", message)
}

pub(super) fn bad_request(message: &str) -> Answer {
    refusal(StatusCode::BAD_REQUEST, "bad_request", message)
}

pub(super) fn failed(error: &str, cause: &SnapshotError) -> Answer {
    let message = redact_string(&cause.to_string()).0;
    let (status, error) = match cause {
        SnapshotError::Busy
        | SnapshotError::Incomplete
        | SnapshotError::Forgotten
        | SnapshotError::InTheWay(_)
        | SnapshotError::Changing(_)
        | SnapshotError::Changed(_)
        | SnapshotError::Unreadable(_)
        | SnapshotError::NoList(_)
        | SnapshotError::NoProgram
        | SnapshotError::SetAside { .. } => (StatusCode::CONFLICT, cause.code()),
        SnapshotError::Failed(_) | SnapshotError::Unsaved(_) => (StatusCode::BAD_REQUEST, error),
        SnapshotError::HalfWay(..) => (StatusCode::INTERNAL_SERVER_ERROR, cause.code()),
        SnapshotError::PutBack(_)
        | SnapshotError::Io(_)
        | SnapshotError::Files(_)
        | SnapshotError::Index(_)
        | SnapshotError::TimedOut
        | SnapshotError::NoDataFolder => (StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    refusal(status, error, &message)
}

pub(super) fn parsed<T: DeserializeOwned>(body: &[u8], incomplete: &str) -> Result<T, Answer> {
    parsed_up_to(MAX_BODY_BYTES, body, incomplete)
}

/// As [`parsed`], for a body with at most so many bytes.
pub(crate) fn parsed_up_to<T: DeserializeOwned>(
    most: usize,
    body: &[u8],
    incomplete: &str,
) -> Result<T, Answer> {
    if body.len() > most {
        return Err(bad_request("Request body too large."));
    }
    let text =
        std::str::from_utf8(body).map_err(|_| bad_request("Request body must be UTF-8 JSON."))?;
    let value =
        recode_line::parse_unique_json(text).map_err(|_| bad_request("Malformed JSON request."))?;
    serde_json::from_value(value).map_err(|_| bad_request(incomplete))
}

pub(crate) async fn create_checkpoint(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let shared = state.clone();
    let (status, answer) = to_the_end(async move {
        match create(&shared, &body).await {
            Ok(()) => changes_view(&shared).await,
            Err(refused) => refused,
        }
    })
    .await;
    json_response(&state, status, answer)
}

pub(crate) async fn rewind_checkpoint(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let shared = state.clone();
    let (status, answer) = to_the_end(async move {
        match rewind(&shared, &body).await {
            Ok(done) => {
                let (status, mut view) = changes_view(&shared).await;
                view["rewind"] = done;
                (status, view)
            }
            Err(refused) => refused,
        }
    })
    .await;
    json_response(&state, status, answer)
}

/// Finish `work` also when the request is dropped, as when its tab is closed.
pub(crate) async fn to_the_end(work: impl Future<Output = Answer> + Send + 'static) -> Answer {
    tokio::spawn(work).await.unwrap_or_else(|error| {
        let message = format!("Recodeing stopped in the middle: {error}.");
        refusal(StatusCode::INTERNAL_SERVER_ERROR, "stopped", &message)
    })
}

/// The project's checkpoints as the page lists them, or `null` when they cannot be read.
pub(super) async fn listed(state: &Shared, project: &Path) -> Value {
    let store = match state.resolve_dirs() {
        Some(dirs) => Store::look_at(&dirs.data, project),
        None => Ok(None),
    };
    let list = match store {
        Ok(Some(store)) => list::read(&store).await,
        Ok(None) => Ok(Vec::new()),
        Err(error) => Err(error),
    };
    list.map_or_else(
        |error| {
            tracing::warn!(%error, "the checkpoints cannot be read");
            Value::Null
        },
        |list| json!(list),
    )
}

pub(super) async fn open(state: &Shared, project: &Path) -> Result<Store, SnapshotError> {
    let dirs = state.resolve_dirs().ok_or(SnapshotError::NoDataFolder)?;
    match plain::has_repository(state, project) {
        true => Store::open(&dirs.data, project).await,
        false => Store::open_plain(&dirs.data, project, state.home_folder()).await,
    }
}

async fn create(state: &Shared, body: &[u8]) -> Result<(), Answer> {
    let request = match body {
        [] => CheckpointRequest::default(),
        body => parsed(body, "Invalid checkpoint payload.")?,
    };
    let label = request
        .label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty() && !label.chars().any(char::is_control))
        .map(str::to_owned);
    let _one = state.files_gate.one_at_a_time().await;
    let project = state.current_project();
    save(state, &project, label)
        .await
        .map_err(|cause| failed("checkpoint_failed", &cause))
}

async fn save(state: &Shared, project: &Path, label: Option<String>) -> Result<(), SnapshotError> {
    let store = open(state, project).await?;
    let files = snapshot::save(&store, &[]).await?;
    let new = list::New {
        label,
        files: &files,
        changed_count: changed_count(state, project).await,
        before: None,
    };
    list::add(&store, new).await?;
    trim(&store).await;
    Ok(())
}

/// `None` when it is not known, which is not zero.
async fn changed_count(state: &Shared, project: &Path) -> Option<usize> {
    let changed = changed_files(state, project).await;
    changed.ok().map(|files| files.len())
}

/// Old checkpoints that could not be dropped only take up space, so what was asked for still worked.
async fn trim(store: &Store) {
    if let Err(error) = list::trim(store).await {
        tracing::warn!(%error, "old checkpoints could not be dropped");
    }
}

async fn rewind(state: &Arc<Shared>, body: &[u8]) -> Result<Value, Answer> {
    let request: RewindRequest = parsed(body, "Missing checkpoint_id.")?;
    let _alone = state.files_gate.alone().await;
    let project = state.current_project();
    let rewind_failed = |cause| failed("rewind_failed", &cause);
    let store = open(state, &project).await.map_err(rewind_failed)?;
    let list = list::read(&store).await.map_err(rewind_failed)?;
    let wanted = request.checkpoint_id.trim();
    let target = list.into_iter().find(|entry| entry.id == wanted);
    let target = target.ok_or_else(|| {
        let message = "Checkpoint not found.";
        refusal(StatusCode::NOT_FOUND, "checkpoint_not_found", message)
    })?;
    state.refuse_during_a_turn(REWINDING.before).await?;
    let modes = list::modes(&store, &target).await.map_err(rewind_failed)?;
    let plan = snapshot::plan(&store, &target.tree, &modes, target.went_to.as_deref())
        .await
        .map_err(rewind_failed)?;
    let safety = match plan.is_empty() {
        true => {
            list::end(&store);
            None
        }
        false => {
            let going = Going {
                label: format!("Before going back to \"{}\"", target.note.label),
                to: &target.tree,
                part: false,
                is_rewind: true,
                failed: "rewind_failed",
                alone: Some(REWINDING),
            };
            Some(carry_out(state, &store, &plan, going).await?.id)
        }
    };
    let said = json!({
        "restored": plan.written(),
        "removed": plan.removed(),
        "not_in_checkpoint": plan.left_alone,
        "only_these": target.note.part,
        "unreadable": Unreadable::of(&plan.before),
        "safety_checkpoint": safety,
    });
    let is_undone = move |before: &str| target.is_no_later_than(before);
    debugger_api::went_back(state, project, is_undone).await;
    Ok(said)
}

impl Shared {
    /// Refused while one of this server's chats is at work. `before` what it has to be done.
    pub(crate) async fn refuse_during_a_turn(&self, before: &str) -> Result<(), Answer> {
        if let Some(manager) = &self.live_manager
            && manager.is_at_work().await
        {
            let message = format!("Wait for the agent to finish, or stop it, before {before}.");
            return Err(refusal(StatusCode::CONFLICT, "turn_running", &message));
        }
        Ok(())
    }
}

/// Keeps the turns and undos of every other program away from the project's files. Refused while such a
/// turn is at work.
async fn hold(
    state: &Shared,
    project: &Path,
    going: &Going<'_>,
    WithoutATurn { doing, before }: WithoutATurn,
) -> Result<FilesHeld, Answer> {
    let dirs = state.resolve_dirs().ok_or(SnapshotError::NoDataFolder);
    let undo = dirs.map_err(|cause| failed(going.failed, &cause))?;
    let (project, undo) = (project.to_path_buf(), undo.data.join("undo"));
    let held = tokio::task::spawn_blocking(move || hold_files(&project, &undo, doing));
    let held = held.await.map_err(|error| {
        let message = format!("Recodeing stopped in the middle: {error}.");
        refusal(StatusCode::INTERNAL_SERVER_ERROR, "stopped", &message)
    })?;
    held.map_err(|error| {
        let message = match &error {
            HoldError::TurnRunning(_) => format!(
                "Another Recodeing is at work in this project. Wait for it to finish, or stop it, \
                 before {before}."
            ),
            other => other.to_string(),
        };
        let status = match error.retryable() {
            true => StatusCode::CONFLICT,
            false => StatusCode::INTERNAL_SERVER_ERROR,
        };
        refusal(status, error.code(), &message)
    })
}

/// What is refused while the agent works, as the journal of turns and the page call it.
#[derive(Clone, Copy)]
pub(super) struct WithoutATurn {
    pub doing: &'static str,
    pub before: &'static str,
}

const REWINDING: WithoutATurn = WithoutATurn {
    doing: "rewinding",
    before: "going back to a checkpoint",
};

/// Who changes the files, and to what.
pub(super) struct Going<'a> {
    /// Of the copy of what is there now.
    pub label: String,
    /// The tree with the files as they are to be.
    pub to: &'a str,
    /// Only the files that change were saved.
    pub part: bool,
    pub is_rewind: bool,
    /// The error when it does not work.
    pub failed: &'static str,
    /// `None` when the agent may be at work.
    pub alone: Option<WithoutATurn>,
}

/// Put the copy of what is there now on the list, then change the files.
pub(super) async fn carry_out(
    state: &Shared,
    store: &Store,
    plan: &Plan,
    going: Going<'_>,
) -> Result<CheckpointEntry, Answer> {
    let not_done = |cause| failed(going.failed, &cause);
    let new = list::New {
        label: Some(going.label.clone()),
        files: &plan.before,
        changed_count: match going.part {
            true => None,
            false => changed_count(state, store.project()).await,
        },
        before: Some(list::Before {
            going_to: going.to,
            part: going.part,
        }),
    };
    let safety = list::add(store, new).await.map_err(not_done)?;
    let earlier = list::unfinished(store);
    let held = match last_look(state, store, plan, &going, &safety).await {
        Ok(held) => held,
        Err(refused) => {
            // Nothing was written, so the copy says nothing the files do not.
            if let Err(error) = list::remove(store, &safety.id).await {
                tracing::warn!(%error, "a copy that is not needed stays on the list");
            }
            return Err(refused);
        }
    };
    let done = snapshot::go(store, plan).await;
    drop(held);
    // Only a rewind makes the files whole again that an earlier one left half way.
    let is_whole = done.is_ok() && going.is_rewind;
    match (&done, earlier) {
        (Err(SnapshotError::HalfWay(..)), _) => {}
        (_, Some(id)) if !is_whole => list::begin(store, &id)
            .unwrap_or_else(|error| tracing::warn!(%error, "an unfinished rewind is not marked")),
        _ => list::end(store),
    }
    trim(store).await;
    match done {
        Ok(()) => Ok(safety),
        Err(cause) => Err(stopped(going.failed, &cause, &safety)),
    }
}

/// Right before the first write: is every agent idle, and is every file still as it was saved? Then the
/// list is told that writing begins. Others may go on when the answer is dropped.
async fn last_look(
    state: &Shared,
    store: &Store,
    plan: &Plan,
    going: &Going<'_>,
    safety: &CheckpointEntry,
) -> Result<Option<FilesHeld>, Answer> {
    let not_done = |cause| failed(going.failed, &cause);
    let held = match going.alone {
        Some(alone) => {
            state.refuse_during_a_turn(alone.before).await?;
            Some(hold(state, store.project(), going, alone).await?)
        }
        None => None,
    };
    snapshot::unchanged(store, plan).map_err(not_done)?;
    list::begin(store, &safety.id).map_err(not_done)?;
    Ok(held)
}

/// The answer when it had begun to write: what became of the files, and where they are safe.
fn stopped(failed_as: &str, cause: &SnapshotError, safety: &CheckpointEntry) -> Answer {
    let (status, mut answer) = failed(failed_as, cause);
    let label = &safety.note.label;
    let said = answer["message"].as_str().unwrap_or_default();
    let message = format!("{said} The checkpoint `{label}` has them as they were before.");
    answer["message"] = json!(message);
    answer["put_back"] = json!(matches!(cause, SnapshotError::PutBack(_)));
    answer["safety_checkpoint"] = json!(safety.id);
    answer["safety_label"] = json!(label);
    (status, answer)
}
