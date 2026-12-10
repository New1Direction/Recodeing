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
use recode_tape::receipt::extract_receipt;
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
    rl_grade: String,
    verified_pass: bool,
    files_modified_count: usize,
}

#[derive(Debug, Deserialize)]
struct ModelSwitchRequest {
    provider: String,
    model: String,
}

#[derive(Debug, Deserialize)]
struct OrchestratorSwitchRequest {
    orchestrator: String,
    #[serde(default)]
    effort: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ForkMessageItem {
    #[serde(default)]
    role: String,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct ForkTakeRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    messages: Vec<ForkMessageItem>,
}

#[derive(Debug, Deserialize)]
struct ThemeSwitchRequest {
    theme: String,
    #[serde(default)]
    font: Option<String>,
    #[serde(default)]
    save: Option<bool>,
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
        if stored.message.role == Role::User && stored.message.meta.kind.is_written_by_person() {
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
    let raw_msgs: Vec<recode_core::Message> = recent.iter().map(|s| s.message.clone()).collect();
    let receipt = extract_receipt(&raw_msgs);
    TakeSummary {
        id: take.id.to_string(),
        title,
        preview: fallback_preview,
        model,
        message_count: take.message_count,
        created_ms: take.created_ms,
        updated_ms: take.updated_ms,
        rl_grade: receipt.rl_grade,
        verified_pass: receipt.verified_pass,
        files_modified_count: receipt.files_modified.len(),
    }
}

fn redact_part(part: &Part) -> Value {
    match part {
        Part::Text { text } => json!({ "type": "text", "text": redact_string(text).0 }),
        Part::Image { .. } => json!({ "type": "text", "text": "[image omitted]" }),
    }
}

/// A helper report, shown as a finished tool row rather than as something the person typed.
fn helper_report_event(stored: &recode_store::StoredMessage, take_id: &str) -> Value {
    let text = redact_string(&stored.message.text()).0;
    json!({
        "type": "user",
        "message": { "role": "user", "content": [{
            "type": "tool_result",
            "tool_use_id": format!("helper-report-{}", stored.seq),
            "is_error": false,
            "content": [{ "type": "text", "text": text }],
        }]},
        "parent_tool_use_id": null,
        "session_id": take_id,
        "tool": { "name": "background helper" },
    })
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
    if msg.meta.kind == MessageKind::HelperReport {
        let event = helper_report_event(stored, take_id);
        replay_events.push(event.clone());
        return (Some(event), replay_events);
    }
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
                        blocks
                            .push(json!({ "type": "thinking", "thinking": redact_string(text).0 }));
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

fn load_take_sync(
    db_path: &Path,
    project: &Path,
    id: &str,
) -> Result<LoadedTake, (StatusCode, Value)> {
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

pub(crate) async fn list_takes(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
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

pub(crate) async fn new_take(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(manager) = state.live_manager.clone() else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "status": "ready", "mode": state.config.intro.mode }),
        );
    };
    match manager.start_fresh_take(&state).await {
        Ok(()) => json_response(
            &state,
            StatusCode::OK,
            json!({ "status": "ready", "mode": "live" }),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "new_session_failed", "message": msg }),
        ),
    }
}

fn persist_default_model(dirs: &recode_core::paths::Dirs, provider: &str, model: &str) {
    let file = dirs.settings_file();
    let pv = Value::String(provider.to_string());
    let mv = Value::String(model.to_string());
    let _ = recode_ext::settings::write_setting(&file, &["ui", "default_provider"], Some(&pv));
    let _ = recode_ext::settings::write_setting(&file, &["ui", "default_model"], Some(&mv));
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
    if crate::providers_api::valid_provider(&provider) != Some(provider.as_str())
        || model.is_empty()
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
            let dirs_opt = state.resolve_dirs();
            let persist_provider = provider.clone();
            let persist_model = model.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(dirs) = dirs_opt {
                    persist_default_model(&dirs, &persist_provider, &persist_model);
                }
            })
            .await;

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

pub(crate) async fn switch_orchestrator(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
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
    let Ok(req) = serde_json::from_value::<OrchestratorSwitchRequest>(parsed) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing orchestrator." }),
        );
    };
    let orchestrator = req.orchestrator.trim().to_ascii_lowercase();
    if !matches!(
        orchestrator.as_str(),
        "rush" | "smart" | "deep" | "auto" | "fast" | "plan" | "team"
    ) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Unsupported orchestrator mode." }),
        );
    }

    let effort = match req.effort.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        Some(e) if matches!(e.as_str(), "low" | "medium" | "high") => e,
        Some(_) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Effort must be low, medium, or high." }),
            );
        }
        None => state
            .effort
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "medium".to_string()),
    };

    if let Ok(mut guard) = state.effort.lock() {
        *guard = effort.clone();
    }

    let Some(manager) = state.live_manager.clone() else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "orchestrator": orchestrator,
                "effort": effort,
                "take_id": Value::Null,
                "mode": state.config.intro.mode,
            }),
        );
    };

    match manager
        .switch_orchestrator(&state, orchestrator.clone())
        .await
    {
        Ok(take_id) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "orchestrator": orchestrator,
                "effort": effort,
                "take_id": take_id,
            }),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "switch_failed", "message": msg }),
        ),
    }
}

