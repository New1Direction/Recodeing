//! Remote agents and their per-thread triggers (`/api/orbs/*`). The code calls one an "orb".
//!
//! Spins up an isolated Debian/Ubuntu cloud VM or container for each thread, with hard micro-USD
//! Spend Fuses across four unified drivers:
//! - `fly`: Ephemeral Fly.io Cloud Machines (`auto_destroy: true`) — $0 SaaS markup, close laptop.
//! - `ssh_docker`: Remote Linux Docker / Tailscale host over SSH (`docker run --rm -d`).
//! - `hosted_fleet`: Multi-tenant Hosted Fleet control-plane endpoint (`POST /v1/orbs`).
//! - `local_orb`: Detached local git-worktree background daemon (zero cloud credentials needed).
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
pub(super) const MAX_TRIGGERS: usize = 32;

#[path = "orb_bundle.rs"]
mod orb_bundle;
#[path = "orb_drivers.rs"]
mod orb_drivers;
#[path = "orb_triggers_api.rs"]
mod orb_triggers_api;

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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct FleetConfig {
    #[serde(default = "default_driver")]
    pub default_driver: String,
    #[serde(default)]
    pub fly_app: String,
    #[serde(default = "default_region")]
    pub fly_region: String,
    #[serde(default)]
    pub ssh_host: String,
    #[serde(default)]
    pub hosted_endpoint: String,
    #[serde(default = "default_image")]
    pub orb_image: String,
}

