//! Remote agents and their per-thread triggers (`/api/orbs/*`). The code calls one an "orb".
//!
//! Spins up an isolated Debian/Ubuntu cloud VM or container for each thread, with hard micro-USD
//! Spend Fuses across four unified drivers:
//! - `fly`: Ephemeral Fly.io Cloud Machines (`auto_destroy: true`) — $0 SaaS markup, close laptop.
//! - `ssh_docker`: Remote Linux Docker / Tailscale host over SSH (`docker run --rm -d`).
//! - `hosted_fleet`: Multi-tenant Hosted Fleet control-plane endpoint (`POST /v1/orbs`).
//! - `local_orb`: Detached local git-worktree background daemon (zero cloud credentials needed).
//!
//! What is saved about them is in `orb_store.rs`, how they are started in `orb_drivers.rs`, what becomes
//! of one whose dashboard closed in `orb_settle.rs`, and what stopping one can do in `orb_stop.rs`.
//!
//! Also wires per-thread triggers from GitHub Issues (`gh`), Linear Issues, and capability-token
//! Webhooks (`/api/orbs/webhook/{token}`) so each ticket starts its own agent on its own branch.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::Coded;
use recode_core::dollars::{Digits, dollars, micro_usd};
use recode_core::spend_ceiling::{self, CeilingInvalid, CeilingOutside, Offered};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

pub(super) const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_ORBS: usize = 64;
/// What one remote agent may be allowed to spend.
const AGENT_CEILING: Offered = Offered {
    default: 5_000_000,
    least: 250_000,
    most: 250_000_000,
};
pub(super) const MAX_TRIGGERS: usize = 32;

#[path = "orb_bundle.rs"]
mod orb_bundle;
#[path = "orb_config.rs"]
mod orb_config;
#[path = "orb_drivers.rs"]
mod orb_drivers;
#[path = "orb_events.rs"]
mod orb_events;
#[path = "orb_settle.rs"]
mod orb_settle;
#[path = "orb_stop.rs"]
mod orb_stop;
#[path = "orb_store.rs"]
mod orb_store;
#[path = "orb_triggers_api.rs"]
mod orb_triggers_api;

use orb_config::{
    FleetConfig, FleetSecrets, bin_exists, clean_token, default_image, detect_drivers, pick_driver,
    save_fleet_config,
};
use orb_drivers::Driver;
use orb_settle::{settle, settle_stopped, watch_file};
pub(crate) use orb_store::stores;
use orb_store::{
    PROVISIONING, RUNNING, STOPPED, StoreError, UNKNOWN, append_log, change_store, load_secrets,
    load_store, may_run, update_orb,
};
use recode_ext::watch_lock::watch;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/orbs/status", get(fleet_status))
        .route("/api/orbs/config", post(save_fleet_config))
        .route("/api/orbs", get(list_orbs))
        .route("/api/orbs/launch", post(launch_orb))
        .route("/api/orbs/{id}/logs", get(get_orb_logs))
        .route("/api/orbs/{id}/stop", post(stop_orb))
        .route("/api/orbs/{id}/sync", post(sync_orb_branch))
        .merge(orb_triggers_api::routes())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OrbRecord {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub driver: String,
    pub status: String,
    pub repo: String,
    pub branch: String,
    pub region: String,
    pub spend_cap_usd: f64,
    pub close_laptop_safe: bool,
    pub source: String,
    /// The trigger that started it. `source` is then what that trigger will not start twice.
    #[serde(default)]
    pub trigger: Option<String>,
    /// The folder of the project it works on.
    #[serde(default)]
    pub project: Option<String>,
    /// Where it runs: the SSH host, the Fly.io app or the fleet's address. The one under **Connect** can be
    /// another by the time it is stopped. `None` for one on this computer, and for one of 1.31.0 or earlier.
    #[serde(default)]
    pub place: Option<String>,
    pub remote_ref: Option<String>,
    pub worktree_dir: Option<String>,
    pub pid: Option<u32>,
    pub created_unix: u64,
}

