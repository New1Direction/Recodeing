//! Authenticated REST endpoints for starting, resetting, stopping, and running commands inside
//! an isolated `unkernel` Instant Sandbox.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::paths::Dirs;
use recode_core::sandbox::SandboxPreset;
use recode_tape::redact::redact_string;
use recode_tools::sandbox::{SandboxHandle, SandboxInfo, node_runtime_status};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, Mutex};

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_CMD_BYTES: usize = 16 * 1024;

struct ActiveSandbox {
    handle: Arc<SandboxHandle>,
}

/// Owns at most one active dashboard sandbox and stops it cleanly on drop or shutdown.
#[derive(Default)]
pub(crate) struct SandboxManager {
    active: Mutex<Option<ActiveSandbox>>,
}

impl Drop for SandboxManager {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SandboxManager {
    pub(crate) fn stop(&self) {
        if let Ok(mut guard) = self.active.lock()
            && let Some(prev) = guard.take()
        {
            prev.handle.stop();
        }
    }

    fn info(&self) -> Option<SandboxInfo> {
        self.active
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.handle.info()))
            .filter(|i| i.running)
    }

    fn handle(&self) -> Option<Arc<SandboxHandle>> {
        self.active
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.handle.clone()))
    }

    fn replace(&self, next: Arc<SandboxHandle>) {
        let old = self
            .active
            .lock()
            .ok()
            .and_then(|mut g| g.replace(ActiveSandbox { handle: next }));
        if let Some(prev) = old {
            prev.handle.stop();
        }
    }
}

#[derive(Debug, Deserialize)]
struct StartSandboxRequest {
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    network: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ExecSandboxRequest {
    command: String,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    record_protein: Option<bool>,
}

#[derive(Debug, Serialize)]
struct PresetView {
    #[serde(flatten)]
    preset: SandboxPreset,
    source: String,
    /// What of a project preset waits for trust; absent when nothing does.
    #[serde(skip_serializing_if = "Option::is_none")]
    held_back: Option<String>,
}

/// The presets on offer, where personal presets live, and one sentence for each preset that was
/// refused or held back (a project preset that would replace another, or one whose network and
/// setup commands wait for trust).
fn discover_presets_sync(
    dirs: Option<&Dirs>,
    project: &std::path::Path,
) -> (Vec<PresetView>, String, Vec<String>) {
    let Some(dirs) = dirs else {
        let list = recode_core::sandbox::builtin_sandboxes()
            .into_iter()
            .map(|preset| PresetView {
                preset,
                source: "builtin".into(),
                held_back: None,
            })
            .collect();
        return (list, "~/.config/recode/sandboxes".into(), Vec::new());
    };
    let set = recode_mcp::trust::sandboxes(dirs, project);
    let notices = set
        .warnings
        .iter()
        .map(|warning| recode_tape::redact::redact_string(&warning.to_string()).0)
        .collect();
    let presets = set
        .presets
        .into_iter()
        .map(|item| PresetView {
            preset: item.preset,
            source: match item.source {
                recode_ext::sandboxes::SandboxSource::Builtin => "builtin".into(),
                recode_ext::sandboxes::SandboxSource::User => "user".into(),
                recode_ext::sandboxes::SandboxSource::Project => "project".into(),
            },
            held_back: item.held_back.map(|held| held.notice),
        })
        .collect();
    (
        presets,
        dirs.user_sandboxes().display().to_string(),
        notices,
    )
}

pub(crate) async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.config.project.clone();
    let dirs = state.resolve_dirs();
    let (presets, sandboxes_dir, notices, node_ready, node_hint) =
        tokio::task::spawn_blocking(move || {
            let (presets, dir, notices) = discover_presets_sync(dirs.as_ref(), &project);
            let (ready, hint) = node_runtime_status();
            (presets, dir, notices, ready, hint)
        })
        .await
        .unwrap_or_else(|_| {
            (
                Vec::new(),
                "~/.config/recode/sandboxes".into(),
                Vec::new(),
                false,
                String::new(),
            )
        });

    let active = state.sandbox_manager.info();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "status": if active.is_some() { "running" } else { "stopped" },
            "active": active,
            "node_ready": node_ready,
            "node_hint": node_hint,
            "sandboxes_dir": sandboxes_dir,
            "presets": presets,
            "notices": notices,
        }),
    )
}

