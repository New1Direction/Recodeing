//! Zero-Ops Last Mile `🚀 1-Click Ship & Publish` API (`/api/ship/preflight`,
//! `/api/ship/publish-app`, `/api/ship/git-pr`, `/api/ship/published/{slug}/bundle.tar.gz`,
//! `/published/{slug}/{*path}`).
//!
//! Bridges both consumer web apps (1-click capability-shared live `/published/{slug}/` hosting +
//! downloadable `.tar.gz` release bundle) and developer Git workflows (pre-flight secret scan +
//! 5-chapter File-Tour PR body draft + explicit user-triggered commit & `gh pr create`).
//!
//! The index of published apps holds their share keys. When it is damaged it is left as it is, and
//! nothing is published or served until it is put right.

use crate::chat_visuals_assets::app_db_api::{is_another_project, marked_slug};
use crate::home_reach::refuse_to_share;
use crate::state_reply::{Refusal, error_view};
use crate::worktree_api::push;
use crate::{Shared, api_authenticated, host_matches, json_response, secret_eq, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use recode_ext::state_file::{StateFile, StateFileError, Store};
use recode_tape::outgoing::check_texts;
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

#[path = "ship_commit.rs"]
pub(crate) mod ship_commit;
#[path = "ship_consent.rs"]
mod ship_consent;
#[path = "ship_preflight.rs"]
mod ship_preflight;
#[path = "ship_release.rs"]
mod ship_release;
#[path = "ship_run.rs"]
pub(crate) mod ship_run;
use ship_consent::OpenKey;
pub(crate) use ship_consent::store as answers_store;
use ship_preflight::{PreflightReport, compute_preflight, detect_web_root, slugify};
use ship_release::MAX_PUBLISHED_ASSET_BYTES;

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
    /// The `confirm` of a refusal, to agree that everyone can read those keys.
    #[serde(default)]
    confirm_public_keys: Vec<String>,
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

fn load_published_index(state: &Shared) -> Result<Vec<PublishedAppRecord>, StateFileError> {
    published_base_dir(state).map_or(Ok(Vec::new()), |base| published_index(&base).read())
}

fn published_index(base: &Path) -> StateFile {
    StateFile::private(base.join("index.json"))
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    let index = published_index(&published_base_dir(state)?);
    let what = "the list of published apps and the keys in their links";
    Some(Store::of::<Vec<PublishedAppRecord>>(what, index))
}

/// Puts the app first in the index. An app that was published before keeps its share key.
fn save_published(
    base: &Path,
    mut record: PublishedAppRecord,
) -> Result<PublishedAppRecord, StateFileError> {
    published_index(base).update(|all: &mut Vec<PublishedAppRecord>| {
        if let Some(known) = all.iter().find(|known| known.slug == record.slug) {
            record.share_key.clone_from(&known.share_key);
        }
        all.retain(|known| known.slug != record.slug);
        all.insert(0, record.clone());
        Ok(record)
    })
}

/// Whether the address `slug` shows the app of a project other than `project`.
fn is_taken(published: &[PublishedAppRecord], slug: &str, project: &Path) -> bool {
    published
        .iter()
        .any(|app| app.slug == slug && is_another_project(Path::new(&app.source_project), project))
}

/// The address for `project` when the person chose none.
fn own_slug(published: &[PublishedAppRecord], suggested: &str, project: &Path) -> String {
    if is_taken(published, suggested, project) {
        marked_slug(project)
    } else {
        suggested.to_owned()
    }
}

/// A home folder has far more in it than an app, and a look through it takes long.
fn refuse_home(state: &Shared) -> Option<Response> {
    let why =
        "Ship works on one project. Your home folder holds too much for it: open a folder in it.";
    refuse_to_share(state, why)
}

async fn get_preflight(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Some(refused) = refuse_home(&state) {
        return refused;
    }
    let project = state.current_project();
    let rep = compute_preflight(&project).await;
    let published = load_published_index(&state);
    let known = published.as_deref().unwrap_or_default();
    let mut answer = json!({
        "project_name": rep.project_name,
        "suggested_slug": own_slug(known, &rep.suggested_slug, &project),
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
        "published_apps": published.as_ref().ok(),
    });
    // The rest is about the project, and shipping with git does not need the index.
    if let Err(error) = published {
        answer["published_apps_error"] = error_view(&error);
    }
    json_response(&state, StatusCode::OK, answer)
}

/// Copy the web app at `root` to `target`. Returns how many files were copied, and what was left out.
fn copy_static_release(root: &Path, target: &Path) -> Result<(usize, Vec<String>), String> {
    let release = ship_release::web_release(root).map_err(|e| e.to_string())?;
    for file in &release.files {
        let to = target.join(file);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(root.join(file), to).map_err(|e| e.to_string())?;
    }
    Ok((release.files.len(), release.left_out_lines()))
}

/// The answer to a request to publish the web app of `project`, if something in it stands against that.
fn unpublishable(
    state: &Shared,
    project: &Path,
    rep: &PreflightReport,
    is_overridden: bool,
    agreed: &[String],
) -> Option<Response> {
    if is_overridden {
        return None;
    }
    flagged(state, rep).or_else(|| {
        let keys: Vec<_> = OpenKey::in_files(&rep.public_keys).collect();
        ship_consent::refusal(state, project, &keys, agreed)
    })
}

fn flagged(state: &Shared, rep: &PreflightReport) -> Option<Response> {
    if rep.publish_findings.is_empty() {
        return None;
    }
    let answer = json!({
        "error": "secrets_detected",
        "message": "Pre-flight secret scan flagged potential credentials. Clean them before publishing.",
        "findings": rep.publish_findings,
    });
    Some(json_response(state, StatusCode::CONFLICT, answer))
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

    if let Some(refused) = refuse_home(&state) {
        return refused;
    }
    let project = state.current_project();
    let rep = compute_preflight(&project).await;
    let is_overridden = req.allow_secret_override.unwrap_or(false);
    let agreed = &req.confirm_public_keys;
    if let Some(refused) = unpublishable(&state, &project, &rep, is_overridden, agreed) {
        return refused;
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
    // Asked before the files of the version that is live now are replaced.
    let published = match load_published_index(&state) {
        Ok(published) => published,
        Err(error) => return Refusal::from(error).answer(&state),
    };
    let slug = match req.slug.as_deref() {
        Some(chosen) => slugify(chosen),
        None => own_slug(&published, &rep.suggested_slug, &project),
    };
    if is_taken(&published, &slug, &project) {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "address_taken",
                "message": format!("`{slug}` is the address of another project's app, which would be replaced. Choose another one."),
            }),
        );
    }
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&rep.project_name)
        .to_owned();

    // Read first: the copy that is already published stays when the app's data cannot be read.
    let seed = match crate::chat_visuals_assets::app_db_api::workspace_seed(&state) {
        Ok(seed) => seed,
        Err(refusal) => return refusal.answer(&state),
    };

    let app_files_dir = pub_base.join(&slug).join("files");
    let _ = fs::remove_dir_all(&app_files_dir);
    if let Err(e) = fs::create_dir_all(&app_files_dir) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "io_error", "message": e.to_string() }),
        );
    }
    let (copied, left_out) = match copy_static_release(&web_root, &app_files_dir) {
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
    if let Err(e) = ship_deploy::inject_portable_sdk_into_bundle(
        &app_files_dir,
        &slug,
        Some(seed),
        validated_cloud.is_some(),
        validated_cloud.as_ref(),
    ) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "sdk_bundle_failed", "message": e }),
        );
    }

    let record = PublishedAppRecord {
        slug: slug.clone(),
        title: title.clone(),
        source_project: project.to_string_lossy().into_owned(),
        share_key: random_hex(16),
        files_copied: copied,
        published_unix: now_unix(),
    };
    let share_key = match save_published(&pub_base, record) {
        Ok(record) => record.share_key,
        Err(error) => return Refusal::from(error).answer(&state),
    };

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
            "left_out": left_out,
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
    let all = match load_published_index(state) {
        Ok(all) => all,
        Err(error) => return Refusal::from(error).answer_visitor(state),
    };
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

    if let Some(refused) = refuse_home(&state) {
        return refused;
    }
    let project = state.current_project();
    let work = match state.work_dir() {
        Ok(work) => work,
        Err(error) => {
            let answer = json!({ "error": "no_folder", "message": error.to_string() });
            return json_response(&state, StatusCode::INTERNAL_SERVER_ERROR, answer);
        }
    };
    let rep = compute_preflight(&project).await;
    let mut findings = rep.git_findings;
    if !rep.is_git_repo {
        findings = match ship_release::first_commit_files(&project, &work).await {
            Ok(files) => ship_release::scan(&project, files.into_iter().collect(), None).await,
            Err(error) => vec![format!("The first commit: not checked ({error})")],
        };
    }
    if !findings.is_empty() && !req.allow_secret_override.unwrap_or(false) {
        let message = format!(
            "Nothing was committed. What would be sent may have a credential in it: {}.",
            findings.join("; ")
        );
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "secrets_detected",
                "message": message,
                "findings": findings,
            }),
        );
    }

    let pr_title = req.pr_title.as_deref().map(str::trim);
    let pr_title = pr_title.filter(|s| !s.is_empty()).unwrap_or(commit_msg);
    let pr_body = req.pr_body.clone().filter(|s| !s.trim().is_empty());
    let pr_body = pr_body.unwrap_or_else(|| rep.suggested_pr_body.clone());
    // Before the commit, so that none is made whose message cannot be pushed.
    if req.push_remote || req.create_pr {
        let message = check_texts(&[("the commit message", commit_msg)]);
        let texts = |()| match req.create_pr {
            true => push::check_pull_request(pr_title, &pr_body),
            false => Ok(()),
        };
        if let Err(refused) = message.and_then(texts) {
            return push::refusal(&state, &refused);
        }
    }

    let branch = req.branch.as_deref();
    let shipped = match ship_commit::commit(&project, &work, branch, commit_msg).await {
        Ok(shipped) => shipped,
        Err(stopped) => {
            let message = redact_string(&stopped.message).0;
            let answer = json!({ "error": stopped.error, "message": message });
            return json_response(&state, stopped.status, answer);
        }
    };
    let active_branch = shipped.branch.as_deref().unwrap_or("HEAD");

    let mut pushed = false;
    let mut pr_url: Option<String> = None;
    // The name of the branch is in it.
    let done = redact_string(&shipped.said()).0;
    let mut note = format!("{done}.");

    if req.push_remote || req.create_pr {
        match push::send(&project, "HEAD").await {
            Ok(()) => {
                pushed = true;
                note = format!("{done}, and pushed.");
            }
            Err(e) => note = format!("{done}, but the push did not go well: {e}"),
        }
    }

    if req.create_pr && pushed {
        match ship_run::open_pull_request(&project, &project, pr_title, &pr_body, false).await {
            Ok(address) => pr_url = Some(address),
            Err(why) => {
                note = format!(
                    "Pushed branch `{active_branch}`. Opening the pull request did not go well: {why}"
                );
            }
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "committed": shipped.committed,
            "commit_sha": shipped.sha,
            "branch": active_branch,
            "pushed": pushed,
            "pr_url": pr_url,
            "pr_markdown": pr_body,
            "note": note + &shipped.left_out(),
        }),
    )
}
