//! Per-thread remote agent triggers (`/api/orbs/triggers*`, `/api/orbs/webhook/{token}`).
//!
//! Starts a fresh spend-capped remote agent on an isolated branch for each matching GitHub Issue
//! (`gh`), Linear ticket, or incoming capability-token Webhook delivery.
//!
//! # Limits
//!
//! - An issue has one agent per trigger, however often its event is sent. An event without an issue has
//!   one per delivery number, and one each time it is sent when it has no such number either.
//! - Only the label or the assignee is compared, and only when the event says them.
//! - Of Linear's events only those about an issue that is not done start an agent.
//! - One poll looks at the newest 200 open issues and starts five agents at most.

use super::orb_events::{Issue, Task, not_started_yet, renamed, task_of, was_seen};
use super::orb_settle::settle;
use super::{
    LaunchError, LaunchOrbReq, MAX_BODY_BYTES, MAX_TRIGGERS, OrbRecord, OrbTriggerRule, StoreError,
    change_store, load_store, mint_token, now_unix, spawn_orb_internal,
};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, post};
use recode_core::Coded;
use recode_core::spend_ceiling::Offered;
use recode_tape::checkout::command_with_git;
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

/// What each agent of a trigger may be allowed to spend. Nobody is there when one starts, so less than
/// for one that a person starts.
const TRIGGER_CEILING: Offered = Offered {
    default: 5_000_000,
    least: 500_000,
    most: 100_000_000,
};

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
    let cap_micro_usd = match TRIGGER_CEILING.read(req.spend_cap_usd) {
        Ok(cap) => cap,
        Err(error) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": error.code(), "message": error.to_string() }),
            );
        }
    };
    let rule = OrbTriggerRule {
        id: mint_token("trg", 5),
        kind: req.kind,
        label_or_filter: req.label_or_filter.trim().chars().take(80).collect(),
        driver: req.driver.unwrap_or_else(|| "auto".into()),
        spend_cap_usd: cap_micro_usd as f64 / 1_000_000.0,
        webhook_token: mint_token("wh", 12),
        seen_keys: Vec::new(),
        last_status: "It has not started an agent yet.".into(),
        created_unix: now_unix(),
    };
    let saved = change_store(&state, |store| {
        store.triggers.insert(0, rule.clone());
        store.triggers.truncate(MAX_TRIGGERS);
    });
    if let Err(error) = saved {
        return error.answer(&state);
    }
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
    match change_store(&state, |store| store.triggers.retain(|t| t.id != id)) {
        Ok(()) => json_response(&state, StatusCode::OK, json!({ "ok": true })),
        Err(error) => error.answer(&state),
    }
}

async fn poll_trigger_now(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let rule = match load_store(&state) {
        Ok(store) => store.triggers.into_iter().find(|t| t.id == id),
        Err(error) => return error.answer(&state),
    };
    let Some(rule) = rule else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let polled = match rule.kind.as_str() {
        "github_issues" => start_new_issues(&state, &rule).await,
        _ => Err("only GitHub issues are read from here. This trigger starts an agent when its webhook URL is called.".to_owned()),
    };
    let said = match &polled {
        Ok(polled) => polled.said(),
        Err(why) => format!("Not checked: {why}"),
    };
    if let Err(error) = change_trigger(&state, &id, |t| t.last_status = said.clone()) {
        return error.answer(&state);
    }
    let answer = match polled {
        Ok(polled) => json!({
            "ok": polled.failed.is_empty(),
            "spawned": polled.spawned,
            "waiting": polled.waiting,
            "message": said,
        }),
        Err(_) => json!({ "ok": false, "error": "not_checked", "message": said, "spawned": [] }),
    };
    json_response(&state, StatusCode::OK, answer)
}

/// Changes trigger `id`. `None` when it is not there any more.
fn change_trigger<R>(
    state: &Shared,
    id: &str,
    change: impl FnOnce(&mut OrbTriggerRule) -> R,
) -> Result<Option<R>, StoreError> {
    change_store(state, |store| {
        store.triggers.iter_mut().find(|t| t.id == id).map(change)
    })
}