pub(crate) async fn start_sandbox(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let req: StartSandboxRequest = if body.is_empty() {
        StartSandboxRequest {
            preset: None,
            network: None,
        }
    } else {
        let Ok(text) = std::str::from_utf8(&body) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
            );
        };
        let Ok(val) = recode_line::parse_unique_json(text) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Malformed JSON request." }),
            );
        };
        let Ok(parsed) = serde_json::from_value(val) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Invalid sandbox start parameters." }),
            );
        };
        parsed
    };

    let project = state.config.project.clone();
    let manager = state.sandbox_manager.clone();
    let preset_id = req.preset.clone();
    let network_override = req.network;
    let dirs = state.resolve_dirs();

    let started =
        tokio::task::spawn_blocking(move || -> Result<(SandboxInfo, Option<String>), String> {
            let (mut preset, notice) = if let Some(dirs) = dirs {
                let set = recode_mcp::trust::sandboxes(&dirs, &project);
                let notice = set
                    .held_back(preset_id.as_deref())
                    .map(|held| held.notice.clone());
                (set.resolve(preset_id.as_deref()), notice)
            } else {
                let preset = recode_core::sandbox::builtin_sandboxes()
                    .into_iter()
                    .find(|p| Some(p.id.as_str()) == preset_id.as_deref())
                    .unwrap_or_else(SandboxPreset::builtin_default);
                (preset, None)
            };
            if let Some(net) = network_override {
                preset.network = net;
            }
            let handle = Arc::new(SandboxHandle::start(&project, &preset)?);
            let info = handle.info();
            manager.replace(handle);
            Ok((info, notice))
        })
        .await;

    match started {
        Ok(Ok((info, notice))) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "status": "running",
                "active": info,
                "notice": notice.map(|notice| recode_tape::redact::redact_string(&notice).0),
            }),
        ),
        Ok(Err(message)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "sandbox_start_failed", "message": message }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "sandbox_unavailable", "message": "Sandbox startup was interrupted." }),
        ),
    }
}

pub(crate) async fn exec_sandbox(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<ExecSandboxRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing command." }),
        );
    };
    if req.command.trim().is_empty() || req.command.len() > MAX_CMD_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Command must be 1..16384 bytes." }),
        );
    }

    let Some(handle) = state.sandbox_manager.handle() else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "sandbox_not_running", "message": "Sandbox is off. Click Start Sandbox first." }),
        );
    };

    let cmd = req.command;
    let cmd_preview = cmd.trim().chars().take(36).collect::<String>();
    let timeout = req.timeout_ms.unwrap_or(60_000).clamp(1_000, 300_000);
    let should_record = req.record_protein.unwrap_or_else(|| {
        let low = cmd.to_ascii_lowercase();
        low.contains("test")
            || low.contains("pytest")
            || low.contains("cargo check")
            || low.contains("cargo test")
            || low.contains("npm run")
    });
    let result =
        tokio::task::spawn_blocking(move || handle.exec(&cmd, Some("/work"), timeout)).await;

    match result {
        Ok(Ok(res)) => {
            if should_record {
                let project = state.current_project();
                let _ = crate::protein_api::record_empirical_observation(
                    &project,
                    &state.protein_manager,
                    crate::protein_api::EmpiricalObservation {
                        label: Some(format!("Sandbox · {cmd_preview}")),
                        mode: "auto".to_string(),
                        confidence_threshold: 0.78,
                        verify_retries: 2,
                        handoff_pct: 75,
                        prefer_sandbox: true,
                        score: if res.exit_code == 0 { 1.0 } else { 0.1 },
                        cost_ms: (res.duration_ms as f64).max(50.0),
                    },
                );
            }
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "stdout": redact_string(&res.stdout).0,
                    "stderr": redact_string(&res.stderr).0,
                    "exit_code": res.exit_code,
                    "duration_ms": res.duration_ms,
                    "protein_recorded": should_record,
                }),
            )
        }
        Ok(Err(message)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "sandbox_exec_failed", "message": message }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "sandbox_unavailable", "message": "Sandbox execution failed." }),
        ),
    }
}

pub(crate) async fn stop_sandbox(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let manager = state.sandbox_manager.clone();
    let _ = tokio::task::spawn_blocking(move || manager.stop()).await;
    json_response(&state, StatusCode::OK, json!({ "status": "stopped" }))
}
