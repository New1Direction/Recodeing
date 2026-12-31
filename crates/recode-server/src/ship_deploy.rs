//! 1-Click Public Internet Deploy (`/api/ship/providers`, `/api/ship/deploy-public`) +
//! Portable `RecodeDB` Static Bundle Injection (`inject_portable_sdk_into_bundle`).
//!
//! Turns any App Studio project (`index.html` + `/recode-app-sdk.js`) into a self-contained static
//! bundle (with `localStorage` + `BroadcastChannel` `RecodeDB` fallback) and deploys it in one
//! click to GitHub Pages (`gh`), Cloudflare Pages (`wrangler`), or Vercel (`vercel`).

use super::ship_consent::{self, KeysInFiles, OpenKey, SDK_FILE};
use crate::chat_visuals_assets::app_db_api::{
    self, CLOUDFLARE_WORKER_KV_JS, CloudDbConfig, SUPABASE_SCHEMA_SQL,
};
use crate::worktree_api::push;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_tape::outgoing::{OutgoingError, check_texts};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

const MAX_DEPLOY_BODY_BYTES: usize = 32 * 1024;
/// How long the push of a page may take. It has pictures in it, and the connection can be slow.
const PUSH_LIMIT: Duration = Duration::from_secs(5 * 60);

#[path = "ship_bundle_json.rs"]
mod ship_bundle_json;

#[derive(Debug, Deserialize)]
pub(crate) struct PublicDeployReq {
    pub provider: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub repo_name: Option<String>,
    #[serde(default)]
    pub include_db_seed: Option<bool>,
    #[serde(default)]
    pub cloud_db: Option<CloudDbConfig>,
    #[serde(default)]
    pub allow_secret_override: Option<bool>,
    /// The `confirm` of a refusal, to agree that everyone can read those keys.
    #[serde(default)]
    pub confirm_public_keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ProvisionCloudDbReq {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    dry_run: Option<bool>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/ship/providers", get(get_deploy_providers))
        .route(
            "/api/ship/export-bundle",
            get(ship_bundle_json::export_web_bundle),
        )
        .route("/api/ship/deploy-public", post(deploy_public_app))
        .route("/api/ship/provision-cloud-db", post(provision_cloud_db))
}

pub(crate) fn inject_portable_sdk_into_bundle(
    files_dir: &Path,
    slug: &str,
    seed: Option<Value>,
    static_only: bool,
    cloud_db: Option<&CloudDbConfig>,
) -> Result<(), String> {
    let sdk = app_db_api::build_portable_sdk_bundle(slug, seed, static_only, cloud_db);
    fs::write(files_dir.join(SDK_FILE), sdk).map_err(|e| e.to_string())?;
    fs::write(files_dir.join(".nojekyll"), b"").map_err(|e| e.to_string())?;

    if let Ok(entries) = fs::read_dir(files_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_html = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm"));
            if !is_html || !path.is_file() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let mut patched = raw
                .replace("src=\"/recode-app-sdk.js\"", "src=\"./recode-app-sdk.js\"")
                .replace("src='/recode-app-sdk.js'", "src='./recode-app-sdk.js'");
            if !patched.contains("recode-app-sdk.js") {
                let tag = "<script src=\"./recode-app-sdk.js\"></script>";
                if let Some(pos) = patched.find("<head>") {
                    patched.insert_str(pos + "<head>".len(), tag);
                } else {
                    patched.insert_str(0, tag);
                }
            }
            fs::write(&path, patched).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// A new folder for what is sent, and what it is in, which removes it when it is dropped. The programs that send it also run
/// what it names, so no command can change it there. Vercel calls a new project as its folder: `name`, and what makes it new.
fn folder_to_send(state: &Shared, name: &str) -> std::io::Result<(TempDir, PathBuf)> {
    let work = state.work_folder("recode-deploy-")?;
    let folder = work.path().join(format!("{name}-{}", super::random_hex(6)));
    fs::create_dir(&folder)?;
    Ok((work, folder))
}

async fn probe_cmd(bin: &str, args: &[&str]) -> bool {
    matches!(
        run_cmd_bounded(bin, args, Path::new("."), 3).await,
        Ok((true, _))
    )
}

async fn get_deploy_providers(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (gh_ok, wrangler_ok, vercel_ok) = tokio::join!(
        probe_cmd("gh", &["auth", "status"]),
        probe_cmd("wrangler", &["--version"]),
        probe_cmd("vercel", &["--version"]),
    );
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "providers": [
                {
                    "id": "github_pages",
                    "label": "GitHub Pages (via `gh` CLI · Zero new accounts)",
                    "ready": gh_ok,
                    "hint": if gh_ok {
                        "Authenticated via `gh` — publishes static bundle + portable RecodeDB to `gh-pages`."
                    } else {
                        "Run `gh auth login` in terminal to enable 1-click GitHub Pages deploys."
                    }
                },
                {
                    "id": "cloudflare_pages",
                    "label": "Cloudflare Pages (`wrangler pages deploy`)",
                    "ready": wrangler_ok,
                    "hint": if wrangler_ok {
                        "`wrangler` detected — deploys static bundle to `*.pages.dev`."
                    } else {
                        "Install with `npm i -g wrangler && wrangler login`."
                    }
                },
                {
                    "id": "vercel",
                    "label": "Vercel Production (`vercel deploy --prod`)",
                    "ready": vercel_ok,
                    "hint": if vercel_ok {
                        "`vercel` CLI detected — deploys static bundle to `*.vercel.app`."
                    } else {
                        "Install with `npm i -g vercel && vercel login`."
                    }
                }
            ]
        }),
    )
}

