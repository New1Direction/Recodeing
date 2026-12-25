//! Dependency-free Loopback Chrome DevTools Protocol (CDP) Driver for Multi-Step `verify_ui`
//! (`click`, `fill`, `press`, `wait_for`, `assert_text`, `screenshot`) + Inline E2E Video Stitcher.
//!
//! Connects strictly to an ephemeral `127.0.0.1:<port>` spawned by local headless Chromium
//! (`DevToolsActivePort`), speaks RFC 6455 WebSocket framing directly over `tokio::net::TcpStream`,
//! captures live `Runtime.exceptionThrown`, `console.error`, and HTTP `>= 400` responses, saves
//! step-by-step Retina PNG proofs into `.recode/captures/`, and optionally stitches multi-step
//! flows into an inline `.mp4` E2E clip via `ffmpeg` when installed.

use crate::browser::{Browser, LoopbackWs};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const MAX_STEPS: usize = 16;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UiVerifyStep {
    /// Action kind: `click`, `fill`, `press`, `wait_for`, `assert_text`, or `screenshot`.
    pub action: String,
    /// CSS selector (or `text=Button Label` for `click` / `wait_for`).
    #[serde(default)]
    pub selector: Option<String>,
    /// Input text for `fill`, key name for `press`, or expected substring for `assert_text` / `wait_for`.
    #[serde(default)]
    pub value: Option<String>,
    /// Optional step label for captured screenshot filenames or fixed wait milliseconds (`50..=5000`).
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub ms: Option<u64>,
}

pub(crate) struct CdpFlowOutcome {
    pub dom_html: String,
    pub screenshots: Vec<String>,
    pub video_capture: Option<String>,
    pub runtime_errors: Vec<String>,
    pub step_logs: Vec<String>,
}

fn slug_label(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(24)
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "step".into()
    } else {
        trimmed.to_owned()
    }
}

async fn capture_png(
    ws: &mut LoopbackWs,
    captures_dir: &Path,
    fname: &str,
) -> Result<String, String> {
    let shot = ws
        .call("Page.captureScreenshot", json!({ "format": "png" }))
        .await?;
    let b64 = shot
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| "CDP Page.captureScreenshot returned no image data".to_owned())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("PNG base64 decode failed: {e}"))?;
    fs::write(captures_dir.join(fname), &bytes)
        .map_err(|e| format!("Failed writing screenshot: {e}"))?;
    Ok(format!(".recode/captures/{fname}"))
}

fn selector_finder_js(sel: &str) -> Result<String, String> {
    let sel_json = serde_json::to_string(sel).map_err(|e| e.to_string())?;
    if let Some(label) = sel.strip_prefix("text=") {
        let needle_json =
            serde_json::to_string(&label.trim().to_ascii_lowercase()).map_err(|e| e.to_string())?;
        Ok(format!(
            "(() => {{ const n = {needle_json}; return Array.from(document.querySelectorAll('button,a,[role=\"button\"],input[type=\"submit\"],label,summary')).find(el => (el.innerText || el.value || el.textContent || '').trim().toLowerCase().includes(n)) || null; }})()"
        ))
    } else {
        Ok(format!("document.querySelector({sel_json})"))
    }
}