pub(crate) async fn fork_take(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > 64 * 1024 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Fork request payload too large." }),
        );
    }
    let req = if body.is_empty() {
        ForkTakeRequest {
            title: None,
            messages: Vec::new(),
        }
    } else {
        let Ok(parsed) = serde_json::from_slice::<ForkTakeRequest>(&body) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Invalid fork JSON payload." }),
            );
        };
        parsed
    };

    if let Some(manager) = state.live_manager.clone()
        && let Err(msg) = manager.start_fresh_take(&state).await
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "fork_failed", "message": msg }),
        );
    }

    let title = req
        .title
        .map(|s| redact_string(s.trim()).0)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Forked thread".to_string());
    let mut lines = vec![format!("[Forked Thread: {title}]")];
    let kept: Vec<&ForkMessageItem> = req.messages.iter().take(40).collect();
    for item in &kept {
        let role = match item.role.trim().to_ascii_lowercase().as_str() {
            "user" => "User",
            "assistant" => "Assistant",
            _ => "Context",
        };
        let snippet = truncate_chars(&redact_string(&item.text).0, 320);
        if !snippet.is_empty() {
            lines.push(format!("- {role}: {snippet}"));
        }
    }
    lines.push("\nContinue from this checkpoint:".to_string());

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "title": title,
            "forked_messages": kept.len(),
            "seed_prompt": lines.join("\n"),
        }),
    )
}

#[derive(Debug, Serialize)]
struct PresetSummary {
    name: String,
    summary: String,
    source: String,
}

#[derive(Debug, Serialize)]
struct RiffSummary {
    name: String,
    description: String,
    source: String,
}

/// The presets and skills listed among the mods, and the notice when a project preset or skill
/// was not used because one of the person's own has the same name.
#[derive(Debug, Default)]
struct ModListing {
    presets: Vec<PresetSummary>,
    riffs: Vec<RiffSummary>,
    notice: Option<String>,
}

#[derive(Debug, Serialize)]
struct DiscoveredThemeView {
    #[serde(flatten)]
    theme: recode_core::theme::ThemePack,
    source: recode_ext::themes::ThemeSource,
}

fn discover_themes_and_mods_sync(
    project: &Path,
) -> (
    Vec<DiscoveredThemeView>,
    Vec<String>,
    String,
    String,
    ModListing,
) {
    let project_themes = recode_core::paths::project_themes_dir(project)
        .display()
        .to_string();
    let Ok(dirs) = recode_core::paths::Dirs::from_env() else {
        let builtins = recode_core::theme::builtin_themes()
            .into_iter()
            .map(|theme| DiscoveredThemeView {
                theme,
                source: recode_ext::themes::ThemeSource::Builtin,
            })
            .collect();
        return (
            builtins,
            Vec::new(),
            "~/.config/recode/themes".to_string(),
            project_themes,
            ModListing::default(),
        );
    };

    let user_themes_dir = dirs.user_themes().display().to_string();
    let theme_set = recode_ext::themes::discover(&dirs, Some(project));
    let themes = theme_set
        .themes
        .into_iter()
        .map(|item| DiscoveredThemeView {
            theme: item.theme,
            source: item.source,
        })
        .collect();
    let warnings = theme_set
        .warnings
        .into_iter()
        .take(16)
        .map(|w| w.to_string())
        .collect();

    let preset_set = recode_ext::presets::discover(&dirs, Some(project));
    // A project preset or skill never replaces one of the person's own; say so when that happened.
    let preset_notice = preset_set.shadow_notice();
    let presets = preset_set
        .presets
        .into_iter()
        .take(24)
        .map(|p| PresetSummary {
            summary: p.summary(),
            name: p.name,
            source: match p.source {
                recode_ext::presets::PresetSource::Project => "project".to_string(),
                recode_ext::presets::PresetSource::User => "user".to_string(),
            },
        })
        .collect();

    let riff_set = recode_ext::riffs::discover(&dirs, Some(project), &[]);
    let notices: Vec<String> = preset_notice
        .into_iter()
        .chain(riff_set.shadow_notice())
        .collect();
    let riffs = riff_set
        .riffs
        .into_iter()
        .take(24)
        .map(|r| RiffSummary {
            name: r.name,
            description: r.description,
            source: format!("{:?}", r.source).to_ascii_lowercase(),
        })
        .collect();

    (
        themes,
        warnings,
        user_themes_dir,
        project_themes,
        ModListing {
            presets,
            riffs,
            notice: (!notices.is_empty()).then(|| notices.join(" ")),
        },
    )
}

