//! Orchestrator configuration (`POST`/`GET /api/orchestrator/config`) and `Auto` mode prompt
//! routing (`POST /api/orchestrator/route`) backed by `recode-decider` with safe fallback.

use crate::{Shared, api_authenticated, json_response, session::RuntimeOrchEnv, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::{Decider, DecisionOption, DecisionRequest};
use recode_decider::StrandsDecider;
use recode_ext::settings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_PROMPT_BYTES: usize = 8 * 1024;
pub(crate) const DEFAULT_DECIDER_URL: &str = "http://127.0.0.1:8000/v1/systemone";
pub(crate) const DEFAULT_DECIDER_THRESHOLD: f64 = 0.75;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RouteDecisionView {
    pub chosen_mode: String,
    pub confidence: f64,
    pub low_confidence: bool,
    pub source: String,
    pub reason: String,
    pub model: Option<String>,
    pub latency_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
struct CliWorkerView {
    id: &'static str,
    name: &'static str,
    installed: bool,
    binary_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SetOrchConfigRequest {
    #[serde(default)]
    decider_url: Option<String>,
    #[serde(default)]
    decider_threshold: Option<f64>,
    #[serde(default)]
    verify_command: Option<String>,
    #[serde(default)]
    verify_max_retries: Option<u8>,
    #[serde(default)]
    verify_in_sandbox: Option<bool>,
    #[serde(default)]
    escalation_provider: Option<String>,
    #[serde(default)]
    escalation_model: Option<String>,
    #[serde(default)]
    external_cli_worker: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RoutePromptRequest {
    prompt: String,
}

fn clean_opt_str(raw: Option<&str>, max_len: usize) -> Result<Option<String>, &'static str> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err("Value is too long or contains control characters.");
    }
    Ok(Some(trimmed.to_owned()))
}

fn valid_provider_id(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => Some("anthropic"),
        "claude-agent" => Some("claude-agent"),
        "chatgpt" => Some("chatgpt"),
        "openai" => Some("openai"),
        "openrouter" => Some("openrouter"),
        "gemini" | "google" => Some("gemini"),
        "gemini-agent" | "gemini-plan" => Some("gemini-agent"),
        "local" => Some("local"),
        _ => None,
    }
}

fn normalize_cli_worker(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(s) = raw else {
        return Ok(None);
    };
    match s.trim().to_ascii_lowercase().as_str() {
        "" | "none" | "native" => Ok(None),
        "claude" | "claude-code" => Ok(Some("claude".to_string())),
        "codex" => Ok(Some("codex".to_string())),
        _ => Err("Unsupported external CLI worker runtime (use `claude`, `codex`, or `none`)."),
    }
}

fn detect_cli_workers() -> Vec<CliWorkerView> {
    [("claude", "Claude Code CLI"), ("codex", "Codex CLI")]
        .into_iter()
        .map(|(id, name)| {
            let found = which::which(id).ok();
            CliWorkerView {
                id,
                name,
                installed: found.is_some(),
                binary_path: found.map(|p| p.to_string_lossy().into_owned()),
            }
        })
        .collect()
}

fn parse_loopback_host_port(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if authority.contains(':') {
        Some(authority.to_owned())
    } else {
        Some(format!("{authority}:80"))
    }
}

async fn probe_decider_reachable(url: &str) -> bool {
    if StrandsDecider::new(url, Duration::from_secs(1)).is_err() {
        return false;
    }
    let Some(addr) = parse_loopback_host_port(url) else {
        return false;
    };
    tokio::time::timeout(
        Duration::from_millis(180),
        tokio::net::TcpStream::connect(&addr),
    )
    .await
    .is_ok_and(|res| res.is_ok())
}

fn heuristic_route(prompt: &str) -> (&'static str, f64, &'static str) {
    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();
    let words = trimmed.split_whitespace().count();

    let team_hints = [
        "parallel",
        "refactor",
        "migrate",
        "all files",
        "every file",
        "multiple files",
        "implement",
        "add tests",
        "fix tests",
        "and test",
        "sub-agent",
        "subagent",
    ];
    if team_hints.iter().any(|k| lower.contains(k)) || trimmed.len() > 260 {
        return (
            "team",
            0.84,
            "Multi-step implementation or refactor routes to Team (parallel helpers)",
        );
    }

    let plan_hints = [
        "plan",
        "design",
        "architect",
        "review",
        "audit",
        "explore",
        "investigate",
        "compare",
        "trace",
    ];
    if plan_hints.iter().any(|k| lower.contains(k)) {
        return (
            "plan",
            0.83,
            "Read-only exploration or architectural review routes to Plan",
        );
    }

    if words <= 18 {
        return (
            "fast",
            0.82,
            "Short direct task routes to Fast single-stream execution",
        );
    }

    (
        "plan",
        0.74,
        "Defaulting moderate multi-sentence task to Plan first",
    )
}

pub(crate) async fn get_orchestrator_config(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.config.project.clone();
    let dirs = state.resolve_dirs();
    let loaded = tokio::task::spawn_blocking(move || {
        // Commands and endpoints a project file may never set, or may set only once the
        // person trusts it, are not shown or used here.
        let ui = crate::project_settings::applied(dirs.as_ref(), &project)
            .map(|applied| applied.settings.ui)
            .unwrap_or_default();
        let workers = detect_cli_workers();
        (ui, workers)
    })
    .await;

    let Ok((ui, cli_workers)) = loaded else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "config_unavailable", "message": "Could not load orchestrator configuration." }),
        );
    };

    let decider_url = ui
        .decider_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_DECIDER_URL.to_string());
    let decider_threshold = ui
        .decider_threshold
        .filter(|t| t.is_finite() && (0.50..=0.99).contains(t))
        .unwrap_or(DEFAULT_DECIDER_THRESHOLD);
    let reachable = probe_decider_reachable(&decider_url).await;
    let last_route = state.last_route.lock().ok().and_then(|guard| guard.clone());

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "decider": {
                "url": decider_url,
                "threshold": decider_threshold,
                "reachable": reachable,
            },
            "verification": {
                "command": ui.verify_command,
                "max_retries": ui.verify_max_retries.unwrap_or(2).clamp(1, 3),
                "use_sandbox": ui.verify_in_sandbox,
                "escalation_provider": ui.escalation_provider,
                "escalation_model": ui.escalation_model,
            },
            "external_cli_worker": ui.external_cli_worker,
            "cli_workers": cli_workers,
            "last_route": last_route,
        }),
    )
}

