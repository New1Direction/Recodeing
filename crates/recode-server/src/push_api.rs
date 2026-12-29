//! PWA Web Push subscription store and notification dispatch (`<data_dir>/push.db`).
//!
//! Persists Web Push endpoints (`endpoint`, `p256dh`, `auth`, subscribed event categories) in
//! SQLite WAL mode with `0600` permissions and generates a persistent local VAPID public key
//! identifier so installed iOS/Android/macOS PWAs can subscribe for approval, fuse-blown, and
//! worktree-ready alerts.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use recode_core::Coded;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_SUBSCRIPTIONS: usize = 32;
const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_OUTBOX_ROWS: i64 = 200;

fn is_private_v4(v4: std::net::Ipv4Addr) -> bool {
    let octets = v4.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || is_cgnat
}

fn is_private_push_host(host: &str) -> bool {
    let trimmed = host.trim_matches(|c| c == '[' || c == ']');
    if trimmed == "localhost"
        || trimmed.ends_with(".localhost")
        || trimmed.ends_with(".local")
        || trimmed.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => is_private_v4(v4),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || v6.is_unique_local()
                    || v6.is_unicast_link_local()
                    || v6.to_ipv4_mapped().is_some_and(is_private_v4)
            }
        };
    }
    false
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PushError {
    #[error("invalid push subscription: {0}")]
    Invalid(String),
    #[error("push subscription `{0}` not found")]
    NotFound(String),
    #[error("push subscription limit reached: {0}")]
    Limit(String),
    #[error("push IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("push SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl Coded for PushError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "push_invalid",
            Self::NotFound(_) => "push_not_found",
            Self::Limit(_) => "push_limit",
            Self::Io(_) => "push_io",
            Self::Sqlite(_) => "push_sqlite",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PushSubscriptionView {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) endpoint_host: String,
    pub(crate) events: Vec<String>,
    pub(crate) created_ms: u64,
}

pub(crate) struct PushStore {
    conn: Connection,
}

impl PushStore {
    pub(crate) fn open(data_dir: &Path) -> Result<Self, PushError> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join("push.db");
        let conn = Connection::open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS push_meta (
                 k TEXT PRIMARY KEY,
                 v TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS push_subscriptions (
                 id TEXT PRIMARY KEY,
                 label TEXT NOT NULL,
                 endpoint TEXT NOT NULL UNIQUE,
                 p256dh TEXT NOT NULL,
                 auth TEXT NOT NULL,
                 events_json TEXT NOT NULL,
                 created_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS push_outbox (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 event_kind TEXT NOT NULL,
                 title TEXT NOT NULL,
                 body TEXT NOT NULL,
                 created_ms INTEGER NOT NULL
             );",
        )?;
        Ok(Self { conn })
    }