async fn run_single_step(
    ws: &mut LoopbackWs,
    step: &UiVerifyStep,
    idx: usize,
    ts: u128,
    captures_dir: &Path,
    abs_frames: &mut Vec<PathBuf>,
    screenshots: &mut Vec<String>,
) -> Result<String, String> {
    let action = step.action.trim().to_ascii_lowercase();
    match action.as_str() {
        "click" => {
            let sel = step
                .selector
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "step `click` requires `selector`".to_owned())?;
            let finder = selector_finder_js(sel)?;
            let sel_label = serde_json::to_string(sel).map_err(|e| e.to_string())?;
            let js = format!(
                "(() => {{ const el = {finder}; if (!el) return {{ ok: false, err: 'Element not found: ' + {sel_label} }}; if (el.disabled) return {{ ok: false, err: 'Element is disabled: ' + {sel_label} }}; el.scrollIntoView({{ block: 'center' }}); el.click(); return {{ ok: true }}; }})()"
            );
            let res = ws.eval_js(&js).await?;
            if res.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(res
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("click failed")
                    .to_owned());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
            let fname = format!("verify-step-{}-{}-{ts}.png", idx + 1, slug_label(sel));
            let rel = capture_png(ws, captures_dir, &fname).await?;
            abs_frames.push(captures_dir.join(&fname));
            screenshots.push(rel);
            Ok(format!("Step {}: clicked `{sel}`", idx + 1))
        }
        "fill" => {
            let sel = step
                .selector
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "step `fill` requires `selector`".to_owned())?;
            let val = step.value.as_deref().unwrap_or("");
            let finder = selector_finder_js(sel)?;
            let sel_label = serde_json::to_string(sel).map_err(|e| e.to_string())?;
            let val_json = serde_json::to_string(val).map_err(|e| e.to_string())?;
            let js = format!(
                "(() => {{ const el = {finder}; if (!el) return {{ ok: false, err: 'Input not found: ' + {sel_label} }}; el.focus(); const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; const desc = Object.getOwnPropertyDescriptor(proto, 'value'); if (desc && desc.set) desc.set.call(el, {val_json}); else el.value = {val_json}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return {{ ok: true }}; }})()"
            );
            let res = ws.eval_js(&js).await?;
            if res.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(res
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("fill failed")
                    .to_owned());
            }
            Ok(format!("Step {}: filled `{sel}`", idx + 1))
        }
        "press" => {
            let key = step.value.as_deref().unwrap_or("Enter");
            let key_json = serde_json::to_string(key).map_err(|e| e.to_string())?;
            let target_expr = match step.selector.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(sel) => selector_finder_js(sel)?,
                None => "document.activeElement || document.body".into(),
            };
            let js = format!(
                "(() => {{ const el = {target_expr}; if (!el) return {{ ok: false, err: 'Target for press not found' }}; el.dispatchEvent(new KeyboardEvent('keydown', {{ key: {key_json}, bubbles: true, cancelable: true }})); el.dispatchEvent(new KeyboardEvent('keyup', {{ key: {key_json}, bubbles: true }})); if ({key_json} === 'Enter' && el.form && el.form.requestSubmit) el.form.requestSubmit(); return {{ ok: true }}; }})()"
            );
            let res = ws.eval_js(&js).await?;
            if res.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(res
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("press failed")
                    .to_owned());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
            Ok(format!("Step {}: pressed `{key}`", idx + 1))
        }
        "wait_for" => {
            let max_ms = step.ms.unwrap_or(2500).clamp(50, 5000);
            if step.selector.is_none() && step.value.is_none() {
                tokio::time::sleep(Duration::from_millis(max_ms)).await;
                return Ok(format!("Step {}: waited {max_ms}ms", idx + 1));
            }
            let check_js = if let Some(sel) = step.selector.as_deref() {
                let finder = selector_finder_js(sel)?;
                format!("Boolean({finder})")
            } else {
                let needle = serde_json::to_string(
                    &step.value.as_deref().unwrap_or("").to_ascii_lowercase(),
                )
                .map_err(|e| e.to_string())?;
                format!(
                    "(document.documentElement.innerText || document.documentElement.textContent || '').toLowerCase().includes({needle})"
                )
            };
            let rounds = (max_ms / 100).max(1);
            for _ in 0..rounds {
                if ws.eval_js(&check_js).await.ok() == Some(Value::Bool(true)) {
                    return Ok(format!("Step {}: condition satisfied", idx + 1));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(format!("Step {}: timed out waiting ({max_ms}ms)", idx + 1))
        }
        "assert_text" => {
            let expected = step
                .value
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "step `assert_text` requires `value`".to_owned())?;
            let needle =
                serde_json::to_string(&expected.to_ascii_lowercase()).map_err(|e| e.to_string())?;
            let js = format!(
                "(document.documentElement.innerText || document.documentElement.textContent || '').toLowerCase().includes({needle})"
            );
            if ws.eval_js(&js).await? != Value::Bool(true) {
                return Err(format!(
                    "Step {}: expected text `{expected}` not present in live DOM",
                    idx + 1
                ));
            }
            Ok(format!("Step {}: verified `{expected}`", idx + 1))
        }
        "screenshot" => {
            let lbl = step.label.as_deref().unwrap_or("capture");
            let fname = format!("verify-step-{}-{}-{ts}.png", idx + 1, slug_label(lbl));
            let rel = capture_png(ws, captures_dir, &fname).await?;
            abs_frames.push(captures_dir.join(&fname));
            screenshots.push(rel);
            Ok(format!("Step {}: captured screenshot `{lbl}`", idx + 1))
        }
        other => Err(format!(
            "Unsupported step action `{other}` (use click, fill, press, wait_for, assert_text, or screenshot)"
        )),
    }
}