impl OrbRecord {
    /// The most it may spend. One rule for what the agent is given and for what the page and the log
    /// say. A saved cap that is no amount lets nothing go.
    pub(super) fn cap_micro_usd(&self) -> u64 {
        micro_usd(self.spend_cap_usd).unwrap_or(0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct OrbTriggerRule {
    pub id: String,
    pub kind: String,
    pub label_or_filter: String,
    pub driver: String,
    pub spend_cap_usd: f64,
    pub webhook_token: String,
    pub seen_keys: Vec<String>,
    pub last_status: String,
    pub created_unix: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct FleetStore {
    #[serde(default)]
    pub config: FleetConfig,
    #[serde(default)]
    pub orbs: Vec<OrbRecord>,
    #[serde(default)]
    pub triggers: Vec<OrbTriggerRule>,
}

pub(super) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(super) fn mint_token(prefix: &str, bytes_len: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{prefix}-{}-{:?}", now_unix(), std::thread::current().id()).as_bytes());
    let mut rnd = [0u8; 32];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && std::io::Read::read_exact(&mut f, &mut rnd).is_ok()
    {
        hasher.update(rnd);
    } else {
        hasher.update(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos().to_le_bytes())
                .unwrap_or([0u8; 16]),
        );
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(bytes_len * 2);
    for b in digest.iter().take(bytes_len) {
        let hi = b >> 4;
        let lo = b & 0x0f;
        hex.push(char::from(if hi < 10 { b'0' + hi } else { b'a' + hi - 10 }));
        hex.push(char::from(if lo < 10 { b'0' + lo } else { b'a' + lo - 10 }));
    }
    format!("{prefix}_{hex}")
}

fn logs_dir(state: &Shared) -> PathBuf {
    state
        .resolve_dirs()
        .map(|d| d.cache.join("orb-logs"))
        .unwrap_or_else(|| std::env::temp_dir().join("recode-orb-logs"))
}

async fn fleet_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    settle(&state).await;
    let read = load_store(&state).and_then(|store| Ok((store, load_secrets(&state)?)));
    let (store, secrets) = match read {
        Ok(read) => read,
        Err(error) => return error.answer(&state),
    };
    let drivers = detect_drivers(&store, &secrets).await;
    let active_count = store.orbs.iter().filter(|orb| may_run(&orb.status)).count();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "config": store.config,
            "drivers": drivers,
            "active_count": active_count,
            "total_orbs": store.orbs.len(),
            "triggers_count": store.triggers.len(),
        }),
    )
}

async fn list_orbs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    axum::extract::Query(filter): axum::extract::Query<crate::ProjectFilter>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    settle(&state).await;
    let mut store = match load_store(&state) {
        Ok(store) => store,
        Err(error) => return error.answer(&state),
    };
    if filter.current_project {
        if !store.orbs.is_empty() {
            let project = state.current_project();
            let repo = git_remote_url(&project)
                .await
                .unwrap_or_else(|| project.to_string_lossy().into_owned());
            store.orbs.retain(|o| o.repo == repo);
        }
        return json_response(&state, StatusCode::OK, json!({"orbs":store.orbs}));
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "orbs": store.orbs,
            "triggers": store.triggers,
            "config": store.config,
        }),
    )
}

#[derive(Debug, Deserialize)]
pub(crate) struct LaunchOrbReq {
    pub prompt: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub spend_cap_usd: Option<f64>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(skip)]
    pub trigger: Option<String>,
}

async fn launch_orb(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<LaunchOrbReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON `{ prompt }`." }),
        );
    };
    match spawn_orb_internal(&state, req).await {
        Ok(orb) => json_response(&state, StatusCode::OK, json!({ "ok": true, "orb": orb })),
        Err(error) => error.answer(&state),
    }
}

/// Why no agent was started. Nothing was listed or run then.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LaunchError {
    #[error("Remote agent task prompt must be 1..8000 characters.")]
    Prompt,
    #[error(transparent)]
    Ceiling(#[from] CeilingOutside),
    #[error(transparent)]
    OwnCeiling(#[from] CeilingInvalid),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl Coded for LaunchError {
    fn code(&self) -> &'static str {
        match self {
            Self::Prompt => "launch_failed",
            Self::Ceiling(error) => error.code(),
            Self::OwnCeiling(error) => error.code(),
            Self::Store(error) => error.code(),
        }
    }

    fn retryable(&self) -> bool {
        match self {
            Self::Prompt | Self::Ceiling(_) | Self::OwnCeiling(_) => false,
            Self::Store(error) => error.retryable(),
        }
    }
}

