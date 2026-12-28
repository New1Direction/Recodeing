//! What an agent or a person does on the page: click, type, fill, scroll, wait.

use super::page_scripts::TARGET_RESOLVER_PREFIX;
use super::routines::RoutineStep;
use super::{FieldSession, VIEWPORT_HEIGHT, VIEWPORT_WIDTH, global_browser_policy};
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
pub(crate) struct ActionRequest {
    action: String,
    x: Option<f64>,
    y: Option<f64>,
    delta_y: Option<f64>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    press_enter: bool,
    #[serde(rename = "ref", alias = "ref_id", default)]
    ref_id: Option<String>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    full_page: bool,
}

pub(super) async fn execute_session_action(
    s: &mut FieldSession,
    body: &ActionRequest,
) -> Result<(), String> {
    let act = body.action.trim().to_ascii_lowercase();
    match act.as_str() {
        "takeover" => {
            s.control_mode = "takeover".to_string();
            Ok(())
        }
        "release" | "resume" => {
            s.control_mode = "agent".to_string();
            if s.blocker
                .as_ref()
                .and_then(|b| b.get("kind").and_then(Value::as_str))
                == Some("human_verification")
            {
                s.blocker = None;
            }
            s.refresh_state().await
        }
        "pause" => {
            s.control_mode = "paused".to_string();
            Ok(())
        }
        "reload" => {
            s.cdp_call("Page.reload", json!({})).await?;
            s.wait_for_page_ready(2500).await;
            s.refresh_state().await
        }
        "back" | "forward" => {
            let delta = if act == "back" { -1 } else { 1 };
            s.cdp_call(
                "Runtime.evaluate",
                json!({ "expression": format!("history.go({delta}); true") }),
            )
            .await?;
            s.wait_for_page_ready(2000).await;
            s.refresh_state().await
        }
        "snapshot" => s.refresh_state_with_opts(body.full_page).await,
        "clear_diagnostics" => {
            s.console_errors.clear();
            s.network_errors.clear();
            s.dialogs.clear();
            Ok(())
        }
        "click" | "click_ref" | "double_click" => click(s, body, &act).await,
        "hover" => hover(s, body).await,
        "scroll" => scroll(s, body).await,
        "type" => type_text(s, body).await,
        "fill" => fill(s, body).await,
        "select" => select_option(s, body).await,
        "press" => {
            let key_name = body
                .key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
                .unwrap_or(if body.text.is_empty() {
                    "Enter"
                } else {
                    body.text.as_str()
                });
            s.dispatch_named_key(key_name).await?;
            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            s.refresh_state().await
        }
        "wait_for" => wait_for(s, body).await,
        "extract" => {
            let _ = s.run_extract().await?;
            s.refresh_state().await
        }
        _ => Err(format!("Unsupported browser action: `{act}`.")),
    }
}

async fn click(s: &mut FieldSession, body: &ActionRequest, act: &str) -> Result<(), String> {
    let (x, y) = if body.ref_id.is_some()
        || body.selector.is_some()
        || (act == "click_ref" && !body.text.is_empty())
    {
        s.resolve_target_coords(
            body.ref_id.as_deref(),
            body.selector.as_deref(),
            (!body.text.is_empty()).then_some(body.text.as_str()),
        )
        .await?
    } else {
        let max_w = if s.viewport_w > 0.0 {
            s.viewport_w
        } else {
            VIEWPORT_WIDTH
        };
        let max_h = if s.viewport_h > 0.0 {
            s.viewport_h
        } else {
            VIEWPORT_HEIGHT
        };
        (
            body.x.unwrap_or(max_w * 0.5).clamp(0.0, max_w),
            body.y.unwrap_or(max_h * 0.5).clamp(0.0, max_h),
        )
    };
    let count = if act == "double_click" { 2 } else { 1 };
    s.dispatch_mouse_click(x, y, count).await?;
    tokio::time::sleep(std::time::Duration::from_millis(220)).await;
    s.refresh_state().await
}

async fn hover(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    let (x, y) = if body.ref_id.is_some() || body.selector.is_some() {
        s.resolve_target_coords(
            body.ref_id.as_deref(),
            body.selector.as_deref(),
            (!body.text.is_empty()).then_some(body.text.as_str()),
        )
        .await?
    } else {
        let max_w = if s.viewport_w > 0.0 {
            s.viewport_w
        } else {
            VIEWPORT_WIDTH
        };
        let max_h = if s.viewport_h > 0.0 {
            s.viewport_h
        } else {
            VIEWPORT_HEIGHT
        };
        (
            body.x.unwrap_or(max_w * 0.5).clamp(0.0, max_w),
            body.y.unwrap_or(max_h * 0.5).clamp(0.0, max_h),
        )
    };
    s.cdp_call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": x, "y": y }),
    )
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(140)).await;
    s.refresh_state().await
}

