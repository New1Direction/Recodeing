//! Live `claude` child process manager with continuous NDJSON control-request handling and
//! bidirectional SDK MCP tool bridging.

use super::probe::{parse_initialize_response, validate_probe};
use super::protocol::{
    SystemPromptMode, apply_isolation_env, build_initialize_request, build_spawn_args,
    mcp_tools_list,
};
use super::{CONNECTION, ClaudeAgentError, ClaudeModelInfo, MCP_SERVER_NAME, TOOL_PREFIX};
use recode_core::{Effort, LlmError, ToolSpec};
use recode_gate::programs::Program;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const INIT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STDERR_BYTES: usize = 4096;

#[derive(Clone, Debug)]
struct PendingMcpCall {
    control_request_id: String,
    jsonrpc_id: Value,
    tool_use_id: Option<String>,
}

#[derive(Default)]
struct ToolBridge {
    pending: VecDeque<PendingMcpCall>,
    queued_results: VecDeque<(String, Value)>,
}

/// One live `claude` CLI process speaking `stream-json` NDJSON over stdin/stdout.
pub struct ClaudeProcess {
    stdin_tx: mpsc::UnboundedSender<String>,
    event_rx: mpsc::UnboundedReceiver<Result<Value, String>>,
    bridge: Arc<Mutex<ToolBridge>>,
    advertised_models: Vec<ClaudeModelInfo>,
    stderr_tail: Arc<Mutex<String>>,
    /// Dropped, it is killed with everything it started.
    _program: Program,
    _writer_task: JoinHandle<()>,
    _reader_task: JoinHandle<()>,
    _stderr_task: JoinHandle<()>,
}

impl std::fmt::Debug for ClaudeProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeProcess")
            .field("advertised_models", &self.advertised_models.len())
            .finish()
    }
}

