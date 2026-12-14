//! Remote `orbd-runner` Satellite control plane (Mac Mini / Linux remote workers over Tailscale).

use crate::bots_api::{guard, parse, read_allowed};
use crate::bots_cloud_api::detect_orbd_home;
use crate::{Shared, json_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const RUNNER_ONLINE_MS: i64 = 20_000;
const DEFAULT_RUNNERD_PORT: u16 = 7700;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn find_orbd_bin(state: &Shared) -> Option<PathBuf> {
    state
        .config
        .executable
        .parent()
        .map(|d| d.join("orbd"))
        .filter(|p| p.is_file())
        .or_else(|| which::which("orbd").ok())
}

fn detect_tailscale_ip() -> Option<String> {
    let out = Command::new("tailscale")
        .args(["ip", "-4"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ip = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    (!ip.is_empty()).then_some(ip)
}

fn valid_runner_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 48
        || trimmed.starts_with('-')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Read enrolled `orbd-runner` satellites directly from `~/.orbd/host.db` (read-only, zero subprocess).
pub(crate) fn list_satellites_sync(orbd_home: Option<&Path>) -> Vec<Value> {
    let Some(home) = orbd_home else {
        return Vec::new();
    };
    let db_path = home.join("host.db");
    if !db_path.is_file() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, name, state, capabilities, last_seen_at, enrolled_at FROM runners ORDER BY enrolled_at DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, i64>(5)?,
        ))
    }) else {
        return Vec::new();
    };
    let now = now_ms();
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, name, state, caps_raw, seen, enrolled) = row;
        let busy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM runner_jobs WHERE runner_id = ?1 AND state IN ('Leased','Stalled')",
                [&id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let caps: Value = serde_json::from_str(&caps_raw).unwrap_or(Value::Null);
        let online =
            state == "Active" && seen.is_some_and(|s| now.saturating_sub(s) < RUNNER_ONLINE_MS);
        out.push(json!({
            "id": id,
            "name": name,
            "state": state,
            "online": online,
            "busy": busy,
            "last_seen_at": seen,
            "enrolled_at": enrolled,
            "os": caps["os"],
            "arch": caps["arch"],
            "os_version": caps["os_version"],
            "cpus": caps["cpus"],
            "toolchains": caps["toolchains"],
            "operations": caps["operations"],
        }));
    }
    out
}

pub(crate) async fn list_satellites(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    guard!(read_allowed(&state, &headers));
    let orbd_home = detect_orbd_home();
    let orbd_bin = find_orbd_bin(&state);
    let data = tokio::task::spawn_blocking(move || {
        let satellites = list_satellites_sync(orbd_home.as_deref());
        let ts_ip = detect_tailscale_ip();
        let control_url = ts_ip
            .as_deref()
            .map(|ip| format!("http://{ip}:{DEFAULT_RUNNERD_PORT}"));
        json!({
            "orbd_ready": orbd_bin.is_some() && orbd_home.is_some(),
            "tailscale_ip": ts_ip,
            "control_url": control_url,
            "satellites": satellites,
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "orbd_ready": false, "satellites": [] }));
    json_response(&state, StatusCode::OK, data)
}

#[derive(Deserialize)]
struct MintTokenBody {
    name: String,
    #[serde(default = "default_ttl")]
    ttl_secs: i64,
}

fn default_ttl() -> i64 {
    1800
}

pub(crate) async fn mint_satellite_token(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req: MintTokenBody = guard!(parse(&state, &headers, &body));
    let Some(name) = valid_runner_name(&req.name) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "satellite name must match [A-Za-z0-9._-] (1..=48 chars)" }),
        );
    };
    let ttl = req.ttl_secs.clamp(60, 86_400);
    let Some(orbd_bin) = find_orbd_bin(&state) else {
        return json_response(
            &state,
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "orbd binary not found on this host" }),
        );
    };
    let Some(orbd_home) = detect_orbd_home() else {
        return json_response(
            &state,
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "orbd host is not initialized (~/.orbd/host.db missing)" }),
        );
    };
    let result = tokio::task::spawn_blocking(move || {
        let out = Command::new(&orbd_bin)
            .args([
                "host",
                "--home",
                &orbd_home.display().to_string(),
                "runner",
                "token",
                "--name",
                &name,
                "--ttl-secs",
                &ttl.to_string(),
            ])
            .stdin(Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let token = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                let ts_ip = detect_tailscale_ip().unwrap_or_else(|| "127.0.0.1".into());
                let control_url = format!("http://{ts_ip}:{DEFAULT_RUNNERD_PORT}");
                let command = format!(
                    "bash scripts/mac-satellite.sh --control {control_url} --name {name} --token {token}"
                );
                Ok(json!({
                    "name": name,
                    "token": token,
                    "ttl_secs": ttl,
                    "control_url": control_url,
                    "command": command,
                }))
            }
            Ok(o) => Err(format!(
                "orbd runner token failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            )),
            Err(err) => Err(format!("could not run orbd: {err}")),
        }
    })
    .await;
    match result {
        Ok(Ok(val)) => json_response(&state, StatusCode::OK, val),
        Ok(Err(msg)) => json_response(&state, StatusCode::BAD_GATEWAY, json!({ "error": msg })),
        Err(err) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("worker failed: {err}") }),
        ),
    }
}

pub(crate) async fn revoke_satellite(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(runner): AxumPath<String>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    let Some(clean_runner) = valid_runner_name(&runner) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid satellite id or name" }),
        );
    };
    let Some(orbd_bin) = find_orbd_bin(&state) else {
        return json_response(
            &state,
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "orbd binary not found" }),
        );
    };
    let Some(orbd_home) = detect_orbd_home() else {
        return json_response(
            &state,
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "orbd host not initialized" }),
        );
    };
    let result = tokio::task::spawn_blocking(move || {
        let out = Command::new(&orbd_bin)
            .args([
                "host",
                "--home",
                &orbd_home.display().to_string(),
                "runner",
                "revoke",
                &clean_runner,
            ])
            .stdin(Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => Ok(json!({ "revoked": clean_runner })),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
            Err(err) => Err(err.to_string()),
        }
    })
    .await;
    match result {
        Ok(Ok(val)) => json_response(&state, StatusCode::OK, val),
        Ok(Err(msg)) => json_response(&state, StatusCode::BAD_GATEWAY, json!({ "error": msg })),
        Err(err) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": err.to_string() }),
        ),
    }
}
