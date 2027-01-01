//! Bots: HTTP API and the controller thread. Enabled by default in live dashboard sessions
//! (and off in `--demo` / `--mock` runs or when `RECODE_BOTS=0`); when off, no bots database is
//! opened and every route answers 404.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_bots::controller::{Config, Controller};
use recode_bots::mirror::{FastDbMirror, MirrorConfig};
use recode_bots::model::{BotState, NewBot};
use recode_bots::store::{artifacts, bots, events, inbox, ops, runs, tasks};
use recode_bots::{BotsError, agent::Isolation, commands};
use recode_core::Coded;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const MAX_BODY: usize = 64 * 1024;
const TICK: Duration = Duration::from_secs(1);
const OFF: &str = "Bots are off (RECODE_BOTS=0 or offline demo). Start a live session without RECODE_BOTS=0 to use them.";
/// Why `/api/bots/status` says bots are off: the page shows the button greyed out for a session
/// with no project (`no_project`), and hides it when someone turned bots off (`turned_off`).
const OFF_NO_PROJECT: &str = "Bots work on a real project. Open a project folder to use them.";
const OFF_TURNED_OFF: &str = "Bots are turned off (RECODE_BOTS=0 or bots=off).";

/// Whether bots are enabled given an optional `RECODE_BOTS` env value and whether this is a live session.
pub(crate) fn enabled_for(env_value: Option<&str>, live_session: bool) -> bool {
    match env_value.map(str::trim) {
        Some("0") | Some("off") | Some("false") => false,
        Some("1") | Some("on") | Some("true") => true,
        _ => live_session,
    }
}

/// Where bots live and how they run.
pub(crate) struct BotsRuntime {
    pub(crate) db_path: PathBuf,
    pub(crate) data_dir: PathBuf,
    pub(crate) agent_bin: PathBuf,
    pub(crate) fastdb: Option<Arc<FastDbMirror>>,
    stop: AtomicBool,
}

fn sqlite_total_changes(conn: &Connection) -> i64 {
    conn.query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap_or(0)
}

impl BotsRuntime {
    /// Prepare bots when enabled (`RECODE_BOTS` override or default-on in live sessions). The
    /// database is created and migrated now, so a problem shows up at start rather than on the
    /// first click.
    pub(crate) fn from_env(
        data: Option<PathBuf>,
        agent_bin: PathBuf,
        live_session: bool,
    ) -> Result<Option<Arc<Self>>, String> {
        let env_val = std::env::var("RECODE_BOTS").ok();
        if !enabled_for(env_val.as_deref(), live_session) {
            return Ok(None);
        }
        let data = data.ok_or(
            "Bots need a data folder (set RECODE_HOME or HOME), or pass RECODE_BOTS=0 to disable them",
        )?;
        Self::at(data.join("bots"), agent_bin).map(Some)
    }

    /// Bots stored in `data_dir`. Creates and migrates the database.
    pub(crate) fn at(data_dir: PathBuf, agent_bin: PathBuf) -> Result<Arc<Self>, String> {
        Self::at_with_mirror(data_dir, agent_bin, MirrorConfig::from_env())
    }