/// Starts the agent for `task`, unless the trigger has started one for the same thing before.
async fn start(
    state: &Arc<Shared>,
    rule: &OrbTriggerRule,
    task: Task,
) -> Result<Option<OrbRecord>, LaunchError> {
    // An agent that a closed dashboard never began has not had its issue.
    settle(state).await;
    // Noted before the start, so that the same event at the same moment does not start it too.
    if let Some(key) = &task.key {
        let noted = change_trigger(state, &rule.id, |t| {
            let is_new = !was_seen(&t.seen_keys, key);
            if is_new {
                t.seen_keys.push(key.clone());
            }
            is_new
        });
        if noted.map_err(LaunchError::Store)? != Some(true) {
            return Ok(None);
        }
    }
    let request = LaunchOrbReq {
        prompt: task.prompt,
        title: Some(task.title),
        driver: Some(rule.driver.clone()),
        spend_cap_usd: Some(rule.spend_cap_usd),
        region: None,
        source: Some(task.key.clone().unwrap_or_else(|| "webhook".into())),
        trigger: Some(rule.id.clone()),
    };
    let started = spawn_orb_internal(state, request).await;
    if let (Err(_), Some(key)) = (&started, &task.key) {
        // It can be tried again. When this cannot be saved either, the first error is the one to tell.
        let _ = change_trigger(state, &rule.id, |t| t.seen_keys.retain(|seen| seen != key));
    }
    started.map(Some)
}

/// What one look at the open issues came to.
#[derive(Default)]
struct Polled {
    spawned: Vec<OrbRecord>,
    waiting: usize,
    failed: Vec<String>,
}

impl Polled {
    fn said(&self) -> String {
        let mut said = match self.spawned.len() {
            0 => "Checked, nothing new.".to_owned(),
            1 => "Checked, 1 agent started.".to_owned(),
            several => format!("Checked, {several} agents started."),
        };
        if self.waiting > 0 {
            said.push_str(&format!(" {} more wait for the next check.", self.waiting));
        }
        for failed in &self.failed {
            said.push_str(&format!(" {failed}"));
        }
        said
    }
}

/// Starts an agent for each open issue with the trigger's label that has not had one.
async fn start_new_issues(state: &Arc<Shared>, rule: &OrbTriggerRule) -> Result<Polled, String> {
    settle(state).await;
    let label = match rule.label_or_filter.as_str() {
        "" => "recode",
        label => label,
    };
    let open = open_issues(&state.current_project(), label).await?;
    let seen = change_trigger(state, &rule.id, |t| {
        t.seen_keys = renamed(&t.seen_keys, &open);
        t.seen_keys.clone()
    });
    let seen = seen.map_err(|error| error.to_string())?.unwrap_or_default();
    let (now, waiting) = not_started_yet(open, &seen);
    let mut polled = Polled {
        waiting,
        ..Polled::default()
    };
    for issue in now {
        let number = issue.number;
        match start(state, rule, issue.into_task()).await {
            Ok(started) => polled.spawned.extend(started),
            Err(LaunchError::Store(error)) => return Err(error.to_string()),
            // The others are not kept waiting by one that cannot be started.
            Err(error) => polled
                .failed
                .push(format!("Issue #{number} could not be started: {error}.")),
        }
    }
    Ok(polled)
}

async fn open_issues(project: &Path, label: &str) -> Result<Vec<Issue>, String> {
    let listed = Command::from(command_with_git("gh"))
        .current_dir(project)
        .args(["issue", "list", "--state", "open", "--label", label])
        .args(["--limit", "200", "--json", "number,title,body,url"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| format!("`gh` could not be started ({error})."))?;
    if !listed.status.success() {
        let said = redact_string(&String::from_utf8_lossy(&listed.stderr)).0;
        let why = said.lines().next().unwrap_or("it gave no reason");
        return Err(format!("`gh issue list` failed: {why}"));
    }
    serde_json::from_slice(&listed.stdout)
        .map_err(|_| "`gh issue list` did not answer with a list.".to_owned())
}

async fn receive_webhook(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let store = match load_store(&state) {
        Ok(store) => store,
        Err(error) => return error.answer(&state),
    };
    let Some(rule) = store
        .triggers
        .iter()
        .find(|t| t.webhook_token == token)
        .cloned()
    else {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    };
    let delivery = ["x-github-delivery", "linear-delivery"]
        .iter()
        .find_map(|name| headers.get(*name)?.to_str().ok());
    let event: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    // The sender did nothing wrong, and an error would make it send the event again.
    let nothing = |why: &str| json!({ "ok": true, "started": false, "message": format!("Nothing was started: {why}.") });
    let task = match task_of(&event, delivery, &rule.label_or_filter) {
        Ok(task) => task,
        Err(why) => return json_response(&state, StatusCode::OK, nothing(why)),
    };
    match start(&state, &rule, task).await {
        Ok(Some(orb)) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "started": true, "orb_id": orb.id }),
        ),
        Ok(None) => json_response(
            &state,
            StatusCode::OK,
            nothing("this trigger has started an agent for it before"),
        ),
        Err(LaunchError::Store(error)) => error.answer(&state),
        Err(error) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "spawn_failed", "message": error.to_string() }),
        ),
    }
}