async fn scroll(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    if let Some(ref ref_id) = body.ref_id {
        let _ = s
            .resolve_target_coords(Some(ref_id.as_str()), body.selector.as_deref(), None)
            .await?;
    } else if let Some(ref dir) = body.direction {
        let js = match dir.trim().to_ascii_lowercase().as_str() {
            "top" => "window.scrollTo({ top: 0, behavior: 'instant' }); true",
            "bottom" => {
                "window.scrollTo({ top: document.documentElement.scrollHeight, behavior: 'instant' }); true"
            }
            "up" => "window.scrollBy(0, -Math.round(window.innerHeight * 0.8)); true",
            _ => "window.scrollBy(0, Math.round(window.innerHeight * 0.8)); true",
        };
        s.cdp_call("Runtime.evaluate", json!({ "expression": js }))
            .await?;
    } else {
        let dy = body.delta_y.unwrap_or(320.0).clamp(-4000.0, 4000.0);
        s.cdp_call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": 640.0, "y": 400.0, "deltaX": 0.0, "deltaY": dy }),
        )
        .await?;
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    s.refresh_state().await
}

async fn type_text(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    if body.ref_id.is_some() || body.selector.is_some() {
        let (x, y) = s
            .resolve_target_coords(body.ref_id.as_deref(), body.selector.as_deref(), None)
            .await?;
        s.dispatch_mouse_click(x, y, 1).await?;
    }
    if !body.text.is_empty() {
        s.cdp_call("Input.insertText", json!({ "text": body.text }))
            .await?;
    }
    if body.press_enter {
        s.dispatch_named_key("Enter").await?;
    }
    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
    s.refresh_state().await
}

async fn fill(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    let val_text = body.value.as_deref().unwrap_or(&body.text);
    let r_json = serde_json::to_string(&body.ref_id.as_deref().unwrap_or(""))
        .unwrap_or_else(|_| "\"\"".to_string());
    let s_json = serde_json::to_string(&body.selector.as_deref().unwrap_or(""))
        .unwrap_or_else(|_| "\"\"".to_string());
    let v_json = serde_json::to_string(val_text).unwrap_or_else(|_| "\"\"".to_string());
    let expr = format!(
        r#"(() => {{
                  {TARGET_RESOLVER_PREFIX}
                  const hit = findTarget({r_json}, {s_json}, "");
                  if (!hit || !hit.el) return {{ ok: false, error: "Element not found." }};
                  const el = hit.el;
                  try {{ el.scrollIntoView({{ block: "center", behavior: "instant" }}); }} catch {{}}
                  if (typeof el.focus === "function") el.focus();
                  if (el.tagName === "INPUT" && (el.type === "checkbox" || el.type === "radio")) {{
                    el.checked = {v_json} !== "false" && {v_json} !== "0" && {v_json} !== "";
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    return {{ ok: true }};
                  }}
                  if ("value" in el) {{
                    const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
                    const desc = Object.getOwnPropertyDescriptor(proto, "value");
                    if (desc && typeof desc.set === "function") desc.set.call(el, {v_json});
                    else el.value = {v_json};
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    return {{ ok: true }};
                  }}
                  if (el.isContentEditable) {{
                    el.textContent = {v_json};
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    return {{ ok: true }};
                  }}
                  return {{ ok: false, error: "Target is not an editable field." }};
                }})()"#
    );
    let eval = s
        .cdp_call(
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        )
        .await?;
    let ok = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
        .unwrap_or(false);
    if !ok {
        let err = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.get("error").and_then(Value::as_str))
            .unwrap_or("Could not fill element.");
        return Err(err.to_string());
    }
    if body.press_enter {
        s.dispatch_named_key("Enter").await?;
    }
    tokio::time::sleep(std::time::Duration::from_millis(140)).await;
    s.refresh_state().await
}