impl ClaudeProcess {
    /// Spawn a new `claude` process, run the `initialize` handshake, verify version and login,
    /// and start the background control/MCP/event pump.
    pub async fn spawn(
        executable: &Path,
        cwd: Option<&Path>,
        scratch: Option<&Path>,
        model: &str,
        effort: Option<Effort>,
        system_mode: SystemPromptMode,
        tools: &[ToolSpec],
    ) -> Result<Self, LlmError> {
        let mut cmd = Command::new(executable);
        cmd.args(build_spawn_args(Some(model), effort, true));
        apply_isolation_env(&mut cmd);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        // The scratchpad Claude Code's prompt offers the model lives under this folder.
        if let Some(dir) = scratch {
            cmd.env("CLAUDE_CODE_TMPDIR", dir);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        let program = Program::start(&mut cmd, Stdio::piped()).map_err(|err| {
            ClaudeAgentError::Spawn {
                message: err.to_string(),
            }
            .into_llm_error()
        })?;
        let mut program = program.killed_at_once();

        let mut stdin = program.take_stdin().ok_or_else(|| LlmError::Stream {
            message: "claude stdin pipe unavailable".to_string(),
        })?;
        let stdout = program.take_stdout().ok_or_else(|| LlmError::Stream {
            message: "claude stdout pipe unavailable".to_string(),
        })?;
        let stderr = program.take_stderr().ok_or_else(|| LlmError::Stream {
            message: "claude stderr pipe unavailable".to_string(),
        })?;

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_tail_writer = Arc::clone(&stderr_tail);
        let stderr_task = tokio::spawn(async move {
            let mut reader = stderr;
            let mut buf = [0_u8; 1024];
            while let Ok(n) = reader.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let chunk = String::from_utf8_lossy(&buf[..n]);
                if let Ok(mut guard) = stderr_tail_writer.lock() {
                    guard.push_str(&chunk);
                    if guard.len() > MAX_STDERR_BYTES {
                        let excess = guard.len() - MAX_STDERR_BYTES;
                        let mut cut = excess;
                        while !guard.is_char_boundary(cut) && cut < guard.len() {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            }
        });

        let init_id = "init-0";
        let init_payload =
            serde_json::to_string(&build_initialize_request(init_id, &system_mode, tools))
                .map_err(|err| LlmError::Stream {
                    message: format!("cannot serialize initialize request: {err}"),
                })?;

        stdin
            .write_all(format!("{init_payload}\n").as_bytes())
            .await
            .map_err(|err| LlmError::Stream {
                message: format!("failed writing initialize request: {err}"),
            })?;
        stdin.flush().await.map_err(|err| LlmError::Stream {
            message: format!("failed flushing initialize request: {err}"),
        })?;

        let mut lines = BufReader::new(stdout).lines();
        let probe_res = tokio::time::timeout(INIT_TIMEOUT, async {
            while let Some(line) = lines.next_line().await.map_err(|err| LlmError::Stream {
                message: format!("failed reading claude stdout: {err}"),
            })? {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if value.get("type").and_then(Value::as_str) == Some("control_response")
                    && value
                        .get("response")
                        .and_then(|r| r.get("request_id"))
                        .and_then(Value::as_str)
                        == Some(init_id)
                {
                    return parse_initialize_response(&value).map_err(|e| e.into_llm_error());
                }
            }
            let detail = stderr_tail
                .lock()
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            Err(LlmError::Stream {
                message: detail.unwrap_or_else(|| {
                    "claude exited before completing initialization".to_string()
                }),
            })
        })
        .await
        .map_err(|_| LlmError::Timeout {
            connection: CONNECTION.to_string(),
            idle_ms: INIT_TIMEOUT.as_millis() as u64,
        })??;

        validate_probe(&probe_res).map_err(|err| err.into_llm_error())?;

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let writer_task = tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if !line.ends_with('\n') && stdin.write_all(b"\n").await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        let (event_tx, event_rx) = mpsc::unbounded_channel::<Result<Value, String>>();
        let bridge = Arc::new(Mutex::new(ToolBridge::default()));
        let bridge_reader = Arc::clone(&bridge);
        let stdin_tx_reader = stdin_tx.clone();
        let mcp_tools = mcp_tools_list(tools);

        let reader_task = tokio::spawn(async move {
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        let msg_type = value.get("type").and_then(Value::as_str);
                        if msg_type == Some("control_request") {
                            handle_control_request(
                                &value,
                                &mcp_tools,
                                &bridge_reader,
                                &stdin_tx_reader,
                            );
                            continue;
                        }
                        if msg_type == Some("control_response") {
                            continue;
                        }
                        if event_tx.send(Ok(value)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        let _ = event_tx.send(Err(format!("claude stdout read error: {err}")));
                        break;
                    }
                }
            }
        });

        Ok(Self {
            stdin_tx,
            event_rx,
            bridge,
            advertised_models: probe_res.models,
            stderr_tail,
            _program: program,
            _writer_task: writer_task,
            _reader_task: reader_task,
            _stderr_task: stderr_task,
        })
    }

    /// Models advertised by this `claude` process during initialization.
    pub fn advertised_models(&self) -> &[ClaudeModelInfo] {
        &self.advertised_models
    }

    /// Last stderr output captured from `claude`, if any.
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    /// Send one serialized JSON line (`user` message) to `claude`.
    pub fn send_json(&self, value: &Value) -> Result<(), LlmError> {
        let line = serde_json::to_string(value).map_err(|err| LlmError::Stream {
            message: format!("cannot encode message for claude: {err}"),
        })?;
        self.stdin_tx.send(line).map_err(|_| LlmError::Stream {
            message: "claude process stdin closed".to_string(),
        })
    }

    /// Deliver tool results for the current tool-call batch. Any call already waiting on
    /// `mcp_message` `tools/call` receives its `control_response` immediately; subsequent
    /// serialized `tools/call` requests will match from the queue as they arrive.
    pub fn deliver_tool_results(&self, results: Vec<(String, Value)>) -> Result<(), LlmError> {
        let mut to_send: Vec<(PendingMcpCall, Value)> = Vec::new();
        {
            let mut guard = self.bridge.lock().map_err(|_| LlmError::Stream {
                message: "tool bridge lock poisoned".to_string(),
            })?;
            for (call_id, mcp_result) in results {
                let matched_idx = guard
                    .pending
                    .iter()
                    .position(|p| p.tool_use_id.as_deref() == Some(call_id.as_str()))
                    .or_else(|| guard.pending.iter().position(|p| p.tool_use_id.is_none()));
                if let Some(idx) = matched_idx
                    && let Some(pending) = guard.pending.remove(idx)
                {
                    to_send.push((pending, mcp_result));
                } else {
                    guard.queued_results.push_back((call_id, mcp_result));
                }
            }
        }
        for (pending, mcp_result) in to_send {
            let reply = mcp_tool_control_response(
                &pending.control_request_id,
                &pending.jsonrpc_id,
                mcp_result,
            );
            self.send_json(&reply)?;
        }
        Ok(())
    }

    /// Send a best-effort interrupt control request to `claude`.
    pub fn interrupt(&self) {
        let req = json!({
            "request_id": "interrupt-0",
            "type": "control_request",
            "request": { "subtype": "interrupt" }
        });
        if let Ok(line) = serde_json::to_string(&req) {
            let _ = self.stdin_tx.send(line);
        }
    }

    /// Read the next NDJSON event message from `claude`, or `None` on EOF.
    pub async fn next_event(&mut self) -> Option<Result<Value, String>> {
        self.event_rx.recv().await
    }
}

fn send_control_response(
    stdin_tx: &mpsc::UnboundedSender<String>,
    request_id: &str,
    response_body: Value,
) {
    let envelope = json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": response_body
        }
    });
    if let Ok(line) = serde_json::to_string(&envelope) {
        let _ = stdin_tx.send(line);
    }
}

