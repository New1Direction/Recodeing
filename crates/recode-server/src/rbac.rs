//! Persistent SQLite WAL RBAC share tokens and audit log (`<data_dir>/shares.db`).
//!
//! Plaintext tokens are generated via OS CSPRNG and returned ONCE on creation; only their SHA-256
//! digests are persisted at rest. Supports four explicit roles (`owner`, `editor`, `participant`,
//! `viewer`), scoped targets (`workspace`, `session`, `worktree`, `plugin`), TTL expiry, instant
//! revocation, and an append-only access audit log.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get};
use recode_core::Coded;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

static REVOKE_BUS: OnceLock<broadcast::Sender<String>> = OnceLock::new();

fn revoke_bus() -> &'static broadcast::Sender<String> {
    REVOKE_BUS.get_or_init(|| {
        let (tx, _) = broadcast::channel(64);
        tx
    })
}

pub(crate) fn notify_revoked(share_id: &str) {
    let _ = revoke_bus().send(share_id.to_owned());
}

pub(crate) fn subscribe_revocations() -> broadcast::Receiver<String> {
    revoke_bus().subscribe()
}

/// Verified caller identity resolved from a Bearer or WebSocket token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShareIdentity {
    pub(crate) role: ShareRole,
    pub(crate) share_id: Option<String>,
    pub(crate) scope: String,
    pub(crate) expires_ms: Option<u64>,
}

impl ShareIdentity {
    pub(crate) fn allows_live_session_ws(&self) -> bool {
        self.role == ShareRole::Owner || matches!(self.scope.as_str(), "session" | "workspace")
    }

    pub(crate) fn remaining_ttl(&self) -> Option<Duration> {
        let exp = self.expires_ms?;
        Some(Duration::from_millis(exp.saturating_sub(now_ms())))
    }
}

const MAX_SHARES: usize = 64;
const MAX_BODY_BYTES: usize = 16 * 1024;
const DEFAULT_TTL_SECS: u64 = 7 * 24 * 3600;
const MAX_TTL_SECS: u64 = 90 * 24 * 3600;

/// Explicit access role granted to a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShareRole {
    Owner,
    Editor,
    Participant,
    Viewer,
}

impl ShareRole {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "owner" => Some(Self::Owner),
            "editor" => Some(Self::Editor),
            "participant" => Some(Self::Participant),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Participant => "participant",
            Self::Viewer => "viewer",
        }
    }

    /// Whether this role may send prompts/answers into a live session socket.
    pub(crate) fn can_send_session_input(self) -> bool {
        matches!(self, Self::Owner | Self::Editor | Self::Participant)
    }

    /// Fine-grained command check on `/session` WebSocket input:
    /// - `Owner`: all valid `recode-line@v1` commands (including permission `Answer` & `Shutdown`).
    /// - `Editor`: chat messages and turn flow controls (`Cut`, `Pause`, `Resume`, `Unsend`),
    ///   never approving owner permission prompts (`Answer`) or shutting down the host process.
    /// - `Participant`: chat `User` messages only.
    /// - `Viewer`: strictly read-only.
    pub(crate) fn can_send_message(self, msg: &recode_line::InMessage) -> bool {
        use recode_line::InMessage;
        match self {
            Self::Owner => true,
            Self::Editor => matches!(
                msg,
                InMessage::User { .. }
                    | InMessage::Cut
                    | InMessage::StopTurn
                    | InMessage::Pause
                    | InMessage::Resume
                    | InMessage::Unsend { .. }
            ),
            Self::Participant => matches!(msg, InMessage::User { .. }),
            Self::Viewer => false,
        }
    }

    /// Whether this role may trigger mutating workspace or settings actions.
    pub(crate) fn can_mutate_workspace(self) -> bool {
        matches!(self, Self::Owner | Self::Editor)
    }
}

/// Typed coded error for RBAC share storage and validation.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RbacError {
    #[error("invalid RBAC share request: {0}")]
    Invalid(String),
    #[error("share `{0}` not found")]
    NotFound(String),
    #[error("share limit reached: {0}")]
    Limit(String),
    #[error("share IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("share database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl Coded for RbacError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "rbac_invalid",
            Self::NotFound(_) => "rbac_not_found",
            Self::Limit(_) => "rbac_limit",
            Self::Io(_) => "rbac_io",
            Self::Sqlite(_) => "rbac_sqlite",
        }
    }
}

