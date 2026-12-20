//! Zero-Repo Consumer App Creator & Live Loopback App Preview (`/api/apps/create`,
//! `/app-preview`, `/app-preview/{*path}`).
//!
//! Lets anyone with just an idea (no repo, no git setup, no terminal knowledge) create a fresh
//! Git-backed project under `~/RecodeingApps/<slug>`, switch the active workspace to it, and
//! preview/click-to-edit the live running web app directly beside Chat.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use recode_ext::settings;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_BYTES: u64 = 12 * 1024 * 1024;

#[path = "business_templates.rs"]
mod business_templates;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/apps/create", post(create_new_app))
        .route("/app-preview", get(serve_preview_root))
        .route("/app-preview/", get(serve_preview_root))
        .route("/app-preview/{*path}", get(serve_preview_path))
}

#[derive(Debug, Deserialize)]
struct CreateAppReq {
    idea: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    parent_dir: Option<String>,
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 36 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.len() >= 2 {
        trimmed
    } else {
        "my-app".into()
    }
}

fn apps_base_dir() -> Result<PathBuf, String> {
    if let Some(override_dir) = std::env::var_os("RECODE_APPS_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(override_dir));
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "Could not resolve HOME directory.".to_string())?;
    Ok(home.join("RecodeingApps"))
}

fn unique_project_dir(base: &Path, slug: &str) -> PathBuf {
    let candidate = base.join(slug);
    if !candidate.exists() {
        return candidate;
    }
    for i in 2..=99 {
        let next = base.join(format!("{slug}-{i}"));
        if !next.exists() {
            return next;
        }
    }
    base.join(format!("{slug}-new"))
}

fn scaffold_files(dir: &Path, title: &str, idea: &str, template: &str) -> Result<(), String> {
    let safe_title: String = title
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | '"' | '&'))
        .take(60)
        .collect();
    let safe_idea: String = idea
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | '"' | '&'))
        .take(240)
        .collect();

    if business_templates::scaffold_business_template(dir, &safe_title, &safe_idea, template)? {
        return Ok(());
    }

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{safe_title}</title>
  <link rel="stylesheet" href="styles.css" />
  <script src="app.js" defer></script>
</head>
<body>
  <main class="app-shell">
    <header class="app-hero">
      <span class="badge">Live Preview Ready</span>
      <h1 id="app-title">{safe_title}</h1>
      <p id="app-subtitle">{safe_idea}</p>
    </header>
    <section class="app-card" id="app-stage">
      <p>Recodeing is building your app now — this preview updates live as files land.</p>
      <button type="button" id="demo-action-btn" class="primary-btn">Test Interaction</button>
    </section>
  </main>
</body>
</html>
"#
    );

    let css = r#":root {
  --bg: #0b0e14;
  --card: #141923;
  --border: rgba(255, 255, 255, 0.1);
  --text: #f3f5f8;
  --muted: #94a3b8;
  --accent: #4ade80;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  min-height: 100dvh;
  display: grid;
  place-items: center;
  padding: 24px;
  background: radial-gradient(circle at 50% 0%, rgba(74, 222, 128, 0.12), transparent 60%), var(--bg);
  color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Inter", system-ui, sans-serif;
}
.app-shell { width: min(640px, 100%); display: flex; flex-direction: column; gap: 18px; }
.badge {
  display: inline-block;
  padding: 4px 10px;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--accent);
  background: rgba(74, 222, 128, 0.12);
  border: 1px solid rgba(74, 222, 128, 0.3);
}
h1 { margin: 10px 0 6px; font-size: 28px; letter-spacing: -0.025em; }
p { margin: 0; color: var(--muted); line-height: 1.55; }
.app-card {
  padding: 22px;
  border-radius: 16px;
  background: var(--card);
  border: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.primary-btn {
  width: fit-content;
  padding: 10px 16px;
  border-radius: 10px;
  border: 0;
  background: var(--accent);
  color: #052e16;
  font-weight: 650;
  cursor: pointer;
}
"#;

    let js = r#""use strict";
document.getElementById("demo-action-btn")?.addEventListener("click", (ev) => {
  ev.currentTarget.textContent = "Working ✓";
});
"#;

    let agents_md = format!(
        "# {safe_title}\n\nGoal: {safe_idea}\nTemplate: {template}\n\n## Live Preview\n- `index.html`, `styles.css`, and `app.js` are served live in the user's Split App Preview (`/app-preview/`).\n- Keep assets relative (`styles.css`, `app.js`) so the live preview renders immediately without external build steps unless requested.\n"
    );

    fs::write(dir.join("index.html"), html).map_err(|e| e.to_string())?;
    fs::write(dir.join("styles.css"), css).map_err(|e| e.to_string())?;
    fs::write(dir.join("app.js"), js).map_err(|e| e.to_string())?;
    fs::write(dir.join("AGENTS.md"), agents_md).map_err(|e| e.to_string())?;
    Ok(())
}

