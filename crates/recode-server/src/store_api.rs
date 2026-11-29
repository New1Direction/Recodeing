//! Authenticated REST endpoints for listing/resuming saved takes and switching live models.

use crate::{Shared, api_authenticated, display_field, json_response, status_response};
use axum::{
    body::Bytes,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::{Block, MessageKind, Part, Role};
use recode_store::{ReelPage, ReelQuery, Store, StoreError, Take};
use recode_tape::redact::{redact, redact_string};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_MODEL_BODY_BYTES: usize = 4096;
const MAX_REPLAY_MESSAGES: u32 = 400;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TakeSummary {
    id: String,
    title: String,
    preview: String,
    model: String,
    message_count: u64,
    created_ms: u64,
    updated_ms: u64,
}

#[derive(Debug, Deserialize)]
struct ModelSwitchRequest {
    provider: String,
    model: String,
}

fn project_matches(take: &Take, project: &Path) -> bool {
    let target = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    for candidate in [&take.project_root, &take.cwd] {
        let p = PathBuf::from(candidate);
        let resolved = std::fs::canonicalize(&p).unwrap_or(p);
        if resolved == target {
            return true;
        }
    }
    false
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn first_user_preview(messages: &[recode_store::StoredMessage]) -> Option<String> {
    for stored in messages {
        if stored.message.role == Role::User
            && !matches!(stored.message.meta.kind, MessageKind::ToolResults | MessageKind::Harness)
        {
            for block in &stored.message.blocks {
                if let Block::Text { text } = block {
                    let clean = redact_string(text).0;
                    let compact = clean.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !compact.is_empty() {
                        return Some(truncate_chars(&compact, 120));
                    }
                }
            }
        }
    }
    None
}

fn take_to_summary(store: &Store, take: &Take) -> TakeSummary {
    let recent = store
        .recent_messages_bounded(&take.id, 32, 64 * 1024)
        .map(|(msgs, _)| msgs)
        .unwrap_or_default();
    let fallback_preview = first_user_preview(&recent).unwrap_or_else(|| "Saved session".into());
    let title = take
        .title
        .as_deref()
        .map(|t| redact_string(t).0.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_preview.clone());
    let model = redact_string(&take.model.to_string()).0;
    TakeSummary {
        id: take.id.to_string(),
        title,
        preview: fallback_preview,
        model,
        message_count: take.message_count,
        created_ms: take.created_ms,
        updated_ms: take.updated_ms,
    }
}

fn redact_part(part: &Part) -> Value {
    match part {
        Part::Text { text } => json!({ "type": "text", "text": redact_string(text).0 }),
        Part::Image { .. } => json!({ "type": "text", "text": "[image omitted]" }),
    }
}

fn message_to_replay_lines_and_view(
    stored: &recode_store::StoredMessage,
    take_id: &str,
    tool_names: &mut std::collections::HashMap<String, String>,
) -> (Option<Value>, Vec<Value>) {
    let msg = &stored.message;
    if matches!(msg.meta.kind, MessageKind::Harness) {
        return (None, Vec::new());
    }
    let mut replay_events = Vec::new();
    match msg.role {
        Role::User => {
            if msg.meta.kind == MessageKind::ToolResults {
                let mut blocks = Vec::new();
                let mut first_tool_name: Option<String> = None;
                for block in &msg.blocks {
                    if let Block::ToolResult {
                        call_id,
                        is_error,
                        parts,
                    } = block
                    {
                        if first_tool_name.is_none() {
                            first_tool_name = tool_names.get(call_id).cloned();
                        }
                        let rparts: Vec<Value> = parts.iter().map(redact_part).collect();
                        blocks.push(json!({
                            "type": "tool_result",
                            "tool_use_id": call_id,
                            "is_error": is_error,
                            "content": rparts,
                        }));
                    }
                }
                if !blocks.is_empty() {
                    let mut event = json!({
                        "type": "user",
                        "message": { "role": "user", "content": blocks },
                        "parent_tool_use_id": null,
                        "session_id": take_id,
                    });
                    if let Some(name) = first_tool_name
                        && let Some(obj) = event.as_object_mut()
                    {
                        obj.insert("tool".into(), json!({ "name": name }));
                    }
                    replay_events.push(event.clone());
                    return (Some(event), replay_events);
                }
            } else {
                let mut blocks = Vec::new();
                for block in &msg.blocks {
                    if let Block::Text { text } = block {
                        blocks.push(json!({ "type": "text", "text": redact_string(text).0 }));
                    }
                }
                if !blocks.is_empty() {
                    let delivery = if msg.meta.kind == MessageKind::PunchIn {
                        Some("punch_in")
                    } else {
                        None
                    };
                    let mut event = json!({
                        "type": "user",
                        "message": { "role": "user", "content": blocks },
                        "parent_tool_use_id": null,
                        "session_id": take_id,
                    });
                    if let Some(d) = delivery
                        && let Some(obj) = event.as_object_mut()
                    {
                        obj.insert("delivery".into(), json!(d));
                    }
                    replay_events.push(event.clone());
                    return (Some(event), replay_events);
                }
            }
            (None, replay_events)
        }
        Role::Assistant => {
            let mut blocks = Vec::new();
            for block in &msg.blocks {
                match block {
                    Block::Text { text } => {
                        blocks.push(json!({ "type": "text", "text": redact_string(text).0 }));
                    }
                    Block::Thinking { text } if !text.is_empty() => {
                        blocks.push(json!({ "type": "thinking", "thinking": redact_string(text).0 }));
                    }
                    Block::ToolCall { id, name, input } => {
                        let safe_id = redact_string(id).0;
                        let safe_name = redact_string(name).0;
                        let safe_input = redact(input).0;
                        tool_names.insert(id.clone(), safe_name.clone());
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": safe_id,
                            "name": safe_name,
                            "input": safe_input,
                        }));
                    }
                    _ => {}
                }
            }
            if blocks.is_empty() {
                return (None, replay_events);
            }
            let event = json!({
                "type": "assistant",
                "message": {
                    "role": "assistant",
                    "model": msg.origin.as_ref().map(|o| redact_string(&o.model).0),
                    "content": blocks,
                },
                "parent_tool_use_id": null,
                "session_id": take_id,
            });
            replay_events.push(event.clone());
            (Some(event), replay_events)
        }
        Role::System => {
            if msg.meta.kind == MessageKind::BounceSummary {
                let text = msg
                    .blocks
                    .iter()
                    .filter_map(|b| b.as_text())
                    .map(|t| redact_string(t).0)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    let event = json!({
                        "type": "system",
                        "subtype": "notice",
                        "level": "info",
                        "text": format!("Conversation summary: {text}"),
                        "parent_tool_use_id": null,
                        "session_id": take_id,
                    });
                    replay_events.push(event.clone());
                    return (Some(event), replay_events);
                }
            }
            (None, replay_events)
        }
    }
}

