//! One-command MCP server (`recode mcp serve`) exposing deterministic TUI `snapshot`,
//! `act`, `find`, `cell`, `checklist_read`, and `checklist_update` tools in headless or
//! live `--attach <socket>` mode.

use anyhow::{Context, Result};
use recode_core::checklist::{Checklist, ChecklistStatus};
use recode_mcp::server::{McpToolRouter, ServerMeta, ToolDef, ToolResponse, serve_stdio};
use recode_tui::bridge::{BridgeClient, BridgeRequest};
use recode_tui::headless::{HeadlessTui, SnapshotChecklist, SnapshotChecklistItem, TuiAction};
use recode_tui::state::{AppState, StatusInfo};
use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

enum Backend {
    Headless(Arc<Mutex<HeadlessTui>>),
    Attached(PathBuf),
}

pub(crate) struct TuiMcpRouter {
    backend: Backend,
}

impl TuiMcpRouter {
    pub(crate) fn headless(tui: HeadlessTui) -> Self {
        Self {
            backend: Backend::Headless(Arc::new(Mutex::new(tui))),
        }
    }

    pub(crate) fn attached(socket_path: PathBuf) -> Self {
        Self {
            backend: Backend::Attached(socket_path),
        }
    }
}

fn default_headless_state() -> AppState {
    AppState::new(
        StatusInfo {
            model: "headless-tui".into(),
            provider: "recode".into(),
            mode: "smart".into(),
            gate_mode: "ask".into(),
            take_id: "mcp-headless".into(),
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: false,
            show_thinking: false,
            spinner_tick: 0,
            project: None,
            booth: None,
            network: None,
            unplugged: false,
        },
        Vec::new(),
    )
}

impl McpToolRouter for TuiMcpRouter {
    fn tools(&self) -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "tui_snapshot".into(),
                description: "Inspect the current TUI screen buffer (ANSI-free lines), component bounds, focus, input state, and QA checklist progress.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                read_only: true,
            },
            ToolDef {
                name: "tui_act".into(),
                description: "Drive the TUI programmatically with a list of steps (`press`, `type`, `click`, `wheel`, `focus`, `set_checklist_status`) and return a fresh snapshot.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "steps": {
                            "type": "array",
                            "description": "Ordered sequence of TUI actions to perform.",
                            "items": { "type": "object" }
                        }
                    },
                    "required": ["steps"],
                    "additionalProperties": false
                }),
                read_only: false,
            },
            ToolDef {
                name: "tui_find".into(),
                description: "Find all (x, y) 0-based grid coordinates where exact text appears on the rendered TUI screen.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "minLength": 1 }
                    },
                    "required": ["text"],
                    "additionalProperties": false
                }),
                read_only: true,
            },
            ToolDef {
                name: "tui_cell".into(),
                description: "Inspect the character symbol and fg/bg style of a single (x, y) grid cell on the rendered TUI screen.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "x": { "type": "integer", "minimum": 0 },
                        "y": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["x", "y"],
                    "additionalProperties": false
                }),
                read_only: true,
            },
            ToolDef {
                name: "checklist_read".into(),
                description: "Read the structured Visual QA / Testing Checklist items, statuses, evidence notes, and completion summary.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                read_only: true,
            },
            ToolDef {
                name: "checklist_update".into(),
                description: "Update a checklist item (`pending`, `running`, `pass`, `fail`, `skip`) with optional redacted single-line evidence persisted to Markdown and reflected live in the TUI.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "status": {
                            "type": "string",
                            "enum": ["pending", "running", "pass", "fail", "skip"]
                        },
                        "evidence": { "type": "string" }
                    },
                    "required": ["id", "status"],
                    "additionalProperties": false
                }),
                read_only: false,
            },
        ]
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolResponse> + Send + 'a>> {
        Box::pin(async move {
            match &self.backend {
                Backend::Attached(socket_path) => {
                    let req = match build_bridge_request(name, &arguments) {
                        Ok(req) => req,
                        Err(msg) => return ToolResponse::err(msg),
                    };
                    match BridgeClient::call(socket_path, &req).await {
                        Ok(data) => ToolResponse::ok_json(&data),
                        Err(err) => ToolResponse::err(err),
                    }
                }
                Backend::Headless(tui) => call_headless(tui, name, &arguments),
            }
        })
    }
}