fn default_driver() -> String {
    "auto".into()
}
fn default_region() -> String {
    "iad".into()
}
fn default_image() -> String {
    "debian:bookworm-slim".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct FleetSecrets {
    #[serde(default)]
    pub fly_api_token: String,
    #[serde(default)]
    pub hosted_api_token: String,
    #[serde(default)]
    pub linear_api_key: String,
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
    pub remote_ref: Option<String>,
    pub worktree_dir: Option<String>,
    pub pid: Option<u32>,
    pub created_unix: u64,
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

fn store_path(state: &Shared) -> PathBuf {
    state
        .resolve_dirs()
        .map(|d| d.data.join("orb-fleet.json"))
        .unwrap_or_else(|| std::env::temp_dir().join("recode-orb-fleet.json"))
}

fn secrets_path(state: &Shared) -> PathBuf {
    state
        .resolve_dirs()
        .map(|d| d.data.join("orb-fleet-secrets.json"))
        .unwrap_or_else(|| std::env::temp_dir().join("recode-orb-fleet-secrets.json"))
}

fn logs_dir(state: &Shared) -> PathBuf {
    state
        .resolve_dirs()
        .map(|d| d.cache.join("orb-logs"))
        .unwrap_or_else(|| std::env::temp_dir().join("recode-orb-logs"))
}

pub(super) fn load_store(state: &Shared) -> FleetStore {
    fs::read(store_path(state))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_private_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

pub(super) fn save_store(state: &Shared, store: &FleetStore) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    write_private_bytes(&store_path(state), &bytes)
}

fn load_secrets(state: &Shared) -> FleetSecrets {
    fs::read(secrets_path(state))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_secrets(state: &Shared, secrets: &FleetSecrets) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(secrets).map_err(|e| e.to_string())?;
    write_private_bytes(&secrets_path(state), &bytes)
}

pub(super) async fn bin_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn detect_drivers(store: &FleetStore, secrets: &FleetSecrets) -> serde_json::Value {
    let has_flyctl = bin_exists("flyctl").await || bin_exists("fly").await;
    let has_fly_tok = !secrets.fly_api_token.is_empty()
        || std::env::var_os("FLY_API_TOKEN").is_some_and(|v| !v.is_empty());
    let fly_ready = (has_flyctl || has_fly_tok) && !store.config.fly_app.trim().is_empty();

    let ssh_ready = !store.config.ssh_host.trim().is_empty();
    let hosted_ready = !store.config.hosted_endpoint.trim().is_empty()
        || std::env::var_os("RECODE_FLEET_URL").is_some_and(|v| !v.is_empty());
    let has_docker = bin_exists("docker").await;
    let has_gh = bin_exists("gh").await;

    json!({
        "fly": {
            "ready": fly_ready,
            "cli_installed": has_flyctl,
            "token_configured": has_fly_tok,
            "app": store.config.fly_app,
            "region": store.config.fly_region,
            "close_laptop_safe": true,
        },
        "ssh_docker": {
            "ready": ssh_ready,
            "host": store.config.ssh_host,
            "close_laptop_safe": true,
        },
        "hosted_fleet": {
            "ready": hosted_ready,
            "endpoint": store.config.hosted_endpoint,
            "token_configured": !secrets.hosted_api_token.is_empty(),
            "close_laptop_safe": true,
        },
        "local_orb": {
            "ready": true,
            "docker_available": has_docker,
            "close_laptop_safe": false,
        },
        "integrations": {
            "gh_cli": has_gh,
            "linear_key_configured": !secrets.linear_api_key.is_empty()
                || std::env::var_os("LINEAR_API_KEY").is_some_and(|v| !v.is_empty()),
        }
    })
}

fn pick_driver(requested: Option<&str>, store: &FleetStore, secrets: &FleetSecrets) -> String {
    let want = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&store.config.default_driver);
    if matches!(want, "fly" | "ssh_docker" | "hosted_fleet" | "local_orb") {
        return want.to_owned();
    }
    if !store.config.hosted_endpoint.trim().is_empty() {
        return "hosted_fleet".into();
    }
    let has_fly_tok = !secrets.fly_api_token.is_empty()
        || std::env::var_os("FLY_API_TOKEN").is_some_and(|v| !v.is_empty());
    if has_fly_tok && !store.config.fly_app.trim().is_empty() {
        return "fly".into();
    }
    if !store.config.ssh_host.trim().is_empty() {
        return "ssh_docker".into();
    }
    "local_orb".into()
}

async fn fleet_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let store = load_store(&state);
    let secrets = load_secrets(&state);
    let drivers = detect_drivers(&store, &secrets).await;
    let active_count = store
        .orbs
        .iter()
        .filter(|o| matches!(o.status.as_str(), "PROVISIONING" | "RUNNING"))
        .count();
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

#[derive(Debug, Deserialize)]
struct SaveConfigReq {
    #[serde(default)]
    default_driver: Option<String>,
    #[serde(default)]
    fly_app: Option<String>,
    #[serde(default)]
    fly_region: Option<String>,
    #[serde(default)]
    fly_api_token: Option<String>,
    #[serde(default)]
    ssh_host: Option<String>,
    #[serde(default)]
    hosted_endpoint: Option<String>,
    #[serde(default)]
    hosted_api_token: Option<String>,
    #[serde(default)]
    linear_api_key: Option<String>,
}

async fn save_fleet_config(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<SaveConfigReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid fleet config JSON." }),
        );
    };
    let mut store = load_store(&state);
    if let Some(d) = req.default_driver {
        let d = d.trim();
        if matches!(
            d,
            "auto" | "fly" | "ssh_docker" | "hosted_fleet" | "local_orb"
        ) {
            store.config.default_driver = d.to_owned();
        }
    }
    if let Some(app) = req.fly_app {
        store.config.fly_app = clean_token(&app);
    }
    if let Some(reg) = req.fly_region {
        let r = clean_token(&reg);
        if !r.is_empty() {
            store.config.fly_region = r;
        }
    }
    if let Some(host) = req.ssh_host {
        store.config.ssh_host = host
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_' | ':'))
            .take(120)
            .collect();
    }
    if let Some(ep) = req.hosted_endpoint {
        let trimmed = ep.trim();
        if trimmed.is_empty() || trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            store.config.hosted_endpoint = trimmed.chars().take(240).collect();
        }
    }
    if let Err(e) = save_store(&state, &store) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed", "message": e }),
        );
    }

    let mut secrets = load_secrets(&state);
    let mut changed_sec = false;
    if let Some(t) = req.fly_api_token.filter(|s| !s.trim().is_empty()) {
        secrets.fly_api_token = t.trim().to_owned();
        changed_sec = true;
    }
    if let Some(t) = req.hosted_api_token.filter(|s| !s.trim().is_empty()) {
        secrets.hosted_api_token = t.trim().to_owned();
        changed_sec = true;
    }
    if let Some(t) = req.linear_api_key.filter(|s| !s.trim().is_empty()) {
        secrets.linear_api_key = t.trim().to_owned();
        changed_sec = true;
    }
    if changed_sec && let Err(e) = save_secrets(&state, &secrets) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "secret_save_failed", "message": e }),
        );
    }

    let drivers = detect_drivers(&store, &secrets).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "config": store.config, "drivers": drivers }),
    )
}

