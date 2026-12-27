//! One Chrome session: its CDP connection, and what the page last looked like.

use super::page_scripts::{
    DISCOVER_SCRIPT, EXTRACT_SCRIPT, TARGET_RESOLVER_PREFIX, WEBMCP_PRELOAD_SCRIPT,
};
use super::{FieldSession, VIEWPORT_HEIGHT, VIEWPORT_WIDTH, WebMcpToolView};
use futures_util::{SinkExt, StreamExt};
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const MAX_DIAGNOSTICS: usize = 40;
const MAX_DIALOGS: usize = 15;

fn push_bounded(buf: &mut Vec<Value>, item: Value, cap: usize) {
    if buf.len() >= cap {
        buf.remove(0);
    }
    buf.push(item);
}

impl FieldSession {
    async fn handle_async_cdp_event(&mut self, val: &Value) {
        let Some(method) = val.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = val.get("params").unwrap_or(&Value::Null);
        match method {
            "Page.javascriptDialogOpening" => self.answer_dialog(params).await,
            "Runtime.consoleAPICalled" => self.note_console_call(params),
            "Runtime.exceptionThrown" => {
                let text = params
                    .get("exceptionDetails")
                    .and_then(|d| {
                        d.get("exception")
                            .and_then(|e| e.get("description").and_then(Value::as_str))
                            .or_else(|| d.get("text").and_then(Value::as_str))
                    })
                    .unwrap_or("Uncaught page exception");
                push_bounded(
                    &mut self.console_errors,
                    json!({
                        "level": "exception",
                        "text": redact_string(&text.chars().take(320).collect::<String>()).0,
                    }),
                    MAX_DIAGNOSTICS,
                );
            }
            "Network.loadingFailed" => {
                let err = params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("Request failed");
                let rtype = params.get("type").and_then(Value::as_str).unwrap_or("");
                push_bounded(
                    &mut self.network_errors,
                    json!({
                        "type": rtype,
                        "error": err.chars().take(160).collect::<String>(),
                    }),
                    MAX_DIAGNOSTICS,
                );
            }
            "Network.responseReceived" => {
                if let Some(resp) = params.get("response")
                    && let Some(status) = resp.get("status").and_then(Value::as_u64)
                    && status >= 400
                {
                    let url = resp.get("url").and_then(Value::as_str).unwrap_or("");
                    push_bounded(
                        &mut self.network_errors,
                        json!({
                            "status": status,
                            "url": redact_string(&url.chars().take(240).collect::<String>()).0,
                        }),
                        MAX_DIAGNOSTICS,
                    );
                }
            }
            _ => {}
        }
    }

    async fn answer_dialog(&mut self, params: &Value) {
        let kind = params
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("alert");
        let message = params.get("message").and_then(Value::as_str).unwrap_or("");
        let accept = kind == "alert" || kind == "beforeunload";
        push_bounded(
            &mut self.dialogs,
            json!({
                "type": kind,
                "message": redact_string(&message.chars().take(240).collect::<String>()).0,
                "handled": if accept { "accepted" } else { "dismissed" },
            }),
            MAX_DIALOGS,
        );
        self.next_id = self.next_id.saturating_add(1);
        let reply = json!({
            "id": self.next_id,
            "method": "Page.handleJavaScriptDialog",
            "params": { "accept": accept }
        });
        let _ = self
            .ws
            .send(WsMessage::Text(reply.to_string().into()))
            .await;
    }

    fn note_console_call(&mut self, params: &Value) {
        let kind = params.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "error" || kind == "warning" {
            let msg = params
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
            if !msg.is_empty() {
                push_bounded(
                    &mut self.console_errors,
                    json!({
                        "level": kind,
                        "text": redact_string(&msg.chars().take(320).collect::<String>()).0,
                    }),
                    MAX_DIAGNOSTICS,
                );
            }
        }
    }