fn build_bridge_request(name: &str, args: &Value) -> std::result::Result<BridgeRequest, String> {
    match name {
        "tui_snapshot" => Ok(BridgeRequest::Snapshot),
        "tui_act" => {
            let steps_val = args
                .get("steps")
                .cloned()
                .ok_or_else(|| "tui_act requires array field `steps`".to_string())?;
            let steps: Vec<TuiAction> = serde_json::from_value(steps_val)
                .map_err(|err| format!("invalid tui_act steps: {err}"))?;
            Ok(BridgeRequest::Act { steps })
        }
        "tui_find" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| "tui_find requires string field `text`".to_string())?
                .to_string();
            Ok(BridgeRequest::Find { text })
        }
        "tui_cell" => {
            let x = args
                .get("x")
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .ok_or_else(|| "tui_cell requires u16 field `x`".to_string())?;
            let y = args
                .get("y")
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .ok_or_else(|| "tui_cell requires u16 field `y`".to_string())?;
            Ok(BridgeRequest::Cell { x, y })
        }
        "checklist_read" => Ok(BridgeRequest::ChecklistRead),
        "checklist_update" => {
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "checklist_update requires string field `id`".to_string())?
                .to_string();
            let raw_status = args
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| "checklist_update requires string field `status`".to_string())?;
            let status = ChecklistStatus::from_str_lossy(raw_status).ok_or_else(|| {
                format!("invalid checklist status `{raw_status}`; use pending, running, pass, fail, or skip")
            })?;
            let evidence = args
                .get("evidence")
                .and_then(Value::as_str)
                .map(|s| recode_tape::redact::redact_string(s).0);
            Ok(BridgeRequest::ChecklistUpdate {
                id,
                status,
                evidence,
            })
        }
        _ => Err(format!("unknown tool `{name}`")),
    }
}

fn call_headless(tui: &Arc<Mutex<HeadlessTui>>, name: &str, args: &Value) -> ToolResponse {
    let req = match build_bridge_request(name, args) {
        Ok(req) => req,
        Err(msg) => return ToolResponse::err(msg),
    };
    let Ok(mut guard) = tui.lock() else {
        return ToolResponse::err("headless TUI lock poisoned");
    };
    match req {
        BridgeRequest::Snapshot => {
            let snap = guard.snapshot();
            match serde_json::to_value(snap) {
                Ok(v) => ToolResponse::ok_json(&v),
                Err(e) => ToolResponse::err(e.to_string()),
            }
        }
        BridgeRequest::Act { steps } => match guard.act(steps) {
            Ok(res) => match serde_json::to_value(res) {
                Ok(v) => ToolResponse::ok_json(&v),
                Err(e) => ToolResponse::err(e.to_string()),
            },
            Err(err) => ToolResponse::err(err),
        },
        BridgeRequest::Find { text } => {
            let hits = guard.find(&text);
            ToolResponse::ok_json(&json!({ "matches": hits }))
        }
        BridgeRequest::Cell { x, y } => match guard.cell(x, y) {
            Some(cell) => match serde_json::to_value(cell) {
                Ok(v) => ToolResponse::ok_json(&v),
                Err(e) => ToolResponse::err(e.to_string()),
            },
            None => ToolResponse::err(format!("cell ({x}, {y}) is out of bounds")),
        },
        BridgeRequest::ChecklistRead => {
            let Some(cl) = &guard.state.checklist else {
                return ToolResponse::err("no checklist loaded (pass `--checklist <FILE>`)");
            };
            let snap = SnapshotChecklist {
                title: cl.title.clone(),
                path: cl.source_path.as_ref().map(|p| p.display().to_string()),
                summary: cl.summary(),
                items: cl
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| SnapshotChecklistItem {
                        id: item.id.clone(),
                        section: item.section.clone(),
                        title: item.title.clone(),
                        status: item.status,
                        evidence: item.evidence.clone(),
                        selected: i == guard.state.checklist_selected,
                    })
                    .collect(),
            };
            match serde_json::to_value(snap) {
                Ok(v) => ToolResponse::ok_json(&v),
                Err(e) => ToolResponse::err(e.to_string()),
            }
        }
        BridgeRequest::ChecklistUpdate {
            id,
            status,
            evidence,
        } => {
            let clean_ev = evidence
                .as_deref()
                .map(|s| recode_tape::redact::redact_string(s).0);
            let outcome = {
                let Some(cl) = &mut guard.state.checklist else {
                    return ToolResponse::err("no checklist loaded (pass `--checklist <FILE>`)");
                };
                match cl.set_status(&id, status, clean_ev) {
                    Ok(item) => {
                        let pos = cl.items.iter().position(|it| it.id == item.id);
                        if cl.source_path.is_some()
                            && let Err(err) = cl.save()
                        {
                            return ToolResponse::err(format!("failed saving checklist: {err}"));
                        }
                        Ok((item, cl.summary(), pos))
                    }
                    Err(err) => Err(err),
                }
            };
            match outcome {
                Ok((item, summary, pos)) => {
                    if let Some(pos) = pos {
                        guard.state.checklist_selected = pos;
                    }
                    guard.state.show_checklist = true;
                    ToolResponse::ok_json(&json!({
                        "item": item,
                        "summary": summary,
                    }))
                }
                Err(err) => ToolResponse::err(err),
            }
        }
    }
}

