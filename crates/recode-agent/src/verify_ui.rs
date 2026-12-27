//! Built-in loopback-only autonomous UI & DOM verification tool (`verify_ui`).
//!
//! Renders a project-relative `.html`/`.htm`/`.svg` file or local loopback URL
//! (`http://127.0.0.1:<port>/...` or `http://localhost:<port>/...`) at desktop (`1280×800`) and/or
//! mobile (`390×844`) viewports using headless Chrome/Chromium when installed (falling back
//! honestly to deterministic HTML/script/asset inspection when no headless browser is present),
//! captures viewport PNGs into `<project>/.recode/captures/` for inline Chat playback, and flags
//! uncaught JS/console errors, blank documents, missing expected copy, or forbidden error text.

use crate::check_run::cancelled;
use crate::{Agent, AgentError, ApprovalRequest};
use recode_core::{
    Answer, CallFacts, CancellationToken, Effect, Question, ToolCall, ToolOutput, ToolSpec,
};
use recode_gate::GateRequest;
use recode_gate::programs::{Program, RunError, output_unless};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::mpsc;

#[path = "verify_ui_cdp.rs"]
mod cdp;

const BROWSER_TIMEOUT: Duration = Duration::from_secs(18);
/// A page can be this long. A longer one is not checked: a text could be in the part that is left out.
const MOST_OF_A_PAGE: usize = 32 * 1024 * 1024;
const MAX_ASSERTIONS: usize = 8;
const CANCELLED: &str = "verify_ui cancelled";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyUiInput {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    viewport: Option<String>,
    #[serde(default)]
    expect_text: Option<Vec<String>>,
    #[serde(default)]
    forbid_text: Option<Vec<String>>,
    #[serde(default)]
    steps: Option<Vec<cdp::UiVerifyStep>>,
}

pub(crate) fn verify_ui_spec() -> ToolSpec {
    ToolSpec::builtin(
        "verify_ui",
        "Render and interactively verify a local web UI (project-relative `.html` path or `http://127.0.0.1:PORT` loopback URL) at desktop (`1280x800`), mobile (`390x844`), or `both` viewports. Supports multi-step browser actions (`click`, `fill`, `press`, `wait_for`, `assert_text`, `screenshot`) over local CDP, captures Retina PNG proofs (and `.mp4` E2E clips when `ffmpeg` is available) under `.recode/captures/` for inline chat playback, and fails on uncaught JS/console/HTTP errors, blank DOM, missing `expect_text`, or matched `forbid_text`.",
        json!({
            "type": "object",
            "properties": {
                "target": {
                    "type": "string",
                    "description": "Project-relative `.html`/`.htm`/`.svg` path (defaults to `index.html`, `public/index.html`, `dist/index.html`, or `ui/index.html`) or `http://127.0.0.1:<port>/...` loopback URL."
                },
                "viewport": {
                    "type": "string",
                    "enum": ["desktop", "mobile", "both"],
                    "description": "Viewport preset to render (`desktop` = 1280x800, `mobile` = 390x844, `both` = both)."
                },
                "steps": {
                    "type": "array",
                    "maxItems": 16,
                    "description": "Optional interactive browser steps executed via local Chrome DevTools Protocol before final verification.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": {
                                "type": "string",
                                "enum": ["click", "fill", "press", "wait_for", "assert_text", "screenshot"]
                            },
                            "selector": {
                                "type": "string",
                                "description": "CSS selector (or `text=Button Label` for `click` / `wait_for`)."
                            },
                            "value": {
                                "type": "string",
                                "description": "Text for `fill`, key name (`Enter`, `Escape`) for `press`, or expected substring for `assert_text` / `wait_for`."
                            },
                            "label": {
                                "type": "string",
                                "description": "Optional screenshot caption slug."
                            },
                            "ms": {
                                "type": "integer",
                                "description": "Optional wait timeout in milliseconds (`50..=5000`) for `wait_for`."
                            }
                        },
                        "required": ["action"],
                        "additionalProperties": false
                    }
                },
                "expect_text": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 8,
                    "description": "Case-insensitive substrings that must appear in the rendered DOM."
                },
                "forbid_text": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 8,
                    "description": "Case-insensitive substrings that must NOT appear in the rendered DOM."
                }
            },
            "additionalProperties": false
        }),
        Effect::NonIdempotentEffect,
    )
}

