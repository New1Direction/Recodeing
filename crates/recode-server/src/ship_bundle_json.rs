//! JSON Web Bundle Exporter (`GET /api/ship/export-bundle`) for Zero-CLI 1-Click Cloud Site
//! Publishing (`POST <gateway>/api/sites/publish`).
//!
//! Runs the workspace secret scan, collects static web text assets (`index.html`, `.css`, `.js`,
//! `.json`, `.svg`), attaches `recode-app-sdk.js` and the active workspace `RecodeDB` seed, and
//! returns a clean JSON bundle ready for direct browser/desktop upload without `gh`/`wrangler`.

use crate::chat_visuals_assets::app_db_api;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const MAX_TEXT_FILE_BYTES: u64 = 384 * 1024;
const MAX_TOTAL_TEXT_BYTES: usize = 1280 * 1024;
const MAX_EXPORT_FILES: usize = 22;

#[derive(Debug, Deserialize, Default)]
pub(super) struct ExportBundleQuery {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    allow_secret_override: Option<bool>,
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

fn collect_web_files(
    root: &Path,
    cur: &Path,
    out: &mut Map<String, Value>,
    total_bytes: &mut usize,
) {
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_EXPORT_FILES {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "AGENTS.md")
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
        if meta.is_dir() {
            collect_web_files(root, &path, out, total_bytes);
        } else if meta.is_file() && meta.len() <= MAX_TEXT_FILE_BYTES && is_text_web_asset(&path) {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_key = rel.to_string_lossy().replace('\\', "/");
            if let Ok(text) = fs::read_to_string(&path)
                && total_bytes.saturating_add(text.len()) <= MAX_TOTAL_TEXT_BYTES
            {
                *total_bytes = total_bytes.saturating_add(text.len());
                out.insert(rel_key, Value::String(text));
            }
        }
    }
}

pub(super) async fn export_web_bundle(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<ExportBundleQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let rep = super::super::ship_preflight::compute_preflight(&project).await;
    if !rep.secret_scan_clean && !query.allow_secret_override.unwrap_or(false) {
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
    let mut files = Map::new();
    let mut total_bytes = 0usize;
    collect_web_files(&web_root, &web_root, &mut files, &mut total_bytes);
    if !files.contains_key("index.html") {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "missing_index", "message": "index.html could not be exported." }),
        );
    }

    let sdk_js = app_db_api::export_portable_sdk_bundle_js(&state, &slug, true, true, None);
    files.insert("recode-app-sdk.js".into(), Value::String(sdk_js));
    let db_seed = app_db_api::export_workspace_db_json(&state);

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "slug": slug,
            "title": rep.project_name,
            "files": files,
            "seed": {
                "kv": db_seed.get("kv").cloned().unwrap_or_else(|| json!({})),
                "collections": db_seed.get("collections").cloned().unwrap_or_else(|| json!({})),
            },
        }),
    )
}
