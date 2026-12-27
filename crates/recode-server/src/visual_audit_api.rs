//! Closed-Loop Headless UI Screenshot & Structural Visual Self-Critique API (`/api/visual/audit`).
//!
//! Renders a loopback URL (`http://127.0.0.1:<port>/...` or `http://localhost:<port>/...`) or a
//! project-relative `.html`/`.htm` file using an installed Chromium/Chrome headless browser,
//! saves a timestamped viewport PNG under `<project>/.recode/captures/` (rendered inline in Chat
//! via `chat-media.js`), runs deterministic DOM layout/error checks, and optionally asks the
//! active session model (`oracle_model`) for a visual UX critique.

use crate::oracle_model::{self, Ask};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use recode_gate::programs::{self, Program};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use url::Url;

const MAX_BODY_BYTES: usize = 16 * 1024;
const BROWSER_TIMEOUT: Duration = Duration::from_secs(18);
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);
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

fn find_headless_browser() -> Option<PathBuf> {
    if let Some(env_bin) = std::env::var_os("RECODE_CHROME_BIN").map(PathBuf::from)
        && env_bin.is_file()
    {
        return Some(env_bin);
    }
    for mac_path in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ] {
        let p = PathBuf::from(mac_path);
        if p.is_file() {
            return Some(p);
        }
    }
    for bin in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "brave-browser",
    ] {
        if let Ok(found) = which::which(bin) {
            return Some(found);
        }
    }
    None
}

fn resolve_safe_target(
    project: &Path,
    raw: Option<&str>,
) -> Result<(String, Option<PathBuf>), String> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty());
    let Some(t) = trimmed else {
        for candidate in [
            "index.html",
            "public/index.html",
            "dist/index.html",
            "ui/index.html",
        ] {
            let p = project.join(candidate);
            if p.is_file() {
                let canon = p.canonicalize().map_err(|e| e.to_string())?;
                return Ok((format!("file://{}", canon.display()), Some(canon)));
            }
        }
        return Err(
            "Provide a loopback URL (`http://127.0.0.1:PORT`) or project-relative `.html` path."
                .into(),
        );
    };

    if t.starts_with("http://") || t.starts_with("https://") {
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

    let rel = Path::new(t.trim_start_matches("./"));
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir))
    {
        return Err("Relative HTML path cannot leave the project directory.".into());
    }
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "html" | "htm" | "svg") {
        return Err("Local visual audit file must be `.html`, `.htm`, or `.svg`.".into());
    }
    let joined = project.join(rel);
    let canon = joined
        .canonicalize()
        .map_err(|_| format!("File `{t}` not found in workspace."))?;
    let canon_proj = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    if !canon.starts_with(&canon_proj) {
        return Err("Target file resolves outside the workspace.".into());
    }
    Ok((format!("file://{}", canon.display()), Some(canon)))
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
    let window_size = if is_mobile { "390,844" } else { "1280,800" };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let captures_dir = project.join(".recode").join("captures");
    let _ = fs::create_dir_all(&captures_dir);
    let file_name = format!(
        "visual-audit-{}-{ts}.png",
        if is_mobile { "mobile" } else { "desktop" }
    );
    let shot_abs = captures_dir.join(&file_name);
    let shot_rel = format!(".recode/captures/{file_name}");

    let mut browser_captured = false;
    let mut dom_html = String::new();

    if let Some(browser) = find_headless_browser() {
        let profile_dir = std::env::temp_dir().join(format!("recode-vis-profile-{ts}"));
        let _ = fs::create_dir_all(&profile_dir);
        let shot_arg = format!("--screenshot={}", shot_abs.display());
        let size_arg = format!("--window-size={window_size}");
        let data_arg = format!("--user-data-dir={}", profile_dir.display());

        let mut shot = Command::new(&browser);
        shot.args([
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--no-first-run",
            "--no-default-browser-check",
            &size_arg,
            &data_arg,
            &shot_arg,
            &target_url,
        ]);
        if programs::output_within(&mut shot, BROWSER_TIMEOUT)
            .await
            .is_ok_and(|out| out.status.success())
            && shot_abs.is_file()
        {
            browser_captured = true;
        }

        let mut dom = Command::new(&browser);
        dom.args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            &data_arg,
            "--dump-dom",
            &target_url,
        ]);
        // All of it: what is looked for could be in the part that is left out.
        let read = async {
            let browser = Program::listened_to(&mut dom)?.whole(MOST_OF_A_PAGE);
            browser.output_within(&[], PAGE_TIMEOUT).await
        };
        if let Ok(out) = read.await
            && out.status.success()
        {
            dom_html = String::from_utf8_lossy(&out.stdout).into_owned();
        }
        let _ = fs::remove_dir_all(&profile_dir);
    }

    if dom_html.is_empty()
        && let Some(local) = &local_file
        && let Ok(raw) = fs::read_to_string(local)
    {
        dom_html = raw;
    }

    let mut findings = if dom_html.is_empty() {
        vec!["The page could not be read, so its structure was not checked.".to_owned()]
    } else {
        inspect_dom_html(&dom_html)
    };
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
        if let Ok(ans) = oracle_model::ask(&state, ask).await {
            critique = redact_string(ans.text.trim()).0;
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "target": target_url,
            "viewport": if is_mobile { "mobile" } else { "desktop" },
            "browser_captured": browser_captured,
            "screenshot_path": browser_captured.then_some(shot_rel),
            "runtime_error_count": runtime_errors.ok().map(|errors| errors.len()),
            "findings": findings,
            "summary": critique,
        }),
    )
}