fn extract_https_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.'
            )
        });
        if trimmed.starts_with("https://") && trimmed.len() > 12 {
            return Some(trimmed.to_owned());
        }
    }
    None
}

async fn run_cmd_bounded(
    bin: &str,
    args: &[&str],
    cwd: &Path,
    timeout_secs: u64,
) -> Result<(bool, String), String> {
    super::ship_run::run_bounded(bin, args, cwd, Duration::from_secs(timeout_secs)).await
}

/// Run Git in a folder that is about to be sent. What it refuses is an error: the rest would be sent.
async fn stage_with_git(stage_dir: &Path, args: &[&str]) -> Result<(), String> {
    let (is_ok, log) = run_cmd_bounded("git", args, stage_dir, 15).await?;
    if !is_ok {
        let command = args.first().copied().unwrap_or_default();
        return Err(format!(
            "Nothing was published: `git {command}` failed: {log}"
        ));
    }
    Ok(())
}

/// What is in `public` may be in the page. Anything else that looks like a credential may not.
async fn deploy_via_github_pages(
    stage_dir: &Path,
    repo_slug: &str,
    title: &str,
    public: &[(String, String)],
) -> Result<(String, String), String> {
    let (ok_user, login_out) =
        run_cmd_bounded("gh", &["api", "user", "--jq", ".login"], stage_dir, 15).await?;
    let owner = login_out.lines().next().unwrap_or("").trim().to_owned();
    if !ok_user || owner.is_empty() {
        return Err("GitHub CLI is not signed in (`gh auth login`).".into());
    }
    let full_repo = format!("{owner}/{repo_slug}");
    stage_with_git(stage_dir, &["init"]).await?;
    let branch = ["symbolic-ref", "HEAD", "refs/heads/gh-pages"];
    stage_with_git(stage_dir, &branch).await?;
    stage_with_git(stage_dir, &["add", "-A"]).await?;
    let (committed, commit_log) = run_cmd_bounded(
        "git",
        &[
            "-c",
            "user.name=Recodeing",
            "-c",
            "user.email=recode@local",
            "commit",
            "-m",
            "Deploy live app from Recodeing Studio",
        ],
        stage_dir,
        15,
    )
    .await?;
    if !committed {
        return Err(format!("Staging git commit failed: {commit_log}"));
    }

    let remote_url = format!("https://github.com/{full_repo}.git");
    // GitHub shows the title above the repository's files.
    let texts = check_texts(&[("the title of the app", title)]);
    let checked = match texts {
        Ok(()) => push::check_new(stage_dir, "refs/heads/gh-pages", &remote_url, public).await,
        Err(refused) => Err(refused),
    };
    let checked = checked.map_err(|refused| {
        let advice = match refused {
            OutgoingError::Credential { .. } => "Take it out of the app's files and publish again",
            OutgoingError::Unsent { .. } => "Take it out and publish again",
            _ => "Look at the app's files and publish again",
        };
        format!(
            "Nothing was published, because {}. {advice}.",
            refused.reason()
        )
    })?;
    // Not before: a refusal would leave an empty repository behind.
    let (exists, _) = run_cmd_bounded("gh", &["repo", "view", &full_repo], stage_dir, 15).await?;
    if !exists {
        let (created, create_log) = run_cmd_bounded(
            "gh",
            &[
                "repo",
                "create",
                &full_repo,
                "--public",
                "--description",
                title,
            ],
            stage_dir,
            25,
        )
        .await?;
        if !created {
            return Err(format!("Could not create `{full_repo}`: {create_log}"));
        }
    }
    let pushed = tokio::task::spawn_blocking(move || checked.send_within(PUSH_LIMIT)).await;
    let pushed = pushed.map_err(|e| format!("The push of `gh-pages` stopped: {e}"))?;
    pushed.map_err(|e| format!("The push of `gh-pages` did not go well: {e}"))?;

    let pages_endpoint = format!("repos/{full_repo}/pages");
    let (is_on, pages_log) = run_cmd_bounded(
        "gh",
        &[
            "api",
            "-X",
            "POST",
            &pages_endpoint,
            "-f",
            "source[branch]=gh-pages",
            "-f",
            "source[path]=/",
        ],
        stage_dir,
        15,
    )
    .await?;

    // GitHub answers so when an earlier time turned it on.
    if !is_on && !pages_log.contains("409") {
        return Err(format!(
            "The files are in `{full_repo}@gh-pages`, but GitHub Pages could not be turned on, so there may be no page: {pages_log}"
        ));
    }

    let public_url = format!("https://{owner}.github.io/{repo_slug}/");
    let summary =
        format!("Pushed static bundle + portable RecodeDB to `{full_repo}@gh-pages`.\n{pages_log}");
    Ok((public_url, summary.trim().to_owned()))
}

