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
use recode_core::paths::Dirs;
use recode_ext::{secrets, settings};
use recode_llm::chatgpt::AuthStore;
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_CUSTOM_MODELS: usize = 32;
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
            "recommended_ollama_models": recode_llm::offers::OLLAMA_PULLS,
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

    let listed = {
        let (dirs, model) = (state.resolve_dirs(), model.clone());
        tokio::task::spawn_blocking(move || dirs.map_or(Ok(()), |dirs| list_local(&dirs, &model)))
    };
    let listed = listed.await.map_err(|error| error.to_string());
    if let Err(why) = listed.and_then(|listed| listed) {
        let error = format!("{model} was downloaded, but it could not be put on the list. {why}");
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": error }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "model": model }),
    )
}

/// Blocking. Makes a model of the local Ollama one that can be chosen.
fn list_local(dirs: &Dirs, model: &str) -> Result<(), String> {
    let conn = json!({ "kind": "openai-chat", "base_url": DEFAULT_LOCAL_V1 });
    let key = ["routing", "connections", "local"];
    settings::write_setting(&dirs.settings_file(), &key, Some(&conn))
        .map_err(|error| error.to_string())?;
    let named = CustomModelEntry {
        provider: "local".into(),
        model: model.to_owned(),
        label: Some(format!("{model} (Ollama)")),
    };
    change_custom_models(dirs, &named, true)
}

/// Blocking. Puts `named` last in the person's own list of models, or takes it out. It is their own
/// list only: a project's models never get copied into it.
pub(crate) fn change_custom_models(
    dirs: &Dirs,
    named: &CustomModelEntry,
    is_kept: bool,
) -> Result<(), String> {
    let refused = RefCell::new(None);
    settings::change_settings(&dirs.settings_file(), |held| {
        let changed = with_or_without(&held["ui"]["custom_models"], named, is_kept);
        refused.replace(changed.as_ref().err().cloned());
        let changed = changed.ok().into_iter();
        changed
            .map(|models| (vec!["ui", "custom_models"], models))
            .collect()
    })
    .map_err(|error| format!("Could not update custom models: {error}"))?;
    refused.into_inner().map_or(Ok(()), Err)
}

/// The list to save, or `None` when nothing is left of it.
fn with_or_without(
    held: &Value,
    named: &CustomModelEntry,
    is_kept: bool,
) -> Result<Option<Value>, String> {
    let held = Option::<Vec<CustomModelEntry>>::deserialize(held)
        .map_err(|error| format!("Could not read the custom models: {error}"))?;
    let is_other =
        |item: &CustomModelEntry| (&item.provider, &item.model) != (&named.provider, &named.model);
    let others: Vec<CustomModelEntry> = held.into_iter().flatten().filter(is_other).collect();
    if is_kept && others.len() >= MAX_CUSTOM_MODELS {
        return Err(format!("Custom model limit ({MAX_CUSTOM_MODELS}) reached."));
    }
    let models: Vec<CustomModelEntry> = others
        .into_iter()
        .chain(is_kept.then(|| named.clone()))
        .collect();
    Ok((!models.is_empty()).then(|| json!(models)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_models_added_at_the_same_moment_are_all_kept() {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().display().to_string();
        let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| root.clone())).unwrap();
        let named = |number: usize| CustomModelEntry {
            provider: "local".into(),
            model: format!("m{number}"),
            label: None,
        };
        std::thread::scope(|scope| {
            for number in 0..MAX_CUSTOM_MODELS {
                let (dirs, named) = (&dirs, &named);
                scope.spawn(move || change_custom_models(dirs, &named(number), true).unwrap());
            }
        });
        let kept = || {
            let loaded = settings::load(&dirs, None, None).unwrap();
            loaded.merged_untrusted().ui.custom_models.len()
        };
        assert_eq!(kept(), MAX_CUSTOM_MODELS);
        // One more is refused, one that is there already is not, and one can be taken out.
        let refused = change_custom_models(&dirs, &named(99), true).unwrap_err();
        assert!(refused.contains("limit"), "{refused}");
        change_custom_models(&dirs, &named(0), true).unwrap();
        change_custom_models(&dirs, &named(1), false).unwrap();
        assert_eq!(kept(), MAX_CUSTOM_MODELS - 1);
    }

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
