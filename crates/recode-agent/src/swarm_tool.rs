//! Built-in `swarm` tool bridging an agent session to the local dashboard's Swarm runtime
//! over strictly validated `http://127.0.0.1:<port>` loopback HTTP.

use crate::{Agent, AgentError, ApprovalRequest, clean_text, gate_blocked};
use recode_core::{
    Answer, CallFacts, CancellationToken, Effect, ImageSource, Part, Question, ToolCall,
    ToolOutput, ToolSpec,
};
use recode_gate::{Decision, GateRequest};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

/// Room for the picture `look` returns: at most 640 by 640 pixels, as base64.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(190);
const LOOPBACK_PREFIX: &str = "http://127.0.0.1:";

pub(crate) fn parse_loopback_origin(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let port_str = trimmed.strip_prefix(LOOPBACK_PREFIX)?;
    if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port_str.parse::<u16>().ok().filter(|p| *p != 0)?;
    Some((format!("{LOOPBACK_PREFIX}{port}"), port))
}

pub(crate) fn is_available() -> bool {
    let url_ok = std::env::var("RECODE_SWARM_API_URL")
        .ok()
        .is_some_and(|v| parse_loopback_origin(&v).is_some());
    let token_ok = std::env::var("RECODE_SWARM_API_TOKEN")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    url_ok && token_ok
}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec::builtin(
        "swarm",
        "Coordinate a live multi-agent Swarm visible in the Swarms panel: set `title`, update task `groups`/`task_title` (`tasks`), `add` specialized workers (`inherit`, `share` git worktree, or `branch`) or sharded batches (`tasks`/`n`), `post` `@mention` updates on the shared board, inspect `status`, list/switch `models`/`model`, attach visual `capture` screenshots, `wait` reactively for worker progress, or `kill` finished workers. For a picture or diagram made together, open one live `canvas` (`width`, `height`, `background`) before adding workers; members `draw` on it at the same time (`marks`, `erase`) and `look` at it (`region`).",
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["title", "add", "post", "status", "models", "model", "kill", "tasks", "capture", "wait", "canvas", "draw", "look"]
                },
                "swarm_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                "title": { "type": "string", "minLength": 1, "maxLength": 140 },
                "name": { "type": "string", "minLength": 1, "maxLength": 24 },
                "role": { "type": "string", "minLength": 1, "maxLength": 48 },
                "brief": { "type": "string", "minLength": 1, "maxLength": 8192 },
                "model": { "type": "string", "minLength": 1, "maxLength": 120 },
                "provider": { "type": "string", "minLength": 1, "maxLength": 64 },
                "workspace": { "type": "string", "enum": ["inherit", "share", "branch"] },
                "fork": { "type": "string", "minLength": 1, "maxLength": 24 },
                "n": { "type": "integer", "minimum": 1, "maximum": 8 },
                "tasks": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1, "maxLength": 2048 },
                    "maxItems": 8
                },
                "body": { "type": "string", "minLength": 1, "maxLength": 16384 },
                "kind": { "type": "string", "enum": ["post", "done", "status", "brief", "system"] },
                "groups": { "type": "array" },
                "task_title": { "type": "string", "minLength": 1, "maxLength": 180 },
                "task_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                "group": { "type": "string", "minLength": 1, "maxLength": 120 },
                "owner": { "type": "string", "minLength": 1, "maxLength": 24 },
                "status": { "type": "string", "enum": ["pending", "in_progress", "done", "blocked"] },
                "path": { "type": "string", "minLength": 1, "maxLength": 512 },
                "from_field": { "type": "boolean" },
                "caption": { "type": "string", "minLength": 1, "maxLength": 180 },
                "run_label": { "type": "string", "minLength": 1, "maxLength": 48 },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 180 },
                "after_seq": { "type": "integer", "minimum": 0 },
                "width": { "type": "integer", "minimum": 64, "maximum": 2048 },
                "height": { "type": "integer", "minimum": 64, "maximum": 2048 },
                "background": { "type": "string", "maxLength": 7 },
                "marks": { "type": "array", "items": { "type": "object" }, "maxItems": 64 },
                "erase": { "type": "array", "items": { "type": "string" }, "maxItems": 64 },
                "region": {
                    "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4
                },
                "resume": { "type": "boolean" },
                "reason": { "type": "string", "maxLength": 240 }
            },
            "required": ["action"],
            "additionalProperties": false
        }),
        Effect::NonIdempotentEffect,
    )
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut cursor = raw;
    loop {
        let Some(line_end) = cursor.windows(2).position(|w| w == b"\r\n") else {
            return Err("incomplete chunked HTTP response".to_string());
        };
        let size_line = std::str::from_utf8(&cursor[..line_end])
            .map_err(|_| "invalid UTF-8 in HTTP chunk header".to_string())?;
        let hex_len = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(hex_len, 16)
            .map_err(|_| "invalid hex length in HTTP chunk header".to_string())?;
        cursor = &cursor[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if cursor.len() < size + 2 {
            return Err("truncated HTTP chunk body".to_string());
        }
        out.extend_from_slice(&cursor[..size]);
        cursor = &cursor[size + 2..];
    }
}