pub(crate) async fn get_themes(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.config.project.clone();
    let loaded = tokio::task::spawn_blocking(move || discover_themes_and_mods_sync(&project)).await;
    let Ok((themes, warnings, themes_dir, project_themes_dir, mods)) = loaded else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "themes_unavailable", "message": "Could not load themes." }),
        );
    };

    let (active_theme, active_font) = match state.theme_state.lock() {
        Ok(guard) => {
            let valid = if themes.iter().any(|t| t.theme.id == guard.theme_id) {
                guard.theme_id.clone()
            } else {
                "prism".to_string()
            };
            (valid, guard.font_override.clone())
        }
        Err(_) => ("prism".to_string(), None),
    };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "active_theme": active_theme,
            "active_font": active_font,
            "themes_dir": themes_dir,
            "project_themes_dir": project_themes_dir,
            "themes": themes,
            "warnings": warnings,
            "mods": {
                "presets": mods.presets,
                "riffs": mods.riffs,
                "notice": mods.notice,
            }
        }),
    )
}

pub(crate) async fn set_theme(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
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
    let Ok(req) = serde_json::from_value::<ThemeSwitchRequest>(parsed) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing theme id." }),
        );
    };

    let wanted_id = req.theme.trim().to_ascii_lowercase();
    let font_override = match req.font.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match recode_core::theme::FontPreset::parse(raw) {
            Some(preset) => Some(preset.as_str().to_string()),
            None => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Unsupported typography preset." }),
                );
            }
        },
        None => None,
    };

    let project = state.config.project.clone();
    let should_save = req.save.unwrap_or(false) && state.config.intro.mode != "demo";
    let font_for_save = font_override.clone();
    let lookup_id = wanted_id.clone();

    let result = tokio::task::spawn_blocking(move || {
        if let Ok(dirs) = recode_core::paths::Dirs::from_env() {
            let set = recode_ext::themes::discover(&dirs, Some(&project));
            let picked = set.get(&lookup_id).map(|d| d.theme.clone());
            let mut saved = false;
            if picked.is_some() && should_save {
                let settings_file = dirs.settings_file();
                let theme_val = Value::String(lookup_id.clone());
                let res_theme = recode_ext::settings::write_setting(
                    &settings_file,
                    &["ui", "theme"],
                    Some(&theme_val),
                );
                let font_val = font_for_save.as_ref().map(|f| Value::String(f.clone()));
                let res_font = recode_ext::settings::write_setting(
                    &settings_file,
                    &["ui", "font"],
                    font_val.as_ref(),
                );
                saved = res_theme.is_ok() && res_font.is_ok();
            }
            (picked, saved)
        } else {
            let picked = recode_core::theme::builtin_themes()
                .into_iter()
                .find(|t| t.id == lookup_id);
            (picked, false)
        }
    })
    .await;

    let Ok((Some(theme), saved)) = result else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "unknown_theme", "message": "Requested theme was not found." }),
        );
    };

    if let Ok(mut guard) = state.theme_state.lock() {
        guard.theme_id = theme.id.clone();
        guard.font_override = font_override.clone();
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "active_theme": theme.id,
            "active_font": font_override,
            "saved": saved,
            "theme": theme,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::persist_default_model;
    use recode_core::paths::Dirs;

    #[test]
    fn persist_default_model_roundtrips_through_user_settings() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().to_string_lossy().into_owned();
        let dirs =
            Dirs::resolve(|k| (k == "RECODE_HOME").then(|| root.clone())).expect("dirs resolve");

        persist_default_model(&dirs, "claude-agent", "opus");

        let loaded =
            recode_ext::settings::load(&dirs, None, None).expect("settings load should succeed");
        assert!(
            loaded.warnings.is_empty(),
            "warnings: {:?}",
            loaded.warnings
        );
        let ui = &loaded.merged_untrusted().ui;
        assert_eq!(ui.default_provider.as_deref(), Some("claude-agent"));
        assert_eq!(ui.default_model.as_deref(), Some("opus"));
    }

    fn helper_report(seq: u64) -> recode_store::StoredMessage {
        recode_store::StoredMessage {
            seq,
            message: recode_core::Message::user(
                "Background helper bg1 (code) finished. REPORT_BODY",
            )
            .with_kind(recode_core::MessageKind::HelperReport),
        }
    }

    #[test]
    fn a_helper_report_is_shown_as_a_tool_result_not_as_the_person() {
        let (event, _) = super::message_to_replay_lines_and_view(
            &helper_report(4),
            "tk_1",
            &mut std::collections::HashMap::new(),
        );
        let event = event.expect("a helper report is shown");
        let block = &event["message"]["content"][0];
        assert_eq!(block["type"], "tool_result");
        assert!(
            block["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("REPORT_BODY")
        );
        assert_eq!(event["tool"]["name"], "background helper");
    }

    #[test]
    fn the_conversation_preview_skips_a_helper_report() {
        let prompt = recode_store::StoredMessage {
            seq: 2,
            message: recode_core::Message::user("the real prompt"),
        };
        let preview = super::first_user_preview(&[helper_report(1), prompt]).unwrap();
        assert!(preview.starts_with("the real prompt"), "{preview}");
    }
}
