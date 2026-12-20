//! Visual Intake API: Native macOS Screen Capture (`/api/visual/snap-screen`) and External URL
//! Design-Token & Screenshot Blueprint Extractor (`/api/visual/url-blueprint`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, Deserialize, Default)]
struct SnapScreenReq {
    #[serde(default)]
    interactive: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct UrlBlueprintReq {
    url: String,
    #[serde(default)]
    capture_screenshot: Option<bool>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/visual/snap-screen", post(snap_screen))
        .route("/api/visual/url-blueprint", post(extract_url_blueprint))
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn detect_headless_chrome() -> Option<PathBuf> {
    for cand in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/opt/homebrew/bin/chromium",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
    ] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

async fn snap_screen(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req = if body.is_empty() {
        SnapScreenReq::default()
    } else {
        serde_json::from_slice::<SnapScreenReq>(&body).unwrap_or_default()
    };

    let screencapture = Path::new("/usr/sbin/screencapture");
    if !screencapture.is_file() {
        return json_response(
            &state,
            StatusCode::NOT_IMPLEMENTED,
            json!({
                "error": "screencapture_unavailable",
                "message": "macOS screencapture utility is not available on this host.",
            }),
        );
    }

    let project = state.current_project();
    let att_dir = project.join(".recode").join("attachments");
    if let Err(e) = fs::create_dir_all(&att_dir) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "io_error", "message": e.to_string() }),
        );
    }

    let filename = format!("snap-{}.png", now_ms());
    let dest = att_dir.join(&filename);
    let interactive = req.interactive.unwrap_or(true);
    let mut cmd = Command::new(screencapture);
    cmd.arg("-x");
    if interactive {
        cmd.arg("-i");
    }
    cmd.arg(&dest).stdin(Stdio::null());

    let ok = tokio::time::timeout(Duration::from_secs(45), cmd.status())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|s| s.success());

    if !ok || !dest.is_file() {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": false,
                "cancelled": true,
                "message": "Screen capture was cancelled or Screen Recording permission is needed.",
            }),
        );
    }

    let rel = format!(".recode/attachments/{filename}");
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "filename": filename,
            "relative_path": rel,
            "attachment_url": format!("/api/attachments/{filename}"),
        }),
    )
}

fn validate_blueprint_url(raw: &str) -> Result<reqwest::Url, &'static str> {
    let parsed = reqwest::Url::parse(raw.trim()).map_err(|_| "Invalid URL format.")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http:// and https:// URLs are supported.");
    }
    let Some(host) = parsed.host_str() else {
        return Err("URL must include a hostname.");
    };
    let h = host.to_ascii_lowercase();
    if h == "169.254.169.254"
        || h == "metadata.google.internal"
        || h.starts_with("169.254.")
        || h.starts_with("10.")
        || h.starts_with("192.168.")
    {
        return Err("Private network and cloud metadata URLs are blocked.");
    }
    Ok(parsed)
}

pub(crate) fn parse_html_blueprint_tokens(
    html: &str,
) -> (String, Vec<String>, Vec<String>, Vec<String>) {
    // 1) Title
    let mut title = String::new();
    let lower = html.to_ascii_lowercase();
    if let Some(ts) = lower.find("<title")
        && let Some(gt) = html[ts..].find('>')
    {
        let start = ts + gt + 1;
        if let Some(end) = lower[start..].find("</title>") {
            title = strip_tags(&html[start..start + end]).trim().to_owned();
        }
    }

    // 2) Headings (h1, h2, h3)
    let mut headings = Vec::new();
    for tag in ["h1", "h2", "h3"] {
        let open_pat = format!("<{tag}");
        let close_pat = format!("</{tag}>");
        let mut cursor = 0usize;
        while cursor < lower.len() && headings.len() < 8 {
            let Some(rel_pos) = lower[cursor..].find(&open_pat) else {
                break;
            };
            let abs = cursor + rel_pos;
            let after_tag = lower.as_bytes().get(abs + open_pat.len()).copied();
            if !matches!(after_tag, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')) {
                cursor = abs + open_pat.len();
                continue;
            }
            let Some(gt) = html[abs..].find('>') else {
                break;
            };
            let inner = abs + gt + 1;
            let Some(end) = lower[inner..].find(&close_pat) else {
                break;
            };
            let clean = strip_tags(&html[inner..inner + end]);
            let trimmed = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            if !trimmed.is_empty() && trimmed.len() <= 100 && !headings.contains(&trimmed) {
                headings.push(trimmed);
            }
            cursor = inner + end + close_pat.len();
        }
    }

    // 3) Hex color tokens (`#rrggbb`)
    let mut colors_set = BTreeSet::new();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i + 7 <= bytes.len() && colors_set.len() < 8 {
        if bytes[i] == b'#' && bytes[i + 1..i + 7].iter().all(|b| b.is_ascii_hexdigit()) {
            let next_ok = bytes.get(i + 7).is_none_or(|b| !b.is_ascii_alphanumeric());
            if next_ok {
                colors_set.insert(html[i..i + 7].to_ascii_lowercase());
                i += 7;
                continue;
            }
        }
        i += 1;
    }

    // 4) Font families (`font-family: ...`)
    let mut fonts = Vec::new();
    let mut f_cursor = 0usize;
    while let Some(pos) = lower[f_cursor..].find("font-family:") {
        let val_start = f_cursor + pos + "font-family:".len();
        let rest = &html[val_start..];
        let end = rest
            .find([';', '}', '"', '<'])
            .unwrap_or_else(|| rest.len().min(64));
        if let Some(first_font) = rest[..end].split(',').next() {
            let clean_f = first_font
                .trim()
                .trim_matches(['\'', '"'])
                .trim()
                .to_owned();
            if !clean_f.is_empty()
                && clean_f.len() <= 40
                && !clean_f.starts_with("var(")
                && !fonts.contains(&clean_f)
            {
                fonts.push(clean_f);
            }
        }
        f_cursor = val_start + end;
        if fonts.len() >= 4 || f_cursor >= lower.len() {
            break;
        }
    }

    (title, headings, colors_set.into_iter().collect(), fonts)
}