pub(crate) async fn run_serve(
    attach: Option<PathBuf>,
    checklist: Option<PathBuf>,
    width: u16,
    height: u16,
) -> Result<()> {
    let router: Arc<dyn McpToolRouter> = if let Some(sock) = attach {
        Arc::new(TuiMcpRouter::attached(sock))
    } else {
        let mut tui = HeadlessTui::new(default_headless_state(), width, height);
        if let Some(cl_path) = checklist {
            let cl = Checklist::load(&cl_path)
                .with_context(|| format!("cannot load checklist {}", cl_path.display()))?;
            tui.state.set_checklist(Some(cl));
        }
        Arc::new(TuiMcpRouter::headless(tui))
    };

    let meta = ServerMeta {
        name: "recode-tui-mcp".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        instructions: Some(
            "Recodeing agent-native TUI & QA Checklist MCP server. Use `tui_snapshot`, `tui_act`, `tui_find`, `tui_cell`, `checklist_read`, and `checklist_update`.".to_string(),
        ),
    };

    serve_stdio(meta, router)
        .await
        .map_err(|err| anyhow::anyhow!(err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_mcp::server::serve_streams;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn mcp_serve_exposes_six_tools_and_updates_checklist_over_jsonrpc() {
        let tmp = tempfile::tempdir().unwrap();
        let cl_path = tmp.path().join("QA.md");
        std::fs::write(
            &cl_path,
            "# Split QA\n## Gameplay\n- [ ] Spawn area renders cleanly\n- [ ] Agent opens chest\n",
        )
        .unwrap();

        let mut tui = HeadlessTui::new(default_headless_state(), 110, 30);
        tui.load_checklist(&cl_path).unwrap();
        let router: Arc<dyn McpToolRouter> = Arc::new(TuiMcpRouter::headless(tui));

        let (client_read, server_write) = tokio::io::duplex(32 * 1024);
        let (server_read, mut client_write) = tokio::io::duplex(32 * 1024);
        let meta = ServerMeta {
            name: "recode-tui-mcp".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            instructions: None,
        };
        let server_task = tokio::spawn(serve_streams(meta, router, server_read, server_write));
        let mut lines = BufReader::new(client_read).lines();

        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"qa\",\"version\":\"1.0\"}}}\n",
            )
            .await
            .unwrap();
        let _init: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        client_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();

        // List all 6 tools.
        client_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n")
            .await
            .unwrap();
        let list_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let tool_names: Vec<&str> = list_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for expected in [
            "tui_snapshot",
            "tui_act",
            "tui_find",
            "tui_cell",
            "checklist_read",
            "checklist_update",
        ] {
            assert!(tool_names.contains(&expected), "{tool_names:?}");
        }

        // Snapshot shows split screen checklist title.
        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"tui_snapshot\",\"arguments\":{}}}\n",
            )
            .await
            .unwrap();
        let snap_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let snap_text = snap_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(snap_text.contains("QA: Split QA"), "{snap_text}");

        // Update item #2 cleanly via MCP tool and verify disk persistence.
        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"checklist_update\",\"arguments\":{\"id\":\"2\",\"status\":\"pass\",\"evidence\":\"chest inventory verified\"}}}\n",
            )
            .await
            .unwrap();
        let upd_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let upd_text = upd_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(upd_text.contains("\"passed\": 1"), "{upd_text}");

        // Drive TUI find + act (click & type) over MCP.
        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"tui_find\",\"arguments\":{\"text\":\"Spawn area\"}}}\n",
            )
            .await
            .unwrap();
        let find_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let find_text = find_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(find_text.contains("matches"), "{find_text}");

        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"tui_act\",\"arguments\":{\"steps\":[{\"action\":\"focus\",\"pane\":\"checklist\"},{\"action\":\"press\",\"key\":\"up\"},{\"action\":\"press\",\"key\":\"x\"}]}}}\n",
            )
            .await
            .unwrap();
        let act_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let act_text = act_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(act_text.contains("\"passed\": 2"), "{act_text}");

        drop(client_write);
        server_task.await.unwrap().unwrap();

        let disk = std::fs::read_to_string(&cl_path).unwrap();
        assert!(disk.contains("- [x] Spawn area renders cleanly"));
        assert!(disk.contains("- [x] Agent opens chest\n  > chest inventory verified"));
    }
}