pub(crate) fn find_headless_browser() -> Option<PathBuf> {
    if let Some(env_bin) = std::env::var_os("RECODE_CHROME_BIN").map(PathBuf::from)
        && env_bin.is_file()
    {
        return Some(env_bin);
    }
    for candidate in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    for bin in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "brave-browser",
        "msedge",
    ] {
        if let Ok(found) = which::which(bin) {
            return Some(found);
        }
    }
    None
}

pub(crate) fn validate_loopback_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("URL must include http:// or https://".into());
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return Err("verify_ui only supports http:// or https:// loopback URLs".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("invalid URL authority (credentials are refused)".into());
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed
            .split_once(']')
            .map(|(h, _)| format!("[{h}]"))
            .unwrap_or_default()
    } else {
        authority
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") {
        return Err(format!(
            "verify_ui refuses non-loopback host `{host}` (only `127.0.0.1`, `localhost`, or `[::1]` are allowed)"
        ));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn resolve_target(
    project: &Path,
    raw: Option<&str>,
) -> Result<(String, Option<PathBuf>, String), String> {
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
                return Ok((
                    format!("file://{}", canon.display()),
                    Some(canon),
                    candidate.to_owned(),
                ));
            }
        }
        return Err(
            "No `index.html` found automatically; pass `target` as a project-relative `.html` path or `http://127.0.0.1:PORT` URL."
                .into(),
        );
    };

    if t.contains("://") {
        let valid = validate_loopback_http_url(t)?;
        return Ok((valid.clone(), None, valid));
    }

    let rel_clean = t.trim_start_matches("./");
    let rel = Path::new(rel_clean);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(c, Component::ParentDir | Component::RootDir)
                || matches!(c, Component::Normal(s) if s == ".git")
        })
    {
        return Err("Relative HTML path must stay inside the workspace.".into());
    }
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "html" | "htm" | "svg") {
        return Err("Local verify_ui file must be `.html`, `.htm`, or `.svg`.".into());
    }
    let joined = project.join(rel);
    let canon = joined
        .canonicalize()
        .map_err(|_| format!("File `{rel_clean}` does not exist in workspace."))?;
    let canon_proj = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    if !canon.starts_with(&canon_proj) {
        return Err("Target file resolves outside the workspace.".into());
    }
    Ok((
        format!("file://{}", canon.display()),
        Some(canon),
        rel_clean.to_owned(),
    ))
}

/// The page as `browser` shows it, and what the page wrote to the console. An `Err` says why it is not known.
async fn rendered(
    browser: &Path,
    profile: Option<&str>,
    url: &str,
) -> Result<(String, String), String> {
    let mut command = Command::new(browser);
    command.args([
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--dump-dom",
    ]);
    command.args(profile).arg(url);
    let output = async {
        let program = Program::listened_to(&mut command)?.whole(MOST_OF_A_PAGE);
        program.output_within(&[], BROWSER_TIMEOUT).await
    };
    let output = output.await.map_err(|error: RunError| error.to_string())?;
    if !output.status.success() {
        return Err(format!("the browser failed ({})", output.status));
    }
    let said = [output.stdout, output.stderr].map(|said| String::from_utf8_lossy(&said).into());
    let [page, console] = said;
    Ok((page, console))
}