/// The keys that a page may have, each with the one file that may have it.
fn public_texts(
    project: &Path,
    web_root: &Path,
    keys: &KeysInFiles,
    database: Option<&CloudDbConfig>,
) -> Vec<(String, String)> {
    let mut texts = Vec::new();
    for (key, files) in keys {
        for file in files {
            let file = project.join(file);
            let file = file.strip_prefix(web_root).unwrap_or(&file);
            texts.push((file.to_string_lossy().into_owned(), key.clone()));
        }
    }
    let token = database.and_then(|database| database.token.as_ref());
    texts.extend(token.map(|key| (SDK_FILE.to_owned(), format!("\"token\":{}", json!(key)))));
    texts
}

async fn deploy_public_app(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_DEPLOY_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<PublicDeployReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };

    let provider = req.provider.trim().to_ascii_lowercase();
    if !matches!(
        provider.as_str(),
        "github_pages" | "cloudflare_pages" | "vercel"
    ) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({
                "error": "unsupported_provider",
                "message": "Supported providers: github_pages, cloudflare_pages, vercel",
            }),
        );
    }

    if let Some(refused) = super::refuse_home(&state) {
        return refused;
    }
    let project = state.current_project();
    let rep = super::ship_preflight::compute_preflight(&project).await;
    let is_overridden = req.allow_secret_override.unwrap_or(false);
    if !is_overridden && let Some(refused) = super::flagged(&state, &rep) {
        return refused;
    }

    let Some(web_root) = super::ship_preflight::detect_web_root(&project) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({
                "error": "not_web_app",
                "message": "No index.html found in workspace root, public/, dist/, or build/.",
            }),
        );
    };

    let slug = super::ship_preflight::slugify(req.slug.as_deref().unwrap_or(&rep.suggested_slug));
    let repo_slug = super::ship_preflight::slugify(req.repo_name.as_deref().unwrap_or(&slug));
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&rep.project_name)
        .to_owned();

    let database = match req.cloud_db.as_ref().map(CloudDbConfig::validate) {
        Some(Err(message)) => {
            let answer = json!({ "error": "invalid_cloud_db", "message": message });
            return json_response(&state, StatusCode::BAD_REQUEST, answer);
        }
        Some(Ok(database)) => Some(database),
        None => None,
    };
    let is_on_github = provider == "github_pages";
    let mut keys = Vec::new();
    if is_on_github || !is_overridden {
        keys.extend(OpenKey::in_files(&rep.public_keys));
    }
    if is_on_github {
        keys.extend(database.as_ref().and_then(OpenKey::of_database));
    }
    let agreed = &req.confirm_public_keys;
    if let Some(refused) = ship_consent::refusal(&state, &project, &keys, agreed) {
        return refused;
    }
    let public = public_texts(&project, &web_root, &rep.public_keys, database.as_ref());

    // Read first: an app whose data cannot be read is not put online without it.
    let seed = if req.include_db_seed.unwrap_or(true) {
        match app_db_api::workspace_seed(&state) {
            Ok(seed) => Some(seed),
            Err(refusal) => return refusal.answer(&state),
        }
    } else {
        None
    };

    let made = folder_to_send(&state, &format!("recode-public-deploy-{slug}"));
    let (_work, stage_parent) = match made {
        Ok(made) => made,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "stage_dir_failed", "message": e.to_string() }),
            );
        }
    };

    let (copied, left_out) = match super::copy_static_release(&web_root, &stage_parent) {
        Ok(n) => n,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "stage_copy_failed", "message": e }),
            );
        }
    };

    if let Err(e) =
        inject_portable_sdk_into_bundle(&stage_parent, &slug, seed, true, database.as_ref())
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "sdk_bundle_failed", "message": e }),
        );
    }

    let outcome = match provider.as_str() {
        "github_pages" => deploy_via_github_pages(&stage_parent, &repo_slug, &title, &public).await,
        "cloudflare_pages" => {
            match run_cmd_bounded(
                "wrangler",
                &[
                    "pages",
                    "deploy",
                    ".",
                    "--project-name",
                    &slug,
                    "--commit-dirty=true",
                ],
                &stage_parent,
                90,
            )
            .await
            {
                Ok((true, logs)) => {
                    let url = extract_https_url(&logs)
                        .unwrap_or_else(|| format!("https://{slug}.pages.dev"));
                    Ok((url, logs))
                }
                Ok((false, logs)) => Err(format!("`wrangler pages deploy` failed: {logs}")),
                Err(e) => Err(e),
            }
        }
        "vercel" => match run_cmd_bounded(
            "vercel",
            &["deploy", ".", "--prod", "--yes"],
            &stage_parent,
            90,
        )
        .await
        {
            Ok((true, logs)) => {
                let url = extract_https_url(&logs)
                    .unwrap_or_else(|| format!("https://{slug}.vercel.app"));
                Ok((url, logs))
            }
            Ok((false, logs)) => Err(format!("`vercel deploy --prod` failed: {logs}")),
            Err(e) => Err(e),
        },
        _ => Err("unsupported provider".into()),
    };

    match outcome {
        Ok((public_url, logs)) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "provider": provider,
                "slug": slug,
                "files_copied": copied + 1,
                "left_out": left_out,
                "portable_recode_db": true,
                "cloud_db_active": database.is_some(),
                "public_url": public_url,
                "logs": logs,
            }),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::BAD_GATEWAY,
            json!({
                "error": "public_deploy_failed",
                "provider": provider,
                "message": msg,
            }),
        ),
    }
}