async fn maybe_stitch_mp4(frames: &[PathBuf], captures_dir: &Path, ts: u128) -> Option<String> {
    if frames.len() < 2 {
        return None;
    }
    let ffmpeg = which::which("ffmpeg").ok()?;
    let concat_list = captures_dir.join(format!(".concat-{ts}.txt"));
    let mut manifest = String::new();
    for f in frames {
        let escaped = f.display().to_string().replace('\'', "'\\''");
        manifest.push_str(&format!("file '{escaped}'\nduration 1.1\n"));
    }
    if let Some(last) = frames.last() {
        let escaped = last.display().to_string().replace('\'', "'\\''");
        manifest.push_str(&format!("file '{escaped}'\n"));
    }
    fs::write(&concat_list, manifest).ok()?;
    let out_name = format!("verify-flow-{ts}.mp4");
    let out_abs = captures_dir.join(&out_name);
    let status = tokio::time::timeout(
        Duration::from_secs(12),
        Command::new(ffmpeg)
            .args(["-y", "-f", "concat", "-safe", "0", "-i"])
            .arg(&concat_list)
            .args([
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(&out_abs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    )
    .await
    .ok()?
    .ok()?;
    let _ = fs::remove_file(&concat_list);
    (status.success() && out_abs.is_file()).then(|| format!(".recode/captures/{out_name}"))
}

pub(crate) async fn execute_cdp_flow(
    browser_bin: &Path,
    target_url: &str,
    viewport: &str,
    steps: &[UiVerifyStep],
    captures_dir: &Path,
    ts: u128,
) -> Result<CdpFlowOutcome, String> {
    if steps.len() > MAX_STEPS {
        return Err(format!(
            "verify_ui supports at most {MAX_STEPS} steps per call"
        ));
    }
    let _ = fs::create_dir_all(captures_dir);
    let (width, height, is_mobile) = if viewport == "mobile" {
        (390, 844, true)
    } else {
        (1280, 800, false)
    };
    let mut browser = Browser::open(browser_bin, width, height).await?;
    let ws = &mut browser.ws;
    ws.set_view(width, height, is_mobile, 2.0).await;
    ws.go(target_url).await?;

    let mut screenshots = Vec::new();
    let mut abs_frames = Vec::new();
    let mut step_logs = Vec::new();

    let init_name = format!("verify-step-0-initial-{ts}.png");
    if let Ok(rel) = capture_png(ws, captures_dir, &init_name).await {
        abs_frames.push(captures_dir.join(&init_name));
        screenshots.push(rel);
    }

    for (idx, step) in steps.iter().enumerate() {
        match run_single_step(
            ws,
            step,
            idx,
            ts,
            captures_dir,
            &mut abs_frames,
            &mut screenshots,
        )
        .await
        {
            Ok(msg) => step_logs.push(msg),
            Err(err) => {
                ws.runtime_errors.push(err);
                break;
            }
        }
    }

    let final_name = format!("verify-ui-{viewport}-{ts}.png");
    if let Ok(rel) = capture_png(ws, captures_dir, &final_name).await {
        abs_frames.push(captures_dir.join(&final_name));
        screenshots.push(rel);
    }

    let dom_html = ws
        .eval_js("document.documentElement ? document.documentElement.outerHTML : ''")
        .await
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();

    let runtime_errors = std::mem::take(&mut ws.runtime_errors);
    drop(browser);
    let video_capture = maybe_stitch_mp4(&abs_frames, captures_dir, ts).await;

    Ok(CdpFlowOutcome {
        dom_html,
        screenshots,
        video_capture,
        runtime_errors,
        step_logs,
    })
}

#[cfg(test)]
mod tests {
    use super::{LoopbackWs, selector_finder_js, slug_label};

    #[test]
    fn builds_safe_selector_js_for_css_and_text_queries() {
        let css = selector_finder_js("#submit-btn").ok().unwrap_or_default();
        assert!(css.contains("document.querySelector(\"#submit-btn\")"));

        let txt = selector_finder_js("text=Create Account")
            .ok()
            .unwrap_or_default();
        assert!(txt.contains("\"create account\""));
        assert_eq!(slug_label("text=Save & Continue!"), "text-save---continue");
        let _ = std::mem::size_of::<LoopbackWs>();
    }
}
