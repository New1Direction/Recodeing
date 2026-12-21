//! Per-thread remote agent triggers (`/api/orbs/triggers*`, `/api/orbs/webhook/{token}`).
//!
//! Starts a fresh spend-capped remote agent on an isolated branch for each matching GitHub Issue
//! (`gh`), Linear ticket, or incoming capability-token Webhook delivery.

use super::{
    LaunchOrbReq, MAX_BODY_BYTES, MAX_TRIGGERS, OrbTriggerRule, load_store, mint_token, now_unix,
    save_store, spawn_orb_internal,
};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, post};
use serde::Deserialize;
use serde_json::json;
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/orbs/triggers", post(add_trigger))
        .route("/api/orbs/triggers/{id}", delete(remove_trigger))
        .route("/api/orbs/triggers/{id}/poll", post(poll_trigger_now))
        .route("/api/orbs/webhook/{token}", post(receive_webhook))
}

#[derive(Debug, Deserialize)]
struct AddTriggerReq {
    kind: String,
    #[serde(default)]
    label_or_filter: String,
    #[serde(default)]
    driver: Option<String>,
    #[serde(default)]
    spend_cap_usd: Option<f64>,
}

async fn add_trigger(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Ok(req) = serde_json::from_slice::<AddTriggerReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    if !matches!(
        req.kind.as_str(),
        "github_issues" | "linear_issues" | "webhook"
    ) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_kind", "message": "Kind must be github_issues, linear_issues, or webhook." }),
        );
    }
    let mut store = load_store(&state);
    let rule = OrbTriggerRule {
        id: mint_token("trg", 5),
        kind: req.kind,
        label_or_filter: req.label_or_filter.trim().chars().take(80).collect(),
        driver: req.driver.unwrap_or_else(|| "auto".into()),
        spend_cap_usd: req.spend_cap_usd.unwrap_or(5.0).clamp(0.5, 100.0),
        webhook_token: mint_token("wh", 12),
        seen_keys: Vec::new(),
        last_status: "Ready — spawns 1 isolated remote agent per issue/delivery".into(),
        created_unix: now_unix(),
    };
    store.triggers.insert(0, rule.clone());
    store.triggers.truncate(MAX_TRIGGERS);
    let _ = save_store(&state, &store);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "trigger": rule }),
    )
}

async fn remove_trigger(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut store = load_store(&state);
    store.triggers.retain(|t| t.id != id);
    let _ = save_store(&state, &store);
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

async fn poll_trigger_now(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut store = load_store(&state);
    let Some(idx) = store.triggers.iter().position(|t| t.id == id) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let rule = store.triggers[idx].clone();
    let mut spawned = Vec::new();

    if rule.kind == "github_issues" {
        let label = if rule.label_or_filter.is_empty() {
            "recode"
        } else {
            &rule.label_or_filter
        };
        let out = Command::new("gh")
            .current_dir(state.current_project())
            .args([
                "issue",
                "list",
                "--state",
                "open",
                "--label",
                label,
                "--limit",
                "5",
                "--json",
                "number,title,body,url",
            ])
            .stdin(Stdio::null())
            .output()
            .await;
        if let Ok(o) = out
            && o.status.success()
            && let Ok(items) = serde_json::from_slice::<Vec<serde_json::Value>>(&o.stdout)
        {
            for item in items {
                let num = item.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
                let key = format!("gh#{num}");
                if num == 0 || store.triggers[idx].seen_keys.contains(&key) {
                    continue;
                }
                store.triggers[idx].seen_keys.push(key.clone());
                let title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("GitHub Issue");
                let body = item.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let _ = save_store(&state, &store);
                if let Ok(orb) = spawn_orb_internal(
                    &state,
                    LaunchOrbReq {
                        prompt: format!("Resolve GitHub issue #{num}: {title}\n\n{body}"),
                        title: Some(format!("GH #{num}: {title}")),
                        driver: Some(rule.driver.clone()),
                        spend_cap_usd: Some(rule.spend_cap_usd),
                        region: None,
                        source: Some(key),
                    },
                )
                .await
                {
                    spawned.push(orb);
                }
                store = load_store(&state);
            }
        }
    }

    if let Some(t) = store.triggers.iter_mut().find(|t| t.id == id) {
        t.last_status = format!("Checked · spawned {} new remote agent(s)", spawned.len());
    }
    let _ = save_store(&state, &store);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "spawned": spawned }),
    )
}

async fn receive_webhook(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    body: Bytes,
) -> Response {
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let store = load_store(&state);
    let Some(rule) = store
        .triggers
        .iter()
        .find(|t| t.webhook_token == token)
        .cloned()
    else {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    };
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let title = payload
        .pointer("/issue/title")
        .or_else(|| payload.pointer("/data/title"))
        .or_else(|| payload.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("Webhook task");
    let desc = payload
        .pointer("/issue/body")
        .or_else(|| payload.pointer("/data/description"))
        .or_else(|| payload.get("prompt"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let prompt = format!("{title}\n\n{desc}").trim().to_owned();
    match spawn_orb_internal(
        &state,
        LaunchOrbReq {
            prompt: if prompt.is_empty() {
                "Inspect incoming webhook trigger".into()
            } else {
                prompt
            },
            title: Some(format!("Webhook · {title}")),
            driver: Some(rule.driver),
            spend_cap_usd: Some(rule.spend_cap_usd),
            region: None,
            source: Some("webhook".into()),
        },
    )
    .await
    {
        Ok(orb) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "orb_id": orb.id }),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "spawn_failed", "message": msg }),
        ),
    }
}
