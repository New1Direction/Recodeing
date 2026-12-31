//! Ephemeral localhost Streamable HTTP MCP server bridging tool calls from the `gemini`
//! CLI subprocess into Recodeing's [`Provider`] tool-turn loop.

use super::MCP_SERVER_NAME;
use super::protocol::mcp_tools_list;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use recode_core::{LlmError, ToolSpec};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const MCP_PATH: &str = "/mcp";

/// Notification emitted to [`TurnPump`](super::provider) whenever `gemini` invokes one of our
/// bridged MCP tools over HTTP.
#[derive(Debug)]
pub enum BridgeNotification {
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
    },
}

#[derive(Debug)]
struct PendingHttpCall {
    call_id: String,
    reply_tx: oneshot::Sender<Value>,
}

#[derive(Default)]
struct ToolBridgeState {
    pending: VecDeque<PendingHttpCall>,
    queued_results: VecDeque<(String, Value)>,
}

/// Ephemeral `127.0.0.1:0` HTTP/1.1 MCP server bound for one live `GeminiProcess`.
pub struct McpBridge {
    port: u16,
    bearer_token: String,
    state: Arc<Mutex<ToolBridgeState>>,
    accept_task: JoinHandle<()>,
}

impl std::fmt::Debug for McpBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpBridge")
            .field("port", &self.port)
            .finish()
    }
}

impl Drop for McpBridge {
    fn drop(&mut self) {
        self.abort_pending();
        self.accept_task.abort();
    }
}

impl McpBridge {
    /// Bind an ephemeral localhost TCP port and start serving Streamable HTTP MCP requests.
    pub async fn start(
        tools: &[ToolSpec],
        notify_tx: mpsc::UnboundedSender<BridgeNotification>,
    ) -> Result<Self, LlmError> {
        let listener =
            TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|err| LlmError::Stream {
                    message: format!("cannot bind localhost MCP bridge: {err}"),
                })?;
        let port = listener
            .local_addr()
            .map_err(|err| LlmError::Stream {
                message: format!("cannot read MCP bridge local addr: {err}"),
            })?
            .port();

        let bearer_token = random_hex_token()?;
        let session_id = format!("recode-mcp-{}", &bearer_token[..12]);
        let mcp_tools = Arc::new(mcp_tools_list(tools));
        let state = Arc::new(Mutex::new(ToolBridgeState::default()));

        let token_clone = bearer_token.clone();
        let state_clone = Arc::clone(&state);
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let expected_token = token_clone.clone();
                let sid = session_id.clone();
                let tools_list = Arc::clone(&mcp_tools);
                let bridge_state = Arc::clone(&state_clone);
                let tx = notify_tx.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(
                        stream,
                        &expected_token,
                        &sid,
                        &tools_list,
                        &bridge_state,
                        &tx,
                    )
                    .await;
                });
            }
        });

        Ok(Self {
            port,
            bearer_token,
            state,
            accept_task,
        })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}{MCP_PATH}", self.port)
    }

    pub fn bearer_token(&self) -> &str {
        &self.bearer_token
    }

    /// Deliver tool execution results back to suspended `tools/call` HTTP handlers.
    pub fn deliver_tool_results(&self, results: Vec<(String, Value)>) -> Result<(), LlmError> {
        let mut replies: Vec<(oneshot::Sender<Value>, Value)> = Vec::new();
        {
            let mut guard = self.state.lock().map_err(|_| LlmError::Stream {
                message: "MCP bridge lock poisoned".to_string(),
            })?;
            for (call_id, mcp_result) in results {
                let matched_idx = guard
                    .pending
                    .iter()
                    .position(|p| p.call_id == call_id)
                    .or_else(|| (!guard.pending.is_empty()).then_some(0));
                if let Some(idx) = matched_idx
                    && let Some(pending) = guard.pending.remove(idx)
                {
                    replies.push((pending.reply_tx, mcp_result));
                } else {
                    guard.queued_results.push_back((call_id, mcp_result));
                }
            }
        }
        for (reply_tx, mcp_result) in replies {
            let _ = reply_tx.send(mcp_result);
        }
        Ok(())
    }

    /// Abort any in-flight `tools/call` waiters so tasks exit cleanly on cancellation or drop.
    pub fn abort_pending(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.pending.clear();
            guard.queued_results.clear();
        }
    }
}

