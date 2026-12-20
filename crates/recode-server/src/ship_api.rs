//! Zero-Ops Last Mile `🚀 1-Click Ship & Publish` API (`/api/ship/preflight`,
//! `/api/ship/publish-app`, `/api/ship/git-pr`, `/api/ship/published/{slug}/bundle.tar.gz`,
//! `/published/{slug}/{*path}`).
//!
//! Bridges both consumer web apps (1-click capability-shared live `/published/{slug}/` hosting +
//! downloadable `.tar.gz` release bundle) and developer Git workflows (pre-flight secret scan +
//! 5-chapter File-Tour PR body draft + explicit user-triggered commit & `gh pr create`).

use crate::{Shared, api_authenticated, host_matches, json_response, secret_eq, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_PUBLISHED_ASSET_BYTES: u64 = 12 * 1024 * 1024;

#[path = "ship_preflight.rs"]
mod ship_preflight;
use ship_preflight::{compute_preflight, detect_web_root, run_git, slugify};

#[path = "ship_deploy.rs"]
mod ship_deploy;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PublishedAppRecord {
    slug: String,
    title: String,
    source_project: String,
    share_key: String,
    files_copied: usize,
    published_unix: u64,
}

#[derive(Debug, Deserialize, Default)]
struct ShareKeyQuery {
    #[serde(default)]
    key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PublishAppReq {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    cloud_db: Option<crate::chat_visuals_assets::app_db_api::CloudDbConfig>,
    #[serde(default)]
    allow_secret_override: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ShipGitPrReq {
    #[serde(default)]
    branch: Option<String>,
    commit_message: String,
    #[serde(default)]
    pr_title: Option<String>,
    #[serde(default)]
    pr_body: Option<String>,
    #[serde(default)]
    create_pr: bool,
    #[serde(default)]
    push_remote: bool,
    #[serde(default)]
    allow_secret_override: Option<bool>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/ship/preflight", get(get_preflight))
        .route("/api/ship/publish-app", post(publish_app))
        .route("/api/ship/git-pr", post(ship_git_pr))
        .route(
            "/api/ship/published/{slug}/bundle.tar.gz",
            get(download_published_bundle),
        )
        .route("/published/{slug}", get(serve_published_root))
        .route("/published/{slug}/", get(serve_published_root))
        .route("/published/{slug}/{*path}", get(serve_published_path))
        .merge(ship_deploy::routes())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return hex::encode(buf);
    }
    format!("{:016x}", now_unix())
}

fn published_base_dir(state: &Shared) -> Option<PathBuf> {
    Some(state.resolve_dirs()?.data.join("published-apps"))
}

fn load_published_index(state: &Shared) -> Vec<PublishedAppRecord> {
    let Some(base) = published_base_dir(state) else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(base.join("index.json")) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<PublishedAppRecord>>(&bytes).unwrap_or_default()
}

fn save_published_index(state: &Shared, items: &[PublishedAppRecord]) {
    let Some(base) = published_base_dir(state) else {
        return;
    };
    if fs::create_dir_all(&base).is_err() {
        return;
    }
    if let Ok(payload) = serde_json::to_vec_pretty(items) {
        let idx = base.join("index.json");
        let tmp = base.join("index.json.tmp");
        if fs::write(&tmp, payload).is_ok() {
            let _ = fs::rename(&tmp, idx);
        }
    }
}

async fn get_preflight(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let rep = compute_preflight(&project).await;
    let published = load_published_index(&state);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "project_name": rep.project_name,
            "suggested_slug": rep.suggested_slug,
            "is_web_app": rep.is_web_app,
            "is_git_repo": rep.is_git_repo,
            "branch": rep.branch,
            "has_remote": rep.has_remote,
            "gh_available": rep.gh_available,
            "changed_files": rep.changed_files,
            "insertions": rep.insertions,
            "deletions": rep.deletions,
            "secret_scan_clean": rep.secret_scan_clean,
            "secret_findings": rep.secret_findings,
            "suggested_commit_message": rep.suggested_commit_message,
            "suggested_pr_title": rep.suggested_pr_title,
            "suggested_pr_body": rep.suggested_pr_body,
            "published_apps": published,
        }),
    )
}

fn copy_static_release(src_root: &Path, cur: &Path, dst_root: &Path) -> Result<usize, String> {
    let mut count = 0usize;
    let entries = fs::read_dir(cur).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".env")
            || matches!(
                name.as_str(),
                ".git" | ".recode" | ".ssh" | "node_modules" | "target"
            )
        {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(src_root) else {
            continue;
        };
        let dst = dst_root.join(rel);
        if meta.is_dir() {
            fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            count = count.saturating_add(copy_static_release(src_root, &path, dst_root)?);
        } else if meta.is_file() && meta.len() <= MAX_PUBLISHED_ASSET_BYTES {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::copy(&path, &dst).map_err(|e| e.to_string())?;
            count = count.saturating_add(1);
        }
    }
    Ok(count)
}

