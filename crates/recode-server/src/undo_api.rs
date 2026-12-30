//! What an answer changed, and taking it back: `/api/undo`, `/api/undo/apply` and `/api/undo/redo`, for the card under
//! an answer.
//!
//! A damaged journal of turns is left as it is, and every request here answers with what is wrong.
//!
//! Undo and redo do not start while a turn runs in the project, wait for a rewind to a checkpoint and for
//! each other, and run to their end when the tab that asked is closed.
//!
//! All open chats work in the same project. A page that says which chat it shows gets that chat's newest turn
//! undone, not another's. What another chat changed while the turn ran stays, and the answer names it. When both
//! changed the same file, nothing is undone.
//!
//! # Limits
//!
//! - Whose a change is, is known as far as [`crate::session::changed`] says. Otherwise it goes with the turn.
//! - A turn of a program started with `--no-save`, or of 1.31.0 and earlier, outside this dashboard is not
//!   seen.

use crate::session::chats::{CHAT_HEADER, asked_for, chat_closed};
use crate::state_reply::{Refusal, respond};
use crate::{Shared, api_authenticated, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::paths::Dirs;
use recode_core::{MessageId, TakeId};
use recode_ext::turn_undo::{self, Since};
use recode_store::{Store, StoreError};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How many files a refusal names.
const NAMED: usize = 5;

#[derive(Debug, Deserialize, Default)]
struct WhichTurn {
    #[serde(default)]
    id: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/undo", get(get_status))
        .route("/api/undo/apply", post(post_undo))
        .route("/api/undo/redo", post(post_redo))
}

fn current_project_and_data(state: &Shared) -> (PathBuf, Option<PathBuf>) {
    let project = state
        .project_dir
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| state.config.project.clone());
    let data = state
        .dirs_override
        .as_ref()
        .map(|d| d.data.clone())
        .or_else(|| Dirs::from_env().ok().map(|d| d.data));
    (project, data)
}

async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let take = match asked_for(&state, &headers) {
        Some(chat) => chat.open_conversation().await.0,
        None => None,
    };
    let shared = state.clone();
    let looked = run(&state, move |project, data| {
        let mut said = json!(turn_undo::status(project, data)?);
        said["newest"] = newest(&shared, take.as_deref(), project, data)?;
        Ok(said)
    });
    respond(&state, looked.await)
}

/// What the newest answer in the conversation `take` changed itself, and which of that has no copy. Null when there is
/// no answer.
fn newest(
    state: &Shared,
    take: Option<&str>,
    project: &Path,
    data: Option<&Path>,
) -> Result<Value, Refusal> {
    let take = take.and_then(|take| TakeId::parse(take).ok());
    let copies = turn_undo::default_undo_base_dir(data);
    let (Some(chats), Some(file), Some(take), Some(copies)) =
        (&state.live_manager, &state.config.db_path, take, copies)
    else {
        return Ok(Value::Null);
    };
    let asked = Store::open(file).and_then(|store| store.last_answered(&take));
    let Some(asked) = asked.map_err(unread)? else {
        return Ok(Value::Null);
    };
    let began = asked.message.id;
    let since = Since {
        messages: &[began.to_string()],
        from_ms: u64::MAX,
    };
    let changed = turn_undo::files_since(project, &copies, since).map_err(Refusal::from)?;
    let whose = chats.whose(take.as_str(), &(began.unix_ms()..=u64::MAX));
    let own = |files: Vec<String>| -> Vec<String> {
        let own = files.into_iter();
        own.filter(|file| !whose.others.contains(file)).collect()
    };
    Ok(json!({ "files": own(changed.files), "missed": own(changed.missed) }))
}

fn unread(error: StoreError) -> Refusal {
    Refusal::from(format!("This chat cannot be read: {error}"))
}

/// Runs `work` with the project and the data folder where it may block.
async fn run(
    state: &Shared,
    work: impl FnOnce(&Path, Option<&Path>) -> Result<Value, Refusal> + Send + 'static,
) -> Result<Value, Refusal> {
    let (project, data) = current_project_and_data(state);
    let done = tokio::task::spawn_blocking(move || work(&project, data.as_deref())).await;
    done.unwrap_or_else(|_| Err(stopped()))
}

fn stopped() -> Refusal {
    Refusal::from("undo worker panicked".to_owned())
}

/// Answers with the result of `work`, which moves files: nothing else here does so meanwhile, and it goes
/// on when the request is dropped. `doing` is for the refusal while the agent works.
async fn move_files(
    state: &Arc<Shared>,
    doing: &'static str,
    work: impl FnOnce(&Path, Option<&Path>) -> Result<Value, Refusal> + Send + 'static,
) -> Response {
    let shared = state.clone();
    let done = tokio::spawn(async move {
        let _alone = shared.files_gate.alone().await;
        let idle = shared.refuse_during_a_turn(doing).await;
        idle.map_err(|(status, body)| Refusal::Other(status, body))?;
        run(&shared, work).await
    });
    respond(state, done.await.unwrap_or_else(|_| Err(stopped())))
}