pub(crate) fn evaluate_dom_and_console(
    html: &str,
    stderr_log: &str,
    is_svg: bool,
    expect_text: &[String],
    forbid_text: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let low = html.to_ascii_lowercase();

    if html.trim().len() < 24 || low.contains("<body></body>") {
        errors.push("Rendered document body is empty or blank.".into());
    }
    if !is_svg {
        if !low.contains("<title>") || low.contains("<title></title>") {
            warnings.push("Document is missing a non-empty `<title>`.".into());
        }
        if !low.contains("name=\"viewport\"") && !low.contains("name='viewport'") {
            warnings.push("Document is missing `<meta name=\"viewport\">`.".into());
        }
    }

    for marker in [
        "uncaught typeerror",
        "uncaught referenceerror",
        "uncaught syntaxerror",
        "cannot read properties of undefined",
        "cannot read properties of null",
        "internal server error",
    ] {
        if low.contains(marker) {
            errors.push(format!("Rendered DOM contains error text `{marker}`."));
        }
    }

    for line in stderr_log.lines() {
        let low_line = line.to_ascii_lowercase();
        if (low_line.contains("console") && low_line.contains("error"))
            || low_line.contains("uncaught ")
        {
            let clipped: String = redact_string(line.trim()).0.chars().take(180).collect();
            errors.push(format!("Browser console error: {clipped}"));
            if errors.len() >= 10 {
                break;
            }
        }
    }

    for exp in expect_text.iter().take(MAX_ASSERTIONS) {
        let needle = exp.trim();
        if !needle.is_empty() && !low.contains(&needle.to_ascii_lowercase()) {
            errors.push(format!(
                "Expected text `{needle}` not found in rendered DOM."
            ));
        }
    }
    for bad in forbid_text.iter().take(MAX_ASSERTIONS) {
        let needle = bad.trim();
        if !needle.is_empty() && low.contains(&needle.to_ascii_lowercase()) {
            errors.push(format!(
                "Forbidden text `{needle}` appeared in rendered DOM."
            ));
        }
    }
    (errors, warnings)
}

