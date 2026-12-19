//! Zero-Setup Full-Stack App Backend (`/recode-app-sdk.js`, `/api/app-db`,
//! `/app-db/{slug}/_events`, `/app-db/{slug}/_kv/{key}`, `/app-db/{slug}/{collection}`,
//! `/app-db/{slug}/{collection}/{id}`).
//!
//! Gives every `✨ New App` and `/published/{slug}/` web app an instant, owner-private persistent
//! Document + Key-Value database with real-time Server-Sent Events (`EventSource`) sync across
//! devices and tabs—zero Postgres, Supabase, or API-key setup required.

use crate::{
    Shared, api_authenticated, host_matches, json_response, origin_matches, secret_eq,
    status_response,
};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_DOC_BYTES: usize = 32 * 1024;
const MAX_DOCS_PER_COLLECTION: usize = 500;
const MAX_COLLECTIONS: usize = 32;
const MAX_KV_KEYS: usize = 200;

static DB_BUS: OnceLock<broadcast::Sender<String>> = OnceLock::new();

fn bus() -> &'static broadcast::Sender<String> {
    DB_BUS.get_or_init(|| {
        let (tx, _) = broadcast::channel(128);
        tx
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct AppDatabaseFile {
    slug: String,
    updated_unix: u64,
    #[serde(default)]
    kv: BTreeMap<String, Value>,
    #[serde(default)]
    collections: BTreeMap<String, Vec<Map<String, Value>>>,
}

#[derive(Debug, Deserialize, Default)]
struct KeyQuery {
    #[serde(default)]
    key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PublishedKeyRecord {
    slug: String,
    share_key: String,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/recode-app-sdk.js", get(serve_sdk_js))
        .route("/api/app-db", get(inspect_workspace_db))
        .route("/app-db/{slug}/_events", get(subscribe_events))
        .route("/app-db/{slug}/_kv/{key}", get(get_kv).put(put_kv))
        .route(
            "/app-db/{slug}/{collection}",
            get(list_docs).post(insert_doc),
        )
        .route(
            "/app-db/{slug}/{collection}/{doc_id}",
            put(update_doc).patch(update_doc).delete(delete_doc),
        )
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_doc_id() -> String {
    let mut buf = [0u8; 6];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return format!("doc_{}", hex::encode(buf));
    }
    format!("doc_{}", now_unix())
}

pub(crate) fn slugify_project(project: &Path) -> String {
    let raw = project
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workspace".into());
    clean_ident(&raw, "workspace")
}

fn clean_ident(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.len() >= 2 {
        trimmed
    } else {
        fallback.to_owned()
    }
}

fn resolve_effective_slug(state: &Shared, requested: &str) -> String {
    if requested == "workspace" || requested == "current" {
        slugify_project(&state.current_project())
    } else {
        clean_ident(requested, "workspace")
    }
}

fn db_file_path(state: &Shared, slug: &str) -> Option<PathBuf> {
    Some(
        state
            .resolve_dirs()?
            .data
            .join("app-dbs")
            .join(format!("{slug}.json")),
    )
}

fn load_db(state: &Shared, slug: &str) -> AppDatabaseFile {
    let Some(path) = db_file_path(state, slug) else {
        return AppDatabaseFile {
            slug: slug.to_owned(),
            ..AppDatabaseFile::default()
        };
    };
    let Ok(bytes) = fs::read(path) else {
        return AppDatabaseFile {
            slug: slug.to_owned(),
            ..AppDatabaseFile::default()
        };
    };
    let mut db = serde_json::from_slice::<AppDatabaseFile>(&bytes).unwrap_or_default();
    db.slug = slug.to_owned();
    db
}

fn save_db(state: &Shared, slug: &str, db: &mut AppDatabaseFile) -> Result<(), String> {
    let path = db_file_path(state, slug).ok_or_else(|| "storage unavailable".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    db.slug = slug.to_owned();
    db.updated_unix = now_unix();
    let payload = serde_json::to_vec_pretty(db).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, payload).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

fn cookie_share_key(headers: &HeaderMap, slug: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    let prefix = format!("recode_pub_{slug}=");
    for part in raw.split(';') {
        if let Some(val) = part.trim().strip_prefix(&prefix)
            && !val.is_empty()
        {
            return Some(val.to_owned());
        }
    }
    None
}

fn published_share_key_matches(state: &Shared, slug: &str, candidate: &str) -> bool {
    let Some(dirs) = state.resolve_dirs() else {
        return false;
    };
    let Ok(bytes) = fs::read(dirs.data.join("published-apps").join("index.json")) else {
        return false;
    };
    let Ok(items) = serde_json::from_slice::<Vec<PublishedKeyRecord>>(&bytes) else {
        return false;
    };
    items
        .iter()
        .any(|r| r.slug == slug && secret_eq(candidate, &r.share_key))
}

fn app_db_authorized(
    headers: &HeaderMap,
    state: &Shared,
    slug: &str,
    query_key: Option<&str>,
    is_write: bool,
) -> bool {
    if api_authenticated(headers, state, is_write) {
        return true;
    }
    if !host_matches(headers, state) {
        return false;
    }
    if is_write && !origin_matches(headers, state) {
        return false;
    }
    if let Some(sec_site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && sec_site.eq_ignore_ascii_case("cross-site")
    {
        return false;
    }
    if let Some(k) = query_key
        && published_share_key_matches(state, slug, k)
    {
        return true;
    }
    if let Some(ck) = cookie_share_key(headers, slug)
        && published_share_key_matches(state, slug, &ck)
    {
        return true;
    }
    // Same-origin `/app-preview/` or `/published/` iframe access for active workspace slug
    let ws_slug = slugify_project(&state.current_project());
    slug == ws_slug
        && headers
            .get(header::REFERER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|r| r.contains("/app-preview") || r.contains("/bakeoff/"))
}

fn emit_change(slug: &str, kind: &str, target: &str) {
    let msg = json!({
        "slug": slug,
        "kind": kind,
        "target": target,
        "ts": now_unix(),
    })
    .to_string();
    let _ = bus().send(msg);
}

const SDK_JS: &str = r#""use strict";
(() => {
  function detectSlug() {
    const m = /^\/published\/([a-z0-9_-]+)/i.exec(location.pathname || "");
    return m ? m[1] : "workspace";
  }
  const slug = detectSlug();
  const qKey = new URLSearchParams(location.search || "").get("key") || "";
  const withKey = (p) => (qKey ? `${p}${p.includes("?") ? "&" : "?"}key=${encodeURIComponent(qKey)}` : p);

  async function req(method, path, body) {
    const headers = {};
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(withKey(path), {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  globalThis.RecodeDB = {
    slug,
    collection(name) {
      const col = encodeURIComponent(String(name || "items"));
      const base = `/app-db/${encodeURIComponent(slug)}/${col}`;
      return {
        async list() {
          const d = await req("GET", base);
          return Array.isArray(d.items) ? d.items : [];
        },
        async add(doc) {
          const d = await req("POST", base, doc || {});
          return d.item;
        },
        async update(id, patch) {
          const d = await req("PATCH", `${base}/${encodeURIComponent(id)}`, patch || {});
          return d.item;
        },
        async remove(id) {
          return req("DELETE", `${base}/${encodeURIComponent(id)}`);
        },
      };
    },
    kv: {
      async get(key, fallback = null) {
        const d = await req("GET", `/app-db/${encodeURIComponent(slug)}/_kv/${encodeURIComponent(key)}`);
        return d.value === undefined || d.value === null ? fallback : d.value;
      },
      async set(key, value) {
        const d = await req("PUT", `/app-db/${encodeURIComponent(slug)}/_kv/${encodeURIComponent(key)}`, { value });
        return d.value;
      },
    },
    subscribe(onEvent) {
      if (typeof EventSource === "undefined") return () => {};
      const es = new EventSource(withKey(`/app-db/${encodeURIComponent(slug)}/_events`));
      es.onmessage = (ev) => {
        try { onEvent(JSON.parse(ev.data)); } catch {}
      };
      return () => es.close();
    },
  };
})();
"#;

async fn serve_sdk_js() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        SDK_JS,
    )
        .into_response()
}

async fn inspect_workspace_db(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let slug = slugify_project(&state.current_project());
    let db = load_db(&state, &slug);
    let summary: Vec<Value> = db
        .collections
        .iter()
        .map(|(name, rows)| {
            json!({
                "name": name,
                "count": rows.len(),
                "sample": rows.iter().rev().take(20).cloned().collect::<Vec<_>>(),
            })
        })
        .collect();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "slug": slug,
            "updated_unix": db.updated_unix,
            "kv": db.kv,
            "collections": summary,
        }),
    )
}

async fn subscribe_events(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(raw_slug): AxumPath<String>,
    Query(q): Query<KeyQuery>,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut rx = bus().subscribe();
    let target_slug = slug.clone();
    let stream = async_stream_sse(&mut rx, target_slug);
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

fn async_stream_sse(
    rx: &mut broadcast::Receiver<String>,
    target_slug: String,
) -> futures_util::stream::BoxStream<'static, Result<Event, Infallible>> {
    let owned_rx = rx.resubscribe();
    Box::pin(futures_util::stream::unfold(
        (owned_rx, target_slug),
        |(mut receiver, slug)| async move {
            loop {
                match receiver.recv().await {
                    Ok(msg) => {
                        if msg.contains(&format!("\"slug\":\"{slug}\"")) {
                            return Some((Ok(Event::default().data(msg)), (receiver, slug)));
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    ))
}

async fn list_docs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((raw_slug, raw_col)): AxumPath<(String, String)>,
    Query(q): Query<KeyQuery>,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let col = clean_ident(&raw_col, "items");
    let db = load_db(&state, &slug);
    let items = db.collections.get(&col).cloned().unwrap_or_default();
    json_response(
        &state,
        StatusCode::OK,
        json!({ "slug": slug, "collection": col, "count": items.len(), "items": items }),
    )
}

async fn insert_doc(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((raw_slug, raw_col)): AxumPath<(String, String)>,
    Query(q): Query<KeyQuery>,
    body: Bytes,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_DOC_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "doc_too_large" }),
        );
    }
    let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "expected_json_object" }),
        );
    };
    let col = clean_ident(&raw_col, "items");
    let mut db = load_db(&state, &slug);
    if !db.collections.contains_key(&col) && db.collections.len() >= MAX_COLLECTIONS {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "too_many_collections" }),
        );
    }
    let rows = db.collections.entry(col.clone()).or_default();
    if rows.len() >= MAX_DOCS_PER_COLLECTION {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "collection_full" }),
        );
    }
    let now = now_unix();
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| clean_ident(s, &random_doc_id()))
        .unwrap_or_else(random_doc_id);
    obj.insert("id".into(), Value::String(id));
    obj.insert("created_at".into(), json!(now));
    obj.insert("updated_at".into(), json!(now));
    rows.push(obj.clone());
    if let Err(e) = save_db(&state, &slug, &mut db) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "db_save_failed", "message": e }),
        );
    }
    emit_change(&slug, "insert", &col);
    json_response(&state, StatusCode::OK, json!({ "ok": true, "item": obj }))
}

