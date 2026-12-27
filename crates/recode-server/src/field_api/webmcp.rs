//! The WebMCP tools that a page offers.

use super::global_browser_policy;
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn get_webmcp(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    {
        let mut guard = state.field_manager.inner.lock().await;
        if let Some(ref mut s) = guard.session {
            let _ = s.refresh_state().await;
        }
    }
    let global = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct WebMcpCallRequest {
    tool: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    approved: bool,
}

pub(super) async fn execute_webmcp_inner(
    state: &Shared,
    tool_name: &str,
    args: &Value,
    approved: bool,
) -> Result<Value, (StatusCode, String)> {
    let global = global_browser_policy(state);
    let (origin, policy, control_mode) = state
        .field_manager
        .effective_policy_for_current(&global)
        .await;

    if policy == "deny" {
        return Err((
            StatusCode::FORBIDDEN,
            format!("WebMCP tool execution blocked by `deny` policy for {origin}."),
        ));
    }
    if policy == "ask" && !approved && control_mode != "takeover" {
        return Ok(json!({
            "ok": false,
            "requires_approval": true,
            "origin": origin,
            "tool": tool_name,
            "message": format!("Approve invoking `{tool_name}` on {origin}?")
        }));
    }

    let tool_json = serde_json::to_string(tool_name).unwrap_or_else(|_| "\"\"".to_string());
    let args_json = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
    let expr = format!(
        r#"(async () => {{
          const toolName = {tool_json};
          const args = {args_json} || {{}};
          const reg = window.__recodeWebMcpRegistry;
          if (reg && reg.has(toolName)) {{
            const entry = reg.get(toolName);
            if (typeof entry.execute === "function") {{
              const res = await entry.execute(args);
              return {{ ok: true, source: "imperative", output: res === undefined ? null : res }};
            }}
          }}
          const forms = Array.from(document.querySelectorAll("form[toolname]"));
          const targetForm = forms.find((f) => String(f.getAttribute("toolname") || "").trim() === toolName);
          if (targetForm) {{
            Object.entries(args).forEach(([k, v]) => {{
              const field = targetForm.elements.namedItem(k);
              if (field && "value" in field) {{
                if (field.type === "checkbox") field.checked = Boolean(v);
                else field.value = String(v ?? "");
                field.dispatchEvent(new Event("input", {{ bubbles: true }}));
                field.dispatchEvent(new Event("change", {{ bubbles: true }}));
              }}
            }});
            if (typeof targetForm.requestSubmit === "function") targetForm.requestSubmit();
            else targetForm.submit();
            return {{ ok: true, source: "declarative", submitted: true }};
          }}
          return {{ ok: false, error: "WebMCP tool not found on active page: " + toolName }};
        }})()"#
    );

    let mut guard = state.field_manager.inner.lock().await;
    let Some(ref mut s) = guard.session else {
        return Err((
            StatusCode::BAD_REQUEST,
            "The Field browser is not running.".to_string(),
        ));
    };
    let eval = s
        .cdp_call(
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "awaitPromise": true,
                "returnByValue": true
            }),
        )
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    tokio::time::sleep(std::time::Duration::from_millis(220)).await;
    let _ = s.refresh_state().await;

    let call_val = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or_else(|| json!({ "ok": true }));
    Ok(json!({
        "ok": call_val.get("ok").and_then(Value::as_bool).unwrap_or(true),
        "result": call_val,
        "url": s.url,
        "title": s.title,
        "screenshot": s.screenshot
    }))
}

pub(crate) async fn call_webmcp(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<WebMcpCallRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let tool_name = body.tool.trim();
    if tool_name.is_empty() || tool_name.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid WebMCP tool name." })),
        )
            .into_response();
    }
    match execute_webmcp_inner(&state, tool_name, &body.args, body.approved).await {
        Ok(payload) => Json(payload).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}