    /// Bots stored in `data_dir` with explicit fastDB shadow-mirror configuration.
    pub(crate) fn at_with_mirror(
        data_dir: PathBuf,
        agent_bin: PathBuf,
        mirror_cfg: MirrorConfig,
    ) -> Result<Arc<Self>, String> {
        let db_path = data_dir.join("bots.db");
        recode_bots::db::open(&db_path).map_err(|e| format!("bots database: {e}"))?;
        let fastdb = if mirror_cfg.enabled {
            let fdb_path = data_dir.join("bots.fastdb");
            match FastDbMirror::open(fdb_path, mirror_cfg.sync) {
                Ok(mirror) => Some(Arc::new(mirror)),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "could not open fastDB shadow mirror; continuing with SQLite only"
                    );
                    None
                }
            }
        } else {
            None
        };
        Ok(Arc::new(Self {
            db_path,
            data_dir,
            agent_bin,
            fastdb,
            stop: AtomicBool::new(false),
        }))
    }

    pub(crate) fn open(&self) -> recode_bots::Result<Connection> {
        recode_bots::db::open(&self.db_path)
    }

    pub(crate) fn sync_fastdb(&self, conn: &Connection) {
        if let Some(mirror) = &self.fastdb {
            mirror.sync_from_sqlite(conn);
        }
    }

    /// Run the controller on its own thread until [`BotsRuntime::stop`].
    pub(crate) fn spawn_controller(
        self: &Arc<Self>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        let me = self.clone();
        std::thread::Builder::new()
            .name("recode-bots-controller".into())
            .spawn(move || me.controller_loop())
    }

    fn controller_loop(&self) {
        let conn = match self.open() {
            Ok(conn) => conn,
            Err(e) => {
                tracing::error!(error = %e, "bots controller could not open its database");
                return;
            }
        };
        let cfg = Config::new(
            self.data_dir.clone(),
            self.agent_bin.clone(),
            Isolation::Jail,
        );
        let github = Arc::new(recode_bots::github::GhCli);
        let mut ctl = Controller::new(conn, cfg, github);
        self.sync_fastdb(ctl.conn());
        while !self.stop.load(Ordering::Relaxed) {
            let before = self
                .fastdb
                .as_ref()
                .map(|_| sqlite_total_changes(ctl.conn()));
            if let Err(e) = ctl.tick() {
                tracing::warn!(error = %e, "bots controller pass failed");
            }
            if let Some(prev) = before
                && sqlite_total_changes(ctl.conn()) != prev
            {
                self.sync_fastdb(ctl.conn());
            }
            std::thread::sleep(TICK);
        }
        if let Err(e) = ctl.shutdown() {
            tracing::warn!(error = %e, "bots controller could not release its lease");
        }
        self.sync_fastdb(ctl.conn());
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn error_status(error: &BotsError) -> StatusCode {
    match error {
        BotsError::NotFound { .. } => StatusCode::NOT_FOUND,
        BotsError::Invalid(_) | BotsError::Json(_) => StatusCode::BAD_REQUEST,
        BotsError::Conflict(_) | BotsError::LeaseHeld { .. } => StatusCode::CONFLICT,
        BotsError::Denied(_) => StatusCode::FORBIDDEN,
        BotsError::Limit(_) => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Run `f` with a fresh connection on the blocking pool and answer with its JSON.
pub(crate) async fn blocking<T, F>(state: &Arc<Shared>, f: F) -> Response
where
    T: Serialize + Send + 'static,
    F: FnOnce(&mut Connection) -> recode_bots::Result<T> + Send + 'static,
{
    let Some(runtime) = state.bots.clone() else {
        return json_response(
            state,
            StatusCode::NOT_FOUND,
            json!({"error": OFF, "code": "bots_off"}),
        );
    };
    let joined = tokio::task::spawn_blocking(move || {
        let mut conn = runtime.open()?;
        let out = f(&mut conn)?;
        if runtime.fastdb.is_some() && sqlite_total_changes(&conn) > 0 {
            runtime.sync_fastdb(&conn);
        }
        Ok(out)
    })
    .await;
    match joined {
        Ok(Ok(value)) => match serde_json::to_value(value) {
            Ok(body) => json_response(state, StatusCode::OK, body),
            Err(e) => json_response(
                state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": e.to_string(), "code": "bots_json"}),
            ),
        },
        Ok(Err(e)) => {
            if error_status(&e) == StatusCode::INTERNAL_SERVER_ERROR {
                tracing::warn!(error = %e, "bots request failed");
            }
            json_response(
                state,
                error_status(&e),
                json!({"error": e.to_string(), "code": e.code()}),
            )
        }
        Err(e) => json_response(
            state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": format!("bots worker thread: {e}"), "code": "bots_join"}),
        ),
    }
}

/// Check auth and parse a JSON body. `Err` is the response to send.
pub(crate) fn parse<T: for<'de> Deserialize<'de>>(
    state: &Shared,
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<T, Box<Response>> {
    if !api_authenticated(headers, state, true) {
        return Err(Box::new(status_response(state, StatusCode::FORBIDDEN)));
    }
    if body.len() > MAX_BODY {
        return Err(Box::new(json_response(
            state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "request body too large"}),
        )));
    }
    let raw: &[u8] = if body.is_empty() { b"{}" } else { body };
    serde_json::from_slice(raw).map_err(|e| {
        Box::new(json_response(
            state,
            StatusCode::BAD_REQUEST,
            json!({"error": format!("invalid request: {e}"), "code": "bots_invalid"}),
        ))
    })
}

pub(crate) fn read_allowed(state: &Shared, headers: &HeaderMap) -> Result<(), Box<Response>> {
    if api_authenticated(headers, state, false) {
        Ok(())
    } else {
        Err(Box::new(status_response(state, StatusCode::FORBIDDEN)))
    }
}

macro_rules! guard {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(response) => return *response,
        }
    };
}
pub(crate) use guard;