impl LaunchError {
    fn answer(&self, state: &Shared) -> Response {
        match self {
            Self::Store(error) => error.answer(state),
            Self::Prompt | Self::Ceiling(_) | Self::OwnCeiling(_) => json_response(
                state,
                StatusCode::BAD_REQUEST,
                json!({ "error": self.code(), "message": self.to_string() }),
            ),
        }
    }
}

pub(crate) async fn spawn_orb_internal(
    state: &Arc<Shared>,
    req: LaunchOrbReq,
) -> Result<OrbRecord, LaunchError> {
    let prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() || prompt.len() > 8000 {
        return Err(LaunchError::Prompt);
    }
    let store = load_store(state)?;
    let secrets = load_secrets(state)?;
    let driver = pick_driver(req.driver.as_deref(), &store, &secrets);
    // Another machine does not see what this dashboard itself may spend, so the lower of both is the agent's.
    let asked = AGENT_CEILING.read(req.spend_cap_usd)?;
    let cap_micro_usd = spend_ceiling::lowered(Some(asked))?.unwrap_or(asked);
    let id = mint_token("orb", 6);
    let short_id = id.strip_prefix("orb_").unwrap_or(&id);
    let branch = format!("orb/{short_id}");
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(90).collect::<String>())
        .unwrap_or_else(|| prompt.chars().take(72).collect());
    let project = state.current_project();
    let repo_origin = git_remote_url(&project)
        .await
        .unwrap_or_else(|| project.to_string_lossy().into_owned());
    let region = req
        .region
        .as_deref()
        .map(clean_token)
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| store.config.fly_region.clone());
    let close_laptop_safe = matches!(driver.as_str(), "fly" | "ssh_docker" | "hosted_fleet");
    let place = match driver.as_str() {
        "fly" => Some(&store.config.fly_app),
        "ssh_docker" => Some(&store.config.ssh_host),
        "hosted_fleet" => Some(&store.config.hosted_endpoint),
        _ => None,
    };

    let orb = OrbRecord {
        id: id.clone(),
        title,
        prompt,
        driver,
        status: PROVISIONING.into(),
        repo: repo_origin,
        branch,
        region,
        spend_cap_usd: cap_micro_usd as f64 / 1_000_000.0,
        close_laptop_safe,
        source: req.source.unwrap_or_else(|| "manual".into()),
        trigger: req.trigger,
        project: Some(project.to_string_lossy().into_owned()),
        place: place.cloned(),
        remote_ref: None,
        worktree_dir: None,
        pid: None,
        created_unix: now_unix(),
    };
    // Before it is listed, so that nobody takes it for one that was left alone.
    let lock = watch_file(state, &id).ok_or(StoreError::NoStorage)?;
    let watch = watch(&lock).map_err(StoreError::Watch)?;
    change_store(state, |store| {
        store.orbs.insert(0, orb.clone());
        store.orbs.truncate(MAX_ORBS);
    })?;

    let log_dir = logs_dir(state);
    let _ = fs::create_dir_all(&log_dir);
    let log_file = log_dir.join(format!("{id}.log"));
    append_log(
        &log_file,
        &format!(
            "[{id}] Provisioning {} ({}) · branch {} · Spend Fuse {}",
            orb.title,
            orb.driver,
            orb.branch,
            dollars(orb.cap_micro_usd(), Digits::Exact)
        ),
    );

    let driver = Driver {
        state: Arc::clone(state),
        orb: orb.clone(),
        config: store.config,
        secrets,
        project,
        log_file,
    };
    tokio::spawn(driver.run(watch));
    Ok(orb)
}

async fn get_orb_logs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let clean_id = clean_token(&id);
    let store = match load_store(&state) {
        Ok(store) => store,
        Err(error) => return error.answer(&state),
    };
    let Some(orb) = store.orbs.iter().find(|o| o.id == clean_id) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let raw = fs::read_to_string(logs_dir(&state).join(format!("{clean_id}.log")))
        .unwrap_or_else(|_| "Waiting for the remote agent's output…".into());
    json_response(
        &state,
        StatusCode::OK,
        json!({ "orb": orb, "logs": redact_string(&raw).0 }),
    )
}

