//! A headless browser for looking at pages: start it, open a page in it, run scripts in the page,
//! take pictures. Used by `verify_ui` and the riff tool `check_page`.
//!
//! It speaks the Chrome DevTools Protocol over a WebSocket to `127.0.0.1`, on a port the browser
//! picks, with an empty profile that is deleted afterwards. The browser and the processes it starts are
//! killed when [`Browser`] is dropped, and when Recodeing ends.

use base64::Engine;
use recode_gate::programs::Program;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;

const CDP_CMD_TIMEOUT: Duration = Duration::from_secs(8);
/// How often to look for the port, 75 ms apart.
const PORT_TRIES: usize = 40;
/// How much is read from the browser at once. In a `Vec`: an array would make every wait for it larger.
const READ_AT_ONCE: usize = 8 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// A running browser and its one page.
pub(crate) struct Browser {
    pub(crate) ws: LoopbackWs,
    // Dropped after the socket: the process first, then its profile folder.
    _program: Program,
    _profile: tempfile::TempDir,
}

impl Browser {
    /// Starts `bin` with an empty profile and connects to its first page.
    pub(crate) async fn open(bin: &Path, width: u32, height: u32) -> Result<Self, String> {
        let profile = recode_tools::private_tempdir("recode-cdp-", None)
            .map_err(|e| format!("temp profile failed: {e}"))?;
        let mut command = Command::new(bin);
        command
            .args([
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                "--no-first-run",
                "--no-default-browser-check",
                "--remote-debugging-port=0",
                "--remote-allow-origins=*",
                &format!("--window-size={width},{height}"),
                &format!("--user-data-dir={}", profile.path().display()),
                "about:blank",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let program = Program::start(&mut command, Stdio::null())
            .map_err(|e| format!("Failed spawning headless browser: {e}"))?
            .killed_at_once();

        let port_file = profile.path().join("DevToolsActivePort");
        let mut port = None;
        for _ in 0..PORT_TRIES {
            if let Ok(raw) = fs::read_to_string(&port_file)
                && let Some(first) = raw.lines().next()
                && let Ok(found) = first.trim().parse::<u16>()
            {
                port = Some(found);
                break;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
        // Dropping `program` on an early return stops the browser.
        let port = port.ok_or("Headless Chromium did not publish DevToolsActivePort")?;

        let mut ws_path = Err("waiting for target".to_owned());
        for _ in 0..15 {
            ws_path = discover_page_ws_path(port).await;
            if ws_path.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let mut ws = LoopbackWs::connect(port, &ws_path?).await?;
        for domain in ["Page.enable", "Runtime.enable", "Network.enable"] {
            let _ = ws.call(domain, json!({})).await;
        }
        Ok(Browser {
            ws,
            _program: program,
            _profile: profile,
        })
    }
}

impl LoopbackWs {
    /// Sets the size of the page and the pixels per CSS pixel.
    pub(crate) async fn set_view(&mut self, width: u32, height: u32, mobile: bool, scale: f64) {
        let _ = self
            .call(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": width,
                    "height": height,
                    "deviceScaleFactor": scale,
                    "mobile": mobile,
                }),
            )
            .await;
    }

    /// Opens `url` and waits a few seconds for it to load.
    pub(crate) async fn go(&mut self, url: &str) -> Result<(), String> {
        let answer = self.call("Page.navigate", json!({ "url": url })).await?;
        // Otherwise the browser's own error page would be measured in its place.
        if let Some(error) = answer["errorText"].as_str().filter(|text| !text.is_empty()) {
            return Err(format!("cannot open {url}: {error}"));
        }
        for _ in 0..30 {
            let state = self.eval_js("document.readyState").await.ok();
            if state.as_ref().and_then(Value::as_str) == Some("complete") {
                break;
            }
            self.wait(Duration::from_millis(100)).await;
        }
        self.wait(Duration::from_millis(120)).await;
        Ok(())
    }

    /// From now on the page can load files only from `project`, and there none whose name says it
    /// holds a secret. The browser runs outside the command sandbox, so without this a page could
    /// frame a key file and have it photographed for the model.
    #[cfg_attr(
        not(feature = "riff-tools"),
        allow(dead_code, reason = "for the tools of riffs")
    )]
    pub(crate) async fn keep_files_in(&mut self, project: &Path) -> Result<(), String> {
        let project = project
            .canonicalize()
            .map_err(|error| format!("cannot find the project folder: {error}"))?;
        self.project = Some(project);
        self.call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "file://*"}]}),
        )
        .await
        .map(|_| ())
    }

    /// Lets the page run for `time`, answering what it asks for meanwhile.
    pub(crate) async fn wait(&mut self, time: Duration) {
        let end = tokio::time::Instant::now() + time;
        while let Ok(Ok(raw)) = tokio::time::timeout_at(end, self.recv_text()).await {
            if let Ok(message) = serde_json::from_str::<Value>(&raw)
                && self.take_event(&message).await.is_err()
            {
                break;
            }
        }
        // Reading can stop early, when the browser is gone.
        tokio::time::sleep_until(end).await;
    }

    async fn take_event(&mut self, message: &Value) -> Result<(), String> {
        if message["method"] == "Fetch.requestPaused" {
            return self.answer_file_request(&message["params"]).await;
        }
        self.record_event(message);
        Ok(())
    }

    async fn answer_file_request(&mut self, asked: &Value) -> Result<(), String> {
        let address = asked["request"]["url"].as_str().unwrap_or_default();
        let allowed = self
            .project
            .as_deref()
            .is_some_and(|project| may_load(project, address));
        let mut params = json!({"requestId": asked["requestId"]});
        let method = if allowed {
            "Fetch.continueRequest"
        } else {
            params["errorReason"] = "AccessDenied".into();
            if self.runtime_errors.len() < 16 {
                self.runtime_errors.push(format!(
                    "not opened, because only this project's own files may be: {}",
                    first_line(address)
                ));
            }
            "Fetch.failRequest"
        };
        let id = self.next_id;
        self.next_id += 1;
        self.send_text(&json!({"id": id, "method": method, "params": params}).to_string())
            .await
    }
}