async fn publish_app(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<PublishAppReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };

    let project = state.current_project();
    let rep = compute_preflight(&project).await;
    if !rep.secret_scan_clean && !req.allow_secret_override.unwrap_or(false) {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "secrets_detected",
                "message": "Pre-flight secret scan flagged potential credentials. Clean them before publishing.",
                "findings": rep.secret_findings,
            }),
        );
    }

    let Some(web_root) = detect_web_root(&project) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({
                "error": "not_web_app",
                "message": "No index.html found in workspace root, public/, dist/, or build/.",
            }),
        );
    };

    let Some(pub_base) = published_base_dir(&state) else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let slug = slugify(req.slug.as_deref().unwrap_or(&rep.suggested_slug));
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&rep.project_name)
        .to_owned();

    let app_files_dir = pub_base.join(&slug).join("files");
    let _ = fs::remove_dir_all(&app_files_dir);
    if let Err(e) = fs::create_dir_all(&app_files_dir) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "io_error", "message": e.to_string() }),
        );
    }
    let copied = match copy_static_release(&web_root, &web_root, &app_files_dir) {
        Ok(n) => n,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "publish_copy_failed", "message": e }),
            );
        }
    };
    let validated_cloud = match req.cloud_db.as_ref() {
        Some(cfg) => match cfg.validate() {
            Ok(valid) => Some(valid),
            Err(msg) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "invalid_cloud_db", "message": msg }),
                );
            }
        },
        None => None,
    };
    let _ = ship_deploy::inject_portable_sdk_into_bundle(
        &state,
        &app_files_dir,
        &slug,
        true,
        validated_cloud.is_some(),
        validated_cloud.as_ref(),
    );

    let mut all = load_published_index(&state);
    let share_key = all
        .iter()
        .find(|r| r.slug == slug)
        .map(|r| r.share_key.clone())
        .unwrap_or_else(|| random_hex(16));
    all.retain(|r| r.slug != slug);
    let record = PublishedAppRecord {
        slug: slug.clone(),
        title: title.clone(),
        source_project: project.to_string_lossy().into_owned(),
        share_key: share_key.clone(),
        files_copied: copied,
        published_unix: now_unix(),
    };
    all.insert(0, record.clone());
    save_published_index(&state, &all);

    let live_path = format!("/published/{slug}/?key={share_key}");
    let share_url = format!("{}{}", state.origin.trim_end_matches('/'), live_path);
    let bundle_url = format!("/api/ship/published/{slug}/bundle.tar.gz");

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "slug": slug,
            "title": title,
            "files_copied": copied,
            "live_path": live_path,
            "share_url": share_url,
            "bundle_url": bundle_url,
        }),
    )
}

async fn download_published_bundle(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let clean_slug = slugify(&slug);
    let Some(base) = published_base_dir(&state) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let files_dir = base.join(&clean_slug).join("files");
    if !files_dir.is_dir() {
        return status_response(&state, StatusCode::NOT_FOUND);
    }
    let out = Command::new("tar")
        .args(["-czf", "-", "-C"])
        .arg(&files_dir)
        .arg(".")
        .stdin(Stdio::null())
        .output()
        .await;
    let Ok(tar_out) = out else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    if !tar_out.status.success() {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    }
    let disp = format!("attachment; filename=\"{clean_slug}-release.tar.gz\"");
    let mut resp = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/gzip")],
        tar_out.stdout,
    )
        .into_response();
    if let Ok(hv) = HeaderValue::from_str(&disp) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, hv);
    }
    resp
}

fn cookie_share_key(headers: &HeaderMap, slug: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    let prefix = format!("recode_pub_{slug}=");
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix(&prefix)
            && !val.is_empty()
        {
            return Some(val.to_owned());
        }
    }
    None
}

async fn serve_published_root(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
    Query(query): Query<ShareKeyQuery>,
) -> Response {
    serve_published_asset(&state, &headers, &slug, "index.html", query.key.as_deref())
}

async fn serve_published_path(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((slug, path)): AxumPath<(String, String)>,
    Query(query): Query<ShareKeyQuery>,
) -> Response {
    let target = if path.trim().is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path
    };
    serve_published_asset(&state, &headers, &slug, &target, query.key.as_deref())
}

