//! 1-Click Public Internet Deploy (`/api/ship/providers`, `/api/ship/deploy-public`) +
//! Portable `RecodeDB` Static Bundle Injection (`inject_portable_sdk_into_bundle`).
//!
//! Turns any App Studio project (`index.html` + `/recode-app-sdk.js`) into a self-contained static
//! bundle (with `localStorage` + `BroadcastChannel` `RecodeDB` fallback) and deploys it in one
//! click to GitHub Pages (`gh`), Cloudflare Pages (`wrangler`), or Vercel (`vercel`).

use crate::chat_visuals_assets::app_db_api::{
    self, CLOUDFLARE_WORKER_KV_JS, CloudDbConfig, SUPABASE_SCHEMA_SQL,
};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const MAX_DEPLOY_BODY_BYTES: usize = 32 * 1024;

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
    state: &Shared,
    files_dir: &Path,
    slug: &str,
    include_seed: bool,
    static_only: bool,
    cloud_db: Option<&CloudDbConfig>,
) -> Result<(), String> {
    let sdk =
        app_db_api::export_portable_sdk_bundle_js(state, slug, include_seed, static_only, cloud_db);
    fs::write(files_dir.join("recode-app-sdk.js"), sdk).map_err(|e| e.to_string())?;
    let _ = fs::write(files_dir.join(".nojekyll"), b"");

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
            let _ = fs::write(&path, patched);
        }
    }
    Ok(())
}

async fn probe_cmd(bin: &str, args: &[&str]) -> bool {
    let fut = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    matches!(tokio::time::timeout(Duration::from_secs(3), fut).await, Ok(Ok(st)) if st.success())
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
    let fut = Command::new(bin)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output();
    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), fut)
        .await
        .map_err(|_| format!("`{bin}` timed out after {timeout_secs}s"))?
        .map_err(|e| format!("failed to run `{bin}`: {e}"))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok((out.status.success(), redact_string(combined.trim()).0))
}

async fn deploy_via_github_pages(
    stage_dir: &Path,
    repo_slug: &str,
    title: &str,
) -> Result<(String, String), String> {
    let (ok_user, login_out) =
        run_cmd_bounded("gh", &["api", "user", "--jq", ".login"], stage_dir, 15).await?;
    let owner = login_out.lines().next().unwrap_or("").trim().to_owned();
    if !ok_user || owner.is_empty() {
        return Err("GitHub CLI is not signed in (`gh auth login`).".into());
    }
    let full_repo = format!("{owner}/{repo_slug}");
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

    let _ = run_cmd_bounded("git", &["init", "-b", "gh-pages"], stage_dir, 10).await?;
    let _ = run_cmd_bounded("git", &["checkout", "-B", "gh-pages"], stage_dir, 10).await?;
    let _ = run_cmd_bounded("git", &["add", "-A"], stage_dir, 10).await?;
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
    let (pushed, push_log) = run_cmd_bounded(
        "git",
        &[
            "push",
            "--force",
            &remote_url,
            "gh-pages:refs/heads/gh-pages",
        ],
        stage_dir,
        45,
    )
    .await?;
    if !pushed {
        return Err(format!("Failed pushing `gh-pages` branch: {push_log}"));
    }

    let pages_endpoint = format!("repos/{full_repo}/pages");
    let (_, pages_log) = run_cmd_bounded(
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

    let public_url = format!("https://{owner}.github.io/{repo_slug}/");
    let summary = format!(
        "Pushed static bundle + portable RecodeDB to `{full_repo}@gh-pages`.\n{push_log}\n{pages_log}"
    );
    Ok((public_url, summary.trim().to_owned()))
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

    let project = state.current_project();
    let rep = super::ship_preflight::compute_preflight(&project).await;
    if !rep.secret_scan_clean && !req.allow_secret_override.unwrap_or(false) {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "secrets_detected",
                "message": "Pre-flight secret scan flagged potential credentials. Clean them before public deployment.",
                "findings": rep.secret_findings,
            }),
        );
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

    let stage_parent = std::env::temp_dir().join(format!(
        "recode-public-deploy-{}-{}",
        slug,
        super::random_hex(6)
    ));
    if let Err(e) = fs::create_dir_all(&stage_parent) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "stage_dir_failed", "message": e.to_string() }),
        );
    }

    let copied = match super::copy_static_release(&web_root, &web_root, &stage_parent) {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage_parent);
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "stage_copy_failed", "message": e }),
            );
        }
    };

    let validated_cloud_db = match req.cloud_db.as_ref() {
        Some(cfg) => match cfg.validate() {
            Ok(valid) => Some(valid),
            Err(msg) => {
                let _ = fs::remove_dir_all(&stage_parent);
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "invalid_cloud_db", "message": msg }),
                );
            }
        },
        None => None,
    };

    if let Err(e) = inject_portable_sdk_into_bundle(
        &state,
        &stage_parent,
        &slug,
        req.include_db_seed.unwrap_or(true),
        true,
        validated_cloud_db.as_ref(),
    ) {
        let _ = fs::remove_dir_all(&stage_parent);
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "sdk_bundle_failed", "message": e }),
        );
    }

    let outcome = match provider.as_str() {
        "github_pages" => deploy_via_github_pages(&stage_parent, &repo_slug, &title).await,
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

    let _ = fs::remove_dir_all(&stage_parent);

    match outcome {
        Ok((public_url, logs)) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "provider": provider,
                "slug": slug,
                "files_copied": copied + 1,
                "portable_recode_db": true,
                "cloud_db_active": validated_cloud_db.is_some(),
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

    let work_dir = std::env::temp_dir().join(format!(
        "recode-worker-kv-{}-{}",
        slug,
        super::random_hex(6)
    ));
    if let Err(e) = fs::create_dir_all(&work_dir) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "temp_dir_failed", "message": e.to_string() }),
        );
    }
    let _ = fs::write(work_dir.join("worker.js"), CLOUDFLARE_WORKER_KV_JS);
    let _ = fs::write(
        work_dir.join("wrangler.toml"),
        render_wrangler_toml(&worker_name, "00000000000000000000000000000000"),
    );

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
        let _ = fs::remove_dir_all(&work_dir);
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
    let _ = fs::write(
        work_dir.join("wrangler.toml"),
        render_wrangler_toml(&worker_name, &kv_id),
    );
    let deploy_res = run_cmd_bounded("wrangler", &["deploy"], &work_dir, 90).await;
    let _ = fs::remove_dir_all(&work_dir);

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