/// Public view of one share record (never contains the plaintext token or digest).
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ShareRecord {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) role: ShareRole,
    pub(crate) scope: String,
    pub(crate) created_ms: u64,
    pub(crate) expires_ms: u64,
    pub(crate) revoked: bool,
    pub(crate) last_used_ms: Option<u64>,
}

/// One append-only RBAC audit event.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ShareAuditRow {
    pub(crate) id: i64,
    pub(crate) share_id: String,
    pub(crate) event: String,
    pub(crate) detail: String,
    pub(crate) ts_ms: u64,
}

/// SQLite WAL store backing `<data_dir>/shares.db`.
pub(crate) struct ShareStore {
    conn: Connection,
}

impl ShareStore {
    pub(crate) fn open(data_dir: &Path) -> Result<Self, RbacError> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join("shares.db");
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
             CREATE TABLE IF NOT EXISTS shares (
                 id TEXT PRIMARY KEY,
                 token_hash TEXT NOT NULL UNIQUE,
                 label TEXT NOT NULL,
                 role TEXT NOT NULL,
                 scope TEXT NOT NULL,
                 created_ms INTEGER NOT NULL,
                 expires_ms INTEGER NOT NULL,
                 revoked INTEGER NOT NULL DEFAULT 0,
                 last_used_ms INTEGER
             );
             CREATE TABLE IF NOT EXISTS share_audit (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 share_id TEXT NOT NULL,
                 event TEXT NOT NULL,
                 detail TEXT NOT NULL,
                 ts_ms INTEGER NOT NULL
             );",
        )?;
        Ok(Self { conn })
    }

    pub(crate) fn create(
        &self,
        label: &str,
        role: ShareRole,
        scope: &str,
        ttl_secs: u64,
    ) -> Result<(ShareRecord, String), RbacError> {
        if role == ShareRole::Owner {
            return Err(RbacError::Invalid(
                "share links cannot mint `owner` tokens; choose editor, participant, or viewer"
                    .to_owned(),
            ));
        }
        let clean_label = label.trim();
        if clean_label.is_empty() || clean_label.len() > 80 {
            return Err(RbacError::Invalid(
                "label must be 1..=80 characters".to_owned(),
            ));
        }
        let clean_scope = scope.trim().to_ascii_lowercase();
        if !matches!(
            clean_scope.as_str(),
            "workspace" | "session" | "worktree" | "plugin"
        ) {
            return Err(RbacError::Invalid(
                "scope must be workspace, session, worktree, or plugin".to_owned(),
            ));
        }
        let active_count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM shares WHERE revoked = 0", [], |r| {
                    r.get(0)
                })?;
        if usize::try_from(active_count).unwrap_or(usize::MAX) >= MAX_SHARES {
            return Err(RbacError::Limit(format!(
                "at most {MAX_SHARES} active share links allowed"
            )));
        }

        let mut id_bytes = [0u8; 6];
        let mut tok_bytes = [0u8; 32];
        getrandom::fill(&mut id_bytes)
            .map_err(|e| RbacError::Io(std::io::Error::other(format!("csprng failed: {e}"))))?;
        getrandom::fill(&mut tok_bytes)
            .map_err(|e| RbacError::Io(std::io::Error::other(format!("csprng failed: {e}"))))?;
        let id = format!("shr_{}", hex::encode(id_bytes));
        let token = hex::encode(tok_bytes);
        let hash = token_digest(&token);
        let now = now_ms();
        let clamped_ttl = ttl_secs.clamp(60, MAX_TTL_SECS);
        let expires_ms = now.saturating_add(clamped_ttl.saturating_mul(1000));

        self.conn.execute(
            "INSERT INTO shares (id, token_hash, label, role, scope, created_ms, expires_ms, revoked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            params![
                id,
                hash,
                clean_label,
                role.as_str(),
                clean_scope,
                i64::try_from(now).unwrap_or(i64::MAX),
                i64::try_from(expires_ms).unwrap_or(i64::MAX),
            ],
        )?;
        let _ = self.audit(
            &id,
            "created",
            &format!("role={} scope={}", role.as_str(), clean_scope),
        );

        Ok((
            ShareRecord {
                id,
                label: clean_label.to_owned(),
                role,
                scope: clean_scope,
                created_ms: now,
                expires_ms,
                revoked: false,
                last_used_ms: None,
            },
            token,
        ))
    }

    pub(crate) fn verify_token(&self, token: &str) -> Result<Option<ShareRecord>, RbacError> {
        if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        struct RawRow {
            id: String,
            label: String,
            role_raw: String,
            scope: String,
            created_ms: i64,
            expires_ms: i64,
            revoked: i64,
            last_used_ms: Option<i64>,
        }
        let hash = token_digest(token);
        let row = self
            .conn
            .query_row(
                "SELECT id, label, role, scope, created_ms, expires_ms, revoked, last_used_ms
                 FROM shares WHERE token_hash = ?1",
                params![hash],
                |r| {
                    Ok(RawRow {
                        id: r.get(0)?,
                        label: r.get(1)?,
                        role_raw: r.get(2)?,
                        scope: r.get(3)?,
                        created_ms: r.get(4)?,
                        expires_ms: r.get(5)?,
                        revoked: r.get(6)?,
                        last_used_ms: r.get(7)?,
                    })
                },
            )
            .optional()?;
        let Some(r) = row else {
            return Ok(None);
        };
        let now = now_ms();
        let exp = u64::try_from(r.expires_ms.max(0)).unwrap_or(0);
        if r.revoked != 0 || now >= exp {
            return Ok(None);
        }
        let Some(role) = ShareRole::parse(&r.role_raw) else {
            return Ok(None);
        };
        let _ = self.conn.execute(
            "UPDATE shares SET last_used_ms = ?2 WHERE id = ?1",
            params![r.id, i64::try_from(now).unwrap_or(i64::MAX)],
        );
        Ok(Some(ShareRecord {
            id: r.id,
            label: r.label,
            role,
            scope: r.scope,
            created_ms: u64::try_from(r.created_ms.max(0)).unwrap_or(0),
            expires_ms: exp,
            revoked: false,
            last_used_ms: r.last_used_ms.map(|v| u64::try_from(v.max(0)).unwrap_or(0)),
        }))
    }

    pub(crate) fn is_active(&self, id: &str) -> Result<bool, RbacError> {
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT revoked, expires_ms FROM shares WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((revoked, expires_ms)) = row else {
            return Ok(false);
        };
        let exp = u64::try_from(expires_ms.max(0)).unwrap_or(0);
        Ok(revoked == 0 && now_ms() < exp)
    }

    pub(crate) fn revoke(&self, id: &str) -> Result<(), RbacError> {
        let changed = self
            .conn
            .execute("UPDATE shares SET revoked = 1 WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(RbacError::NotFound(id.to_owned()));
        }
        let _ = self.audit(id, "revoked", "revoked by owner");
        Ok(())
    }

    pub(crate) fn list(&self) -> Result<Vec<ShareRecord>, RbacError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, role, scope, created_ms, expires_ms, revoked, last_used_ms
             FROM shares ORDER BY created_ms DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |r| {
            let role_raw: String = r.get(2)?;
            Ok(ShareRecord {
                id: r.get(0)?,
                label: r.get(1)?,
                role: ShareRole::parse(&role_raw).unwrap_or(ShareRole::Viewer),
                scope: r.get(3)?,
                created_ms: u64::try_from(r.get::<_, i64>(4)?.max(0)).unwrap_or(0),
                expires_ms: u64::try_from(r.get::<_, i64>(5)?.max(0)).unwrap_or(0),
                revoked: r.get::<_, i64>(6)? != 0,
                last_used_ms: r
                    .get::<_, Option<i64>>(7)?
                    .map(|v| u64::try_from(v.max(0)).unwrap_or(0)),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub(crate) fn recent_audit(&self, limit: usize) -> Result<Vec<ShareAuditRow>, RbacError> {
        let cap = i64::try_from(limit.clamp(1, 100)).unwrap_or(30);
        let mut stmt = self.conn.prepare(
            "SELECT id, share_id, event, detail, ts_ms FROM share_audit ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![cap], |r| {
            Ok(ShareAuditRow {
                id: r.get(0)?,
                share_id: r.get(1)?,
                event: r.get(2)?,
                detail: r.get(3)?,
                ts_ms: u64::try_from(r.get::<_, i64>(4)?.max(0)).unwrap_or(0),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub(crate) fn audit(&self, share_id: &str, event: &str, detail: &str) -> Result<(), RbacError> {
        self.conn.execute(
            "INSERT INTO share_audit (share_id, event, detail, ts_ms) VALUES (?1, ?2, ?3, ?4)",
            params![
                share_id,
                event,
                detail,
                i64::try_from(now_ms()).unwrap_or(i64::MAX),
            ],
        )?;
        Ok(())
    }
}

fn token_digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Resolves a bearer or WebSocket subprotocol token into a full RBAC identity.
pub(crate) fn resolve_token_identity(state: &Shared, candidate: &str) -> Option<ShareIdentity> {
    if crate::secret_eq(candidate, &state.token) {
        return Some(ShareIdentity {
            role: ShareRole::Owner,
            share_id: None,
            scope: "workspace".to_owned(),
            expires_ms: None,
        });
    }
    let dirs = state.resolve_dirs()?;
    let store = ShareStore::open(&dirs.data).ok()?;
    let rec = store.verify_token(candidate).ok()??;
    Some(ShareIdentity {
        role: rec.role,
        share_id: Some(rec.id),
        scope: rec.scope,
        expires_ms: Some(rec.expires_ms),
    })
}

/// Checks whether a share token ID is still active (not revoked and not expired).
pub(crate) fn is_share_active(state: &Shared, share_id: &str) -> bool {
    let Some(dirs) = state.resolve_dirs() else {
        return false;
    };
    ShareStore::open(&dirs.data)
        .and_then(|s| s.is_active(share_id))
        .unwrap_or(false)
}

/// Appends one audit event for an active share token (best effort).
pub(crate) fn record_share_event(state: &Shared, share_id: &str, event: &str, detail: &str) {
    if let Some(dirs) = state.resolve_dirs()
        && let Ok(store) = ShareStore::open(&dirs.data)
    {
        let _ = store.audit(share_id, event, detail);
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/shares", get(list_shares).post(create_share))
        .route("/api/shares/whoami", get(whoami))
        .route("/api/shares/{id}", delete(revoke_share))
}

fn err_resp(state: &Shared, err: &RbacError) -> Response {
    let status = match err {
        RbacError::Invalid(_) | RbacError::Limit(_) => StatusCode::BAD_REQUEST,
        RbacError::NotFound(_) => StatusCode::NOT_FOUND,
        RbacError::Io(_) | RbacError::Sqlite(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    json_response(
        state,
        status,
        json!({ "ok": false, "error": err.code(), "message": err.to_string() }),
    )
}

async fn list_shares(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let res = tokio::task::spawn_blocking(
        move || -> Result<(Vec<ShareRecord>, Vec<ShareAuditRow>), RbacError> {
            let store = ShareStore::open(&dirs.data)?;
            let shares = store.list().unwrap_or_default();
            let audit = store.recent_audit(30).unwrap_or_default();
            Ok((shares, audit))
        },
    )
    .await;
    match res {
        Ok(Ok((shares, audit))) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "shares": shares, "audit": audit }),
        ),
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Deserialize)]
struct CreateShareReq {
    label: String,
    role: String,
    #[serde(default = "default_scope")]
    scope: String,
    #[serde(default = "default_ttl")]
    ttl_secs: u64,
}

fn default_scope() -> String {
    "session".to_owned()
}

fn default_ttl() -> u64 {
    DEFAULT_TTL_SECS
}

async fn create_share(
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
    let Ok(req) = serde_json::from_slice::<CreateShareReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let Some(role) = ShareRole::parse(&req.role) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_role", "message": "Use editor, participant, or viewer." }),
        );
    };
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let res = tokio::task::spawn_blocking(move || {
        ShareStore::open(&dirs.data)?.create(&req.label, role, &req.scope, req.ttl_secs)
    })
    .await;
    match res {
        Ok(Ok((record, token))) => {
            let base = state.cloud_access.primary_origin(&state.origin);
            let share_url = format!("{base}/#{token}");
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": true,
                    "share": record,
                    "token": token,
                    "share_url": share_url,
                }),
            )
        }
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn revoke_share(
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
    let sid = id.clone();
    let res = tokio::task::spawn_blocking(move || ShareStore::open(&dirs.data)?.revoke(&sid)).await;
    match res {
        Ok(Ok(())) => {
            notify_revoked(&id);
            json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
        }
        Ok(Err(e)) => err_resp(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn whoami(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !crate::host_matches(&headers, &state) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .map(str::to_owned);
    let Some(tok) = bearer else {
        return status_response(&state, StatusCode::FORBIDDEN);
    };
    let st = Arc::clone(&state);
    let ident = tokio::task::spawn_blocking(move || resolve_token_identity(&st, &tok))
        .await
        .ok()
        .flatten();
    let Some(ident) = ident else {
        return status_response(&state, StatusCode::FORBIDDEN);
    };
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "role": ident.role,
            "scope": ident.scope,
            "can_send_session_input": ident.role.can_send_session_input(),
            "can_mutate_workspace": ident.role.can_mutate_workspace(),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use serde_json::Value;

    #[tokio::test]
    async fn rbac_share_mint_verify_role_check_and_instant_revoke() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        st.dirs_override = Some(temp_dirs(&tmp.path().join("recode-home")));
        let (base, owner_tok, server) = spawn_test_server(st).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // Owner cannot mint an owner share.
        let bad = client
            .post(format!("{base}/api/shares"))
            .bearer_auth(&owner_tok)
            .header("Origin", &base)
            .json(&json!({ "label": "nope", "role": "owner", "scope": "session" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);

        // Mint a viewer share.
        let created: Value = client
            .post(format!("{base}/api/shares"))
            .bearer_auth(&owner_tok)
            .header("Origin", &base)
            .json(&json!({ "label": "Teammate ReadOnly", "role": "viewer", "scope": "session", "ttl_secs": 3600 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let share_id = created["share"]["id"].as_str().unwrap().to_owned();
        let share_tok = created["token"].as_str().unwrap().to_owned();

        // Viewer resolves properly via whoami with read-only permissions.
        let who: Value = client
            .get(format!("{base}/api/shares/whoami"))
            .bearer_auth(&share_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(who["role"], "viewer");
        assert_eq!(who["can_send_session_input"], false);
        assert_eq!(who["can_mutate_workspace"], false);

        // Viewer cannot mint more shares.
        let forbidden = client
            .post(format!("{base}/api/shares"))
            .bearer_auth(&share_tok)
            .header("Origin", &base)
            .json(&json!({ "label": "esc", "role": "editor" }))
            .send()
            .await
            .unwrap();
        assert_eq!(forbidden.status(), reqwest::StatusCode::FORBIDDEN);

        // Owner revokes -> share token immediately fails whoami.
        let rev = client
            .delete(format!("{base}/api/shares/{share_id}"))
            .bearer_auth(&owner_tok)
            .header("Origin", &base)
            .send()
            .await
            .unwrap();
        assert_eq!(rev.status(), reqwest::StatusCode::OK);

        let after = client
            .get(format!("{base}/api/shares/whoami"))
            .bearer_auth(&share_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(after.status(), reqwest::StatusCode::FORBIDDEN);

        // Role message matrix & scope gating prevent privilege escalation.
        let user_msg = recode_line::InMessage::User {
            content: vec![],
            delivery: None,
        };
        let ans_msg = recode_line::InMessage::Answer {
            id: "ask_1".into(),
            value: Some("Allow once".into()),
        };
        assert!(ShareRole::Participant.can_send_message(&user_msg));
        assert!(!ShareRole::Participant.can_send_message(&ans_msg));
        use recode_line::InMessage::{Cut, Pause, StopTurn};
        for control in [Cut, StopTurn, Pause] {
            assert!(!ShareRole::Participant.can_send_message(&control));
            assert!(ShareRole::Editor.can_send_message(&control));
        }
        assert!(!ShareRole::Editor.can_send_message(&ans_msg));
        assert!(!ShareRole::Editor.can_send_message(&recode_line::InMessage::Shutdown));
        assert!(ShareRole::Owner.can_send_message(&ans_msg));
        assert!(
            !ShareIdentity {
                role: ShareRole::Viewer,
                share_id: Some("s".into()),
                scope: "plugin".into(),
                expires_ms: None,
            }
            .allows_live_session_ws()
        );

        server.abort();
    }
}