pub(crate) async fn loopback_post_json(
    origin_raw: &str,
    token: &str,
    path: &str,
    payload: &Value,
) -> Result<Value, String> {
    let (origin, port) = parse_loopback_origin(origin_raw)
        .ok_or_else(|| "RECODE_SWARM_API_URL is not a valid loopback origin".to_string())?;
    if !path.starts_with('/') || path.contains('\r') || path.contains('\n') || path.contains(' ') {
        return Err("invalid swarm API path".to_string());
    }
    let body_bytes =
        serde_json::to_vec(payload).map_err(|e| format!("serialize swarm payload: {e}"))?;
    let request = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Origin: {origin}\r\n\
         Authorization: Bearer {token}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body_bytes.len()
    );

    let io_fut = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| format!("connect swarm server on 127.0.0.1:{port}: {e}"))?;
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| format!("write swarm request headers: {e}"))?;
        stream
            .write_all(&body_bytes)
            .await
            .map_err(|e| format!("write swarm request body: {e}"))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("flush swarm request: {e}"))?;

        let mut buf = Vec::with_capacity(8192);
        let mut chunk = [0_u8; 4096];
        loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read swarm response: {e}"))?;
            if n == 0 {
                break;
            }
            if buf.len().saturating_add(n) > MAX_RESPONSE_BYTES {
                return Err("swarm response exceeded 512 KiB limit".to_string());
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok::<Vec<u8>, String>(buf)
    };

    let raw = tokio::time::timeout(HTTP_TIMEOUT, io_fut)
        .await
        .map_err(|_| "swarm request timed out".to_string())??;

    let Some(hdr_end) = find_header_end(&raw) else {
        return Err("malformed HTTP response from swarm server".to_string());
    };
    let hdr_text = std::str::from_utf8(&raw[..hdr_end])
        .map_err(|_| "invalid HTTP headers from swarm server".to_string())?;
    let status_line = hdr_text.lines().next().unwrap_or("");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("unrecognized HTTP status line: {status_line}"))?;

    let is_chunked = hdr_text.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let raw_body = &raw[hdr_end..];
    let decoded = if is_chunked {
        decode_chunked_body(raw_body)?
    } else {
        raw_body.to_vec()
    };

    let parsed: Value = serde_json::from_slice(&decoded)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&decoded).to_string() }));
    if !(200..300).contains(&status_code) {
        let msg = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("swarm server returned an error");
        return Err(format!("HTTP {status_code}: {msg}"));
    }
    Ok(parsed)
}