async fn create_new_app(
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
    let Ok(req) = serde_json::from_slice::<CreateAppReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON `{ idea }`." }),
        );
    };
    let idea = req.idea.trim().to_owned();
    if idea.is_empty() || idea.len() > 2000 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_idea", "message": "Describe what you want to build (1..2000 chars)." }),
        );
    }
    let title = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            idea.split_whitespace()
                .take(4)
                .collect::<Vec<_>>()
                .join(" ")
        });
    let template = req.template.as_deref().unwrap_or("interactive_web");
    let slug = slugify(&title);

    let base = match req
        .parent_dir
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        Some(custom) => {
            let p = PathBuf::from(custom);
            if !p.is_absolute() {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "invalid_parent", "message": "`parent_dir` must be an absolute path." }),
                );
            }
            p
        }
        None => match apps_base_dir() {
            Ok(b) => b,
            Err(msg) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "no_home", "message": msg }),
                );
            }
        },
    };
    if let Err(e) = fs::create_dir_all(&base) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "mkdir_failed", "message": e.to_string() }),
        );
    }
    let app_dir = unique_project_dir(&base, &slug);
    if let Err(e) = fs::create_dir_all(&app_dir) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "mkdir_failed", "message": e.to_string() }),
        );
    }
    if let Err(msg) = scaffold_files(&app_dir, &title, &idea, template) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "scaffold_failed", "message": msg }),
        );
    }

    let _ = Command::new("git")
        .arg("-C")
        .arg(&app_dir)
        .arg("init")
        .stdin(Stdio::null())
        .output()
        .await;
    let _ = Command::new("git")
        .arg("-C")
        .arg(&app_dir)
        .args(["add", "."])
        .stdin(Stdio::null())
        .output()
        .await;
    let _ = Command::new("git")
        .arg("-C")
        .arg(&app_dir)
        .args(["commit", "-m", "Initial app scaffold"])
        .env("GIT_AUTHOR_NAME", "Recodeing")
        .env("GIT_AUTHOR_EMAIL", "app@recodeing.local")
        .env("GIT_COMMITTER_NAME", "Recodeing")
        .env("GIT_COMMITTER_EMAIL", "app@recodeing.local")
        .stdin(Stdio::null())
        .output()
        .await;

    let canonical = app_dir.canonicalize().unwrap_or_else(|_| app_dir.clone());
    let canonical_str = canonical.to_string_lossy().into_owned();
    let project_name = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&slug)
        .to_owned();

    if let Some(dirs) = state.resolve_dirs() {
        let mut recent = settings::load(&dirs, None, None)
            .map(|l| l.merged_untrusted().ui.recent_workspaces.clone())
            .unwrap_or_default();
        recent.retain(|p| p != &canonical_str);
        recent.insert(0, canonical_str.clone());
        recent.truncate(12);
        if let Ok(val) = serde_json::to_value(&recent) {
            let _ = settings::write_setting(
                &dirs.settings_file(),
                &["ui", "recent_workspaces"],
                Some(&val),
            );
        }
    }

    if let Ok(mut guard) = state.project_dir.write() {
        *guard = canonical;
    }
    if let Ok(mut cp) = state.checkpoints.lock() {
        cp.clear();
    }
    if let Some(manager) = state.live_manager.clone() {
        let _ = manager.start_fresh_take(&state).await;
    }

    let kickoff_prompt = format!(
        "Build this app completely in `index.html`, `styles.css`, and `app.js` so it works immediately in the live preview: {idea}\n\nNote: `window.RecodeDB` is pre-loaded (`RecodeDB.collection('items').list/add/update/remove`, `RecodeDB.kv.get/set`, and `RecodeDB.subscribe(cb)`) so you can persist and live-sync shared backend data across devices with zero setup."
    );

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "project_path": canonical_str,
            "project_name": project_name,
            "preview_url": "/app-preview/",
            "kickoff_prompt": kickoff_prompt,
        }),
    )
}

async fn serve_preview_root(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    serve_preview_file(&state, &headers, "index.html")
}

async fn serve_preview_path(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(path): AxumPath<String>,
) -> Response {
    let target = if path.trim().is_empty() || path.ends_with('/') {
        format!("{}index.html", path)
    } else {
        path
    };
    serve_preview_file(&state, &headers, &target)
}

