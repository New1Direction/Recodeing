//! The page's socket: its limits, what may pass to the agent, and what the page is told.

use crate::providers_api::{live_available_models, models_beside};
use crate::request_auth::authenticate_ws_with_identity;
use crate::{DashboardConfig, ModelOption, Shared, session};
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use recode_line::{InBlock, InMessage};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::io::{AsyncWrite, AsyncWriteExt};

pub(crate) const MAX_INPUT_LINE: usize = 16 * 1024;
pub(crate) const MAX_INPUT_TOTAL: usize = 256 * 1024;
pub(crate) const MAX_OUTPUT_LINE: usize = 1024 * 1024;
pub(crate) const CUT_LINE: &[u8] = b"{\"type\":\"cut\"}\n";
const STOP_LINE: &[u8] = b"{\"type\":\"stop_turn\"}\n";
pub(crate) const INPUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
pub(crate) const SOCKET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) async fn upgrade(
    State(state): State<Arc<Shared>>,
    Query(wanted): Query<session::attach::Wanted>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let st_auth = Arc::clone(&state);
    let headers_auth = headers.clone();
    let authed =
        tokio::task::spawn_blocking(move || authenticate_ws_with_identity(&headers_auth, &st_auth))
            .await
            .ok()
            .flatten();
    let Some((_auth_mode, ident, selected_protocol)) = authed else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !ident.allows_live_session_ws() {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Single-use mock/demo sessions remain single-client (409); live sessions allow concurrent
    // desktop, phone, and RBAC collaborator subscribers on the multi-subscriber SessionBus.
    if state.live_manager.is_none() {
        if ident.role != crate::rbac::ShareRole::Owner {
            return StatusCode::FORBIDDEN.into_response();
        }
        if state
            .active_client
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return StatusCode::CONFLICT.into_response();
        }
    }
    ws.max_message_size(MAX_INPUT_LINE)
        .max_frame_size(MAX_INPUT_LINE)
        .protocols([selected_protocol])
        .on_upgrade(move |socket| {
            session::handle_socket_with_identity(socket, state, ident, wanted)
        })
}

pub(crate) fn valid_input(line: &str, first_sent: bool) -> bool {
    // The agent reads line by line: whatever follows a line break would be another input.
    if line.contains('\n') {
        return false;
    }
    let Ok(Some(input)) = recode_line::parse_in_line(line, 1) else {
        return false;
    };
    match input {
        InMessage::User { content, .. } => {
            matches!(content.as_slice(), [InBlock::Text { text }] if !text.trim().is_empty())
        }
        InMessage::Answer { .. }
        | InMessage::Cut
        | InMessage::StopTurn
        | InMessage::Pause
        | InMessage::Resume
        | InMessage::Unsend { .. }
        | InMessage::ShutdownAfterTurn
        | InMessage::Shutdown => first_sent,
        // The dashboard itself says when: see `session::came_back`.
        InMessage::Bounce | InMessage::RereadMemory => false,
    }
}

/// Whether `next` more bytes may be sent. Room is kept for a stop, and for a cut after that.
pub(crate) fn fits_input_budget(sent: usize, next: usize, is_cut: bool) -> bool {
    let reserve = if is_cut {
        0
    } else {
        STOP_LINE.len() + CUT_LINE.len()
    };
    sent.checked_add(next)
        .and_then(|size| size.checked_add(reserve))
        .is_some_and(|size| size <= MAX_INPUT_TOTAL)
}

pub(crate) fn display_field(value: &str, max_bytes: usize) -> Option<(String, bool)> {
    if value.len() > max_bytes {
        return None;
    }
    let (clean, findings) = recode_tape::redact::redact_string(value);
    if clean.len() > max_bytes || recode_tape::redact::redact_string(&clean).0 != clean {
        return None;
    }
    Some((clean, !findings.is_empty()))
}