fn strip_tags(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

async fn extract_url_blueprint(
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
    let Ok(req) = serde_json::from_slice::<UrlBlueprintReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let parsed_url = match validate_blueprint_url(&req.url) {
        Ok(u) => u,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_url", "message": msg }),
            );
        }
    };

    let url_str = parsed_url.to_string();
    let html = match state
        .http_client
        .get(parsed_url)
        .header("User-Agent", "RecodeingStudioBlueprint/1.8")
        .send()
        .await
    {
        Ok(resp) => resp.text().await.unwrap_or_default(),
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_GATEWAY,
                json!({
                    "error": "fetch_failed",
                    "message": format!("Could not reach `{url_str}`: {e}"),
                }),
            );
        }
    };

    let (title, headings, colors, fonts) = parse_html_blueprint_tokens(&html);
    let project = state.current_project();
    let mut screenshot_rel: Option<String> = None;

    if req.capture_screenshot.unwrap_or(false)
        && let Some(browser) = detect_headless_chrome()
    {
        let att_dir = project.join(".recode").join("attachments");
        let _ = fs::create_dir_all(&att_dir);
        let fname = format!("blueprint-{}.png", now_ms());
        let shot_abs = att_dir.join(&fname);
        let shot_arg = format!("--screenshot={}", shot_abs.display());
        let profile = std::env::temp_dir().join(format!("recode-bp-{}", now_ms()));
        let data_arg = format!("--user-data-dir={}", profile.display());
        let status = tokio::time::timeout(
            Duration::from_secs(12),
            Command::new(browser)
                .args([
                    "--headless=new",
                    "--disable-gpu",
                    "--hide-scrollbars",
                    "--no-first-run",
                    "--window-size=1280,840",
                    &data_arg,
                    &shot_arg,
                    &url_str,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await;
        let _ = fs::remove_dir_all(&profile);
        if status
            .ok()
            .and_then(Result::ok)
            .is_some_and(|s| s.success())
            && shot_abs.is_file()
        {
            screenshot_rel = Some(format!(".recode/attachments/{fname}"));
        }
    }

    let palette_note = if colors.is_empty() {
        "adaptive dark/light palette".to_owned()
    } else {
        format!("color palette {}", colors.join(", "))
    };
    let font_note = if fonts.is_empty() {
        "modern clean typography".to_owned()
    } else {
        format!("typography inspired by {}", fonts.join(", "))
    };
    let sections_note = if headings.is_empty() {
        String::new()
    } else {
        format!("\nKey sections/headings found: {}.", headings.join(" · "))
    };
    let shot_mention = screenshot_rel
        .as_ref()
        .map(|p| format!("\nReference screenshot: @{p}"))
        .unwrap_or_default();

    let display_title = if title.is_empty() {
        url_str.clone()
    } else {
        title.clone()
    };
    let blueprint_prompt = format!(
        "Build a polished, interactive web application inspired by `{display_title}` ({url_str}) using {palette_note} and {font_note}.{sections_note}{shot_mention}"
    );

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "url": url_str,
            "title": display_title,
            "headings": headings,
            "colors": colors,
            "fonts": fonts,
            "screenshot_path": screenshot_rel,
            "blueprint_prompt": blueprint_prompt,
        }),
    )
}