pub(crate) async fn status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    guard!(read_allowed(&state, &headers));
    let enabled = state.bots.is_some();
    let jail = match recode_ffi::probe_jail() {
        Ok(caps) => {
            json!({"available": caps.fs_confine, "network_denied": caps.net_deny, "mechanism": caps.mechanism, "detail": caps.detail})
        }
        Err(e) => json!({"available": false, "detail": e.to_string()}),
    };
    if !enabled {
        let (reason, message) = if state.config.intro.mode == "live" {
            ("turned_off", OFF_TURNED_OFF)
        } else {
            ("no_project", OFF_NO_PROJECT)
        };
        return json_response(
            &state,
            StatusCode::OK,
            json!({"enabled": false, "reason": reason, "message": message}),
        );
    }
    let gh = which::which("gh").is_ok();
    let mirror = state.bots.as_ref().and_then(|rt| rt.fastdb.clone());
    blocking(&state, move |conn| {
        let needs_you = inbox::count_needing_you(conn, None, recode_bots::db::now_ms())?;
        let fastdb = match &mirror {
            Some(m) => m.status_json(Some(conn)),
            None => json!({"enabled": false}),
        };
        Ok(json!({
            "enabled": true,
            "needs_you": needs_you,
            "isolation": "worktree + jail",
            "jail": jail,
            "gh": gh,
            "fastdb": fastdb,
        }))
    })
    .await
}

#[derive(Serialize)]
struct BotSummary {
    #[serde(flatten)]
    bot: recode_bots::model::Bot,
    needs_you: u32,
    open_tasks: u32,
    running_workers: u32,
    thinking: bool,
    last_event: Option<events_view::Line>,
}

mod events_view {
    use serde::Serialize;

    /// A short line for the bot list.
    #[derive(Serialize)]
    pub(crate) struct Line {
        pub kind: String,
        pub text: String,
        pub at_ms: i64,
    }
}

pub(crate) async fn list(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, |conn| {
        let now = recode_bots::db::now_ms();
        bots::list(conn)?
            .into_iter()
            .map(|bot| {
                let last = events::tail(conn, &bot.id, 1)?
                    .pop()
                    .map(|e| events_view::Line {
                        kind: e.kind,
                        text: e.text.chars().take(160).collect(),
                        at_ms: e.created_at_ms,
                    });
                Ok(BotSummary {
                    needs_you: inbox::count_needing_you(conn, Some(&bot.id), now)?,
                    open_tasks: tasks::count_open(conn, &bot.id)?,
                    running_workers: runs::count_live(conn, &bot.id, "worker")?,
                    thinking: runs::count_live(conn, &bot.id, "lead")? > 0,
                    last_event: last,
                    bot,
                })
            })
            .collect::<recode_bots::Result<Vec<_>>>()
    })
    .await
}

pub(crate) async fn create(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut new: NewBot = guard!(parse(&state, &headers, &body));
    if new.project_path.trim().is_empty() {
        new.project_path = state.current_project().display().to_string();
    }
    if new.model.provider.is_none() {
        let routing = state
            .routing_state
            .lock()
            .map(|r| (r.provider.clone(), r.model.clone()));
        if let Ok((provider, model)) = routing {
            new.model.provider = provider;
            new.model.model = new.model.model.or(model);
        }
    }
    blocking(&state, move |conn| commands::create_bot(conn, &new)).await
}

pub(crate) async fn get_bot(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| bots::get(conn, &id)).await
}

pub(crate) async fn update(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let change: bots::BotUpdate = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| commands::update_bot(conn, &id, &change)).await
}

