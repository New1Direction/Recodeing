//! 1-Click Provider Connection Readiness, Live Latency Ping, CLI Sign-In Launcher,
//! and Local Ollama Model Pull (`/api/providers/readiness`, `/api/providers/ping`,
//! `/api/providers/cli-auth/launch`, `/api/providers/ollama-pull`).

use crate::providers_api::valid_provider;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::config::CustomModelEntry;
use recode_ext::{secrets, settings};
use recode_llm::chatgpt::AuthStore;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_BODY_BYTES: usize = 16 * 1024;
const OLLAMA_API_ROOT: &str = "http://127.0.0.1:11434";
const DEFAULT_LOCAL_V1: &str = "http://127.0.0.1:11434/v1";

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/providers/readiness", get(get_readiness))
        .route("/api/providers/ping", post(post_ping))
        .route("/api/providers/cli-auth/launch", post(post_launch_cli_auth))
        .route("/api/providers/ollama-pull", post(post_ollama_pull))
}

#[derive(Debug, Default, Deserialize)]
struct PingRequest {
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CliLaunchRequest {
    provider: String,
}

#[derive(Debug, Deserialize)]
struct OllamaPullRequest {
    model: String,
}

pub(crate) fn is_valid_ollama_tag(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 96 || s.starts_with('-') || s.starts_with('.') || s.contains("..")
    {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
}

fn binary_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn active_lead(state: &Shared) -> (Option<String>, Option<String>) {
    match state.routing_state.lock() {
        Ok(g) => (
            g.provider
                .clone()
                .or_else(|| state.config.intro.provider.clone()),
            g.model.clone().or_else(|| state.config.intro.model.clone()),
        ),
        Err(_) => (
            state.config.intro.provider.clone(),
            state.config.intro.model.clone(),
        ),
    }
}

async fn probe_ollama_models() -> (bool, Vec<String>) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(320))
        .build()
    else {
        return (false, Vec::new());
    };
    let Ok(resp) = client
        .get(format!("{OLLAMA_API_ROOT}/api/tags"))
        .send()
        .await
    else {
        return (false, Vec::new());
    };
    if !resp.status().is_success() {
        return (false, Vec::new());
    }
    let Ok(val) = resp.json::<Value>().await else {
        return (true, Vec::new());
    };
    let models = val
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str))
                .take(24)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    (true, models)
}

async fn get_readiness(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let (lead_provider, lead_model) = active_lead(&state);
    let (ollama_running, ollama_models) = probe_ollama_models().await;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "lead_provider": lead_provider,
            "lead_model": lead_model,
            "cli_present": {
                "claude": binary_on_path("claude").is_some(),
                "gemini": binary_on_path("gemini").is_some(),
                "ollama": binary_on_path("ollama").is_some(),
            },
            "ollama_running": ollama_running,
            "ollama_models": ollama_models,
            "recommended_ollama_models": [
                "qwen2.5-coder:7b",
                "qwen3:8b",
                "llama3.2:3b",
            ],
        }),
    )
}

async fn post_ping(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let parsed: PingRequest = if body.is_empty() {
        PingRequest::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    let (lead_prov, _) = active_lead(&state);
    let raw_prov = parsed
        .provider
        .as_deref()
        .or(lead_prov.as_deref())
        .unwrap_or("");
    let Some(provider) = valid_provider(raw_prov) else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": false,
                "provider": raw_prov,
                "latency_ms": 0,
                "detail": "Select or connect an account first",
            }),
        );
    };

    let started = Instant::now();
    let (ok, detail) = ping_provider(&state, provider).await;
    let latency_ms = started.elapsed().as_millis() as u64;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": ok,
            "provider": provider,
            "latency_ms": latency_ms,
            "detail": detail,
        }),
    )
}