fn summarize_swarm_response(action: &str, response: &Value) -> Value {
    if action == "models" {
        return response.clone();
    }
    let Some(swarm) = response.get("swarm") else {
        return response.clone();
    };
    let members: Vec<Value> = swarm
        .get("members")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|m| {
                    json!({
                        "name": m["name"],
                        "role": m["role"],
                        "model": m["model"],
                        "state": m["state"],
                        "workspace": m["workspace"],
                        "branch": m["branch"],
                        "activity": m["current_activity"],
                        "last_summary": m["last_summary"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let recent_posts: Vec<Value> = swarm
        .get("posts")
        .and_then(Value::as_array)
        .map(|arr| {
            let start = arr.len().saturating_sub(12);
            arr[start..]
                .iter()
                .map(|p| {
                    json!({
                        "seq": p["seq"],
                        "author": p["author"],
                        "kind": p["kind"],
                        "mentions": p["mentions"],
                        "body": p["body"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "ok": response["ok"],
        "swarm_id": swarm["id"],
        "title": swarm["title"],
        "status": swarm["status"],
        "timed_out": response.get("timed_out"),
        "added": response.get("added"),
        "members": members,
        "groups": swarm["groups"],
        "recent_posts": recent_posts,
        "metrics": response.get("metrics"),
    })
}

/// Takes the picture out of `look`'s answer, so that it reaches the model as an image and is not
/// kept a second time as text.
fn take_picture(answer: &mut Value) -> Option<Part> {
    let Value::String(data) = answer.as_object_mut()?.remove("png_base64")? else {
        return None;
    };
    Some(Part::Image {
        source: ImageSource::Base64 {
            media_type: "image/png".to_string(),
            data,
        },
    })
}

impl Agent {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn call_swarm(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(obj) = call.input.as_object() else {
            return Ok(ToolOutput::error("swarm input must be a JSON object"));
        };
        let Some(action) = obj.get("action").and_then(Value::as_str).map(str::trim) else {
            return Ok(ToolOutput::error("`action` string is required"));
        };
        if !matches!(
            action,
            "title"
                | "add"
                | "post"
                | "status"
                | "models"
                | "model"
                | "kill"
                | "tasks"
                | "capture"
                | "wait"
                | "canvas"
                | "draw"
                | "look"
        ) {
            return Ok(ToolOutput::error(format!(
                "unsupported swarm action `{action}`"
            )));
        }

        let mut check_spec = spec.clone();
        if matches!(action, "status" | "models" | "wait" | "look") {
            check_spec.effect = Effect::ReadOnly;
        }
        let facts = CallFacts::default();
        let (can_ask, approvals) = gate_channels;
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, &check_spec, &facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        let decision = self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await;
        match decision {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error("approval is not available for swarm"));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error("modified swarm calls are not supported"));
            }
        }

        let Ok(origin) = std::env::var("RECODE_SWARM_API_URL") else {
            return Ok(ToolOutput::error(
                "RECODE_SWARM_API_URL is not configured in this session",
            ));
        };
        let Ok(token) = std::env::var("RECODE_SWARM_API_TOKEN") else {
            return Ok(ToolOutput::error(
                "RECODE_SWARM_API_TOKEN is not configured in this session",
            ));
        };

        let swarm_id = obj
            .get("swarm_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var("RECODE_SWARM_ID")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "active".to_string());
        if !swarm_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Ok(ToolOutput::error("invalid `swarm_id`"));
        }

        let mut payload = Value::Object(obj.clone());
        if let Some(map) = payload.as_object_mut()
            && !map.contains_key("author")
            && let Ok(member) = std::env::var("RECODE_SWARM_MEMBER")
            && !member.trim().is_empty()
        {
            map.insert(
                "author".to_string(),
                Value::String(member.trim().to_string()),
            );
        }

        let path = format!("/api/swarms/{swarm_id}/action");
        let response = match if let Some(tok) = cancel {
            tokio::select! {
                _ = tok.cancelled() => Err("swarm call cancelled".to_string()),
                res = loopback_post_json(&origin, &token, &path, &payload) => res,
            }
        } else {
            loopback_post_json(&origin, &token, &path, &payload).await
        } {
            Ok(v) => v,
            Err(err) => return Ok(ToolOutput::error(err)),
        };

        let mut compact = summarize_swarm_response(action, &response);
        let picture = take_picture(&mut compact);
        let serialized =
            serde_json::to_string_pretty(&compact).unwrap_or_else(|_| compact.to_string());
        let cleaned = clean_text(&serialized)?;
        let mut output = ToolOutput::ok(cleaned).with_data(compact);
        output.parts.extend(picture);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn loopback_origin_validation_rejects_external_hosts() {
        assert_eq!(
            parse_loopback_origin("http://127.0.0.1:4123"),
            Some(("http://127.0.0.1:4123".to_string(), 4123))
        );
        assert_eq!(
            parse_loopback_origin("http://127.0.0.1:9999/"),
            Some(("http://127.0.0.1:9999".to_string(), 9999))
        );
        assert_eq!(parse_loopback_origin("https://127.0.0.1:4123"), None);
        assert_eq!(parse_loopback_origin("http://localhost:4123"), None);
        assert_eq!(parse_loopback_origin("http://127.0.0.1:0"), None);
        assert_eq!(parse_loopback_origin("http://127.0.0.1:4123/evil"), None);
        assert_eq!(parse_loopback_origin("http://example.com:80"), None);
    }

    #[test]
    fn a_look_reaches_the_model_as_an_image_and_not_as_text() {
        let mut answer = json!({ "ok": true, "seq": 3, "png_base64": "iVBORw0KGgo=" });
        let picture = take_picture(&mut answer);
        assert_eq!(answer, json!({ "ok": true, "seq": 3 }));
        assert!(matches!(
            picture,
            Some(Part::Image { source: ImageSource::Base64 { media_type, data } })
                if media_type == "image/png" && data == "iVBORw0KGgo="
        ));
        assert_eq!(take_picture(&mut answer), None);
    }

    #[test]
    fn decodes_chunked_http_bodies() {
        let raw = b"5\r\n{\"ok\"\r\n6\r\n:true}\r\n0\r\n\r\n";
        let out = decode_chunked_body(raw).unwrap();
        assert_eq!(out, br#"{"ok":true}"#);
    }

    #[tokio::test]
    async fn loopback_post_round_trip_verifies_auth_headers_and_json() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req_buf = Vec::new();
            let mut chunk = [0_u8; 4096];
            let header_end = loop {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0, "unexpected EOF before HTTP headers completed");
                req_buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let header_str = String::from_utf8_lossy(&req_buf[..header_end]).to_string();
            let content_length = header_str
                .lines()
                .find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        val.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while req_buf.len() < header_end + content_length {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0, "unexpected EOF before HTTP body completed");
                req_buf.extend_from_slice(&chunk[..n]);
            }
            let body_bytes = &req_buf[header_end..header_end + content_length];
            let parsed_body: serde_json::Value = serde_json::from_slice(body_bytes).unwrap();
            assert!(header_str.contains("POST /api/swarms/active/action HTTP/1.1"));
            assert!(header_str.contains("Authorization: Bearer secret-tok"));
            assert!(header_str.contains(&format!("Origin: http://127.0.0.1:{port}")));
            assert_eq!(parsed_body["action"], "status");

            let body = r#"{"ok":true,"swarm":{"id":"sw-1","title":"Demo"}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
            let _ = socket.shutdown().await;
        });

        let res = loopback_post_json(
            &format!("http://127.0.0.1:{port}"),
            "secret-tok",
            "/api/swarms/active/action",
            &json!({ "action": "status" }),
        )
        .await
        .unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["swarm"]["id"], "sw-1");
        server.await.unwrap();
    }
}