async fn update_doc(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((raw_slug, raw_col, doc_id)): AxumPath<(String, String, String)>,
    Query(q): Query<KeyQuery>,
    body: Bytes,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_DOC_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "doc_too_large" }),
        );
    }
    let Ok(Value::Object(patch)) = serde_json::from_slice::<Value>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "expected_json_object" }),
        );
    };
    let col = clean_ident(&raw_col, "items");
    let mut db = load_db(&state, &slug);
    let Some(rows) = db.collections.get_mut(&col) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let Some(existing) = rows
        .iter_mut()
        .find(|d| d.get("id").and_then(Value::as_str) == Some(doc_id.as_str()))
    else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    for (k, v) in patch {
        if k != "id" && k != "created_at" {
            existing.insert(k, v);
        }
    }
    existing.insert("updated_at".into(), json!(now_unix()));
    let updated_copy = existing.clone();
    if let Err(e) = save_db(&state, &slug, &mut db) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "db_save_failed", "message": e }),
        );
    }
    emit_change(&slug, "update", &col);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "item": updated_copy }),
    )
}

async fn delete_doc(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((raw_slug, raw_col, doc_id)): AxumPath<(String, String, String)>,
    Query(q): Query<KeyQuery>,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let col = clean_ident(&raw_col, "items");
    let mut db = load_db(&state, &slug);
    let Some(rows) = db.collections.get_mut(&col) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let before = rows.len();
    rows.retain(|d| d.get("id").and_then(Value::as_str) != Some(doc_id.as_str()));
    if rows.len() == before {
        return status_response(&state, StatusCode::NOT_FOUND);
    }
    if let Err(e) = save_db(&state, &slug, &mut db) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "db_save_failed", "message": e }),
        );
    }
    emit_change(&slug, "delete", &col);
    json_response(&state, StatusCode::OK, json!({ "deleted": true }))
}