pub(crate) async fn set_orchestrator_config(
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
    let Ok(req) = serde_json::from_value::<SetOrchConfigRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid orchestrator configuration payload." }),
        );
    };

    let decider_url = match clean_opt_str(req.decider_url.as_deref(), 256) {
        Ok(Some(url)) => {
            if let Err(err) = StrandsDecider::new(&url, Duration::from_secs(1)) {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": format!("Invalid Strands Decider URL: {err}") }),
                );
            }
            Some(url)
        }
        Ok(None) => None,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": msg }),
            );
        }
    };

    let decider_threshold = match req.decider_threshold {
        Some(t) if t.is_finite() && (0.50..=0.99).contains(&t) => Some(t),
        Some(_) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Decider confidence threshold must be between 0.50 and 0.99." }),
            );
        }
        None => None,
    };

    let verify_command = match clean_opt_str(req.verify_command.as_deref(), 256) {
        Ok(v) => v,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": msg }),
            );
        }
    };

    let verify_max_retries = match req.verify_max_retries {
        Some(n) if (1..=3).contains(&n) => Some(n),
        Some(_) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Verification retries must be between 1 and 3." }),
            );
        }
        None => None,
    };

    let verify_in_sandbox = req.verify_in_sandbox.unwrap_or(false);

    let (escalation_provider, escalation_model) = match (
        clean_opt_str(req.escalation_provider.as_deref(), 64),
        clean_opt_str(req.escalation_model.as_deref(), 256),
    ) {
        (Ok(Some(p)), Ok(Some(m))) => {
            let Some(valid_p) = valid_provider_id(&p) else {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Unsupported escalation provider." }),
                );
            };
            (Some(valid_p.to_string()), Some(m))
        }
        (Err(msg), _) | (_, Err(msg)) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": msg }),
            );
        }
        _ => (None, None),
    };

    let external_cli_worker = match normalize_cli_worker(req.external_cli_worker.as_deref()) {
        Ok(v) => v,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": msg }),
            );
        }
    };

    let runtime_env = RuntimeOrchEnv {
        verify_command: verify_command.clone(),
        verify_max_retries,
        verify_in_sandbox,
        escalation_provider: escalation_provider.clone(),
        escalation_model: escalation_model.clone(),
        external_cli_worker: external_cli_worker.clone(),
    };

    let dirs_opt = state.resolve_dirs();
    let saved = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dirs = dirs_opt.ok_or_else(|| "User directories are unavailable.".to_string())?;
        let file = dirs.settings_file();
        let d_url = decider_url.map(Value::String);
        let d_thr = decider_threshold.map(|t| json!(t));
        let v_cmd = verify_command.map(Value::String);
        let v_ret = verify_max_retries.map(|r| json!(r));
        let v_sbx = if verify_in_sandbox {
            Some(Value::Bool(true))
        } else {
            None
        };
        let e_prov = escalation_provider.map(Value::String);
        let e_mod = escalation_model.map(Value::String);
        let cli_w = external_cli_worker.map(Value::String);

        settings::write_setting(&file, &["ui", "decider_url"], d_url.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "decider_threshold"], d_thr.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "verify_command"], v_cmd.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "verify_max_retries"], v_ret.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "verify_in_sandbox"], v_sbx.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "escalation_provider"], e_prov.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "escalation_model"], e_mod.as_ref())
            .map_err(|err| err.to_string())?;
        settings::write_setting(&file, &["ui", "external_cli_worker"], cli_w.as_ref())
            .map_err(|err| err.to_string())?;
        Ok(())
    })
    .await;

    match saved {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "config_save_failed", "message": msg }),
            );
        }
        Err(_) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "config_save_failed", "message": "Could not save orchestrator configuration." }),
            );
        }
    }

    if let Some(manager) = state.live_manager.clone() {
        manager
            .update_orchestrator_config(&state, runtime_env)
            .await;
    }

    get_orchestrator_config(State(state), headers).await
}