    pub(crate) fn ensure_vapid_public_key(&self) -> Result<String, PushError> {
        if let Some(existing) = self
            .conn
            .query_row(
                "SELECT v FROM push_meta WHERE k = 'vapid_public'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(existing);
        }
        use aws_lc_rs::rand::SystemRandom;
        use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| PushError::Io(std::io::Error::other("VAPID P-256 keygen failed")))?;
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())
            .map_err(|_| PushError::Io(std::io::Error::other("VAPID P-256 parse failed")))?;
        let pub_b64 = base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            kp.public_key().as_ref(),
        );
        let priv_b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pkcs8.as_ref());
        self.conn.execute(
            "INSERT OR REPLACE INTO push_meta (k, v) VALUES ('vapid_pkcs8', ?1)",
            params![priv_b64],
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO push_meta (k, v) VALUES ('vapid_public', ?1)",
            params![pub_b64],
        )?;
        Ok(pub_b64)
    }

    pub(crate) fn subscribe(
        &self,
        label: &str,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        events: &[String],
    ) -> Result<PushSubscriptionView, PushError> {
        let parsed = url::Url::parse(endpoint.trim())
            .map_err(|_| PushError::Invalid("endpoint must be a valid https URL".to_owned()))?;
        if parsed.scheme() != "https" {
            return Err(PushError::Invalid(
                "push endpoint must use https".to_owned(),
            ));
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| {
                PushError::Invalid("push endpoint must include a public host".to_owned())
            })?
            .to_ascii_lowercase();
        if is_private_push_host(&host) {
            return Err(PushError::Invalid(
                "push endpoint cannot target localhost or private/link-local addresses".to_owned(),
            ));
        }
        if p256dh.trim().is_empty() || auth.trim().is_empty() {
            return Err(PushError::Invalid(
                "keys.p256dh and keys.auth must be non-empty".to_owned(),
            ));
        }
        let count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM push_subscriptions", [], |r| r.get(0))?;
        if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_SUBSCRIPTIONS {
            return Err(PushError::Limit(format!(
                "at most {MAX_SUBSCRIPTIONS} push subscriptions allowed"
            )));
        }
        let clean_label = if label.trim().is_empty() {
            host.clone()
        } else {
            label.trim().chars().take(64).collect()
        };
        let norm_events: Vec<String> = if events.is_empty() {
            vec![
                "approval".to_owned(),
                "fuse_blown".to_owned(),
                "worktree_ready".to_owned(),
            ]
        } else {
            events.iter().take(12).cloned().collect()
        };
        let mut nonce = [0u8; 6];
        getrandom::fill(&mut nonce)
            .map_err(|e| PushError::Io(std::io::Error::other(format!("csprng failed: {e}"))))?;
        let id = format!("psh_{}", hex::encode(nonce));
        let now = now_ms();
        let ev_json = serde_json::to_string(&norm_events).unwrap_or_else(|_| "[]".to_owned());
        self.conn.execute(
            "INSERT INTO push_subscriptions (id, label, endpoint, p256dh, auth, events_json, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(endpoint) DO UPDATE SET
               label = excluded.label,
               p256dh = excluded.p256dh,
               auth = excluded.auth,
               events_json = excluded.events_json",
            params![
                id,
                clean_label,
                endpoint.trim(),
                p256dh.trim(),
                auth.trim(),
                ev_json,
                i64::try_from(now).unwrap_or(i64::MAX),
            ],
        )?;
        let persisted_id: String = self
            .conn
            .query_row(
                "SELECT id FROM push_subscriptions WHERE endpoint = ?1",
                params![endpoint.trim()],
                |r| r.get(0),
            )
            .unwrap_or(id);
        Ok(PushSubscriptionView {
            id: persisted_id,
            label: clean_label,
            endpoint_host: host,
            events: norm_events,
            created_ms: now,
        })
    }

    pub(crate) fn list(&self) -> Result<Vec<PushSubscriptionView>, PushError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, endpoint, events_json, created_ms FROM push_subscriptions ORDER BY created_ms DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let ep: String = r.get(2)?;
            let host = url::Url::parse(&ep)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown".to_owned());
            let evs_raw: String = r.get(3)?;
            let events: Vec<String> = serde_json::from_str(&evs_raw).unwrap_or_default();
            Ok(PushSubscriptionView {
                id: r.get(0)?,
                label: r.get(1)?,
                endpoint_host: host,
                events,
                created_ms: u64::try_from(r.get::<_, i64>(4)?.max(0)).unwrap_or(0),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub(crate) fn delete(&self, id: &str) -> Result<(), PushError> {
        let changed = self
            .conn
            .execute("DELETE FROM push_subscriptions WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(PushError::NotFound(id.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn record_notification(
        &self,
        event_kind: &str,
        title: &str,
        body: &str,
    ) -> Result<usize, PushError> {
        self.conn.execute(
            "INSERT INTO push_outbox (event_kind, title, body, created_ms) VALUES (?1, ?2, ?3, ?4)",
            params![
                event_kind,
                title,
                body,
                i64::try_from(now_ms()).unwrap_or(i64::MAX),
            ],
        )?;
        let _ = self.conn.execute(
            "DELETE FROM push_outbox WHERE id NOT IN (SELECT id FROM push_outbox ORDER BY id DESC LIMIT ?1)",
            params![MAX_OUTBOX_ROWS],
        );
        let subs = self.list()?;
        Ok(subs
            .iter()
            .filter(|s| s.events.iter().any(|e| e == event_kind || e == "*"))
            .count())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/push/config", get(get_config))
        .route("/api/push/subscribe", post(subscribe))
        .route("/api/push/subscribe/{id}", delete(unsubscribe))
        .route("/api/push/notify", post(notify))
}

fn err_resp(state: &Shared, err: &PushError) -> Response {
    let status = match err {
        PushError::Invalid(_) | PushError::Limit(_) => StatusCode::BAD_REQUEST,
        PushError::NotFound(_) => StatusCode::NOT_FOUND,
        PushError::Io(_) | PushError::Sqlite(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    json_response(
        state,
        status,
        json!({ "ok": false, "error": err.code(), "message": err.to_string() }),
    )
}

async fn get_config(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let res = tokio::task::spawn_blocking(
        move || -> Result<(String, Vec<PushSubscriptionView>), PushError> {
            let store = PushStore::open(&dirs.data)?;
            let vapid = store.ensure_vapid_public_key()?;
            let subs = store.list().unwrap_or_default();
            Ok((vapid, subs))
        },
    )
    .await;
    match res {
        Ok(Ok((vapid, subs))) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "vapid_public_key": vapid,
                "subscriptions": subs,
                "supported_events": ["approval", "fuse_blown", "worktree_ready", "plugin_grants", "field_blocker"],
            }),
        ),
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Deserialize)]
struct PushKeys {
    p256dh: String,
    auth: String,
}

#[derive(Debug, Deserialize)]
struct SubscribeReq {
    #[serde(default)]
    label: String,
    endpoint: String,
    keys: PushKeys,
    #[serde(default)]
    events: Vec<String>,
}

async fn subscribe(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<SubscribeReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let res = tokio::task::spawn_blocking(move || {
        PushStore::open(&dirs.data)?.subscribe(
            &req.label,
            &req.endpoint,
            &req.keys.p256dh,
            &req.keys.auth,
            &req.events,
        )
    })
    .await;
    match res {
        Ok(Ok(view)) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "subscription": view }),
        ),
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn unsubscribe(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let sub_id = id.clone();
    let res =
        tokio::task::spawn_blocking(move || PushStore::open(&dirs.data)?.delete(&sub_id)).await;
    match res {
        Ok(Ok(())) => json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id })),
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Deserialize)]
struct NotifyReq {
    event_kind: String,
    title: String,
    #[serde(default)]
    body: String,
}