async fn get_kv(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((raw_slug, key)): AxumPath<(String, String)>,
    Query(q): Query<KeyQuery>,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let clean_key = clean_ident(&key, "default");
    let db = load_db(&state, &slug);
    let val = db.kv.get(&clean_key).cloned().unwrap_or(Value::Null);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "key": clean_key, "value": val }),
    )
}

async fn put_kv(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((raw_slug, key)): AxumPath<(String, String)>,
    Query(q): Query<KeyQuery>,
    body: Bytes,
) -> Response {
    let slug = resolve_effective_slug(&state, &raw_slug);
    if !app_db_authorized(&headers, &state, &slug, q.key.as_deref(), true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_DOC_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "value_too_large" }),
        );
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let val = parsed.get("value").cloned().unwrap_or(parsed);
    let clean_key = clean_ident(&key, "default");
    let mut db = load_db(&state, &slug);
    if !db.kv.contains_key(&clean_key) && db.kv.len() >= MAX_KV_KEYS {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "too_many_kv_keys" }),
        );
    }
    db.kv.insert(clean_key.clone(), val.clone());
    if let Err(e) = save_db(&state, &slug, &mut db) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "db_save_failed", "message": e }),
        );
    }
    emit_change(&slug, "kv", &clean_key);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "key": clean_key, "value": val }),
    )
}