    pub(super) async fn cdp_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id = self.next_id.saturating_add(1);
        let req_id = self.next_id;
        let msg = json!({
            "id": req_id,
            "method": method,
            "params": params
        });
        self.ws
            .send(WsMessage::Text(msg.to_string().into()))
            .await
            .map_err(|e| format!("CDP send error ({method}): {e}"))?;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(12);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("Timed out waiting for CDP `{method}` response."));
            }
            let next_msg = tokio::time::timeout(remaining, self.ws.next())
                .await
                .map_err(|_| format!("Timed out reading CDP `{method}`."))?;
            let Some(frame_res) = next_msg else {
                return Err(format!("CDP WebSocket closed during `{method}`."));
            };
            let frame = frame_res.map_err(|e| format!("CDP read error: {e}"))?;
            let text = match frame {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Ping(p) => {
                    let _ = self.ws.send(WsMessage::Pong(p)).await;
                    continue;
                }
                WsMessage::Close(_) => return Err("Chrome target closed.".to_string()),
                _ => continue,
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if val.get("id").and_then(Value::as_u64) == Some(req_id) {
                if let Some(err) = val.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("CDP command error");
                    return Err(msg.to_string());
                }
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }
            if val.get("id").is_none() {
                self.handle_async_cdp_event(&val).await;
            }
        }
    }

    pub(super) async fn enable_domains_and_preload(&mut self) -> Result<(), String> {
        self.cdp_call("Page.enable", json!({})).await?;
        self.cdp_call("Runtime.enable", json!({})).await?;
        let _ = self.cdp_call("Network.enable", json!({})).await;
        self.cdp_call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": WEBMCP_PRELOAD_SCRIPT }),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn wait_for_page_ready(&mut self, max_ms: u64) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(max_ms);
        while tokio::time::Instant::now() < deadline {
            if let Ok(eval) = self
                .cdp_call(
                    "Runtime.evaluate",
                    json!({ "expression": "document.readyState", "returnByValue": true }),
                )
                .await
                && let Some(rs) = eval
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(Value::as_str)
                && (rs == "complete" || rs == "interactive")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    }

    fn take_page_state(&mut self, val: &Value) {
        if let Some(u) = val.get("url").and_then(Value::as_str) {
            self.url = u.to_string();
        }
        if let Some(t) = val.get("title").and_then(Value::as_str) {
            self.title = t.to_string();
        }
        if let Some(ex) = val.get("excerpt").and_then(Value::as_str) {
            self.excerpt = ex.to_string();
        }
        self.headings = val
            .get("headings")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        self.links_count = val.get("links_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        self.forms_count = val.get("forms_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        if let Some(scroll) = val.get("scroll")
            && scroll.is_object()
        {
            self.scroll = scroll.clone();
        }
        self.blocker = val.get("blocker").filter(|b| !b.is_null()).cloned();
        if self
            .blocker
            .as_ref()
            .and_then(|b| b.get("kind").and_then(Value::as_str))
            == Some("human_verification")
            && self.control_mode == "agent"
        {
            self.control_mode = "needs_human".to_string();
        }
        self.webmcp_tools =
            val.get("webmcp_tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            Some(WebMcpToolView {
                                name: item.get("name")?.as_str()?.to_string(),
                                description: item
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                source: item
                                    .get("source")
                                    .and_then(Value::as_str)
                                    .unwrap_or("imperative")
                                    .to_string(),
                                read_only: item
                                    .get("read_only")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                input_schema: item.get("input_schema").cloned().unwrap_or_else(
                                    || json!({ "type": "object", "properties": {} }),
                                ),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
        self.interactive = val
            .get("interactive")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }

    pub(super) async fn refresh_state_with_opts(&mut self, full_page: bool) -> Result<(), String> {
        let _ = self
            .cdp_call(
                "Runtime.evaluate",
                json!({
                    "expression": WEBMCP_PRELOAD_SCRIPT,
                    "returnByValue": true
                }),
            )
            .await;

        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({
                    "expression": DISCOVER_SCRIPT,
                    "awaitPromise": true,
                    "returnByValue": true
                }),
            )
            .await?;

        if let Some(val) = eval.get("result").and_then(|r| r.get("value")) {
            self.take_page_state(val);
        }

        let shot = self
            .cdp_call(
                "Page.captureScreenshot",
                json!({
                    "format": "jpeg",
                    "quality": 78,
                    "captureBeyondViewport": full_page
                }),
            )
            .await?;
        if let Some(b64) = shot.get("data").and_then(Value::as_str) {
            self.screenshot = Some(format!("data:image/jpeg;base64,{b64}"));
        }
        Ok(())
    }

    pub(super) async fn refresh_state(&mut self) -> Result<(), String> {
        self.refresh_state_with_opts(false).await
    }

    pub(super) async fn dispatch_mouse_click(
        &mut self,
        x: f64,
        y: f64,
        click_count: u8,
    ) -> Result<(), String> {
        let cx = x.clamp(0.0, VIEWPORT_WIDTH);
        let cy = y.clamp(0.0, VIEWPORT_HEIGHT);
        for n in 1..=click_count {
            self.cdp_call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": cx, "y": cy, "button": "left", "clickCount": n }),
            )
            .await?;
            self.cdp_call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": cx, "y": cy, "button": "left", "clickCount": n }),
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn resolve_target_coords(
        &mut self,
        ref_id: Option<&str>,
        selector: Option<&str>,
        text_query: Option<&str>,
    ) -> Result<(f64, f64), String> {
        let r_json =
            serde_json::to_string(&ref_id.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
        let s_json =
            serde_json::to_string(&selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
        let t_json =
            serde_json::to_string(&text_query.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            r#"(() => {{
              {TARGET_RESOLVER_PREFIX}
              const hit = findTarget({r_json}, {s_json}, {t_json});
              if (!hit) return {{ ok: false }};
              const pt = scrollAndMeasure(hit);
              return pt ? {{ ok: true, x: pt.x, y: pt.y, tag: pt.tag }} : {{ ok: false }};
            }})()"#
        );
        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({ "expression": expr, "returnByValue": true }),
            )
            .await?;
        let val = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| "Target element lookup failed.".to_string())?;
        if val.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(
                "Requested element ref / selector / text was not found on page.".to_string(),
            );
        }
        let x = val.get("x").and_then(Value::as_f64).unwrap_or(640.0);
        let y = val.get("y").and_then(Value::as_f64).unwrap_or(400.0);
        Ok((x, y))
    }

    pub(super) async fn dispatch_named_key(&mut self, key: &str) -> Result<(), String> {
        let (norm_key, code, vk) = match key.trim().to_ascii_lowercase().as_str() {
            "enter" | "return" => ("Enter", "Enter", 13),
            "escape" | "esc" => ("Escape", "Escape", 27),
            "tab" => ("Tab", "Tab", 9),
            "backspace" => ("Backspace", "Backspace", 8),
            "delete" => ("Delete", "Delete", 46),
            "space" | " " => (" ", "Space", 32),
            "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38),
            "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40),
            "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37),
            "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39),
            "pageup" => ("PageUp", "PageUp", 33),
            "pagedown" => ("PageDown", "PageDown", 34),
            "home" => ("Home", "Home", 36),
            "end" => ("End", "End", 35),
            _ => return Err(format!("Unsupported key `{key}`.")),
        };
        self.cdp_call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyDown", "key": norm_key, "code": code, "windowsVirtualKeyCode": vk }),
        )
        .await?;
        self.cdp_call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyUp", "key": norm_key, "code": code, "windowsVirtualKeyCode": vk }),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn run_extract(&mut self) -> Result<Value, String> {
        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({ "expression": EXTRACT_SCRIPT, "returnByValue": true }),
            )
            .await?;
        let extracted = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        self.last_extract = Some(extracted.clone());
        Ok(extracted)
    }

    pub(super) async fn switch_ws_to_target(
        &mut self,
        target_id: &str,
        page_ws: &str,
    ) -> Result<(), String> {
        let (ws, _) = connect_async(page_ws)
            .await
            .map_err(|e| format!("Could not connect to Chrome tab WebSocket: {e}"))?;
        let _ = self.ws.close(None).await;
        self.ws = ws;
        self.active_target_id = target_id.to_string();
        let _ = self
            .cdp_call("Target.activateTarget", json!({ "targetId": target_id }))
            .await;
        self.enable_domains_and_preload().await?;
        Ok(())
    }
}