fn clean_token(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(80)
        .collect()
}

async fn list_orbs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    axum::extract::Query(filter): axum::extract::Query<crate::ProjectFilter>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut store = load_store(&state);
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
        Err(msg) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "launch_failed", "message": msg }),
        ),
    }
}

pub(crate) async fn spawn_orb_internal(
    state: &Arc<Shared>,
    req: LaunchOrbReq,
) -> Result<OrbRecord, String> {
    let prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() || prompt.len() > 8000 {
        return Err("Remote agent task prompt must be 1..8000 characters.".into());
    }
    let mut store = load_store(state);
    let secrets = load_secrets(state);
    let driver = pick_driver(req.driver.as_deref(), &store, &secrets);
    let cap = req.spend_cap_usd.unwrap_or(5.0).clamp(0.25, 250.0);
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

    let orb = OrbRecord {
        id: id.clone(),
        title,
        prompt: prompt.clone(),
        driver: driver.clone(),
        status: "PROVISIONING".into(),
        repo: repo_origin.clone(),
        branch: branch.clone(),
        region: region.clone(),
        spend_cap_usd: cap,
        close_laptop_safe,
        source: req.source.unwrap_or_else(|| "manual".into()),
        remote_ref: None,
        worktree_dir: None,
        pid: None,
        created_unix: now_unix(),
    };
    store.orbs.insert(0, orb.clone());
    store.orbs.truncate(MAX_ORBS);
    save_store(state, &store)?;

    let log_dir = logs_dir(state);
    let _ = fs::create_dir_all(&log_dir);
    let log_file = log_dir.join(format!("{id}.log"));
    let _ = fs::write(
        &log_file,
        format!(
            "[{}] Provisioning {} ({}) · branch {} · Spend Fuse ${:.2}\n",
            id, orb.title, driver, branch, cap
        ),
    );

    let state_bg = Arc::clone(state);
    let cfg = store.config.clone();
    tokio::spawn(async move {
        orb_drivers::run_orb_driver(&state_bg, orb, cfg, secrets, project, log_file).await;
    });

    Ok(load_store(state)
        .orbs
        .into_iter()
        .find(|o| o.id == id)
        .unwrap_or_else(|| OrbRecord {
            id,
            title: String::new(),
            prompt,
            driver,
            status: "PROVISIONING".into(),
            repo: repo_origin,
            branch,
            region,
            spend_cap_usd: cap,
            close_laptop_safe,
            source: "manual".into(),
            remote_ref: None,
            worktree_dir: None,
            pid: None,
            created_unix: now_unix(),
        }))
}

pub(super) fn update_orb(state: &Shared, id: &str, mut f: impl FnMut(&mut OrbRecord)) {
    let mut store = load_store(state);
    if let Some(orb) = store.orbs.iter_mut().find(|o| o.id == id) {
        f(orb);
        let _ = save_store(state, &store);
    }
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
    let store = load_store(&state);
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
    let mut store = load_store(&state);
    let Some(orb) = store.orbs.iter_mut().find(|o| o.id == clean_id) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    if let Some(pid) = orb.pid.take() {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status()
            .await;
    }
    orb.status = "STOPPED".into();
    let updated = orb.clone();
    let _ = save_store(&state, &store);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "orb": updated }),
    )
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
    let store = load_store(&state);
    let Some(orb) = store.orbs.iter().find(|o| o.id == clean_id).cloned() else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let project = state.current_project();
    let out_bundle = std::env::temp_dir()
        .join("recode-orb-bundles")
        .join(format!("{clean_id}-out.bundle"));
    let src_path = if out_bundle.is_file() {
        Some(out_bundle)
    } else {
        orb.worktree_dir.as_ref().map(PathBuf::from)
    };
    let Some(source) = src_path else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "no_bundle", "message": "No completed return bundle or worktree found for this remote agent yet." }),
        );
    };
    match orb_bundle::import_source_into_branch(&project, &source, &orb.branch).await {
        Ok(sha) => {
            update_orb(&state, &orb.id, |o| o.remote_ref = Some(sha.clone()));
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": true,
                    "branch": orb.branch,
                    "landed_commit": sha,
                    "tour_range": format!("HEAD..{}", orb.branch),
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