fn map_lookup_error(err: StoreError) -> (StatusCode, Value) {
    match err {
        StoreError::NoSuchTake(_) | StoreError::BadTake(_) | StoreError::AmbiguousTake { .. } => (
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "store_unavailable", "message": "Could not read saved session." }),
        ),
    }
}

struct LoadedTake {
    summary: TakeSummary,
    take_id: String,
    messages: Vec<Value>,
    replay_lines: Vec<String>,
}

fn load_take_sync(db_path: &Path, project: &Path, id: &str) -> Result<LoadedTake, (StatusCode, Value)> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return Err((
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        ));
    }
    let store = Store::open(db_path).map_err(map_lookup_error)?;
    let take = store.resolve_take(trimmed).map_err(map_lookup_error)?;
    if !project_matches(&take, project) {
        return Err((
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        ));
    }
    let summary = take_to_summary(&store, &take);
    let take_id = take.id.to_string();
    let stored = store
        .recent_messages_bounded(&take.id, MAX_REPLAY_MESSAGES, 4 * 1024 * 1024)
        .map(|(m, _)| m)
        .map_err(map_lookup_error)?;

    let mut messages = Vec::new();
    let mut replay_lines = Vec::new();
    let mut tool_names = std::collections::HashMap::new();
    for item in &stored {
        let (view, lines) = message_to_replay_lines_and_view(item, &take_id, &mut tool_names);
        if let Some(v) = view {
            messages.push(v);
        }
        for line in lines {
            replay_lines.push(line.to_string());
        }
    }
    Ok(LoadedTake {
        summary,
        take_id,
        messages,
        replay_lines,
    })
}

