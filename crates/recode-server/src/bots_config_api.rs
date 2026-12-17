//! Bots: memory, schedules, triggers and the signed GitHub webhook.

use crate::bots_api::{blocking, guard, parse, read_allowed};
use crate::{Shared, json_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_bots::store::triggers as trigger_store;
use recode_bots::store::{bots, memory};
use recode_bots::{BotsError, commands, schedule, triggers};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_WEBHOOK_BODY: usize = 1024 * 1024;

fn owned_by<T>(
    found: &str,
    bot: &str,
    kind: &'static str,
    id: &str,
    value: T,
) -> recode_bots::Result<T> {
    if found == bot {
        Ok(value)
    } else {
        Err(BotsError::NotFound {
            kind,
            id: id.to_owned(),
        })
    }
}

pub(crate) async fn list_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        Ok(json!({"entries": memory::list(conn, &id)?}))
    })
    .await
}

#[derive(Deserialize)]
struct AddMemory {
    #[serde(default = "default_kind")]
    kind: String,
    text: String,
}

fn default_kind() -> String {
    "preference".into()
}

pub(crate) async fn add_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let req: AddMemory = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        commands::add_user_memory(conn, &id, &req.kind, &req.text)
    })
    .await
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum MemoryChange {
    Correct { text: String },
    Dispute { disputed: bool },
    Delete,
}

pub(crate) async fn change_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, mem)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let change: MemoryChange = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        match change {
            MemoryChange::Correct { text } => {
                commands::correct_memory(conn, &id, &mem, &text)?;
            }
            MemoryChange::Dispute { disputed } => memory::set_disputed(conn, &id, &mem, disputed)?,
            MemoryChange::Delete => memory::delete(conn, &id, &mem)?,
        }
        Ok(json!({"entries": memory::list(conn, &id)?}))
    })
    .await
}

/// A memory entry's sources, each resolved to the message, task or artifact it names.
pub(crate) async fn memory_sources(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, mem)): AxumPath<(String, String)>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        commands::memory_evidence(conn, &id, &mem)
    })
    .await
}

pub(crate) async fn export_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| commands::export_memory(conn, &id)).await
}