async fn ping_provider(state: &Shared, provider: &str) -> (bool, String) {
    let dirs = state.resolve_dirs();
    match provider {
        "chatgpt" => {
            let Some(d) = dirs else {
                return (false, "User data folder unavailable".into());
            };
            let Ok(record) = AuthStore::new(d.chatgpt_auth_file()).load() else {
                return (false, "ChatGPT plan is not signed in".into());
            };
            match record.usable_tokens() {
                Ok(tok) => {
                    let acct = tok.email.as_deref().unwrap_or("ChatGPT plan");
                    (true, format!("Ready ({acct})"))
                }
                Err(_) => (false, "ChatGPT plan is not signed in".into()),
            }
        }
        "claude-agent" => {
            let cfg = recode_llm::claude_agent::ClaudeAgentConfig {
                cwd: Some(state.current_project()),
                ..recode_llm::claude_agent::ClaudeAgentConfig::default()
            };
            let probed = tokio::time::timeout(
                Duration::from_secs(5),
                recode_llm::claude_agent::probe(&cfg),
            )
            .await;
            match probed {
                Ok(Ok(out)) => match recode_llm::claude_agent::probe::validate_probe(&out) {
                    Ok(()) => (
                        true,
                        format!(
                            "Ready (Claude Code {})",
                            out.version.as_deref().unwrap_or("CLI")
                        ),
                    ),
                    Err(e) => (false, e.to_string()),
                },
                Ok(Err(e)) => (false, e.to_string()),
                Err(_) => (false, "Claude Code probe timed out".into()),
            }
        }
        "gemini-agent" => {
            let cfg = recode_llm::gemini_agent::GeminiAgentConfig {
                cwd: Some(state.current_project()),
                ..recode_llm::gemini_agent::GeminiAgentConfig::default()
            };
            let probed = tokio::time::timeout(
                Duration::from_secs(5),
                recode_llm::gemini_agent::probe(&cfg),
            )
            .await;
            match probed {
                Ok(Ok(out)) => match recode_llm::gemini_agent::probe::validate_probe(&out) {
                    Ok(()) => (
                        true,
                        format!(
                            "Ready (Gemini CLI {})",
                            out.version.as_deref().unwrap_or("CLI")
                        ),
                    ),
                    Err(e) => (false, e.to_string()),
                },
                Ok(Err(e)) => (false, e.to_string()),
                Err(_) => (false, "Gemini CLI probe timed out".into()),
            }
        }
        "local" => {
            let base = crate::project_settings::applied(dirs.as_ref(), &state.current_project())
                .and_then(|a| a.settings.routing.connections.get("local").cloned())
                .and_then(|c| c.base_url)
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_LOCAL_V1.to_owned());
            let url = format!("{}/models", base.trim_end_matches('/'));
            let Ok(client) = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()
            else {
                return (false, "Could not build HTTP client".into());
            };
            match client.get(&url).send().await {
                Ok(r) if r.status().is_success() => (true, format!("Ready ({base})")),
                Ok(r) => (
                    false,
                    format!("Local server returned HTTP {}", r.status().as_u16()),
                ),
                Err(_) => (false, format!("No local model server listening at {base}")),
            }
        }
        _ => ping_api_key_provider(dirs.as_ref(), provider).await,
    }
}

async fn ping_api_key_provider(
    dirs: Option<&recode_core::paths::Dirs>,
    provider: &str,
) -> (bool, String) {
    let secret = match provider {
        "anthropic" => secrets::resolve(dirs, "ANTHROPIC_API_KEY")
            .or_else(|| secrets::resolve(dirs, "ANTHROPIC_AUTH_TOKEN")),
        "openai" => secrets::resolve(dirs, "OPENAI_API_KEY"),
        "deepseek" => secrets::resolve(dirs, "DEEPSEEK_API_KEY"),
        "openrouter" => secrets::resolve(dirs, "OPENROUTER_API_KEY"),
        "gemini" => secrets::resolve(dirs, "GEMINI_API_KEY")
            .or_else(|| secrets::resolve(dirs, "GOOGLE_API_KEY")),
        _ => None,
    };
    let Some(key) = secret else {
        return (false, format!("No API key saved for {provider}"));
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return (false, "Could not build HTTPS client".into());
    };
    let req = match provider {
        "anthropic" => client
            .get("https://api.anthropic.com/v1/models?limit=1")
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01"),
        "openai" => client
            .get("https://api.openai.com/v1/models")
            .bearer_auth(key),
        "deepseek" => client
            .get("https://api.deepseek.com/models")
            .bearer_auth(key),
        "openrouter" => client
            .get("https://openrouter.ai/api/v1/auth/key")
            .bearer_auth(key),
        "gemini" => client
            .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1")
            .header("x-goog-api-key", key),
        _ => return (false, "Unsupported provider".into()),
    };
    match req.send().await {
        Ok(r) if r.status().is_success() => (true, "Ready".into()),
        Ok(r) => (
            false,
            format!("Provider returned HTTP {}", r.status().as_u16()),
        ),
        Err(_) => (false, "Network unreachable or timed out".into()),
    }
}

