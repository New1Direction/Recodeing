//! Dependency-free Loopback Chrome DevTools Protocol (CDP) Driver for Multi-Step `verify_ui`
//! (`click`, `fill`, `press`, `wait_for`, `assert_text`, `screenshot`) + Inline E2E Video Stitcher.
//!
//! Connects strictly to an ephemeral `127.0.0.1:<port>` spawned by local headless Chromium
//! (`DevToolsActivePort`), speaks RFC 6455 WebSocket framing directly over `tokio::net::TcpStream`,
//! captures live `Runtime.exceptionThrown`, `console.error`, and HTTP `>= 400` responses, saves
//! step-by-step Retina PNG proofs into `.recode/captures/`, and optionally stitches multi-step
//! flows into an inline `.mp4` E2E clip via `ffmpeg` when installed.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;

const MAX_STEPS: usize = 16;
const CDP_CMD_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;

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

struct LoopbackWs {
    stream: TcpStream,
    read_buf: Vec<u8>,
    next_id: u64,
    pub runtime_errors: Vec<String>,
}

impl LoopbackWs {
    async fn connect(port: u16, ws_path: &str) -> Result<Self, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| format!("CDP TCP connect failed: {e}"))?;
        let mut rand_key = [0u8; 16];
        let _ = getrandom::fill(&mut rand_key);
        let ws_key = base64::engine::general_purpose::STANDARD.encode(rand_key);
        let req = format!(
            "GET {ws_path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("CDP handshake write failed: {e}"))?;

        let mut buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 512];
        let header_end = loop {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("CDP handshake read failed: {e}"))?;
            if n == 0 {
                return Err("CDP closed before WebSocket upgrade".into());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 16 * 1024 {
                return Err("CDP handshake header exceeded 16 KiB".into());
            }
        };
        let head_str = String::from_utf8_lossy(&buf[..header_end]);
        if !head_str.starts_with("HTTP/1.1 101") {
            return Err(format!(
                "CDP rejected WebSocket upgrade: {}",
                head_str.lines().next().unwrap_or("unknown")
            ));
        }
        let leftover = buf[header_end..].to_vec();
        Ok(Self {
            stream,
            read_buf: leftover,
            next_id: 1,
            runtime_errors: Vec::new(),
        })
    }

    async fn send_text(&mut self, text: &str) -> Result<(), String> {
        let payload = text.as_bytes();
        let mut mask = [0u8; 4];
        let _ = getrandom::fill(&mut mask);
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x81); // FIN + text frame
        if payload.len() < 126 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .await
            .map_err(|e| format!("CDP frame write failed: {e}"))
    }

    async fn ensure_bytes(&mut self, needed: usize) -> Result<(), String> {
        let mut tmp = [0u8; 8192];
        while self.read_buf.len() < needed {
            let n = self
                .stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("CDP frame read failed: {e}"))?;
            if n == 0 {
                return Err("CDP socket closed unexpectedly".into());
            }
            self.read_buf.extend_from_slice(&tmp[..n]);
        }
        Ok(())
    }

    async fn recv_text(&mut self) -> Result<String, String> {
        loop {
            self.ensure_bytes(2).await?;
            let b0 = self.read_buf[0];
            let b1 = self.read_buf[1];
            let opcode = b0 & 0x0F;
            let masked = (b1 & 0x80) != 0;
            let len_code = (b1 & 0x7F) as usize;
            let mut offset = 2usize;
            let payload_len = if len_code < 126 {
                len_code
            } else if len_code == 126 {
                self.ensure_bytes(4).await?;
                offset = 4;
                u16::from_be_bytes([self.read_buf[2], self.read_buf[3]]) as usize
            } else {
                self.ensure_bytes(10).await?;
                offset = 10;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&self.read_buf[2..10]);
                usize::try_from(u64::from_be_bytes(arr))
                    .map_err(|_| "CDP frame too large".to_owned())?
            };
            if payload_len > MAX_WS_FRAME_BYTES {
                return Err("CDP frame exceeded 16 MiB cap".into());
            }
            let mask_bytes = if masked { 4 } else { 0 };
            let total = offset + mask_bytes + payload_len;
            self.ensure_bytes(total).await?;

            let mut data = self.read_buf[offset + mask_bytes..total].to_vec();
            if masked {
                let m = [
                    self.read_buf[offset],
                    self.read_buf[offset + 1],
                    self.read_buf[offset + 2],
                    self.read_buf[offset + 3],
                ];
                for (i, byte) in data.iter_mut().enumerate() {
                    *byte ^= m[i & 3];
                }
            }
            self.read_buf.drain(..total);

            match opcode {
                0x1 => {
                    return String::from_utf8(data)
                        .map_err(|_| "CDP sent non-UTF8 text frame".to_owned());
                }
                0x8 => return Err("CDP closed WebSocket session".into()),
                0x9 => {
                    // Ping -> send masked Pong
                    let mut pong = vec![0x8A, 0x80, 0, 0, 0, 0];
                    if data.len() < 125 {
                        pong[1] = 0x80 | (data.len() as u8);
                        pong.extend_from_slice(&data);
                    }
                    let _ = self.stream.write_all(&pong).await;
                }
                _ => {}
            }
        }
    }

    fn record_event(&mut self, msg: &Value) {
        if self.runtime_errors.len() >= 16 {
            return;
        }
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = msg.get("params").unwrap_or(&Value::Null);
        match method {
            "Runtime.exceptionThrown" => {
                let text = params
                    .pointer("/exceptionDetails/exception/description")
                    .or_else(|| params.pointer("/exceptionDetails/text"))
                    .and_then(Value::as_str)
                    .unwrap_or("Uncaught JS exception");
                self.runtime_errors
                    .push(format!("Uncaught exception: {}", first_line(text)));
            }
            "Runtime.consoleAPICalled" => {
                if params.get("type").and_then(Value::as_str) == Some("error") {
                    let joined = params
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|a| {
                                    a.get("value")
                                        .and_then(Value::as_str)
                                        .or_else(|| a.get("description").and_then(Value::as_str))
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    if !joined.trim().is_empty() {
                        self.runtime_errors
                            .push(format!("console.error: {}", first_line(&joined)));
                    }
                }
            }
            "Network.responseReceived" => {
                let status = params
                    .pointer("/response/status")
                    .and_then(Value::as_u64)
                    .unwrap_or(200);
                if status >= 400 {
                    let url = params
                        .pointer("/response/url")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !url.ends_with("favicon.ico") {
                        self.runtime_errors
                            .push(format!("HTTP {status} on {}", first_line(url)));
                    }
                }
            }
            _ => {}
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({ "id": id, "method": method, "params": params }).to_string();
        self.send_text(&payload).await?;
        let fut = async {
            loop {
                let raw = self.recv_text().await?;
                let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if parsed.get("id").and_then(Value::as_u64) == Some(id) {
                    if let Some(err) = parsed.get("error") {
                        return Err(format!("CDP `{method}` error: {err}"));
                    }
                    return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
                }
                self.record_event(&parsed);
            }
        };
        tokio::time::timeout(CDP_CMD_TIMEOUT, fut)
            .await
            .map_err(|_| format!("CDP `{method}` timed out"))?
    }

    async fn eval_js(&mut self, expression: &str) -> Result<Value, String> {
        let res = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            let desc = exc
                .pointer("/exception/description")
                .or_else(|| exc.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("JS evaluation threw");
            return Err(first_line(desc));
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }
}

fn first_line(s: &str) -> String {
    s.lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(180)
        .collect()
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

async fn discover_page_ws_path(port: u16) -> Result<String, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| format!("CDP /json/list connect failed: {e}"))?;
    let req =
        format!("GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("CDP /json/list write failed: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .map_err(|e| format!("CDP /json/list read failed: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    let targets: Vec<Value> =
        serde_json::from_str(body).map_err(|e| format!("CDP /json/list invalid JSON: {e}"))?;
    for t in &targets {
        if t.get("type").and_then(Value::as_str) == Some("page")
            && let Some(ws_url) = t.get("webSocketDebuggerUrl").and_then(Value::as_str)
            && let Some(idx) = ws_url.find("/devtools/")
        {
            return Ok(ws_url[idx..].to_owned());
        }
    }
    Err("No debuggable page target found in headless Chromium".into())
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
    let temp_profile = recode_tools::private_tempdir("recode-cdp-", None)
        .map_err(|e| format!("temp profile failed: {e}"))?;
    let (width, height, is_mobile) = if viewport == "mobile" {
        (390, 844, true)
    } else {
        (1280, 800, false)
    };

    let mut child = Command::new(browser_bin)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--no-first-run",
            "--no-default-browser-check",
            "--remote-debugging-port=0",
            "--remote-allow-origins=*",
            &format!("--window-size={width},{height}"),
            &format!("--user-data-dir={}", temp_profile.path().display()),
            "about:blank",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed spawning headless browser: {e}"))?;

    let port_file = temp_profile.path().join("DevToolsActivePort");
    let mut cdp_port = None;
    for _ in 0..40 {
        if let Ok(raw) = fs::read_to_string(&port_file)
            && let Some(first) = raw.lines().next()
            && let Ok(p) = first.trim().parse::<u16>()
        {
            cdp_port = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    let Some(port) = cdp_port else {
        let _ = child.start_kill();
        return Err("Headless Chromium did not publish DevToolsActivePort".into());
    };

    let mut ws_path = Err("waiting for target".to_owned());
    for _ in 0..15 {
        ws_path = discover_page_ws_path(port).await;
        if ws_path.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let ws_path = ws_path?;
    let mut ws = LoopbackWs::connect(port, &ws_path).await?;

    let _ = ws.call("Page.enable", json!({})).await;
    let _ = ws.call("Runtime.enable", json!({})).await;
    let _ = ws.call("Network.enable", json!({})).await;
    let _ = ws
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": 2,
                "mobile": is_mobile,
            }),
        )
        .await;

    ws.call("Page.navigate", json!({ "url": target_url }))
        .await?;
    for _ in 0..30 {
        if ws
            .eval_js("document.readyState")
            .await
            .ok()
            .as_ref()
            .and_then(Value::as_str)
            == Some("complete")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;

    let mut screenshots = Vec::new();
    let mut abs_frames = Vec::new();
    let mut step_logs = Vec::new();

    let init_name = format!("verify-step-0-initial-{ts}.png");
    if let Ok(rel) = capture_png(&mut ws, captures_dir, &init_name).await {
        abs_frames.push(captures_dir.join(&init_name));
        screenshots.push(rel);
    }

    for (idx, step) in steps.iter().enumerate() {
        match run_single_step(
            &mut ws,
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
    if let Ok(rel) = capture_png(&mut ws, captures_dir, &final_name).await {
        abs_frames.push(captures_dir.join(&final_name));
        screenshots.push(rel);
    }

    let dom_html = ws
        .eval_js("document.documentElement ? document.documentElement.outerHTML : ''")
        .await
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();

    let _ = child.start_kill();
    let video_capture = maybe_stitch_mp4(&abs_frames, captures_dir, ts).await;

    Ok(CdpFlowOutcome {
        dom_html,
        screenshots,
        video_capture,
        runtime_errors: ws.runtime_errors,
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