fn random_hex_token() -> Result<String, LlmError> {
    let mut buf = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| LlmError::Stream {
            message: "failed generating MCP bridge bearer token".to_string(),
        })?;
    let mut out = String::with_capacity(64);
    for byte in buf {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

async fn handle_connection(
    mut stream: TcpStream,
    expected_token: &str,
    session_id: &str,
    mcp_tools: &[Value],
    state: &Arc<Mutex<ToolBridgeState>>,
    notify_tx: &mpsc::UnboundedSender<BridgeNotification>,
) -> std::io::Result<()> {
    let Some(req) = read_http_request(&mut stream).await? else {
        return write_http_response(&mut stream, 400, "Bad Request", &[], b"").await;
    };

    let path_only = req.path.split('?').next().unwrap_or(&req.path);
    if path_only != MCP_PATH {
        return write_http_response(&mut stream, 404, "Not Found", &[], b"").await;
    }

    let auth_ok = req
        .header("authorization")
        .and_then(|v| {
            let mut parts = v.splitn(2, ' ');
            let scheme = parts.next()?;
            let token = parts.next()?.trim();
            (scheme.eq_ignore_ascii_case("bearer") && token == expected_token).then_some(())
        })
        .is_some();
    if !auth_ok {
        return write_http_response(&mut stream, 401, "Unauthorized", &[], b"").await;
    }

    if req.method.eq_ignore_ascii_case("DELETE") {
        return write_http_response(&mut stream, 200, "OK", &[], b"{}").await;
    }

    if !req.method.eq_ignore_ascii_case("POST") {
        return write_http_response(&mut stream, 405, "Method Not Allowed", &[], b"").await;
    }

    let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
        return write_http_response(
            &mut stream,
            400,
            "Bad Request",
            &[("Content-Type", "application/json")],
            br#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"Invalid JSON"}}"#,
        )
        .await;
    };

    let method = payload.get("method").and_then(Value::as_str).unwrap_or("");
    let id = payload.get("id").cloned();

    // JSON-RPC notification (no id) -> 202 Accepted per MCP Streamable HTTP spec.
    let Some(rpc_id) = id.filter(|v| !v.is_null()) else {
        return write_http_response(
            &mut stream,
            202,
            "Accepted",
            &[("Mcp-Session-Id", session_id)],
            b"",
        )
        .await;
    };

    let (extra_headers, response_json) = match method {
        "initialize" => (
            vec![("Mcp-Session-Id", session_id)],
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": MCP_SERVER_NAME, "version": "1.0.0" }
                }
            }),
        ),
        "ping" => (
            vec![("Mcp-Session-Id", session_id)],
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {}
            }),
        ),
        "tools/list" => (
            vec![("Mcp-Session-Id", session_id)],
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": { "tools": mcp_tools }
            }),
        ),
        "tools/call" => {
            let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));
            let tool_name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let mcp_result = await_tool_execution(state, notify_tx, tool_name, arguments).await;
            (
                vec![("Mcp-Session-Id", session_id)],
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": mcp_result
                }),
            )
        }
        other => (
            vec![("Mcp-Session-Id", session_id)],
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {other}")
                }
            }),
        ),
    };

    let body = serde_json::to_vec(&response_json).unwrap_or_else(|_| b"{}".to_vec());
    let mut headers = vec![("Content-Type", "application/json")];
    headers.extend(extra_headers);
    write_http_response(&mut stream, 200, "OK", &headers, &body).await
}