pub(crate) async fn route_prompt(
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
    let Ok(req) = serde_json::from_value::<RoutePromptRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing prompt text." }),
        );
    };
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Prompt must be non-empty and within 8 KiB." }),
        );
    }

    let project = state.config.project.clone();
    let dirs_opt = state.resolve_dirs();
    let (decider_url, threshold) = tokio::task::spawn_blocking(move || {
        // Commands and endpoints a project file may never set, or may set only once the
        // person trusts it, are not shown or used here.
        let ui = crate::project_settings::applied(dirs_opt.as_ref(), &project)
            .map(|applied| applied.settings.ui)
            .unwrap_or_default();
        let url = ui
            .decider_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_DECIDER_URL.to_string());
        let threshold = ui
            .decider_threshold
            .filter(|t| t.is_finite() && (0.50..=0.99).contains(t))
            .unwrap_or(DEFAULT_DECIDER_THRESHOLD);
        (url, threshold)
    })
    .await
    .unwrap_or_else(|_| (DEFAULT_DECIDER_URL.to_string(), DEFAULT_DECIDER_THRESHOLD));

    let view = match StrandsDecider::new(&decider_url, Duration::from_secs(2)) {
        Ok(decider) => {
            let decision_req = DecisionRequest {
                state: prompt.clone(),
                question: "Which coding agent orchestration strategy best fits this user request?"
                    .to_string(),
                options: vec![
                    DecisionOption {
                        name: "fast".to_string(),
                        description: Some(
                            "Direct answer, quick question, or tiny single-file edit.".to_string(),
                        ),
                    },
                    DecisionOption {
                        name: "plan".to_string(),
                        description: Some(
                            "Read-only exploration, debugging, code review, or multi-step planning."
                                .to_string(),
                        ),
                    },
                    DecisionOption {
                        name: "team".to_string(),
                        description: Some(
                            "Complex multi-file implementation, refactoring, or feature + tests built in parallel."
                                .to_string(),
                        ),
                    },
                ],
            };
            match decider.decide(&decision_req).await {
                Ok(decision) => {
                    if decision.confidence >= threshold {
                        RouteDecisionView {
                            chosen_mode: decision.choice,
                            confidence: decision.confidence,
                            low_confidence: false,
                            source: "strands-decider".to_string(),
                            reason: format!(
                                "Strands Decider confidence {:.0}% (>= {:.0}% threshold)",
                                decision.confidence * 100.0,
                                threshold * 100.0
                            ),
                            model: Some(decision.model),
                            latency_ms: decision.server_latency_ms,
                        }
                    } else {
                        RouteDecisionView {
                            chosen_mode: "plan".to_string(),
                            confidence: decision.confidence,
                            low_confidence: true,
                            source: "strands-decider-low-confidence".to_string(),
                            reason: format!(
                                "Confidence {:.0}% below {:.0}% threshold; escalating safely to Plan",
                                decision.confidence * 100.0,
                                threshold * 100.0
                            ),
                            model: Some(decision.model),
                            latency_ms: decision.server_latency_ms,
                        }
                    }
                }
                Err(_) => {
                    let (mode, conf, reason) = heuristic_route(&prompt);
                    RouteDecisionView {
                        chosen_mode: mode.to_string(),
                        confidence: conf,
                        low_confidence: false,
                        source: "heuristic".to_string(),
                        reason: reason.to_string(),
                        model: None,
                        latency_ms: None,
                    }
                }
            }
        }
        Err(_) => {
            let (mode, conf, reason) = heuristic_route(&prompt);
            RouteDecisionView {
                chosen_mode: mode.to_string(),
                confidence: conf,
                low_confidence: false,
                source: "heuristic".to_string(),
                reason: reason.to_string(),
                model: None,
                latency_ms: None,
            }
        }
    };

    if let Ok(mut guard) = state.last_route.lock() {
        *guard = Some(view.clone());
    }

    json_response(
        &state,
        StatusCode::OK,
        serde_json::to_value(&view).unwrap_or_else(|_| json!({ "chosen_mode": view.chosen_mode })),
    )
}