fn serve_published_asset(
    state: &Shared,
    headers: &HeaderMap,
    raw_slug: &str,
    raw_rel: &str,
    query_key: Option<&str>,
) -> Response {
    if !host_matches(headers, state) {
        return status_response(state, StatusCode::FORBIDDEN);
    }
    let slug = slugify(raw_slug);
    let all = load_published_index(state);
    let Some(rec) = all.iter().find(|r| r.slug == slug) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };

    let authed_admin = api_authenticated(headers, state, false);
    let authed_query = query_key.is_some_and(|k| secret_eq(k, &rec.share_key));
    let authed_cookie = cookie_share_key(headers, &slug)
        .as_deref()
        .is_some_and(|k| secret_eq(k, &rec.share_key));
    if !authed_admin && !authed_query && !authed_cookie {
        return status_response(state, StatusCode::FORBIDDEN);
    }

    let rel = Path::new(raw_rel.trim_start_matches('/'));
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return status_response(state, StatusCode::BAD_REQUEST);
        }
    }
    let Some(base) = published_base_dir(state) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    let file_path = base.join(&slug).join("files").join(rel);
    let Ok(meta) = fs::symlink_metadata(&file_path) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PUBLISHED_ASSET_BYTES {
        return status_response(state, StatusCode::NOT_FOUND);
    }
    let Ok(bytes) = fs::read(&file_path) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };

    let ext = file_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    };

    let body = if matches!(ext.as_str(), "html" | "htm") {
        let base_tag = format!(
            "<base href=\"/published/{slug}/\" /><script src=\"/recode-app-sdk.js\"></script>"
        );
        let mut html = String::from_utf8_lossy(&bytes).into_owned();
        if !html.to_ascii_lowercase().contains("<base ") {
            if let Some(pos) = html.find("<head>") {
                html.insert_str(pos + "<head>".len(), &base_tag);
            } else {
                html.insert_str(0, &base_tag);
            }
        }
        html.into_bytes()
    } else {
        bytes
    };

    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response();

    if authed_query {
        let cookie = format!(
            "recode_pub_{slug}={}; Path=/published/{slug}; HttpOnly; SameSite=Lax",
            rec.share_key
        );
        if let Ok(hv) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, hv);
        }
    }
    resp
}

async fn ship_git_pr(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<ShipGitPrReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let commit_msg = req.commit_message.trim();
    if commit_msg.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "empty_commit_message" }),
        );
    }

    let project = state.current_project();
    let rep = compute_preflight(&project).await;
    if !rep.secret_scan_clean && !req.allow_secret_override.unwrap_or(false) {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "secrets_detected",
                "message": "Pre-flight secret scan detected credential patterns in changed files.",
                "findings": rep.secret_findings,
            }),
        );
    }

    if !project.join(".git").exists() {
        if let Err(e) = run_git(&project, &["init"]).await {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "git_init_failed", "message": e }),
            );
        }
        let _ = run_git(&project, &["config", "user.email", "recode@local"]).await;
        let _ = run_git(&project, &["config", "user.name", "Recodeing"]).await;
    }

    if let Some(ref target_branch) = req.branch {
        let b = target_branch.trim();
        if !b.is_empty() && b != rep.branch {
            let _ = run_git(&project, &["checkout", "-B", b]).await;
        }
    }

    let _ = run_git(&project, &["add", "-A"]).await;
    let status_now = run_git(&project, &["status", "--porcelain"])
        .await
        .unwrap_or_default();
    let mut committed = false;
    if !status_now.trim().is_empty() {
        let has_email = run_git(&project, &["config", "user.email"])
            .await
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let has_name = run_git(&project, &["config", "user.name"])
            .await
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let commit_res = if has_email && has_name {
            run_git(&project, &["commit", "-m", commit_msg]).await
        } else {
            run_git(
                &project,
                &[
                    "-c",
                    "user.name=Recodeing",
                    "-c",
                    "user.email=recode@local",
                    "commit",
                    "-m",
                    commit_msg,
                ],
            )
            .await
        };
        if let Err(e) = commit_res {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "commit_failed", "message": e }),
            );
        }
        committed = true;
    }

    let commit_sha = run_git(&project, &["rev-parse", "--short", "HEAD"])
        .await
        .unwrap_or_default();
    let active_branch = run_git(&project, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .unwrap_or_else(|_| rep.branch.clone());

    let pr_title = req
        .pr_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(commit_msg);
    let pr_body = req
        .pr_body
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| rep.suggested_pr_body.clone());

    let mut pushed = false;
    let mut pr_url: Option<String> = None;
    let mut note = String::new();

    if req.push_remote || req.create_pr {
        match run_git(&project, &["push", "-u", "origin", "HEAD"]).await {
            Ok(_) => pushed = true,
            Err(e) => note = format!("Committed locally ({commit_sha}); push skipped/failed: {e}"),
        }
    }

    if req.create_pr && pushed {
        let gh_out = Command::new("gh")
            .args(["pr", "create", "--title", pr_title, "--body", &pr_body])
            .current_dir(&project)
            .stdin(Stdio::null())
            .output()
            .await;
        match gh_out {
            Ok(o) if o.status.success() => {
                pr_url = Some(String::from_utf8_lossy(&o.stdout).trim().to_owned());
            }
            Ok(o) => {
                note = format!(
                    "Pushed branch `{active_branch}`, `gh pr create` returned: {}",
                    redact_string(String::from_utf8_lossy(&o.stderr).trim()).0
                );
            }
            Err(e) => {
                note = format!("Pushed branch `{active_branch}` (`gh` unavailable: {e})");
            }
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "committed": committed,
            "commit_sha": commit_sha,
            "branch": active_branch,
            "pushed": pushed,
            "pr_url": pr_url,
            "pr_markdown": pr_body,
            "note": note,
        }),
    )
}