async fn await_tool_execution(
    state: &Arc<Mutex<ToolBridgeState>>,
    notify_tx: &mpsc::UnboundedSender<BridgeNotification>,
    name: String,
    arguments: Value,
) -> Value {
    let (queued, rx, call_id) = {
        let Ok(mut guard) = state.lock() else {
            return mcp_error("Tool bridge unavailable");
        };
        // A conversation can have several programs one after the other, each with a bridge of its own.
        let call_id = crate::call_ids::new("gcall");
        if let Some((_, immediate)) = guard.queued_results.pop_front() {
            (Some(immediate), None, call_id)
        } else {
            let (reply_tx, reply_rx) = oneshot::channel();
            guard.pending.push_back(PendingHttpCall {
                call_id: call_id.clone(),
                reply_tx,
            });
            (None, Some(reply_rx), call_id)
        }
    };

    if let Some(result) = queued {
        return result;
    }

    if notify_tx
        .send(BridgeNotification::ToolCall {
            call_id,
            name,
            arguments,
        })
        .is_err()
    {
        return mcp_error("Recodeing turn ended before tool execution completed");
    }

    match rx {
        Some(receiver) => match receiver.await {
            Ok(result) => result,
            Err(_) => mcp_error("Tool execution cancelled"),
        },
        None => mcp_error("Tool execution missing receiver"),
    }
}

fn mcp_error(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ParsedHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<ParsedHttpRequest>> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0_u8; 2048];
    let header_end;
    loop {
        if let Some(pos) = find_double_crlf(&buf) {
            header_end = pos;
            break;
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Ok(None);
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.split("\r\n");
    let Some(request_line) = lines.next() else {
        return Ok(None);
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(path), Some(_ver)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(None);
    };

    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let leftover = buf[(header_end + 4)..].to_vec();
    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });

    let body = if is_chunked {
        read_chunked_body(stream, leftover).await?
    } else {
        let content_len = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        if content_len > MAX_HTTP_BODY_BYTES {
            return Ok(None);
        }
        let mut body = leftover;
        if body.len() > content_len {
            body.truncate(content_len);
        }
        while body.len() < content_len {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(None);
            }
            let take = (content_len - body.len()).min(n);
            body.extend_from_slice(&chunk[..take]);
        }
        body
    };

    Ok(Some(ParsedHttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        headers,
        body,
    }))
}

async fn read_chunked_body(stream: &mut TcpStream, initial: Vec<u8>) -> std::io::Result<Vec<u8>> {
    let mut raw = initial;
    let mut decoded = Vec::new();
    let mut buf = [0_u8; 2048];
    let mut pos = 0usize;

    loop {
        let line_end = loop {
            if let Some(offset) = find_crlf(&raw[pos..]) {
                break pos + offset;
            }
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Ok(decoded);
            }
            raw.extend_from_slice(&buf[..n]);
            if raw.len() > MAX_HTTP_BODY_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "chunked body too large",
                ));
            }
        };
        let size_line = String::from_utf8_lossy(&raw[pos..line_end]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_hex, 16).unwrap_or(0);
        pos = line_end + 2;

        if chunk_size == 0 {
            break;
        }
        while raw.len() < pos + chunk_size + 2 {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Ok(decoded);
            }
            raw.extend_from_slice(&buf[..n]);
            if decoded.len() + raw.len() > MAX_HTTP_BODY_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "chunked body too large",
                ));
            }
        }
        decoded.extend_from_slice(&raw[pos..(pos + chunk_size)]);
        pos += chunk_size + 2;
    }

    Ok(decoded)
}

fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|w| w == b"\r\n")
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_chunked_body_split_inside_its_size_lines_decodes_whole() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let writer = tokio::spawn(async move {
            let mut client = TcpStream::connect(addr).await.unwrap();
            for piece in [&b"\r\nhello\r\n"[..], b"6", b"\r\n world\r\n0\r\n\r\n"] {
                client.write_all(piece).await.unwrap();
                client.flush().await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        });
        let (mut server, _) = listener.accept().await.unwrap();
        let body = read_chunked_body(&mut server, b"5".to_vec()).await.unwrap();
        writer.await.unwrap();
        assert_eq!(body, b"hello world");
    }
}
