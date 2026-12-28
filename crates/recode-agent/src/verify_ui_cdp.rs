//! What `verify_ui` does with a page in the browser: it looks at it, or takes the steps it was given (`click`, `fill`,
//! `press`, `wait_for`, `assert_text`, `screenshot`). Pictures of it are kept in `.recode/captures/`, and with `ffmpeg`
//! those of the steps become a film.
//!
//! [`recode_tools::browser`] starts the browser and keeps it from what is outside the project.

use recode_gate::programs::output_within;
use recode_tools::browser::{self, Browser, BrowserError};
use recode_tools::{installed_program, write_bytes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;

const MAX_STEPS: usize = 16;
pub(crate) const CAPTURES: &str = ".recode/captures";
/// How long a page may take in one view.
const LONGEST_LOOK: Duration = Duration::from_secs(18);
/// How long a page is waited for that is only looked at.
const LONGEST_LOAD: Duration = Duration::from_secs(10);
/// Steps begin after this time in any case. They can wait for what they need.
const LONGEST_LOAD_BEFORE_STEPS: Duration = Duration::from_secs(3);
/// How long joining the frames to a film may take.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(12);

/// A size to look at a page in.
pub(crate) struct View {
    name: &'static str,
    size: (u32, u32),
    is_mobile: bool,
}

pub(crate) const DESKTOP: View = View {
    name: "desktop",
    size: (1280, 800),
    is_mobile: false,
};
pub(crate) const MOBILE: View = View {
    name: "mobile",
    size: (390, 844),
    is_mobile: true,
};

/// A page, and what it is looked at with.
pub(crate) struct Visit<'a> {
    pub bin: &'a Path,
    pub project: &'a Path,
    /// Where the browser has its profile.
    pub profiles: &'a Path,
    pub address: &'a str,
    /// In the names of its pictures, so that each visit has its own.
    pub ts: u128,
}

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

/// What a visit showed.
#[derive(Default)]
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

/// The pictures of one visit.
struct Pictures<'a> {
    visit: &'a Visit<'a>,
    frames: Vec<Vec<u8>>,
    /// Where they are in the project.
    kept: Vec<String>,
}

impl Pictures<'_> {
    async fn take(&mut self, browser: &mut Browser, name: &str) -> Result<(), String> {
        let picture = browser.picture().await?;
        let kept = format!("{CAPTURES}/{name}-{}.png", self.visit.ts);
        let project = self.visit.project;
        write_bytes(project, &project.join(&kept), &picture)
            .map_err(|error| format!("cannot keep a picture of the page: {error}"))?;
        self.frames.push(picture);
        self.kept.push(kept);
        Ok(())
    }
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
    browser: &mut Browser,
    step: &UiVerifyStep,
    idx: usize,
    pictures: &mut Pictures<'_>,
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
            let res = browser.eval_js(&js).await?;
            if res.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(res
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("click failed")
                    .to_owned());
            }
            browser.wait(Duration::from_millis(120)).await;
            let name = format!("verify-step-{}-{}", idx + 1, slug_label(sel));
            pictures.take(browser, &name).await?;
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
            let res = browser.eval_js(&js).await?;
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
            let res = browser.eval_js(&js).await?;
            if res.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(res
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("press failed")
                    .to_owned());
            }
            browser.wait(Duration::from_millis(120)).await;
            Ok(format!("Step {}: pressed `{key}`", idx + 1))
        }
        "wait_for" => {
            let max_ms = step.ms.unwrap_or(2500).clamp(50, 5000);
            if step.selector.is_none() && step.value.is_none() {
                browser.wait(Duration::from_millis(max_ms)).await;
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
                if browser.eval_js(&check_js).await.ok() == Some(Value::Bool(true)) {
                    return Ok(format!("Step {}: condition satisfied", idx + 1));
                }
                browser.wait(Duration::from_millis(100)).await;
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
            if browser.eval_js(&js).await? != Value::Bool(true) {
                return Err(format!(
                    "Step {}: expected text `{expected}` not present in live DOM",
                    idx + 1
                ));
            }
            Ok(format!("Step {}: verified `{expected}`", idx + 1))
        }
        "screenshot" => {
            let lbl = step.label.as_deref().unwrap_or("capture");
            let name = format!("verify-step-{}-{}", idx + 1, slug_label(lbl));
            pictures.take(browser, &name).await?;
            Ok(format!("Step {}: captured screenshot `{lbl}`", idx + 1))
        }
        other => Err(format!(
            "Unsupported step action `{other}` (use click, fill, press, wait_for, assert_text, or screenshot)"
        )),
    }
}