/// Whether a page may load the file at `address`.
fn may_load(project: &Path, address: &str) -> bool {
    let Some(path) = url::Url::parse(address)
        .ok()
        .and_then(|url| url.to_file_path().ok())
    else {
        return false;
    };
    match path.canonicalize() {
        Ok(real) => real
            .strip_prefix(project)
            .is_ok_and(|inside| !recode_core::paths::sensitive_project_path(inside)),
        // Nothing is there, and the browser says so in its own words.
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// One page of the browser, over the debugging socket.
pub(crate) struct LoopbackWs {
    stream: TcpStream,
    read_buf: Vec<u8>,
    next_id: u64,
    pub(crate) runtime_errors: Vec<String>,
    /// Set by [`LoopbackWs::keep_files_in`].
    project: Option<PathBuf>,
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
            project: None,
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
        let mut tmp = vec![0u8; READ_AT_ONCE];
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
            "Runtime.consoleAPICalled"
                if params.get("type").and_then(Value::as_str) == Some("error") =>
            {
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

    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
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
                self.take_event(&parsed).await?;
            }
        };
        tokio::time::timeout(CDP_CMD_TIMEOUT, fut)
            .await
            .map_err(|_| format!("CDP `{method}` timed out"))?
    }

    pub(crate) async fn eval_js(&mut self, expression: &str) -> Result<Value, String> {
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

/// An HTTP answer up to the length it states. Chromium can keep the connection open after
/// `Connection: close`, so waiting for the end of the stream could wait forever.
async fn read_answer(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut part = vec![0u8; READ_AT_ONCE];
    loop {
        if let Some(head) = raw.windows(4).position(|at| at == b"\r\n\r\n") {
            let length = String::from_utf8_lossy(&raw[..head])
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok());
            if length.is_some_and(|length| raw.len() >= head + 4 + length) {
                return Ok(raw);
            }
        }
        let count = stream.read(&mut part).await?;
        if count == 0 || raw.len() > MAX_WS_FRAME_BYTES {
            return Ok(raw);
        }
        raw.extend_from_slice(&part[..count]);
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
    let raw = tokio::time::timeout(CDP_CMD_TIMEOUT, read_answer(&mut stream))
        .await
        .map_err(|_| "CDP /json/list timed out".to_owned())?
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

pub(crate) fn first_line(s: &str) -> String {
    s.lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(180)
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// As a browser has its pages in processes of their own.
    #[tokio::test]
    async fn a_browser_is_stopped_with_what_it_started() {
        let folder = tempfile::tempdir().unwrap();
        let [bin, begun, late] = ["browser", "begun", "late"].map(|name| folder.path().join(name));
        let script = format!(
            "#!/bin/sh\nsh -c 'touch \"{}\"; sleep 5; touch \"{}\"'\n",
            begun.display(),
            late.display()
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let error = Browser::open(&bin, 800, 600).await.map(|_| ()).unwrap_err();
        assert!(error.contains("DevToolsActivePort"), "{error}");
        assert!(begun.exists());
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!late.exists(), "it went on");
    }
}