pub(crate) const RUNTIME_TELEMETRY_HEAD_BRIDGE: &str = r##"<script>
(() => {
  const sendRuntimeError = (payload) => {
    try {
      window.parent?.postMessage({ type: "recode-runtime-error", entry: payload }, "*");
    } catch {}
    try {
      fetch("/api/runtime/telemetry", {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      }).catch(() => {});
    } catch {}
  };
  window.addEventListener("error", (ev) => {
    if (ev && ev.target && ev.target !== window && ev.target.tagName) {
      const tag = String(ev.target.tagName).toLowerCase();
      const url = ev.target.src || ev.target.href || "";
      if (url) sendRuntimeError({ kind: "network_error", message: `Failed to load <${tag}> asset: ${url}`, source: url });
      return;
    }
    sendRuntimeError({
      kind: "uncaught_error",
      message: String(ev?.message || "Uncaught runtime error"),
      source: ev?.filename || location.pathname,
      line: ev?.lineno || undefined,
      column: ev?.colno || undefined,
      stack: ev?.error?.stack ? String(ev.error.stack).slice(0, 1000) : undefined,
    });
  }, true);
  window.addEventListener("unhandledrejection", (ev) => {
    const r = ev?.reason;
    const msg = r instanceof Error ? `${r.name}: ${r.message}` : String(r ?? "Unhandled Promise rejection");
    sendRuntimeError({
      kind: "unhandled_rejection",
      message: msg,
      source: location.pathname,
      stack: r?.stack ? String(r.stack).slice(0, 1000) : undefined,
    });
  });
  const origConsoleErr = console.error.bind(console);
  console.error = (...args) => {
    origConsoleErr(...args);
    const msg = args.map((a) => (a instanceof Error ? `${a.name}: ${a.message}` : typeof a === "object" ? JSON.stringify(a) : String(a))).join(" ");
    if (msg) sendRuntimeError({ kind: "console_error", message: msg.slice(0, 480), source: location.pathname });
  };
  if (typeof window.fetch === "function") {
    const origFetch = window.fetch.bind(window);
    window.fetch = async (...args) => {
      const reqUrl = typeof args[0] === "string" ? args[0] : (args[0]?.url || "");
      if (String(reqUrl).includes("/api/runtime/telemetry")) return origFetch(...args);
      try {
        const res = await origFetch(...args);
        if (res && res.status >= 400) {
          sendRuntimeError({
            kind: "network_error",
            message: `HTTP ${res.status} on fetch ${reqUrl}`,
            source: String(reqUrl),
            status: res.status,
          });
        }
        return res;
      } catch (err) {
        sendRuntimeError({
          kind: "network_error",
          message: `Network fetch failed (${reqUrl}): ${err?.message || err}`,
          source: String(reqUrl),
        });
        throw err;
      }
    };
  }
})();
</script>"##;

pub(crate) const TAP_TO_COMMENT_BRIDGE: &str = r##"<script>
(() => {
  let tapMode = false;
  window.addEventListener("message", (ev) => {
    if (ev.data && ev.data.type === "recode-tap-mode") {
      tapMode = Boolean(ev.data.enabled);
      document.documentElement.style.cursor = tapMode ? "crosshair" : "";
    }
  });
  document.addEventListener("click", (ev) => {
    if (!tapMode) return;
    ev.preventDefault();
    ev.stopPropagation();
    const el = ev.target;
    const tag = (el.tagName || "element").toLowerCase();
    const id = el.id ? "#" + el.id : "";
    const cls = typeof el.className === "string" && el.className.trim()
      ? "." + el.className.trim().split(/\s+/).slice(0, 2).join(".")
      : "";
    const txt = (el.textContent || "").trim().slice(0, 48);
    window.parent?.postMessage({
      type: "recode-element-picked",
      selector: tag + id + cls,
      text: txt
    }, "*");
  }, true);
})();
</script>"##;

fn serve_preview_file(state: &Shared, headers: &HeaderMap, raw_rel: &str) -> Response {
    // This route answers GET only.
    if let Some(refused) = crate::preview_origin::refuse(&Method::GET, headers, state) {
        return refused;
    }
    let rel = Path::new(raw_rel.trim_start_matches('/'));
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy().to_ascii_lowercase();
                if s.starts_with(".env") || matches!(s.as_str(), ".git" | ".recode" | ".ssh") {
                    return status_response(state, StatusCode::FORBIDDEN);
                }
            }
            _ => return status_response(state, StatusCode::BAD_REQUEST),
        }
    }

    let root = state.current_project();
    let candidate = root.join(rel);
    let Ok(meta) = fs::symlink_metadata(&candidate) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PREVIEW_BYTES {
        return status_response(state, StatusCode::NOT_FOUND);
    }
    let Ok(bytes) = fs::read(&candidate) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };

    let ext = candidate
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
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };

    let final_body = if matches!(ext.as_str(), "html" | "htm") {
        let sdk_script = "<script src=\"/recode-app-sdk.js\"></script>";
        let head_inject = format!("{RUNTIME_TELEMETRY_HEAD_BRIDGE}{sdk_script}");
        let mut html = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(hpos) = html.find("<head>") {
            html.insert_str(hpos + "<head>".len(), &head_inject);
        } else {
            html.insert_str(0, &head_inject);
        }
        if let Some(pos) = html.rfind("</body>") {
            html.insert_str(pos, TAP_TO_COMMENT_BRIDGE);
        } else {
            html.push_str(TAP_TO_COMMENT_BRIDGE);
        }
        html.into_bytes()
    } else {
        bytes
    };

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            crate::preview_origin::who_may_frame_a_preview(state),
        ],
        final_body,
    )
        .into_response()
}
