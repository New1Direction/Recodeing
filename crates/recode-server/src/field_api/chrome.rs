//! Finding Chrome, starting it and listing its tabs.

use super::{FieldSession, VIEWPORT_HEIGHT, VIEWPORT_WIDTH};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, Command};
use tokio_tungstenite::connect_async;
use url::Url;

pub(super) fn find_chrome_binary() -> Option<PathBuf> {
    if let Ok(override_path) = std::env::var("CHROME_BIN") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.exists() {
                return Some(p);
            }
        }
    }
    let mac_candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    for c in mac_candidates {
        let p = Path::new(c);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    for name in ["google-chrome", "chromium", "chromium-browser"] {
        if let Ok(found) = which::which(name) {
            return Some(found);
        }
    }
    None
}

pub(super) async fn fetch_chrome_targets(
    client: &reqwest::Client,
    port: u16,
) -> Result<Vec<Value>, String> {
    let url = format!("http://127.0.0.1:{port}/json/list");
    let val: Value = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
        .map_err(|e| format!("Failed listing Chrome targets: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Invalid Chrome target JSON: {e}"))?;
    Ok(val.as_array().cloned().unwrap_or_default())
}

fn chrome_command(bin: &Path, profile_dir: &Path, visible: bool) -> Command {
    let mut cmd = Command::new(bin);
    if !visible {
        cmd.arg("--headless=new").arg("--disable-gpu");
    }
    cmd.arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-background-networking")
        .arg(format!(
            "--window-size={},{}",
            VIEWPORT_WIDTH as u32, VIEWPORT_HEIGHT as u32
        ))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

/// The address that Chrome prints when it is ready to be driven. The caller keeps `lines`: Chrome goes on writing there.
async fn devtools_url(
    child: &mut Child,
    lines: &mut Lines<BufReader<ChildStderr>>,
) -> Option<String> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut ws_browser_url: Option<String> = None;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(400), lines.next_line()).await {
            Ok(Ok(Some(line))) => {
                if let Some(pos) = line.find("DevTools listening on ") {
                    let candidate = line[pos + "DevTools listening on ".len()..].trim();
                    if candidate.starts_with("ws://") {
                        ws_browser_url = Some(candidate.to_string());
                        break;
                    }
                }
            }
            Ok(Ok(None)) | Ok(Err(_)) => break,
            Err(_) => {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
            }
        }
    }
    ws_browser_url
}

/// The id and the WebSocket address of the first tab, once Chrome lists one.
async fn first_page(client: &reqwest::Client, port: u16) -> Option<(String, String)> {
    let mut page_target: Option<(String, String)> = None;
    for _ in 0..25 {
        if let Ok(targets) = fetch_chrome_targets(client, port).await
            && let Some(hit) = targets.iter().find(|t| {
                t.get("type").and_then(Value::as_str) == Some("page")
                    && t.get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .is_some()
            })
            && let Some(ws_url) = hit.get("webSocketDebuggerUrl").and_then(Value::as_str)
        {
            let tid = hit
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            page_target = Some((tid, ws_url.to_string()));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    page_target
}

pub(super) async fn spawn_chrome_once(
    client: &reqwest::Client,
    bin: &Path,
    profile_dir: PathBuf,
    persistent_profile: bool,
    visible: bool,
) -> Result<FieldSession, String> {
    std::fs::create_dir_all(&profile_dir)
        .map_err(|e| format!("Failed creating the Field Chrome profile: {e}"))?;

    let mut child = chrome_command(bin, &profile_dir, visible)
        .spawn()
        .map_err(|e| format!("Could not spawn Chrome: {e}"))?;

    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !persistent_profile {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }
        return Err("Could not read Chrome DevTools output.".to_string());
    };

    let mut lines = BufReader::new(stderr).lines();
    let Some(browser_ws) = devtools_url(&mut child, &mut lines).await else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !persistent_profile {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }
        return Err("Chrome exited before exposing DevTools endpoint.".to_string());
    };

    let parsed_ws =
        Url::parse(&browser_ws).map_err(|_| "Invalid Chrome DevTools URL.".to_string())?;
    let port = parsed_ws
        .port()
        .ok_or_else(|| "Chrome DevTools URL missing port.".to_string())?;

    let Some((target_id, page_ws)) = first_page(client, port).await else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !persistent_profile {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }
        return Err("Chrome did not expose an inspectable page target.".to_string());
    };

    let (ws, _) = connect_async(&page_ws)
        .await
        .map_err(|e| format!("Could not connect to Chrome page WebSocket: {e}"))?;

    let mut session = FieldSession {
        child,
        ws,
        next_id: 0,
        cdp_port: port,
        active_target_id: target_id,
        profile_dir,
        persistent_profile,
        visible,
        url: "about:blank".to_string(),
        title: "New Agent Tab".to_string(),
        excerpt: String::new(),
        control_mode: "agent".to_string(),
        screenshot: None,
        webmcp_tools: Vec::new(),
        interactive: Vec::new(),
        headings: Vec::new(),
        links_count: 0,
        forms_count: 0,
        scroll: json!({ "x": 0, "y": 0, "max_x": 0, "max_y": 0, "viewport_h": 800 }),
        blocker: None,
        console_errors: Vec::new(),
        network_errors: Vec::new(),
        dialogs: Vec::new(),
        last_extract: None,
    };

    session.enable_domains_and_preload().await?;
    let _ = session.refresh_state().await;
    Ok(session)
}
