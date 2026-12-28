//! Built-in loopback-only autonomous UI & DOM verification tool (`verify_ui`).
//!
//! Renders a project-relative `.html`/`.htm`/`.svg` file or local loopback URL
//! (`http://127.0.0.1:<port>/...` or `http://localhost:<port>/...`) at desktop (`1280×800`) and/or
//! mobile (`390×844`) viewports using headless Chrome/Chromium when installed (falling back
//! honestly to deterministic HTML/script/asset inspection when no headless browser is present),
//! captures viewport PNGs into `<project>/.recode/captures/` for inline Chat playback, and flags
//! uncaught JS/console errors, blank documents, missing expected copy, or forbidden error text.
//! [`recode_tools::browser`] keeps the browser from what is outside the project.

use crate::check_run::cancelled;
use crate::{Agent, AgentError, ApprovalRequest};
use recode_core::paths::Dirs;
use recode_core::{
    Answer, CallFacts, CancellationToken, Effect, Question, ToolCall, ToolOutput, ToolSpec,
};
use recode_gate::GateRequest;
use recode_tape::redact::redact_string;
use recode_tools::PageFiles;
use recode_tools::browser::{address_of, find_headless_browser, project_page};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

#[path = "verify_ui_cdp.rs"]
mod cdp;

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

/// What is to be checked: its address, its file if it is one, and its name for the person.
pub(crate) fn resolve_target(
    project: &Path,
    raw: Option<&str>,
) -> Result<(String, Option<PathBuf>, String), String> {
    let asked = raw.map(str::trim).filter(|asked| !asked.is_empty());
    if let Some(address) = asked.filter(|asked| asked.contains("://")) {
        let address = validate_loopback_http_url(address)?;
        return Ok((address.clone(), None, address));
    }
    let (file, name) = project_page(project, asked)?;
    Ok((address_of(&file)?, Some(file), name))
}

pub(crate) fn evaluate_dom_and_console(
    html: &str,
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
    /// Where a browser that looks at a page has its profile.
    pub(crate) fn browser_profiles(&self) -> Result<PathBuf, String> {
        let home = |name: &str| match name {
            "HOME" => self.home.to_str().map(str::to_owned),
            _ => std::env::var(name).ok(),
        };
        let dirs = Dirs::resolve(home).map_err(|error| error.to_string())?;
        Ok(dirs.browser_profiles())
    }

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

        let mut facts = CallFacts::default();
        if let Some(ref lf) = local_file {
            facts.reads.push(lf.clone());
        } else {
            facts.urls.push(target_url.clone());
        }
        facts.writes.push(self.root.join(cdp::CAPTURES));

        let (can_ask, approvals) = gate_channels;
        let request = GateRequest::new(call, spec, &facts);
        let refused = self
            .admit(request, (can_ask, approvals), ask, cancel)
            .await?;
        if let Some(refused) = refused {
            return Ok(refused);
        }

        let views = match parsed.viewport.as_deref() {
            Some("mobile") => &[cdp::MOBILE][..],
            Some("both") => &[cdp::DESKTOP, cdp::MOBILE],
            _ => &[cdp::DESKTOP],
        };

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let browser = find_headless_browser(&self.root);
        let steps = parsed.steps.unwrap_or_default();
        let mut seen = cdp::CdpFlowOutcome::default();
        // Why the page as the browser shows it is not known.
        let mut unread = None;

        if let Some(ref bin) = browser {
            let profiles = match self.browser_profiles() {
                Ok(profiles) => profiles,
                Err(why) => return Ok(ToolOutput::error(format!("verify_ui: {why}"))),
            };
            let visit = cdp::Visit {
                bin,
                project: &self.root,
                profiles: &profiles,
                address: &target_url,
                ts,
            };
            let visited = async {
                if steps.is_empty() {
                    return visit.look(views).await;
                }
                match visit.take(&views[0], &steps).await {
                    Ok(seen) => (seen, None),
                    Err(why) => {
                        let mut seen = cdp::CdpFlowOutcome::default();
                        let failed = format!("Interactive CDP flow failed: {why}");
                        seen.runtime_errors.push(failed);
                        (seen, None)
                    }
                }
            };
            (seen, unread) = tokio::select! {
                visited = Box::pin(visited) => visited,
                () = cancelled(cancel) => return Ok(ToolOutput::error(CANCELLED)),
            };
        } else if !steps.is_empty() {
            seen.runtime_errors.push(
                "Interactive `steps` require a local Chrome/Chromium/Brave/Edge binary.".into(),
            );
        }
        let cdp::CdpFlowOutcome {
            mut dom_html,
            screenshots,
            video_capture,
            runtime_errors,
            step_logs,
        } = seen;
        let is_read = !dom_html.is_empty();
        if !is_read
            && let Some(ref file) = local_file
            && let Ok(files) = PageFiles::of(&self.root)
            && let Ok(raw) = files.read(file, MOST_OF_A_PAGE)
        {
            dom_html = String::from_utf8_lossy(&raw).into_owned();
        }

        if dom_html.is_empty() && screenshots.is_empty() {
            let why = unread.as_ref().or(runtime_errors.first());
            let why = why.map(|why| format!(": {why}")).unwrap_or_default();
            let said = format!(
                "exit code 1\nverify_ui could not render `{display_target}`{why} (ensure the local server is listening or headless Chrome/Chromium is installed)."
            );
            return Ok(ToolOutput::error(redact_string(&said).0));
        }

        let is_svg = display_target.to_ascii_lowercase().ends_with(".svg");
        let expect_list = parsed.expect_text.unwrap_or_default();
        let forbid_list = parsed.forbid_text.unwrap_or_default();
        let (mut errors, mut warnings) =
            evaluate_dom_and_console(&dom_html, is_svg, &expect_list, &forbid_list);
        errors.splice(0..0, runtime_errors);
        match unread {
            Some(why) if is_read => warnings.push(format!("The check is not complete: {why}.")),
            Some(why) => {
                let said = format!("The page as the browser shows it was not checked: {why}.");
                if expect_list.is_empty() && forbid_list.is_empty() {
                    warnings.push(said);
                } else {
                    errors.push(said);
                }
            }
            None => {}
        }
        let clean = |said: Vec<String>| -> Vec<String> {
            said.iter().map(|said| redact_string(said).0).collect()
        };
        let (errors, warnings) = (clean(errors), clean(warnings));

        let passed = errors.is_empty();
        let exit_code = if passed { 0 } else { 1 };
        let mode_label = if !steps.is_empty() && browser.is_some() {
            "interactive headless CDP flow"
        } else if browser.is_some() && !screenshots.is_empty() {
            "headless Chromium render"
        } else if browser.is_some() {
            "static DOM verification (the browser did not show the page)"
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

    #[test]
    fn evaluate_dom_catches_console_errors_and_missing_expected_copy() {
        let html = "<!doctype html><html><head><title>App</title><meta name=\"viewport\" content=\"width=device-width\"></head><body><h1>Dashboard Ready</h1></body></html>";
        let (errs_ok, warns_ok) = evaluate_dom_and_console(
            html,
            false,
            &["Dashboard Ready".into()],
            &["500 Error".into()],
        );
        assert!(errs_ok.is_empty());
        assert!(warns_ok.is_empty());

        let failed = html.replace("Dashboard Ready", "Uncaught TypeError: x is undefined");
        let (errs_bad, _) =
            evaluate_dom_and_console(&failed, false, &["Checkout Button".into()], &[]);
        assert_eq!(errs_bad.len(), 2);
    }
}