/// Joins the pictures to a film. They are written once more for it, where no command can put others in their place.
async fn film_of(pictures: &Pictures<'_>) -> Option<String> {
    let Pictures { visit, frames, .. } = pictures;
    if frames.len() < 2 {
        return None;
    }
    let ffmpeg = installed_program("ffmpeg", visit.project)?;
    let folder = browser::private_folder(visit.profiles).ok()?;
    let mut list = String::new();
    for (at, frame) in frames.iter().enumerate() {
        fs::write(folder.path().join(format!("{at}.png")), frame).ok()?;
        list.push_str(&format!("file '{at}.png'\nduration 1.1\n"));
    }
    // The time of the last one counts only when another follows.
    list.push_str(&format!("file '{}.png'\n", frames.len() - 1));
    fs::write(folder.path().join("list.txt"), list).ok()?;
    let mut command = Command::new(ffmpeg);
    command.current_dir(folder.path()).args([
        "-y",
        "-f",
        "concat",
        "-i",
        "list.txt",
        "-vf",
        "scale=trunc(iw/2)*2:trunc(ih/2)*2",
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        "film.mp4",
    ]);
    let made = output_within(&mut command, FFMPEG_TIMEOUT).await.ok()?;
    if !made.status.success() {
        return None;
    }
    let film = fs::read(folder.path().join("film.mp4")).ok()?;
    let kept = format!("{CAPTURES}/verify-flow-{}.mp4", visit.ts);
    write_bytes(visit.project, &visit.project.join(&kept), &film).ok()?;
    Some(kept)
}

impl Visit<'_> {
    fn pictures(&self) -> Pictures<'_> {
        Pictures {
            visit: self,
            frames: Vec::new(),
            kept: Vec::new(),
        }
    }

    async fn browser(&self, view: &View) -> Result<Browser, BrowserError> {
        Browser::open(self.bin, self.project, self.profiles, view.size).await
    }

    /// Looks at the page in each of `views`. The second part says why that is not all, if so.
    pub(crate) async fn look(&self, views: &[View]) -> (CdpFlowOutcome, Option<String>) {
        let mut seen = CdpFlowOutcome::default();
        let mut pictures = self.pictures();
        let looked = async {
            let mut browser = self.browser(&views[0]).await?;
            for view in views {
                let looked = look_in(view, &mut browser, &mut pictures, &mut seen);
                let looked = timeout(LONGEST_LOOK, looked).await;
                seen.runtime_errors.clone_from(&browser.errors);
                looked.map_err(|_| {
                    let seconds = LONGEST_LOOK.as_secs();
                    format!("the {} view took longer than {seconds} seconds", view.name)
                })??;
            }
            Ok(())
        };
        let why = looked.await.err();
        seen.screenshots = pictures.kept;
        (seen, why)
    }

    /// Takes `steps` in the page, up to the first that fails.
    pub(crate) async fn take(
        &self,
        view: &View,
        steps: &[UiVerifyStep],
    ) -> Result<CdpFlowOutcome, String> {
        if steps.len() > MAX_STEPS {
            return Err(format!(
                "verify_ui supports at most {MAX_STEPS} steps per call"
            ));
        }
        let mut browser = self.browser(view).await?;
        browser.set_view(view.size, view.is_mobile, 2.0).await?;
        browser.go(self.address, LONGEST_LOAD_BEFORE_STEPS).await?;

        let mut pictures = self.pictures();
        let first = pictures.take(&mut browser, "verify-step-0-initial").await;
        let mut step_logs = Vec::new();
        let mut failed = None;
        for (idx, step) in steps.iter().enumerate() {
            match run_single_step(&mut browser, step, idx, &mut pictures).await {
                Ok(msg) => step_logs.push(msg),
                Err(err) => {
                    failed = Some(err);
                    break;
                }
            }
        }
        let name = format!("verify-ui-{}", view.name);
        let last = pictures.take(&mut browser, &name).await;
        let (dom_html, unread) = match browser.text().await {
            Ok(text) => (text, None),
            Err(why) => (String::new(), Some(why.into())),
        };
        let mut runtime_errors = std::mem::take(&mut browser.errors);
        let others = [first.err(), failed, last.err(), unread];
        runtime_errors.extend(others.into_iter().flatten());
        drop(browser);
        Ok(CdpFlowOutcome {
            dom_html,
            video_capture: film_of(&pictures).await,
            screenshots: pictures.kept,
            runtime_errors,
            step_logs,
        })
    }
}

async fn look_in(
    view: &View,
    browser: &mut Browser,
    pictures: &mut Pictures<'_>,
    seen: &mut CdpFlowOutcome,
) -> Result<(), String> {
    browser.set_view(view.size, view.is_mobile, 1.0).await?;
    browser.go(pictures.visit.address, LONGEST_LOAD).await?;
    if seen.dom_html.is_empty() {
        seen.dom_html = browser.text().await?;
    }
    let name = format!("verify-ui-{}", view.name);
    pictures.take(browser, &name).await
}

#[cfg(test)]
mod tests {
    use super::{selector_finder_js, slug_label};

    #[test]
    fn builds_safe_selector_js_for_css_and_text_queries() {
        let css = selector_finder_js("#submit-btn").ok().unwrap_or_default();
        assert!(css.contains("document.querySelector(\"#submit-btn\")"));

        let txt = selector_finder_js("text=Create Account")
            .ok()
            .unwrap_or_default();
        assert!(txt.contains("\"create account\""));
        assert_eq!(slug_label("text=Save & Continue!"), "text-save---continue");
    }
}
