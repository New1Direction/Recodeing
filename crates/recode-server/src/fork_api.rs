//! `/api/takes/fork`: a second conversation that holds everything up to a reply.
//!
//! The saved conversation is copied, with its tool calls, results and guidance, and the dashboard goes
//! on in the copy. The one it came from is not changed. Both work in the same project folder: only the
//! conversation is copied, not the files.
//!
//! The demo has no saved conversations. There a fork is what it was: an excerpt of the page's text to
//! start the next message with.

use super::{LoadedTake, load_take_sync, map_lookup_error, take_to_summary};
use crate::session::{Chat, chats};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{body::Bytes, extract::State, http::HeaderMap, http::StatusCode, response::Response};
use recode_core::{Block, MessageId};
use recode_store::{Store, StoredMessage};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 120;

type Refusal = (StatusCode, Value);

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ForkRequest {
    title: Option<String>,
    /// The reply that is the last one in the copy. Without it the whole conversation is copied.
    message: Option<String>,
    /// What the demo page shows.
    messages: Vec<Excerpt>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Excerpt {
    role: String,
    text: String,
}

fn refusal(status: StatusCode, error: &str, message: &str) -> Refusal {
    (status, json!({ "error": error, "message": message }))
}

pub(crate) async fn fork_take(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let chat = chats::asked_for(&state, &headers);
    if chat.is_none() && state.live_manager.is_some() {
        return chats::chat_closed(&state);
    }
    let (status, answer) = match fork(&state, chat, &body).await {
        Ok(answer) => (StatusCode::OK, answer),
        Err(refused) => refused,
    };
    json_response(&state, status, answer)
}

async fn fork(state: &Arc<Shared>, chat: Option<Arc<Chat>>, body: &[u8]) -> Result<Value, Refusal> {
    let bad = |message| refusal(StatusCode::BAD_REQUEST, "bad_request", message);
    if body.len() > MAX_BODY_BYTES {
        return Err(bad("Fork request payload too large."));
    }
    let request = match body {
        [] => ForkRequest::default(),
        body => serde_json::from_slice(body).map_err(|_| bad("Invalid fork JSON payload."))?,
    };
    match chat {
        Some(chat) => fork_saved(state, &chat, request).await,
        None => Ok(excerpt(&request)),
    }
}

async fn fork_saved(
    state: &Arc<Shared>,
    chat: &Arc<Chat>,
    request: ForkRequest,
) -> Result<Value, Refusal> {
    let conflict = |error, message| refusal(StatusCode::CONFLICT, error, message);
    let (open, running) = chat.open_conversation().await;
    // The chat has one agent. Going on in the copy would stop it in the middle of its turn.
    if running {
        return Err(conflict(
            "turn_running",
            "Wait for the agent to finish, or stop it, before forking.",
        ));
    }
    let nothing = || {
        conflict(
            "nothing_to_fork",
            "This conversation has no saved messages to fork yet.",
        )
    };
    let source = open.ok_or_else(nothing)?;
    let file = state.config.db_path.clone().filter(|file| file.exists());
    let file = file.ok_or_else(nothing)?;
    // The folder can be another than the one the dashboard was started in.
    let project = state.current_project();
    let (from, copy_in) = (source.clone(), file.clone());
    let made = tokio::task::spawn_blocking(move || copy(&copy_in, &project, &from, &request)).await;
    let lost = |_| {
        let message = "The conversation could not be copied.";
        refusal(StatusCode::INTERNAL_SERVER_ERROR, "fork_failed", message)
    };
    let (original, made) = made.map_err(lost)??.ok_or_else(nothing)?;
    let opened = chat.open_in_place(state, Some(made.take_id.clone()), made.history);
    if let Err(message) = opened.await {
        // The page still shows the original, so that is what the next message must go to. Nobody asked
        // for a copy that they are not in.
        let back = chat.open_in_place(state, Some(original.take_id), original.history);
        let _ = back.await;
        let shelve = move || {
            let store = Store::open(file).ok()?;
            let take = store.resolve_take(&made.take_id).ok()?;
            store.set_shelved(&take.id, true).ok()
        };
        let _ = tokio::task::spawn_blocking(shelve).await;
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        return Err(refusal(status, "fork_failed", message));
    }
    let (messages, start_missing) = (made.messages, made.start_missing);
    Ok(json!({
        "take": made.summary, "messages": messages, "start_missing": start_missing, "forked_from": source,
    }))
}

/// Copy the conversation. Returns the original and the copy as the page shows them, or `None` when
/// there are no messages.
fn copy(
    file: &Path,
    project: &Path,
    source: &str,
    request: &ForkRequest,
) -> Result<Option<(LoadedTake, LoadedTake)>, Refusal> {
    // The same checks as for opening it: that it is there, and belongs to this project.
    let original = load_take_sync(file, project, source)?;
    let store = Store::open(file).map_err(map_lookup_error)?;
    let take = store.resolve_take(source).map_err(map_lookup_error)?;
    let stored = store.messages(&take.id).map_err(map_lookup_error)?;
    let Some(last) = last_in_copy(&stored, request.message.as_deref())? else {
        return Ok(None);
    };
    let given = request.title.as_deref().map(str::trim);
    let title = match given.filter(|title| !title.is_empty()) {
        Some(title) => redact_string(title).0,
        None => {
            let title = take_to_summary(&store, &take).title;
            // A fork of a fork does not pile up the words.
            let plain = title.strip_prefix("Fork of ").unwrap_or(&title);
            format!("Fork of {plain}")
        }
    };
    let title = crate::project_fs::truncate_chars(&title, MAX_TITLE_CHARS);
    let copy = store.alt_take(&take.id, last, Some(&title));
    let copy = copy.map_err(map_lookup_error)?;
    let copy = load_take_sync(file, project, copy.id.as_str())?;
    Ok(Some((original, copy)))
}

/// The last message of a copy that ends with the reply `wanted`, or with the whole conversation. A
/// reply that called tools takes their results along: no model goes on after a call without one.
fn last_in_copy<'a>(
    stored: &'a [StoredMessage],
    wanted: Option<&str>,
) -> Result<Option<&'a MessageId>, Refusal> {
    let at = match wanted {
        None if stored.is_empty() => return Ok(None),
        None => stored.len() - 1,
        Some(wanted) => {
            let mut ids = stored.iter().map(|stored| stored.message.id.as_str());
            ids.position(|id| id == wanted).ok_or_else(|| {
                let message = "That reply is not in the conversation that is open.";
                refusal(StatusCode::NOT_FOUND, "message_not_found", message)
            })?
        }
    };
    let calls = stored[at].message.tool_calls();
    if calls.is_empty() {
        return Ok(Some(&stored[at].message.id));
    }
    let results = stored.get(at + 1).map(|next| &next.message);
    let answered = |id: &str| {
        let blocks = results.iter().flat_map(|results| &results.blocks);
        let mut ids = blocks.filter_map(|block| match block {
            Block::ToolResult { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        });
        ids.any(|call| call == id)
    };
    match results {
        Some(results) if calls.iter().all(|call| answered(&call.id)) => Ok(Some(&results.id)),
        _ => {
            let message =
                "That turn was cut off before its tools answered. Fork from an earlier reply.";
            Err(refusal(StatusCode::CONFLICT, "turn_cut_off", message))
        }
    }
}