pub(crate) async fn list_takes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(db_path) = state.config.db_path.clone() else {
        return json_response(&state, StatusCode::OK, json!({ "takes": [] }));
    };
    if !db_path.exists() {
        return json_response(&state, StatusCode::OK, json!({ "takes": [] }));
    }
    let project = state.config.project.clone();
    let loaded = tokio::task::spawn_blocking(move || -> Result<Vec<TakeSummary>, String> {
        let store = Store::open(&db_path).map_err(|_| "store_open_failed".to_string())?;
        let entries = store
            .reel(&ReelQuery::default(), &ReelPage::first(50))
            .map_err(|_| "store_reel_failed".to_string())?;
        let mut summaries = Vec::new();
        for entry in entries {
            if project_matches(&entry.take, &project) {
                summaries.push(take_to_summary(&store, &entry.take));
            }
        }
        Ok(summaries)
    })
    .await;

    match loaded {
        Ok(Ok(takes)) => json_response(&state, StatusCode::OK, json!({ "takes": takes })),
        _ => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "store_unavailable", "message": "Could not list saved sessions." }),
        ),
    }
}

pub(crate) async fn get_take(
    State(state): State<Arc<Shared>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(db_path) = state.config.db_path.clone() else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        );
    };
    if !db_path.exists() {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        );
    }
    let project = state.config.project.clone();
    let result = tokio::task::spawn_blocking(move || load_take_sync(&db_path, &project, &id)).await;
    match result {
        Ok(Ok(loaded)) => json_response(
            &state,
            StatusCode::OK,
            json!({ "take": loaded.summary, "messages": loaded.messages }),
        ),
        Ok(Err((status, body))) => json_response(&state, status, body),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "store_unavailable", "message": "Could not load saved session." }),
        ),
    }
}

pub(crate) async fn resume_take(
    State(state): State<Arc<Shared>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(manager) = state.live_manager.clone() else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "unsupported_mode", "message": "Resuming saved sessions is only available in live mode." }),
        );
    };
    let Some(db_path) = state.config.db_path.clone() else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        );
    };
    if !db_path.exists() {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "take_not_found", "message": "Saved session not found." }),
        );
    }
    let project = state.config.project.clone();
    let result = tokio::task::spawn_blocking(move || load_take_sync(&db_path, &project, &id)).await;
    let loaded = match result {
        Ok(Ok(loaded)) => loaded,
        Ok(Err((status, body))) => return json_response(&state, status, body),
        Err(_) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "store_unavailable", "message": "Could not load saved session." }),
            );
        }
    };

    if let Err(msg) = manager
        .resume_take(&state, loaded.take_id.clone(), loaded.replay_lines)
        .await
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "resume_failed", "message": msg }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "take": loaded.summary, "messages": loaded.messages }),
    )
}

pub(crate) async fn switch_model(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(manager) = state.live_manager.clone() else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "unsupported_mode", "message": "Switching models is only available in live mode." }),
        );
    };
    if body.len() > MAX_MODEL_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(parsed) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<ModelSwitchRequest>(parsed) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing provider or model." }),
        );
    };
    let provider = req.provider.trim().to_string();
    let model = req.model.trim().to_string();
    if !matches!(
        provider.as_str(),
        "anthropic" | "openai" | "openrouter" | "local"
    ) || model.is_empty()
        || model.len() > 256
        || model.starts_with('-')
        || model.chars().any(char::is_control)
    {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Unsupported provider or invalid model identifier." }),
        );
    }

    match manager
        .switch_model(&state, provider.clone(), model.clone())
        .await
    {
        Ok(take_id) => {
            let safe_model = display_field(&model, 256).map(|m| m.0).unwrap_or(model);
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "provider": provider,
                    "model": safe_model,
                    "take_id": take_id,
                }),
            )
        }
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "switch_failed", "message": msg }),
        ),
    }
}