async fn stop_orb(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let clean_id = clean_token(&id);
    // One that has not begun yet ends here: its driver looks before it starts anything.
    let asked = change_store(&state, |store| {
        let orb = store.orbs.iter_mut().find(|o| o.id == clean_id)?;
        if orb.status == PROVISIONING {
            orb.status = STOPPED.into();
        }
        Some((orb.clone(), store.config.clone()))
    });
    let (orb, config) = match asked {
        Ok(Some(asked)) => asked,
        Ok(None) => return status_response(&state, StatusCode::NOT_FOUND),
        Err(error) => return error.answer(&state),
    };
    let is_out_there = |orb: &OrbRecord| matches!(orb.status.as_str(), RUNNING | UNKNOWN);
    if !is_out_there(&orb) {
        settle_stopped(&state, &orb).await;
        return json_response(&state, StatusCode::OK, json!({ "ok": true, "orb": orb }));
    }
    let unconfirmed = orb_stop::stop(&orb, &config).await.err();
    if unconfirmed.is_none() {
        settle_stopped(&state, &orb).await;
    }
    let saved = change_store(&state, |store| {
        let orb = store.orbs.iter_mut().find(|o| o.id == clean_id)?;
        // It may have ended by itself in the meantime, and then that is what happened.
        if is_out_there(orb) {
            let status = if unconfirmed.is_some() {
                UNKNOWN
            } else {
                STOPPED
            };
            orb.status = status.into();
        }
        Some(orb.clone())
    });
    let orb = match saved {
        Ok(saved) => saved.unwrap_or(orb),
        Err(error) => return error.answer(&state),
    };
    let answer = match unconfirmed.filter(|_| is_out_there(&orb)) {
        None => json!({ "ok": true, "orb": orb }),
        Some(why) => {
            json!({ "ok": false, "error": "stop_unconfirmed", "message": why, "orb": orb })
        }
    };
    json_response(&state, StatusCode::OK, answer)
}

async fn sync_orb_branch(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let clean_id = clean_token(&id);
    let store = match load_store(&state) {
        Ok(store) => store,
        Err(error) => return error.answer(&state),
    };
    let Some(orb) = store.orbs.iter().find(|o| o.id == clean_id).cloned() else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let project = state.current_project();
    if let Some(its_own) = orb
        .project
        .as_deref()
        .filter(|own| Path::new(own) != project)
    {
        let message = format!("This remote agent works on `{its_own}`. Open that project first.");
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "other_project", "message": message }),
        );
    }
    let source = match where_its_work_is(&orb).await {
        Ok(source) => source,
        Err(why) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "no_bundle", "message": format!("There is no work of this remote agent to pull yet: {why}.") }),
            );
        }
    };
    match orb_bundle::import_source_into_branch(&project, &source, &orb.branch).await {
        Ok(landed) => {
            update_orb(&state, &orb.id, |o| {
                o.remote_ref = Some(landed.commit.clone());
            });
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": true,
                    "branch": landed.branch,
                    "landed_commit": landed.commit,
                    "other_branches": landed.others,
                    "tour_range": format!("HEAD..{}", landed.branch),
                    "message": landed.said(),
                }),
            )
        }
        Err(msg) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "sync_failed", "message": msg }),
        ),
    }
}

/// The folder or the bundle that has the agent's commits.
async fn where_its_work_is(orb: &OrbRecord) -> Result<PathBuf, String> {
    let returned = orb_bundle::returned_bundle(&orb.id);
    if returned.is_file() {
        return Ok(returned);
    }
    if let Some(worktree) = &orb.worktree_dir {
        return Ok(PathBuf::from(worktree));
    }
    match orb.driver.as_str() {
        // The connection may have ended before it did.
        "ssh_docker" => match &orb.place {
            Some(host) => orb_drivers::fetch_from_host(host, &orb.id).await,
            None => Err("an earlier version started it and did not note on which host".into()),
        },
        "local_orb" => Err("it has no folder yet".into()),
        _ => Err("nothing comes back from there by itself".into()),
    }
}

/// Not `worktree_commit::git`: a launch does not wait longer than four seconds for this, which it can do without.
async fn git_remote_url(project: &Path) -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("git")
            .arg("-C")
            .arg(project)
            .args(["config", "--get", "remote.origin.url"])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}