async fn select_option(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    let target_val = body.value.as_deref().unwrap_or(&body.text);
    let r_json = serde_json::to_string(&body.ref_id.as_deref().unwrap_or(""))
        .unwrap_or_else(|_| "\"\"".to_string());
    let s_json = serde_json::to_string(&body.selector.as_deref().unwrap_or(""))
        .unwrap_or_else(|_| "\"\"".to_string());
    let v_json = serde_json::to_string(target_val).unwrap_or_else(|_| "\"\"".to_string());
    let expr = format!(
        r#"(() => {{
                  {TARGET_RESOLVER_PREFIX}
                  const hit = findTarget({r_json}, {s_json}, "");
                  if (!hit || !hit.el || hit.el.tagName !== "SELECT") {{
                    return {{ ok: false, error: "Select element not found." }};
                  }}
                  const sel = hit.el;
                  const want = {v_json};
                  let matched = false;
                  for (const opt of sel.options) {{
                    if (opt.value === want || opt.text.trim() === want.trim()) {{
                      sel.value = opt.value;
                      matched = true;
                      break;
                    }}
                  }}
                  if (!matched) return {{ ok: false, error: "Option not found in select element." }};
                  sel.dispatchEvent(new Event("input", {{ bubbles: true }}));
                  sel.dispatchEvent(new Event("change", {{ bubbles: true }}));
                  return {{ ok: true, value: sel.value }};
                }})()"#
    );
    let eval = s
        .cdp_call(
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        )
        .await?;
    let ok = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
        .unwrap_or(false);
    if !ok {
        let err = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.get("error").and_then(Value::as_str))
            .unwrap_or("Could not select option.");
        return Err(err.to_string());
    }
    tokio::time::sleep(std::time::Duration::from_millis(140)).await;
    s.refresh_state().await
}

async fn wait_for(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    let sel = body.selector.as_deref().unwrap_or("").trim();
    let text_needle = body.text.trim();
    if sel.is_empty() && text_needle.is_empty() {
        return Err("`wait_for` requires `selector` or `text`.".to_string());
    }
    let wait_ms = body.timeout_ms.unwrap_or(4000).clamp(200, 10_000);
    let s_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
    let t_json = serde_json::to_string(text_needle).unwrap_or_else(|_| "\"\"".to_string());
    let probe_js = format!(
        r#"(() => {{
                  {TARGET_RESOLVER_PREFIX}
                  if ({s_json}) {{
                    const hit = queryDeep(document, {s_json});
                    if (!hit || !hit.el) return false;
                  }}
                  if ({t_json}) {{
                    const txt = document.body ? String(document.body.innerText || "") : "";
                    if (!txt.includes({t_json})) return false;
                  }}
                  return true;
                }})()"#
    );
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    let mut matched = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(eval) = s
            .cdp_call(
                "Runtime.evaluate",
                json!({ "expression": probe_js, "returnByValue": true }),
            )
            .await
            && eval
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_bool)
                == Some(true)
        {
            matched = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(90)).await;
    }
    if !matched {
        return Err(format!(
            "Timed out after {wait_ms}ms waiting for page condition."
        ));
    }
    s.refresh_state().await
}

pub(crate) async fn perform_action(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<ActionRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let global = global_browser_policy(&state);
    // A `deny` policy, global or for the current site, blocks clicks and typing as well as
    // navigation and WebMCP calls.
    let (origin, policy, _) = state
        .field_manager
        .effective_policy_for_current(&global)
        .await;
    if policy == "deny" {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": format!("Browser actions are blocked by policy (`deny`) for {origin}.")
            })),
        )
            .into_response();
    }
    {
        let mut guard = state.field_manager.inner.lock().await;
        let Some(ref mut s) = guard.session else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "The Field browser is not started." })),
            )
                .into_response();
        };
        if let Err(err) = execute_session_action(s, &body).await {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

pub(super) fn routine_step_to_action_req(step: &RoutineStep) -> ActionRequest {
    let args = &step.args;
    ActionRequest {
        action: step.action.clone(),
        x: args.get("x").and_then(Value::as_f64),
        y: args.get("y").and_then(Value::as_f64),
        delta_y: args.get("delta_y").and_then(Value::as_f64),
        text: args
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if matches!(step.action.as_str(), "wait_for" | "press" | "type") {
                    step.target.clone()
                } else {
                    String::new()
                }
            }),
        press_enter: args
            .get("press_enter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ref_id: args
            .get("ref")
            .or_else(|| args.get("ref_id"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                let t = step.target.trim();
                (t.starts_with('@')
                    || t.starts_with('e') && t[1..].chars().all(|c| c.is_ascii_digit()))
                .then(|| t.to_string())
            }),
        selector: args
            .get("selector")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                let t = step.target.trim();
                (!t.is_empty()
                    && !t.starts_with('@')
                    && !matches!(step.action.as_str(), "wait_for" | "press" | "type"))
                .then(|| t.to_string())
            }),
        value: args
            .get("value")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        key: args
            .get("key")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        direction: args
            .get("direction")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        timeout_ms: args.get("timeout_ms").and_then(Value::as_u64),
        full_page: args
            .get("full_page")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}