fn mcp_tool_control_response(request_id: &str, jsonrpc_id: &Value, mcp_result: Value) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "mcp_response": {
                    "jsonrpc": "2.0",
                    "id": jsonrpc_id,
                    "result": mcp_result
                }
            }
        }
    })
}

fn handle_control_request(
    msg: &Value,
    mcp_tools: &[Value],
    bridge: &Arc<Mutex<ToolBridge>>,
    stdin_tx: &mpsc::UnboundedSender<String>,
) {
    let Some(request_id) = msg.get("request_id").and_then(Value::as_str) else {
        return;
    };
    let Some(req) = msg.get("request") else {
        return;
    };
    let subtype = req.get("subtype").and_then(Value::as_str).unwrap_or("");
    match subtype {
        "hook_callback" => {
            send_control_response(stdin_tx, request_id, json!({}));
        }
        "can_use_tool" => {
            let tool_name = req.get("tool_name").and_then(Value::as_str).unwrap_or("");
            if tool_name.starts_with(TOOL_PREFIX) {
                let updated = req.get("input").cloned().unwrap_or_else(|| json!({}));
                send_control_response(
                    stdin_tx,
                    request_id,
                    json!({ "behavior": "allow", "updatedInput": updated }),
                );
            } else {
                send_control_response(
                    stdin_tx,
                    request_id,
                    json!({ "behavior": "deny", "message": "Tool not available" }),
                );
            }
        }
        "mcp_message" => {
            handle_mcp_message(request_id, req, mcp_tools, bridge, stdin_tx);
        }
        _ => {
            send_control_response(stdin_tx, request_id, json!({}));
        }
    }
}

fn handle_mcp_message(
    request_id: &str,
    req: &Value,
    mcp_tools: &[Value],
    bridge: &Arc<Mutex<ToolBridge>>,
    stdin_tx: &mpsc::UnboundedSender<String>,
) {
    let Some(rpc) = req.get("message") else {
        return;
    };
    let method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
    let jsonrpc_id = rpc.get("id").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            send_control_response(
                stdin_tx,
                request_id,
                json!({
                    "mcp_response": {
                        "jsonrpc": "2.0",
                        "id": jsonrpc_id,
                        "result": {
                            "protocolVersion": "2025-11-25",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": MCP_SERVER_NAME, "version": "1.0.0" }
                        }
                    }
                }),
            );
        }
        "notifications/initialized" => {
            send_control_response(
                stdin_tx,
                request_id,
                json!({
                    "mcp_response": {
                        "jsonrpc": "2.0",
                        "id": jsonrpc_id,
                        "result": {}
                    }
                }),
            );
        }
        "tools/list" => {
            send_control_response(
                stdin_tx,
                request_id,
                json!({
                    "mcp_response": {
                        "jsonrpc": "2.0",
                        "id": jsonrpc_id,
                        "result": { "tools": mcp_tools }
                    }
                }),
            );
        }
        "tools/call" => {
            let params = rpc.get("params");
            let short_name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let is_offered = mcp_tools
                .iter()
                .any(|t| t.get("name").and_then(Value::as_str) == Some(short_name));
            if !is_offered {
                let err_res = json!({
                    "content": [{ "type": "text", "text": format!("Unregistered tool: {short_name}") }],
                    "isError": true
                });
                let reply = mcp_tool_control_response(request_id, &jsonrpc_id, err_res);
                if let Ok(line) = serde_json::to_string(&reply) {
                    let _ = stdin_tx.send(line);
                }
                return;
            }
            let tool_use_id = params
                .and_then(|p| p.get("_meta"))
                .and_then(|m| m.get("claudecode/toolUseId"))
                .and_then(Value::as_str)
                .map(str::to_string);

            let immediate = {
                let Ok(mut guard) = bridge.lock() else {
                    return;
                };
                let idx = match tool_use_id.as_deref() {
                    Some(id) => guard.queued_results.iter().position(|(cid, _)| cid == id),
                    None => (!guard.queued_results.is_empty()).then_some(0),
                };
                if let Some(pos) = idx {
                    guard.queued_results.remove(pos).map(|(_, res)| res)
                } else {
                    guard.pending.push_back(PendingMcpCall {
                        control_request_id: request_id.to_string(),
                        jsonrpc_id: jsonrpc_id.clone(),
                        tool_use_id,
                    });
                    None
                }
            };

            if let Some(mcp_result) = immediate {
                let reply = mcp_tool_control_response(request_id, &jsonrpc_id, mcp_result);
                if let Ok(line) = serde_json::to_string(&reply) {
                    let _ = stdin_tx.send(line);
                }
            }
        }
        _ => {
            send_control_response(
                stdin_tx,
                request_id,
                json!({
                    "mcp_response": {
                        "jsonrpc": "2.0",
                        "id": jsonrpc_id,
                        "result": {}
                    }
                }),
            );
        }
    }
}