async fn post_launch_cli_auth(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<CliLaunchRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Expected JSON `{ provider }`" }),
        );
    };
    let (bin, script_cmd) = match req.provider.trim() {
        "claude-agent" => ("claude", "claude auth login"),
        "gemini-agent" => ("gemini", "gemini"),
        _ => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "Only `claude-agent` and `gemini-agent` use CLI browser login" }),
            );
        }
    };
    if binary_on_path(bin).is_none() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("`{bin}` is not installed on PATH yet.") }),
        );
    }

    let launched = if cfg!(target_os = "macos") {
        tokio::process::Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "tell application \"Terminal\" to activate",
                "-e",
                &format!("tell application \"Terminal\" to do script \"{script_cmd}\""),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    } else if bin == "claude" {
        tokio::process::Command::new("claude")
            .args(["auth", "login"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    } else {
        false
    };

    if !launched {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("Run `{script_cmd}` in your terminal, then click Connect.") }),
        );
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "message": format!("Opened `{script_cmd}` — complete sign-in, then click Connect."),
        }),
    )
}

async fn post_ollama_pull(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<OllamaPullRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Expected JSON `{ model }`" }),
        );
    };
    let model = req.model.trim().to_owned();
    if !is_valid_ollama_tag(&model) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid Ollama model tag" }),
        );
    }
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(240))
        .build()
    else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "Could not build loopback client" }),
        );
    };
    let resp = client
        .post(format!("{OLLAMA_API_ROOT}/api/pull"))
        .json(&json!({ "model": model, "stream": false }))
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => {
            return json_response(
                &state,
                StatusCode::BAD_GATEWAY,
                json!({ "error": format!("Ollama returned HTTP {}", r.status().as_u16()) }),
            );
        }
        Err(_) => {
            return json_response(
                &state,
                StatusCode::BAD_GATEWAY,
                json!({ "error": "Ollama is not running on 127.0.0.1:11434. Start `ollama serve` first." }),
            );
        }
    }

    if let Some(dirs) = state.resolve_dirs() {
        let settings_file = dirs.settings_file();
        let conn = json!({ "kind": "openai-chat", "base_url": DEFAULT_LOCAL_V1 });
        let _ = settings::write_setting(
            &settings_file,
            &["routing", "connections", "local"],
            Some(&conn),
        );
        if let Ok(loaded) = settings::load(&dirs, None, None) {
            let mut entries = loaded.merged_untrusted().ui.custom_models.clone();
            entries.retain(|e| !(e.provider == "local" && e.model == model));
            if entries.len() < 32 {
                entries.push(CustomModelEntry {
                    provider: "local".into(),
                    model: model.clone(),
                    label: Some(format!("{model} (Ollama)")),
                });
                if let Ok(val) = serde_json::to_value(&entries) {
                    let _ = settings::write_setting(
                        &settings_file,
                        &["ui", "custom_models"],
                        Some(&val),
                    );
                }
            }
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "model": model }),
    )
}

#[cfg(test)]
mod tests {
    use super::is_valid_ollama_tag;

    #[test]
    fn validates_ollama_model_tags() {
        assert!(is_valid_ollama_tag("qwen2.5-coder:7b"));
        assert!(is_valid_ollama_tag("hf.co/bartowski/Qwen3-8B-GGUF:Q4_K_M"));
        assert!(!is_valid_ollama_tag(""));
        assert!(!is_valid_ollama_tag("-bad"));
        assert!(!is_valid_ollama_tag("../etc/passwd"));
        assert!(!is_valid_ollama_tag("qwen; rm -rf /"));
    }
}