async fn notify(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<NotifyReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let kind = req.event_kind.clone();
    let res = tokio::task::spawn_blocking(move || {
        PushStore::open(&dirs.data)?.record_notification(&req.event_kind, &req.title, &req.body)
    })
    .await;
    match res {
        Ok(Ok(matched)) => {
            crate::coordinator_api::notify_board_change("push_alert", &kind);
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "matched_subscriptions": matched }),
            )
        }
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use serde_json::Value;

    #[tokio::test]
    async fn push_subscription_lifecycle_and_notification_matching() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        st.dirs_override = Some(temp_dirs(&tmp.path().join("recode-home")));
        let (base, token, server) = spawn_test_server(st).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let cfg: Value = client
            .get(format!("{base}/api/push/config"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let vapid_key = cfg["vapid_public_key"].as_str().unwrap();
        let decoded =
            base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, vapid_key)
                .unwrap();
        assert_eq!(decoded.len(), 65);
        assert_eq!(decoded[0], 0x04);

        // Private/loopback push endpoints are refused (SSRF protection).
        let ssrf = client
            .post(format!("{base}/api/push/subscribe"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({
                "label": "bad",
                "endpoint": "https://127.0.0.1/internal",
                "keys": { "p256dh": "k", "auth": "a" }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ssrf.status(), reqwest::StatusCode::BAD_REQUEST);
        let ssrf_v6 = client
            .post(format!("{base}/api/push/subscribe"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({
                "label": "bad-v6",
                "endpoint": "https://[::ffff:127.0.0.1]/internal",
                "keys": { "p256dh": "k", "auth": "a" }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ssrf_v6.status(), reqwest::StatusCode::BAD_REQUEST);

        let sub: Value = client
            .post(format!("{base}/api/push/subscribe"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({
                "label": "iPhone PWA",
                "endpoint": "https://web.push.apple.com/mock-endpoint",
                "keys": { "p256dh": "mock-key", "auth": "mock-auth" },
                "events": ["approval", "worktree_ready"]
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let sub_id = sub["subscription"]["id"].as_str().unwrap().to_owned();

        let notif: Value = client
            .post(format!("{base}/api/push/notify"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({
                "event_kind": "approval",
                "title": "Approval needed",
                "body": "Run cargo test"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(notif["matched_subscriptions"], 1);

        let del = client
            .delete(format!("{base}/api/push/subscribe/{sub_id}"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .send()
            .await
            .unwrap();
        assert_eq!(del.status(), reqwest::StatusCode::OK);

        server.abort();
    }
}