impl Agent {
    pub(crate) async fn call_verify_ui(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let parsed: VerifyUiInput = match serde_json::from_value(call.input.clone()) {
            Ok(v) => v,
            Err(e) => return Ok(ToolOutput::error(format!("invalid verify_ui input: {e}"))),
        };

        let (target_url, local_file, display_target) =
            match resolve_target(&self.root, parsed.target.as_deref()) {
                Ok(v) => v,
                Err(msg) => return Ok(ToolOutput::error(msg)),
            };

        let captures_dir = self.root.join(".recode/captures");
        let mut facts = CallFacts::default();
        if let Some(ref lf) = local_file {
            facts.reads.push(lf.clone());
        } else {
            facts.urls.push(target_url.clone());
        }
        facts.writes.push(captures_dir.clone());

        let (can_ask, approvals) = gate_channels;
        let request = GateRequest::new(call, spec, &facts);
        let refused = self
            .admit(request, (can_ask, approvals), ask, cancel)
            .await?;
        if let Some(refused) = refused {
            return Ok(refused);
        }

        let viewports: &[(&str, &str)] = match parsed.viewport.as_deref().unwrap_or("desktop") {
            "mobile" => &[("mobile", "390,844")],
            "both" => &[("desktop", "1280,800"), ("mobile", "390,844")],
            _ => &[("desktop", "1280,800")],
        };

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let browser = find_headless_browser();
        let steps = parsed.steps.unwrap_or_default();
        let mut screenshots = Vec::new();
        let mut video_capture: Option<String> = None;
        let mut step_logs: Vec<String> = Vec::new();
        let mut cdp_errors: Vec<String> = Vec::new();
        let mut dom_html = String::new();
        let mut stderr_log = String::new();
        // Why the page as the browser shows it is not known.
        let mut unread = None;

        if let Some(ref bin) = browser {
            if !steps.is_empty() {
                let primary_vp = if parsed.viewport.as_deref() == Some("mobile") {
                    "mobile"
                } else {
                    "desktop"
                };
                let flow =
                    cdp::execute_cdp_flow(bin, &target_url, primary_vp, &steps, &captures_dir, ts);
                let flow = tokio::select! {
                    flow = Box::pin(flow) => flow,
                    () = cancelled(cancel) => return Ok(ToolOutput::error(CANCELLED)),
                };
                match flow {
                    Ok(flow) => {
                        dom_html = flow.dom_html;
                        screenshots = flow.screenshots;
                        video_capture = flow.video_capture;
                        step_logs = flow.step_logs;
                        cdp_errors = flow.runtime_errors;
                    }
                    Err(e) => {
                        cdp_errors.push(format!("Interactive CDP flow failed: {e}"));
                    }
                }
            } else {
                let _ = fs::create_dir_all(&captures_dir);
                let temp_profile = recode_tools::private_tempdir("recode-verify-ui-", None).ok();
                let profile_arg = temp_profile
                    .as_ref()
                    .map(|d| format!("--user-data-dir={}", d.path().display()));

                for (vp_name, vp_size) in viewports {
                    let fname = format!("verify-ui-{vp_name}-{ts}.png");
                    let shot_abs = captures_dir.join(&fname);
                    let shot_arg = format!("--screenshot={}", shot_abs.display());
                    let size_arg = format!("--window-size={vp_size}");
                    let mut cmd = Command::new(bin);
                    cmd.args([
                        "--headless=new",
                        "--disable-gpu",
                        "--hide-scrollbars",
                        "--no-first-run",
                        "--no-default-browser-check",
                        "--enable-logging=stderr",
                        &size_arg,
                        &shot_arg,
                    ]);
                    if let Some(ref p) = profile_arg {
                        cmd.arg(p);
                    }
                    cmd.arg(&target_url);
                    let shot = output_unless(&mut cmd, cancelled(cancel), BROWSER_TIMEOUT).await;
                    if matches!(shot, Ok(None)) {
                        return Ok(ToolOutput::error(CANCELLED));
                    }
                    if let Ok(Some(out)) = shot {
                        stderr_log.push_str(&String::from_utf8_lossy(&out.stderr));
                        if shot_abs.is_file() {
                            screenshots.push(format!(".recode/captures/{fname}"));
                        }
                    }
                }

                let page = tokio::select! {
                    page = rendered(bin, profile_arg.as_deref(), &target_url) => page,
                    () = cancelled(cancel) => return Ok(ToolOutput::error(CANCELLED)),
                };
                match page {
                    Ok((page, console)) => {
                        dom_html = page;
                        stderr_log.push_str(&console);
                    }
                    Err(why) => unread = Some(why),
                }
            }
        } else if !steps.is_empty() {
            cdp_errors.push(
                "Interactive `steps` require a local Chrome/Chromium/Brave/Edge binary.".into(),
            );
        }

        if dom_html.is_empty()
            && let Some(ref lf) = local_file
            && let Ok(raw) = fs::read_to_string(lf)
        {
            dom_html = raw;
        }

        if dom_html.is_empty() && screenshots.is_empty() {
            return Ok(ToolOutput::error(format!(
                "exit code 1\nverify_ui could not render `{display_target}` (ensure the local server is listening or headless Chrome/Chromium is installed)."
            )));
        }

        let is_svg = display_target.to_ascii_lowercase().ends_with(".svg");
        let expect_list = parsed.expect_text.unwrap_or_default();
        let forbid_list = parsed.forbid_text.unwrap_or_default();
        let (mut errors, mut warnings) =
            evaluate_dom_and_console(&dom_html, &stderr_log, is_svg, &expect_list, &forbid_list);
        errors.splice(0..0, cdp_errors);
        if let Some(why) = unread {
            let said = format!("The page as the browser shows it was not checked: {why}.");
            if expect_list.is_empty() && forbid_list.is_empty() {
                warnings.push(said);
            } else {
                errors.push(said);
            }
        }

        let passed = errors.is_empty();
        let exit_code = if passed { 0 } else { 1 };
        let mode_label = if !steps.is_empty() && browser.is_some() {
            "interactive headless CDP flow"
        } else if browser.is_some() && !screenshots.is_empty() {
            "headless Chromium render"
        } else {
            "static DOM verification (no headless browser binary detected)"
        };

        let mut lines = vec![
            format!("exit code {exit_code}"),
            format!(
                "verify_ui ({mode_label}) for `{display_target}`: {}",
                if passed { "PASSED" } else { "FAILED" }
            ),
        ];
        for step_msg in &step_logs {
            lines.push(step_msg.clone());
        }
        if let Some(ref vid) = video_capture {
            lines.push(format!("Captured inline E2E video: {vid}"));
        }
        for shot in &screenshots {
            lines.push(format!("Captured viewport proof: {shot}"));
        }
        for err in &errors {
            lines.push(format!("ERROR: {err}"));
        }
        for warn in &warnings {
            lines.push(format!("WARN: {warn}"));
        }

        let summary = redact_string(&lines.join("\n")).0;
        let payload = json!({
            "passed": passed,
            "target": display_target,
            "headless_browser": browser.is_some() && !screenshots.is_empty(),
            "steps_executed": step_logs,
            "video": video_capture,
            "screenshots": screenshots,
            "errors": errors,
            "warnings": warnings,
        });
        if passed {
            Ok(ToolOutput::ok(summary).with_data(payload))
        } else {
            let mut out = ToolOutput::error(summary);
            out.data = payload;
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_ui_blocks_non_loopback_urls_and_parent_traversal() {
        assert!(validate_loopback_http_url("http://127.0.0.1:5173/app").is_ok());
        assert!(validate_loopback_http_url("http://localhost:3000/").is_ok());
        assert!(validate_loopback_http_url("https://evil.example.com/").is_err());
        assert!(validate_loopback_http_url("http://192.168.1.10:8080/").is_err());

        let tmp = tempfile::tempdir().unwrap();
        assert!(resolve_target(tmp.path(), Some("../secret.html")).is_err());
    }

    /// A text in the middle of a long page is a text of the page.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_long_page_is_read_whole() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let browser = folder.path().join("browser");
        let filler = "head -c 1500000 /dev/zero | tr '\\0' x";
        let script = format!("#!/bin/sh\n{filler}; printf 'Payment failed'; {filler}\n");
        fs::write(&browser, script).unwrap();
        fs::set_permissions(&browser, fs::Permissions::from_mode(0o755)).unwrap();
        let (page, _) = rendered(&browser, None, "http://127.0.0.1:1/")
            .await
            .unwrap();
        let forbidden = ["Payment failed".to_owned()];
        let (errors, _) = evaluate_dom_and_console(&page, "", false, &[], &forbidden);
        assert_eq!(errors.len(), 1, "{errors:?}");
        fs::write(&browser, "#!/bin/sh\nexit 3\n").unwrap();
        let why = rendered(&browser, None, "http://127.0.0.1:1/").await;
        assert!(why.unwrap_err().contains("the browser failed"));
    }

    #[test]
    fn evaluate_dom_catches_console_errors_and_missing_expected_copy() {
        let html = "<!doctype html><html><head><title>App</title><meta name=\"viewport\" content=\"width=device-width\"></head><body><h1>Dashboard Ready</h1></body></html>";
        let (errs_ok, warns_ok) = evaluate_dom_and_console(
            html,
            "",
            false,
            &["Dashboard Ready".into()],
            &["500 Error".into()],
        );
        assert!(errs_ok.is_empty());
        assert!(warns_ok.is_empty());

        let (errs_bad, _) = evaluate_dom_and_console(
            html,
            "[1219/120000:INFO:CONSOLE(42)] \"Uncaught TypeError: x is undefined\"",
            false,
            &["Checkout Button".into()],
            &[],
        );
        assert_eq!(errs_bad.len(), 2);
    }
}
