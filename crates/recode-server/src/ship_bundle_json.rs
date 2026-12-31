//! JSON Web Bundle Exporter (`GET /api/ship/export-bundle`) for Zero-CLI 1-Click Cloud Site
//! Publishing (`POST <gateway>/api/sites/publish`).
//!
//! Runs the workspace secret scan, collects static web text assets (`index.html`, `.css`, `.js`,
//! `.json`, `.svg`), attaches `recode-app-sdk.js` and the active workspace `RecodeDB` seed, and
//! returns a clean JSON bundle ready for direct browser/desktop upload without `gh`/`wrangler`.

use super::super::ship_release::web_release;
use crate::chat_visuals_assets::app_db_api;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

const MAX_TEXT_FILE_BYTES: usize = 384 * 1024;
const MAX_TOTAL_TEXT_BYTES: usize = 1280 * 1024;
const MAX_EXPORT_FILES: usize = 22;

#[derive(Debug, Deserialize, Default)]
pub(super) struct ExportBundleQuery {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    allow_secret_override: Option<bool>,
    /// The `confirm` of a refusal, separated by commas.
    #[serde(default)]
    confirm_public_keys: String,
}

fn is_text_web_asset(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "html" | "htm" | "css" | "js" | "mjs" | "json" | "svg" | "webmanifest" | "txt"
            )
        })
}

/// The text files of the web app at `root`, by their path, and a line for each file that stays behind.
fn collect_web_files(root: &Path) -> std::io::Result<(Map<String, Value>, Vec<String>)> {
    let release = web_release(root)?;
    let mut left_out = release.left_out_lines();
    let mut files = Map::new();
    let mut total_bytes = 0_usize;
    // The page itself first: nothing else may take its place under the limits.
    let (first, rest): (Vec<_>, Vec<_>) = release
        .files
        .iter()
        .partition(|file| file.as_os_str() == "index.html");
    for file in first.into_iter().chain(rest) {
        let hidden = file.iter().any(|part| part.as_bytes().starts_with(b"."));
        if hidden || file.ends_with("AGENTS.md") {
            continue;
        }
        let name = file.to_string_lossy().into_owned();
        let bytes = fs::read(root.join(file))?;
        let size = bytes.len();
        let reason = if !is_text_web_asset(file) {
            "it is not a text file of a page"
        } else if size > MAX_TEXT_FILE_BYTES {
            "it is larger than 384 KB"
        } else if files.len() >= MAX_EXPORT_FILES {
            "an export has 22 files at most"
        } else if total_bytes + size > MAX_TOTAL_TEXT_BYTES {
            "an export has 1.25 MB at most"
        } else if let Ok(text) = String::from_utf8(bytes) {
            total_bytes += size;
            files.insert(name, Value::String(text));
            continue;
        } else {
            "it is not UTF-8 text"
        };
        left_out.push(format!("{name}: {reason}"));
    }
    Ok((files, left_out))
}

pub(super) async fn export_web_bundle(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<ExportBundleQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Some(refused) = super::super::refuse_home(&state) {
        return refused;
    }
    let project = state.current_project();
    let rep = super::super::ship_preflight::compute_preflight(&project).await;
    let is_overridden = query.allow_secret_override.unwrap_or(false);
    let agreed = query.confirm_public_keys.split(',').map(str::to_owned);
    let agreed: Vec<_> = agreed.collect();
    if let Some(refused) =
        super::super::unpublishable(&state, &project, &rep, is_overridden, &agreed)
    {
        return refused;
    }
    let Some(web_root) = super::super::ship_preflight::detect_web_root(&project) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({
                "error": "not_web_app",
                "message": "No index.html found in workspace root, public/, dist/, or build/.",
            }),
        );
    };

    let slug =
        super::super::ship_preflight::slugify(query.slug.as_deref().unwrap_or(&rep.suggested_slug));
    let (mut files, left_out) = match collect_web_files(&web_root) {
        Ok(collected) => collected,
        Err(error) => {
            let message = format!("The web app's files could not be read: {error}");
            let answer = json!({ "error": "export_failed", "message": message });
            return json_response(&state, StatusCode::INTERNAL_SERVER_ERROR, answer);
        }
    };
    if !files.contains_key("index.html") {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "missing_index", "message": "index.html could not be exported." }),
        );
    }

    let seed = match app_db_api::workspace_seed(&state) {
        Ok(seed) => seed,
        Err(refusal) => return refusal.answer(&state),
    };
    let sdk_js = app_db_api::build_portable_sdk_bundle(&slug, Some(seed.clone()), true, None);
    files.insert("recode-app-sdk.js".into(), Value::String(sdk_js));

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "slug": slug,
            "title": rep.project_name,
            "files": files,
            "left_out": left_out,
            "seed": seed,
        }),
    )
}