/// The answer to an undo or redo. It did nothing when it returns why.
fn outcome(done: Result<turn_undo::TurnUndoOutcome, String>) -> Result<Value, Refusal> {
    let outcome = done.map_err(|why| Refusal::new(StatusCode::CONFLICT, &why))?;
    Ok(json!({ "ok": true, "outcome": outcome }))
}

fn which_turn(body: &[u8]) -> Result<WhichTurn, Refusal> {
    match body {
        [] => Ok(WhichTurn::default()),
        body if body.len() > 4096 => {
            let status = StatusCode::PAYLOAD_TOO_LARGE;
            Err(Refusal::new(status, "payload too large"))
        }
        body => serde_json::from_slice(body).map_err(|error| {
            Refusal::new(StatusCode::BAD_REQUEST, &format!("invalid JSON: {error}"))
        }),
    }
}

/// Takes back the newest turn of the conversation `take`, but not what another chat changed while it ran.
fn undo_own(
    state: &Shared,
    take: Option<&str>,
    project: &Path,
    data: Option<&Path>,
) -> Result<Value, Refusal> {
    let status = turn_undo::status(project, data)?;
    let nothing = || {
        let said = ["This chat has no turn that can be undone.".to_owned()].into_iter();
        let said: Vec<String> = said.chain(turn_undo::missed_text(&status.missed)).collect();
        Refusal::new(StatusCode::CONFLICT, &said.join(" "))
    };
    let (Some(chats), Some(file)) = (&state.live_manager, &state.config.db_path) else {
        return Err(nothing());
    };
    let take = take.and_then(|take| TakeId::parse(take).ok());
    let take = take.ok_or_else(nothing)?;
    let store = Store::open(file).map_err(unread)?;
    for turn in status.undo_entries.iter().rev() {
        let Some(Ok(message)) = turn.message.as_deref().map(MessageId::parse) else {
            continue;
        };
        match store.message(&take, &message) {
            Ok(_) => {}
            Err(StoreError::NoSuchMessage { .. }) => continue,
            Err(error) => return Err(unread(error)),
        }
        let whose = chats.whose(take.as_str(), &(message.unix_ms()..=turn.created_ms));
        let of_turn = |some: &HashSet<String>| -> Vec<&str> {
            let files = turn.files.iter().map(|file| file.path.as_str());
            files.filter(|file| some.contains(*file)).collect()
        };
        let (left, both) = (of_turn(&whose.others), of_turn(&whose.both));
        if !left.is_empty() && left.len() == turn.files.len() {
            // This chat only asked something while others changed files.
            continue;
        }
        if !both.is_empty() {
            let more = if both.len() > NAMED {
                " and others"
            } else {
                ""
            };
            let why = format!(
                "Nothing was undone: another chat also changed {}{more} while this turn ran. Look under Changes, \
                 and take back by hand what should go.",
                both[..both.len().min(NAMED)].join(", ")
            );
            return Err(Refusal::new(StatusCode::CONFLICT, &why));
        }
        let mut undone = outcome(turn_undo::undo_latest(
            project,
            data,
            Some(&turn.id),
            &whose.others,
        ))?;
        undone["left"] = json!(left);
        return Ok(undone);
    }
    Err(nothing())
}

async fn post_undo(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let wanted = match which_turn(&body) {
        Ok(wanted) => wanted.id,
        Err(refused) => return refused.answer(&state),
    };
    let names_a_chat = state.live_manager.is_some() && headers.contains_key(CHAT_HEADER);
    let of_chat = match asked_for(&state, &headers) {
        _ if wanted.is_some() || !names_a_chat => None,
        Some(chat) => Some(chat.open_conversation().await.0),
        None => return chat_closed(&state),
    };
    let shared = state.clone();
    move_files(&state, "undoing a turn", move |project, data| {
        if let Some(take) = of_chat {
            return undo_own(&shared, take.as_deref(), project, data);
        }
        turn_undo::status(project, data)?;
        outcome(turn_undo::undo_latest(
            project,
            data,
            wanted.as_deref(),
            &HashSet::new(),
        ))
    })
    .await
}

async fn post_redo(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let wanted = match which_turn(&body) {
        Ok(wanted) => wanted.id,
        Err(refused) => return refused.answer(&state),
    };
    move_files(&state, "redoing a turn", move |project, data| {
        turn_undo::status(project, data)?;
        outcome(turn_undo::redo_latest(project, data, wanted.as_deref()))
    })
    .await
}