fn render_wrangler_toml(worker_name: &str, kv_id: &str) -> String {
    format!(
        "name = \"{worker_name}\"\n\
main = \"worker.js\"\n\
compatibility_date = \"2026-01-01\"\n\n\
[[kv_namespaces]]\n\
binding = \"RECODE_KV\"\n\
id = \"{kv_id}\"\n"
    )
}

fn parse_wrangler_kv_id(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.find("id") {
            for part in trimmed[idx..].split(['"', '\'', ' ', '=', ',', ':']) {
                if part.len() == 32 && part.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Some(part.to_owned());
                }
            }
        }
    }
    None
}

async fn provision_cloud_db(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_DEPLOY_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<ProvisionCloudDbReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let project = state.current_project();
    let default_slug = super::slugify(
        project
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("app"),
    );
    let slug = super::slugify(req.slug.as_deref().unwrap_or(&default_slug));
    let worker_name = format!("recode-db-{slug}");

    if req.dry_run.unwrap_or(false) {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "dry_run": true,
                "worker_name": worker_name,
                "worker_js": CLOUDFLARE_WORKER_KV_JS,
                "wrangler_toml": render_wrangler_toml(&worker_name, "<YOUR_KV_NAMESPACE_ID>"),
                "supabase_sql": SUPABASE_SCHEMA_SQL,
            }),
        );
    }

    let not_written = |e: std::io::Error| {
        json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "temp_dir_failed", "message": e.to_string() }),
        )
    };
    let made = folder_to_send(&state, &format!("recode-worker-kv-{slug}"));
    let (_work, work_dir) = match made {
        Ok(made) => made,
        Err(e) => return not_written(e),
    };
    // What cannot be written would be deployed as it was before, or without its database.
    let write_settings = |kv_id: &str| {
        let settings = render_wrangler_toml(&worker_name, kv_id);
        fs::write(work_dir.join("wrangler.toml"), settings)
    };
    let written = fs::write(work_dir.join("worker.js"), CLOUDFLARE_WORKER_KV_JS)
        .and_then(|()| write_settings("00000000000000000000000000000000"));
    if let Err(e) = written {
        return not_written(e);
    }

    let kv_res = run_cmd_bounded(
        "wrangler",
        &["kv", "namespace", "create", "RECODE_KV"],
        &work_dir,
        45,
    )
    .await;
    let kv_id = match kv_res {
        Ok((true, ref out)) => parse_wrangler_kv_id(out),
        _ => None,
    };
    let Some(kv_id) = kv_id else {
        let detail = kv_res.map(|(_, l)| l).unwrap_or_else(|e| e);
        return json_response(
            &state,
            StatusCode::BAD_GATEWAY,
            json!({
                "error": "wrangler_kv_failed",
                "message": format!("Could not create Cloudflare KV namespace via `wrangler` (run `wrangler login` first): {detail}"),
            }),
        );
    };
    if let Err(e) = write_settings(&kv_id) {
        return not_written(e);
    }
    let deploy_res = run_cmd_bounded("wrangler", &["deploy"], &work_dir, 90).await;

    match deploy_res {
        Ok((true, logs)) => {
            let url = extract_https_url(&logs)
                .unwrap_or_else(|| format!("https://{worker_name}.workers.dev"));
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": true,
                    "worker_name": worker_name,
                    "kv_namespace_id": kv_id,
                    "cloud_db": { "kind": "recode_rest", "url": url },
                    "logs": logs,
                }),
            )
        }
        Ok((false, logs)) => json_response(
            &state,
            StatusCode::BAD_GATEWAY,
            json!({ "error": "wrangler_deploy_failed", "message": logs }),
        ),
        Err(e) => json_response(
            &state,
            StatusCode::BAD_GATEWAY,
            json!({ "error": "wrangler_deploy_failed", "message": e }),
        ),
    }
}