pub(crate) fn ready_event(
    config: &DashboardConfig,
    override_provider: Option<&str>,
    override_model: Option<&str>,
    orchestrator: Option<&str>,
    take_id: Option<&str>,
) -> Value {
    let project = config
        .project
        .to_str()
        .and_then(|value| display_field(value, 4096));
    let provider = override_provider
        .or(config.intro.provider.as_deref())
        .and_then(|value| display_field(value, 1024));
    let model = override_model
        .or(config.intro.model.as_deref())
        .and_then(|value| display_field(value, 1024));
    let editor = config.intro.editor.as_ref().and_then(|selection| {
        if recode_core::paths::sensitive_project_path(std::path::Path::new(&selection.path)) {
            return None;
        }
        let (path, path_redacted) = display_field(&selection.path, 1024)?;
        let (text, text_redacted) = display_field(&selection.text, 8192)?;
        Some(json!({
            "path": path,
            "text": text,
            "first_line": selection.first_line,
            "last_line": selection.last_line,
            "unsaved": selection.unsaved,
            "redacted": selection.redacted || path_redacted || text_redacted,
        }))
    });
    let mode = match config.intro.mode.as_str() {
        "live" | "mock" | "demo" => config.intro.mode.as_str(),
        _ => "unknown",
    };
    let gate = match config.intro.gate.as_str() {
        "ask" | "workspace" | "free" => config.intro.gate.as_str(),
        _ => "unknown",
    };
    let booth = match config.intro.booth.as_str() {
        "required" | "auto" | "off" => config.intro.booth.as_str(),
        _ => "unknown",
    };
    let available_models = shown_models(&config.available_models);
    json!({
        "type": "dashboard",
        "format": "recode-dashboard@v2",
        "subtype": "ready",
        "project": project.as_ref().map(|item| &item.0),
        "project_redacted": project.as_ref().is_some_and(|item| item.1),
        "provider": provider.as_ref().map(|item| &item.0),
        "model": model.as_ref().map(|item| &item.0),
        "model_redacted": model.as_ref().is_some_and(|item| item.1),
        "orchestrator": orchestrator.unwrap_or("smart"),
        "take_id": take_id,
        "available_models": available_models,
        "mode": mode,
        "gate": gate,
        "booth": booth,
        "provider_verified": false,
        "editor_context": editor,
    })
}

fn shown_models(models: &[ModelOption]) -> Value {
    let shown = models.iter().filter_map(|item| {
        let p = display_field(&item.provider, 128)?.0;
        let m = display_field(&item.model, 256)?.0;
        let l = display_field(&item.label, 384)?.0;
        Some(json!({ "provider": p, "model": m, "label": l }))
    });
    shown.collect()
}

/// [`ready_event`] with the project that is open now, which may not be the one the dashboard was started
/// in, and in a live dashboard with the models that the connected accounts have now.
pub(crate) fn ready_now(
    state: &Shared,
    provider: Option<&str>,
    model: Option<&str>,
    orchestrator: Option<&str>,
    take_id: Option<&str>,
) -> Value {
    let mut ready = ready_event(&state.config, provider, model, orchestrator, take_id);
    if state.live_manager.is_some() {
        let models = match (provider, model) {
            (Some(provider), Some(model)) => {
                models_beside(state, (Some(provider.to_owned()), Some(model.to_owned())))
            }
            _ => live_available_models(state),
        };
        ready["available_models"] = shown_models(&models);
    }
    let project = state.current_project();
    let project = project.to_str().and_then(|name| display_field(name, 4096));
    ready["project_redacted"] = project.as_ref().is_some_and(|name| name.1).into();
    ready["project"] = project.map(|name| name.0).into();
    ready
}

pub(crate) async fn notice(socket: &mut WebSocket, subtype: &str, message: &str) {
    let value = json!({
        "type": "dashboard",
        "format": "recode-dashboard@v2",
        "subtype": subtype,
        "message": message,
    });
    let _ = tokio::time::timeout(
        SOCKET_TIMEOUT,
        socket.send(Message::Text(value.to_string().into())),
    )
    .await;
}

pub(crate) async fn write_input<W: AsyncWrite + Unpin>(
    input: &mut W,
    line: &[u8],
    timeout: std::time::Duration,
) -> bool {
    matches!(
        tokio::time::timeout(timeout, async {
            input.write_all(line).await?;
            input.write_all(b"\n").await?;
            input.flush().await
        })
        .await,
        Ok(Ok(()))
    )
}