fn excerpt(request: &ForkRequest) -> Value {
    let title = request.title.as_deref().unwrap_or_default();
    let title = Some(redact_string(title.trim()).0).filter(|title| !title.is_empty());
    let title = title.unwrap_or_else(|| "Forked thread".to_string());
    let mut lines = vec![format!("[Forked Thread: {title}]")];
    let kept: Vec<&Excerpt> = request.messages.iter().take(40).collect();
    for item in &kept {
        let role = match item.role.trim().to_ascii_lowercase().as_str() {
            "user" => "User",
            "assistant" => "Assistant",
            _ => "Context",
        };
        let snippet = crate::project_fs::truncate_chars(&redact_string(&item.text).0, 320);
        if !snippet.is_empty() {
            lines.push(format!("- {role}: {snippet}"));
        }
    }
    lines.push("\nContinue from this checkpoint:".to_string());
    json!({
        "ok": true,
        "title": title,
        "forked_messages": kept.len(),
        "seed_prompt": lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_state;
    use recode_core::{Gain, Message, MessageKind, ModelRef};
    use recode_store::{NewTake, ReelPage};

    fn stored(messages: Vec<Message>) -> Vec<StoredMessage> {
        let numbered = messages.into_iter().zip(1..);
        numbered
            .map(|(message, seq)| StoredMessage { seq, message })
            .collect()
    }

    fn call(id: &str) -> Block {
        Block::ToolCall {
            id: id.into(),
            name: "read_file".into(),
            input: json!({}),
        }
    }

    fn result(id: &str) -> Block {
        Block::tool_result_text(id, "text", false)
    }

    #[test]
    fn a_copy_never_ends_with_a_call_that_has_no_result() {
        let stored = stored(vec![
            Message::user("go"),
            Message::assistant(vec![Block::text("Looking."), call("a"), call("b")]),
            Message::tool_results(vec![result("a"), result("b")]),
            Message::user("guidance").with_kind(MessageKind::Harness),
            Message::assistant(vec![Block::text("Done.")]),
            Message::assistant(vec![call("c"), call("d")]),
            Message::tool_results(vec![result("c")]),
            Message::assistant(vec![call("e")]),
        ]);
        let id = |at: usize| stored[at].message.id.as_str();
        let last = |wanted: Option<usize>| {
            let wanted = wanted.map(id);
            last_in_copy(&stored, wanted).map(|last| last.map(|last| last.as_str()))
        };
        assert_eq!(last(Some(1)).unwrap(), Some(id(2)));
        assert_eq!(last(Some(4)).unwrap(), Some(id(4)));
        // One of two calls has no result, and the last call has none at all.
        for cut_off in [Some(5), Some(7), None] {
            let (status, body) = last(cut_off).unwrap_err();
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(body["error"], "turn_cut_off");
        }
        assert_eq!(
            last_in_copy(&stored[..5], None).unwrap(),
            Some(&stored[4].message.id)
        );
        assert_eq!(last_in_copy(&[], None).unwrap(), None);
        assert!(last_in_copy(&stored, Some("elsewhere")).is_err());
    }

    #[test]
    fn a_conversation_that_is_too_long_to_open_whole_says_that_its_beginning_is_missing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("recode.db");
        let store = Store::open(&file).unwrap();
        let place = folder.path().display().to_string();
        let model = ModelRef::new("anthropic", "test-model");
        let take = NewTake::new(&place, &place, Gain::default(), model);
        let id = store.create_take(&take).unwrap().id;
        let load =
            || load_take_sync(&file, folder.path(), id.as_str()).unwrap_or_else(|_| panic!());
        store.append_message(&id, &Message::user("first")).unwrap();
        assert!(!load().start_missing);
        for _ in 0..400 {
            store.append_message(&id, &Message::user("more")).unwrap();
        }
        let loaded = load();
        assert!(loaded.start_missing && loaded.history.start_missing());
        assert_eq!(loaded.messages.len(), 400);
    }

    #[tokio::test]
    async fn when_the_agent_cannot_start_the_original_stays_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("recode.db");
        let mut state = Arc::try_unwrap(test_state("live", Some(file.clone())))
            .unwrap_or_else(|_| panic!("unique"));
        state.config.executable = root.join("not-there");
        state.project_dir = std::sync::RwLock::new(root.clone());
        let state = Arc::new(state);
        let store = Store::open(&file).unwrap();
        let folder = root.display().to_string();
        let model = ModelRef::new("anthropic", "test-model");
        let take = NewTake::new(&folder, &folder, Gain::default(), model);
        let source = store.create_take(&take).unwrap().id;
        store.append_message(&source, &Message::user("go")).unwrap();
        let manager = state.live_manager.clone().unwrap();
        manager
            .open_take_for_test("anthropic", "test-model", source.as_str())
            .await;

        let chat = Some(manager.current());
        let (status, error) = fork(&state, chat, b"{}").await.unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{error}");
        assert_eq!(error["error"], "fork_failed");
        let open = manager.open_conversation().await;
        assert_eq!(open, (Some(source.to_string()), false));
        let listed = store
            .reel(&Default::default(), &ReelPage::first(9))
            .unwrap();
        assert_eq!(listed.len(), 1, "a copy that nobody is in is not listed");
        assert_eq!(listed[0].take.id, source);
    }
}