#[derive(Deserialize)]
pub(crate) struct EventsQuery {
    #[serde(default)]
    after: i64,
    #[serde(default)]
    limit: Option<u32>,
}

pub(crate) async fn list_events(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<EventsQuery>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        let bot = bots::get(conn, &id)?;
        let limit = q.limit.unwrap_or(200).clamp(1, 500);
        let items = if q.after <= 0 {
            events::tail(conn, &id, limit)?
        } else {
            events::list_after(conn, &id, q.after, limit)?
        };
        let cursor = items.last().map_or(q.after, |e| e.seq);
        let pending_wake = !events::wake_events_after(conn, &id, bot.lead_cursor)?.is_empty();
        Ok(json!({
            "events": items,
            "cursor": cursor,
            "thinking": runs::count_live(conn, &id, "lead")? > 0,
            "queued_for_bot": pending_wake && bot.state == BotState::Active,
            "state": bot.state,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct MessageBody {
    text: String,
}

pub(crate) async fn send_message(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let msg: MessageBody = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        commands::send_message(conn, &id, &msg.text).map(|seq| json!({"seq": seq}))
    })
    .await
}

pub(crate) async fn work(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        let bot = bots::get(conn, &id)?;
        let day = recode_bots::controller::day_start(recode_bots::db::now_ms());
        let tasks = tasks::list(conn, &id)?
            .into_iter()
            .map(|task| {
                Ok(json!({
                    "task": task,
                    "runs": runs::list_for_task(conn, &task.id)?,
                    "artifacts": artifacts::list_for_task(conn, &task.id)?,
                    "operations": ops::list_for_task(conn, &task.id)?,
                }))
            })
            .collect::<recode_bots::Result<Vec<_>>>()?;
        let totals = runs::requests_since(conn, &id, day)?;
        Ok(json!({
            "tasks": tasks,
            "releases": recode_bots::store::releases::list(conn, &id)?,
            "lead_runs": runs::recent(conn, &id, 20)?.into_iter().filter(|r| r.kind == "lead").collect::<Vec<_>>(),
            "requests_today": totals,
            "metered_micro_usd_today": runs::cost_micro_usd_since(conn, &id, day)?,
            "limits": bot.limits,
            "cloud": bot.cloud,
            "estimated_micro_usd_today": bot.limits.estimated_micro_usd_per_request.map(|per| per.saturating_mul(totals.counted().max(0) as u64)),
        }))
    })
    .await
}

pub(crate) async fn artifact(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, artifact_id)): AxumPath<(String, String)>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        let art = artifacts::get(conn, &artifact_id)?;
        if art.bot_id != id {
            return Err(BotsError::NotFound {
                kind: "artifact",
                id: artifact_id,
            });
        }
        let text = artifacts::read(&art, 512 * 1024)?;
        Ok(json!({"artifact": art, "text": text}))
    })
    .await
}

pub(crate) async fn cancel_task(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, task_id)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let _: serde_json::Value = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        commands::cancel_task(conn, &id, &task_id)
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct InboxQuery {
    bot: Option<String>,
    #[serde(default)]
    all: bool,
}

pub(crate) async fn list_inbox(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<InboxQuery>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        let items = inbox::list(conn, q.bot.as_deref(), !q.all)?;
        let names: std::collections::HashMap<String, String> = bots::list(conn)?.into_iter().map(|b| (b.id, b.name)).collect();
        let now = recode_bots::db::now_ms();
        let items: Vec<serde_json::Value> = items
            .into_iter()
            .map(|item| {
                let due = item.state == "open" || (item.state == "snoozed" && item.snooze_until_ms.unwrap_or(0) <= now);
                let task_state = item.task_id.as_deref().and_then(|t| tasks::get(conn, t).ok()).map(|t| t.state);
                json!({"item": item, "bot_name": names.get(&item.bot_id), "due": due, "task_state": task_state})
            })
            .collect();
        Ok(json!({"items": items, "needs_you": inbox::count_needing_you(conn, q.bot.as_deref(), now)?}))
    })
    .await
}

pub(crate) async fn answer(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let answer: commands::Answer = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        commands::answer(conn, &item_id, &answer)
    })
    .await
}

#[cfg(test)]
#[path = "bots_api_tests.rs"]
mod tests;