pub(crate) async fn list_automation(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        Ok(json!({
            "schedules": trigger_store::list_schedules(conn, Some(&id))?,
            "triggers": trigger_store::list_triggers(conn, Some(&id))?,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct NewSchedule {
    label: String,
    spec: String,
    timezone: String,
    #[serde(default = "default_catch_up")]
    catch_up: String,
    prompt: String,
}

fn default_catch_up() -> String {
    "skip".into()
}

pub(crate) async fn add_schedule(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let req: NewSchedule = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        schedule::create(
            conn,
            &id,
            &req.label,
            &req.spec,
            &req.timezone,
            &req.catch_up,
            &req.prompt,
        )
    })
    .await
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Toggle {
    Pause,
    Resume,
    Delete,
}

pub(crate) async fn change_schedule(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, sched)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let op: Toggle = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        let found = trigger_store::get_schedule(conn, &sched)?;
        owned_by(&found.bot_id, &id, "schedule", &sched, ())?;
        match op {
            Toggle::Pause => {
                schedule::set_paused(conn, &sched, true)?;
            }
            Toggle::Resume => {
                schedule::set_paused(conn, &sched, false)?;
            }
            Toggle::Delete => trigger_store::delete_schedule(conn, &sched)?,
        }
        Ok(json!({"ok": true}))
    })
    .await
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum NewTrigger {
    GithubIssues {
        repo: String,
        label: String,
        #[serde(default = "default_poll")]
        poll_every_ms: i64,
        #[serde(default)]
        cooldown_ms: i64,
    },
    GithubWebhook {
        secret_env: String,
        #[serde(default)]
        events: Vec<String>,
        #[serde(default)]
        cooldown_ms: i64,
    },
    /// Follow up on the bot's own open pull requests (failing checks, review comments).
    GithubPrFollowup {
        #[serde(default = "default_poll")]
        poll_every_ms: i64,
        #[serde(default)]
        cooldown_ms: i64,
    },
    /// Linear issues assigned to someone (an email address or `me`) or carrying a label.
    LinearIssues {
        secret_env: String,
        #[serde(default)]
        assignee: Option<String>,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        comment_on_pr: bool,
        #[serde(default = "default_poll")]
        poll_every_ms: i64,
        #[serde(default)]
        cooldown_ms: i64,
    },
    /// Slack messages in one channel that mention the bot's Slack app.
    SlackMentions {
        secret_env: String,
        channel: String,
        #[serde(default = "default_chat_poll")]
        poll_every_ms: i64,
        #[serde(default)]
        cooldown_ms: i64,
    },
}

fn default_poll() -> i64 {
    5 * 60 * 1000
}

/// People wait on a chat reply, so Slack is read every minute (the shortest check allowed).
fn default_chat_poll() -> i64 {
    60 * 1000
}

pub(crate) async fn add_trigger(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let req: NewTrigger = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        match req {
            NewTrigger::GithubIssues {
                repo,
                label,
                poll_every_ms,
                cooldown_ms,
            } => triggers::create_issue_poll(conn, &id, &repo, &label, poll_every_ms, cooldown_ms),
            NewTrigger::GithubWebhook {
                secret_env,
                events,
                cooldown_ms,
            } => triggers::create_webhook(conn, &id, &secret_env, &events, cooldown_ms),
            NewTrigger::GithubPrFollowup {
                poll_every_ms,
                cooldown_ms,
            } => triggers::create_pr_followup(conn, &id, poll_every_ms, cooldown_ms),
            NewTrigger::LinearIssues {
                secret_env,
                assignee,
                label,
                comment_on_pr,
                poll_every_ms,
                cooldown_ms,
            } => triggers::create_linear(
                conn,
                &id,
                &triggers::NewLinear {
                    secret_env: &secret_env,
                    assignee: assignee.as_deref(),
                    label: label.as_deref(),
                    comment_on_pr,
                    poll_every_ms,
                    cooldown_ms,
                },
            ),
            NewTrigger::SlackMentions {
                secret_env,
                channel,
                poll_every_ms,
                cooldown_ms,
            } => {
                triggers::create_slack(conn, &id, &secret_env, &channel, poll_every_ms, cooldown_ms)
            }
        }
    })
    .await
}

pub(crate) async fn change_trigger(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, trig)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let op: Toggle = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        let found = trigger_store::get_trigger(conn, &trig)?;
        owned_by(&found.bot_id, &id, "trigger", &trig, ())?;
        match op {
            Toggle::Pause => trigger_store::set_trigger_paused(conn, &trig, true)?,
            Toggle::Resume => trigger_store::set_trigger_paused(conn, &trig, false)?,
            Toggle::Delete => trigger_store::delete_trigger(conn, &trig)?,
        }
        Ok(json!({"ok": true}))
    })
    .await
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}

/// GitHub webhook delivery. Not behind the dashboard token: GitHub cannot hold it. Instead the
/// body must carry a valid `X-Hub-Signature-256` for the secret named by the trigger. Without
/// that secret set, deliveries are refused (fail closed).
pub(crate) async fn webhook(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(trig): AxumPath<String>,
    body: Bytes,
) -> Response {
    if state.bots.is_none() {
        return json_response(&state, StatusCode::NOT_FOUND, json!({"error": "not found"}));
    }
    if body.len() > MAX_WEBHOOK_BODY {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "too large"}),
        );
    }
    let signature = header(&headers, "x-hub-signature-256").to_owned();
    let delivery = header(&headers, "x-github-delivery").to_owned();
    let event = header(&headers, "x-github-event").to_owned();
    blocking(&state, move |conn| {
        let trigger = trigger_store::get_trigger(conn, &trig)?;
        let env = trigger
            .config
            .get("secret_env")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let secret = std::env::var(env)
            .map_err(|_| BotsError::Denied(format!("the webhook secret {env} is not set")))?;
        if !triggers::verify_signature(secret.as_bytes(), &body, &signature) {
            return Err(BotsError::Denied("signature does not match".into()));
        }
        let payload: serde_json::Value = serde_json::from_slice(&body)?;
        let outcome = triggers::webhook(conn, &trig, &delivery, &event, &payload)?;
        Ok(json!({"delivery": outcome}))
    })
    .await
}
