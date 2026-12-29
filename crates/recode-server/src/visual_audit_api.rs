//! Closed-Loop Headless UI Screenshot & Structural Visual Self-Critique API (`/api/visual/audit`).
//!
//! Renders a loopback URL (`http://127.0.0.1:<port>/...` or `http://localhost:<port>/...`) or a
//! project-relative `.html`/`.htm` file using an installed Chromium/Chrome headless browser,
//! saves a timestamped viewport PNG under `<project>/.recode/captures/` (rendered inline in Chat
//! via `chat-media.js`), runs deterministic DOM layout/error checks, and optionally asks the
//! active session model (`oracle_model`) for a visual UX critique.

use crate::oracle_model::{self, Ask};
use crate::page_look::{self, View};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use recode_tape::redact::redact_string;
use recode_tools::PageFiles;
use recode_tools::browser::{address_of, find_headless_browser, project_page};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

const MAX_BODY_BYTES: usize = 16 * 1024;
/// A page can be this long. A longer one is not checked.
const MOST_OF_A_PAGE: usize = 32 * 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new().route("/api/visual/audit", post(run_visual_audit))
}

#[derive(Debug, Deserialize)]
struct VisualAuditReq {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    viewport: Option<String>, // "desktop" | "mobile"
    #[serde(default)]
    synthesize: Option<bool>,
}

/// The address of the page that is to be checked, and its file if it is one.
fn resolve_safe_target(
    project: &Path,
    raw: Option<&str>,
) -> Result<(String, Option<PathBuf>), String> {
    let asked = raw.map(str::trim).filter(|s| !s.is_empty());
    let is_address = |t: &&str| t.starts_with("http://") || t.starts_with("https://");
    if let Some(t) = asked.filter(is_address) {
        let parsed = Url::parse(t).map_err(|_| "Invalid URL.".to_string())?;
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") {
            return Err(
                "Visual audit URLs are restricted to local loopback (`127.0.0.1` / `localhost`)."
                    .into(),
            );
        }
        return Ok((parsed.to_string(), None));
    }

    let (file, _) = project_page(project, asked)?;
    Ok((address_of(&file)?, Some(file)))
}

fn inspect_dom_html(html: &str) -> Vec<String> {
    let mut findings = Vec::new();
    let low = html.to_ascii_lowercase();
    if !low.contains("<title>") || low.contains("<title></title>") {
        findings.push("Document is missing a non-empty `<title>`.".into());
    }
    if !low.contains("name=\"viewport\"") && !low.contains("name='viewport'") {
        findings.push("Missing responsive `<meta name=\"viewport\">` tag.".into());
    }
    for err_marker in [
        "uncaught typeerror",
        "uncaught referenceerror",
        "syntaxerror:",
        "cannot read properties of undefined",
        "internal server error",
        "404 not found",
    ] {
        if low.contains(err_marker) {
            findings.push(format!(
                "Rendered DOM contains error text matching `{err_marker}`."
            ));
        }
    }
    if low.contains("<body></body>") || html.trim().len() < 48 {
        findings.push("Rendered `<body>` appears empty or blank.".into());
    }
    findings
}

async fn run_visual_audit(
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
    let req = if body.is_empty() {
        VisualAuditReq {
            target: None,
            viewport: None,
            synthesize: None,
        }
    } else {
        match serde_json::from_slice::<VisualAuditReq>(&body) {
            Ok(r) => r,
            Err(_) => return status_response(&state, StatusCode::BAD_REQUEST),
        }
    };

    let project = state.current_project();
    let (target_url, local_file) = match resolve_safe_target(&project, req.target.as_deref()) {
        Ok(v) => v,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_target", "message": msg }),
            );
        }
    };

    let is_mobile = req.viewport.as_deref() == Some("mobile");
    let size = if is_mobile { (390, 844) } else { (1280, 800) };
    let window_size = format!("{}x{}", size.0, size.1);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let viewport = if is_mobile { "mobile" } else { "desktop" };
    let shot_rel = format!(".recode/captures/visual-audit-{viewport}-{ts}.png");

    let mut dom_html = String::new();
    // What the browser says about the page, or why it did not show it.
    let mut said = Vec::new();
    let mut browser_captured = false;
    if let Some(bin) = find_headless_browser(&project) {
        let view = View {
            bin: &bin,
            size,
            is_mobile,
            picture: &shot_rel,
        };
        match page_look::look(&state, &project, &target_url, view).await {
            Ok(seen) => {
                browser_captured = true;
                dom_html = seen.html;
                said = seen.errors;
            }
            Err(why) => said.push(format!("The browser did not show the page: {why}.")),
        }
    }

    if dom_html.is_empty()
        && let Some(local) = &local_file
        && let Ok(files) = PageFiles::of(&project)
        && let Ok(raw) = files.read(local, MOST_OF_A_PAGE)
    {
        dom_html = String::from_utf8_lossy(&raw).into_owned();
    }

    let mut findings = if dom_html.is_empty() {
        vec!["The page could not be read, so its structure was not checked.".to_owned()]
    } else {
        inspect_dom_html(&dom_html)
    };
    findings.extend(said.iter().map(|said| redact_string(said).0));
    let runtime_errors = super::runtime_telemetry_api::load_project_errors(&state, &project);
    match &runtime_errors {
        Ok(errors) => findings.extend(
            (errors.iter().rev().take(5))
                .map(|err| format!("Runtime [{}]: {}", err.kind, err.message)),
        ),
        Err(error) => findings.push(format!("Runtime errors could not be checked. {error}")),
    }

    let mut critique = if findings.is_empty() {
        format!(
            "Visual check completed for `{target_url}` ({window_size}): 0 structural DOM warnings."
        )
    } else {
        format!(
            "Visual check found {} issue(s): {}",
            findings.len(),
            findings.join(" ")
        )
    };

    let want_llm = req.synthesize.unwrap_or(state.config.intro.mode != "demo");
    if want_llm && !dom_html.is_empty() {
        let clipped_dom: String = redact_string(&dom_html).0.chars().take(6000).collect();
        let ask = Ask {
            title: "Oracle",
            system: "You are Recodeing's UI Visual Critic. Inspect the rendered DOM snapshot and structural findings. Identify up to 3 concrete visual, layout, accessibility, or styling improvements concisely.",
            user: format!(
                "Target: {target_url} ({window_size})\nFindings: {:?}\n\nRendered DOM excerpt:\n{clipped_dom}",
                findings
            ),
            model: None,
        };
        if let Ok(ans) = oracle_model::ask(&state, &headers, ask).await {
            critique = redact_string(ans.text.trim()).0;
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "target": target_url,
            "viewport": viewport,
            "browser_captured": browser_captured,
            "screenshot_path": browser_captured.then_some(shot_rel),
            "runtime_error_count": runtime_errors.ok().map(|errors| errors.len()),
            "findings": findings,
            "summary": critique,
        }),
    )
}