pub(crate) async fn apply_protein_harness_params(
    state: &Arc<Shared>,
    threshold: f64,
    retries: u8,
    use_sandbox: bool,
) -> Result<(), String> {
    let clamped_threshold = (threshold.clamp(0.50, 0.99) * 100.0).round() / 100.0;
    let clamped_retries = retries.clamp(1, 3);
    let dirs_opt = state.resolve_dirs();

    if let Some(dirs) = dirs_opt {
        let file = dirs.settings_file();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let thr_val = json!(clamped_threshold);
            let ret_val = json!(clamped_retries);
            let sbx_val = if use_sandbox {
                Some(Value::Bool(true))
            } else {
                None
            };
            settings::write_setting(&file, &["ui", "decider_threshold"], Some(&thr_val))
                .map_err(|err| err.to_string())?;
            settings::write_setting(&file, &["ui", "verify_max_retries"], Some(&ret_val))
                .map_err(|err| err.to_string())?;
            settings::write_setting(&file, &["ui", "verify_in_sandbox"], sbx_val.as_ref())
                .map_err(|err| err.to_string())?;
            Ok(())
        })
        .await
        .map_err(|_| "Failed saving Protein settings.".to_string())??;
    }

    if let Some(manager) = state.live_manager.clone() {
        let runtime_env = RuntimeOrchEnv {
            verify_command: Some("auto".to_string()),
            verify_max_retries: Some(clamped_retries),
            verify_in_sandbox: use_sandbox,
            escalation_provider: None,
            escalation_model: None,
            external_cli_worker: None,
        };
        manager.update_orchestrator_config(state, runtime_env).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::valid_provider_id;

    #[test]
    fn valid_provider_id_accepts_gemini_and_google_alias() {
        assert_eq!(valid_provider_id("gemini"), Some("gemini"));
        assert_eq!(valid_provider_id("google"), Some("gemini"));
        assert_eq!(valid_provider_id("anthropic"), Some("anthropic"));
        assert_eq!(valid_provider_id("claude-agent"), Some("claude-agent"));
        assert_eq!(valid_provider_id("gemini-agent"), Some("gemini-agent"));
    }
}
