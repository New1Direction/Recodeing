//! Authenticated REST endpoints for the Models panel: connecting provider API keys (`0600`
//! lockbox), the ChatGPT plan sign-in's place in the list, custom model IDs, and the lead and
//! sub-agent model choice.
//!
//! Providers are listed in a fixed order: `anthropic`, `chatgpt`, `openai`, `openrouter`,
//! `gemini`, `local`. `chatgpt` (a ChatGPT plan, connected by signing in) and `openai` (an API
//! key) are separate providers. One never stands in for the other.
//!
//! # Limits
//!
//! - `connected` means a credential is stored or set in the environment. Nothing here checks it
//!   with the provider.
//! - A pasted Claude subscription token is not accepted. A token in `ANTHROPIC_AUTH_TOKEN` from
//!   the environment still counts as connected, and `clear` removes a stored one.
//! - The built-in model list is a starting point, not what an account can use. Only the ChatGPT
//!   plan's list is read from the provider.

use crate::{ModelOption, Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::config::CustomModelEntry;
use recode_core::paths::Dirs;
use recode_ext::{secrets, settings};
use recode_llm::chatgpt::AuthStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_CUSTOM_MODELS: usize = 32;

#[derive(Debug, Clone, Serialize)]
struct ProviderStatusView {
    id: &'static str,
    name: &'static str,
    /// How the provider is connected: `api_key`, `sign_in` or `endpoint`.
    method: &'static str,
    connected: bool,
    auth_mode: &'static str,
    masked: Option<String>,
    /// For `chatgpt`: the signed-in email, for display only.
    account: Option<String>,
    base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct RosterModelView {
    provider: String,
    model: String,
    label: String,
    custom: bool,
    connected: bool,
}

#[derive(Debug, Deserialize)]
struct ConnectProviderRequest {
    provider: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    clear: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct CustomModelRequest {
    action: String,
    provider: String,
    model: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OrchestratorModelsRequest {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    subagent_provider: Option<String>,
    #[serde(default)]
    subagent_model: Option<String>,
}

pub(crate) fn valid_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => Some("anthropic"),
        "claude-agent" => Some("claude-agent"),
        "chatgpt" => Some("chatgpt"),
        "openai" => Some("openai"),
        "openrouter" => Some("openrouter"),
        "gemini" => Some("gemini"),
        "gemini-agent" | "gemini_agent" | "gemini-plan" => Some("gemini-agent"),
        "local" => Some("local"),
        _ => None,
    }
}

fn valid_model_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn valid_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed.chars().any(char::is_control) {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.trim_end_matches('/').to_owned())
    } else {
        None
    }
}

fn default_connection_kind(provider: &str) -> &'static str {
    match provider {
        "anthropic" => "anthropic",
        "openai" => "openai-responses",
        "gemini" => "gemini",
        _ => "openai-chat",
    }
}

fn built_in_catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("anthropic", "claude-opus-5-5", "Claude Opus 5.5"),
        ("anthropic", "claude-sonnet-5-5", "Claude Sonnet 5.5"),
        ("anthropic", "claude-haiku-5-5", "Claude Haiku 5.5"),
        ("openai", "gpt-5", "GPT-5"),
        ("openai", "gpt-5-mini", "GPT-5 Mini"),
        ("openai", "o3", "OpenAI o3"),
        (
            "openrouter",
            "anthropic/claude-sonnet-4",
            "Claude Sonnet 4 (OpenRouter)",
        ),
        ("openrouter", "openai/gpt-5", "GPT-5 (OpenRouter)"),
        (
            "openrouter",
            "deepseek/deepseek-r1",
            "DeepSeek R1 (OpenRouter)",
        ),
        ("gemini", "gemini-4-neon", "Gemini 4 Neon"),
        ("gemini", "gemini-4-hydrogen", "Gemini 4 Hydrogen"),
        ("gemini", "gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
        ("local", "qwen2.5-coder:14b", "Local Qwen 2.5 Coder 14B"),
    ]
}

struct RosterSnapshot {
    providers: Vec<ProviderStatusView>,
    models: Vec<RosterModelView>,
    custom_models: Vec<CustomModelEntry>,
    subagent_provider: Option<String>,
    subagent_model: Option<String>,
}

fn build_roster_sync(project: &std::path::Path, dirs: Option<&Dirs>) -> RosterSnapshot {
    // What the project's settings file may decide, with the person's trust in it checked: the
    // sub-agent choice shown here is handed to every run the dashboard starts.
    let loaded = crate::project_settings::applied(dirs, project).map(|applied| applied.settings);

    let key = |name: &str| secrets::resolve(dirs, name);
    // A key first; a token from the environment (or one stored by an older version) second.
    let anthropic = key("ANTHROPIC_API_KEY").or_else(|| key("ANTHROPIC_AUTH_TOKEN"));
    let openai = key("OPENAI_API_KEY");
    let openrouter = key("OPENROUTER_API_KEY");
    let gemini = key("GEMINI_API_KEY").or_else(|| key("GOOGLE_API_KEY"));
    let local_key = key("LOCAL_API_KEY");
    // The ChatGPT sign-in is read from its own file in the user's data directory. A file that
    // cannot be read counts as not connected here; the status route says why.
    let chatgpt_account: Option<Option<String>> = dirs.and_then(|d| {
        let record = AuthStore::new(d.chatgpt_auth_file()).load().ok()?;
        Some(record.usable_tokens().ok()?.email.clone())
    });
    let claude_agent_state = dirs.and_then(|d| {
        recode_llm::claude_agent::StateStore::new(d.claude_agent_state_file())
            .load()
            .ok()
            .filter(|s| s.enabled)
    });
    let gemini_agent_state = dirs.and_then(|d| {
        recode_llm::gemini_agent::StateStore::new(d.gemini_agent_state_file())
            .load()
            .ok()
            .filter(|s| s.enabled)
    });

    let conn_url = |name: &str| -> Option<String> {
        loaded
            .as_ref()
            .and_then(|l| l.routing.connections.get(name))
            .and_then(|c| c.base_url.clone())
            .filter(|u| !u.trim().is_empty())
    };

    let local_base = conn_url("local").or_else(|| {
        std::env::var("RECODE_LOCAL_CHAT_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });

    let with_key =
        |id: &'static str, name: &'static str, secret: Option<String>| ProviderStatusView {
            id,
            name,
            method: "api_key",
            connected: secret.is_some(),
            auth_mode: if secret.is_some() { "api_key" } else { "none" },
            masked: secret.as_deref().map(secrets::mask),
            account: None,
            base_url: conn_url(id),
        };
    let providers = vec![
        with_key("anthropic", "Claude", anthropic),
        ProviderStatusView {
            id: "claude-agent",
            name: "Claude plan",
            method: "claude_cli",
            connected: claude_agent_state.is_some(),
            auth_mode: if claude_agent_state.is_some() {
                "claude_agent"
            } else {
                "none"
            },
            masked: None,
            account: claude_agent_state
                .as_ref()
                .and_then(|s| s.account.display_account()),
            base_url: None,
        },
        ProviderStatusView {
            id: "chatgpt",
            name: "ChatGPT plan",
            method: "sign_in",
            connected: chatgpt_account.is_some(),
            auth_mode: if chatgpt_account.is_some() {
                "chatgpt"
            } else {
                "none"
            },
            masked: None,
            account: chatgpt_account.flatten(),
            // The plan's token goes to OpenAI's own address. It is not shown as a setting.
            base_url: None,
        },
        with_key("openai", "OpenAI API", openai),
        with_key("openrouter", "OpenRouter", openrouter),
        with_key("gemini", "Gemini", gemini),
        ProviderStatusView {
            id: "gemini-agent",
            name: "Gemini plan",
            method: "gemini_cli",
            connected: gemini_agent_state.is_some(),
            auth_mode: if gemini_agent_state.is_some() {
                "gemini_agent"
            } else {
                "none"
            },
            masked: None,
            account: gemini_agent_state
                .as_ref()
                .and_then(|s| s.account.display_account()),
            base_url: None,
        },
        ProviderStatusView {
            id: "local",
            name: "Local server",
            method: "endpoint",
            connected: local_base.is_some() || local_key.is_some(),
            auth_mode: if local_base.is_some() {
                "endpoint"
            } else {
                "default"
            },
            masked: local_key.as_deref().map(secrets::mask),
            account: None,
            base_url: Some(local_base.unwrap_or_else(|| "http://127.0.0.1:11434/v1".to_string())),
        },
    ];

    let is_connected = |prov: &str| -> bool {
        providers
            .iter()
            .find(|p| p.id == prov)
            .is_some_and(|p| p.connected)
    };

    let mut models: Vec<RosterModelView> = Vec::new();
    let custom_models = loaded
        .as_ref()
        .map(|l| l.ui.custom_models.clone())
        .unwrap_or_default();

    for entry in &custom_models {
        if let Some(prov) = valid_provider(&entry.provider)
            && let Some(model_id) = valid_model_id(&entry.model)
        {
            models.push(RosterModelView {
                provider: prov.to_string(),
                label: entry
                    .label
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("{prov} / {model_id}")),
                model: model_id,
                custom: true,
                connected: is_connected(prov),
            });
        }
    }

    for (prov, model, label) in built_in_catalog() {
        if !models
            .iter()
            .any(|m| m.provider == prov && m.model == model)
        {
            models.push(RosterModelView {
                provider: prov.to_string(),
                model: model.to_string(),
                label: label.to_string(),
                custom: false,
                connected: is_connected(prov),
            });
        }
    }

    if let Some(state) = &claude_agent_state {
        let mut added_claude_agent = 0usize;
        for entry in &state.models {
            if entry.value == "default" {
                continue;
            }
            if !models
                .iter()
                .any(|m| m.provider == "claude-agent" && m.model == entry.value)
            {
                let label = if entry.display_name.trim().is_empty() {
                    entry.value.clone()
                } else {
                    entry.display_name.clone()
                };
                models.push(RosterModelView {
                    provider: "claude-agent".to_string(),
                    model: entry.value.clone(),
                    label,
                    custom: false,
                    connected: true,
                });
                added_claude_agent += 1;
            }
        }
        if added_claude_agent == 0 {
            for (model_id, label) in [
                ("opus", "Claude Opus (plan)"),
                ("sonnet", "Claude Sonnet (plan)"),
                ("haiku", "Claude Haiku (plan)"),
            ] {
                if !models
                    .iter()
                    .any(|m| m.provider == "claude-agent" && m.model == model_id)
                {
                    models.push(RosterModelView {
                        provider: "claude-agent".to_string(),
                        model: model_id.to_string(),
                        label: label.to_string(),
                        custom: false,
                        connected: true,
                    });
                }
            }
        }
    }

    if let Some(state) = &gemini_agent_state {
        let entries = if state.models.is_empty() {
            recode_llm::gemini_agent::default_gemini_plan_models()
        } else {
            state.models.clone()
        };
        for entry in entries {
            if !models
                .iter()
                .any(|m| m.provider == "gemini-agent" && m.model == entry.value)
            {
                let label = if entry.display_name.trim().is_empty() {
                    entry.value.clone()
                } else {
                    entry.display_name.clone()
                };
                models.push(RosterModelView {
                    provider: "gemini-agent".to_string(),
                    model: entry.value,
                    label,
                    custom: false,
                    connected: true,
                });
            }
        }
    }

    let sub_prov = loaded.as_ref().and_then(|l| l.ui.subagent_provider.clone());
    let sub_model = loaded.as_ref().and_then(|l| l.ui.subagent_model.clone());

    RosterSnapshot {
        providers,
        models,
        custom_models,
        subagent_provider: sub_prov,
        subagent_model: sub_model,
    }
}

fn available_models_from_roster(
    lead_provider: Option<&str>,
    lead_model: Option<&str>,
    roster: &[RosterModelView],
) -> Vec<ModelOption> {
    let mut out = Vec::new();
    let mut push = |p: &str, m: &str, label: &str| {
        if !out
            .iter()
            .any(|item: &ModelOption| item.provider == p && item.model == m)
        {
            out.push(ModelOption {
                provider: p.to_string(),
                model: m.to_string(),
                label: label.to_string(),
            });
        }
    };
    if let (Some(p), Some(m)) = (lead_provider, lead_model) {
        push(p, m, &format!("{p} / {m}"));
    }
    for item in roster {
        if item.custom || item.connected {
            push(&item.provider, &item.model, &item.label);
        }
    }
    out
}

/// Live snapshot of switchable models merging currently routed Lead, configured models,
/// connected providers (lockbox/env/Claude plan), and custom models.
pub(crate) fn live_available_models(state: &Shared) -> Vec<ModelOption> {
    let (lead_provider, lead_model) = match state.routing_state.lock() {
        Ok(guard) => (
            guard
                .provider
                .clone()
                .or_else(|| state.config.intro.provider.clone()),
            guard
                .model
                .clone()
                .or_else(|| state.config.intro.model.clone()),
        ),
        Err(_) => (
            state.config.intro.provider.clone(),
            state.config.intro.model.clone(),
        ),
    };

    let snapshot = build_roster_sync(&state.current_project(), state.resolve_dirs().as_ref());
    let mut out = available_models_from_roster(
        lead_provider.as_deref(),
        lead_model.as_deref(),
        &snapshot.models,
    );
    for item in &state.config.available_models {
        if !out
            .iter()
            .any(|existing| existing.provider == item.provider && existing.model == item.model)
        {
            out.push(item.clone());
        }
    }
    out
}

pub(crate) async fn get_providers(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    providers_response(&state, None).await
}

/// The providers payload. `chatgpt_notice` is a sentence for the person about the ChatGPT
/// sign-in, sent as a top-level `chatgpt_notice` when there is one.
async fn providers_response(state: &Arc<Shared>, chatgpt_notice: Option<String>) -> Response {
    let project = state.config.project.clone();
    let dirs_opt = state.resolve_dirs();
    let loaded =
        tokio::task::spawn_blocking(move || build_roster_sync(&project, dirs_opt.as_ref())).await;
    let Ok(RosterSnapshot {
        providers,
        mut models,
        custom_models,
        subagent_provider: disk_sub_p,
        subagent_model: disk_sub_m,
    }) = loaded
    else {
        return json_response(
            state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "providers_unavailable", "message": "Could not load provider status." }),
        );
    };

    // The plan's own model list, when ChatGPT is connected. It is read once and kept in memory;
    // this waits a few seconds at most, and a failure adds no models and says why.
    let chatgpt_connected = providers.iter().any(|p| p.id == "chatgpt" && p.connected);
    let mut chatgpt_models_error: Option<String> = None;
    if chatgpt_connected {
        let listed = match state.chatgpt.auth(state) {
            Ok(auth) => state.chatgpt.plan_models(auth).await,
            Err(error) => Err(crate::chatgpt_api::plain_message(&error)),
        };
        match listed {
            Ok(plan_models) => {
                for model in plan_models {
                    if !models
                        .iter()
                        .any(|m| m.provider == "chatgpt" && m.model == model.slug)
                    {
                        models.push(RosterModelView {
                            provider: "chatgpt".to_string(),
                            model: model.slug,
                            label: model.display_name,
                            custom: false,
                            connected: true,
                        });
                    }
                }
            }
            Err(message) => chatgpt_models_error = Some(message),
        }
    }

    let (lead_provider, lead_model, mem_sub_p, mem_sub_m) = match state.routing_state.lock() {
        Ok(guard) => (
            guard.provider.clone(),
            guard.model.clone(),
            guard.subagent_provider.clone(),
            guard.subagent_model.clone(),
        ),
        Err(_) => (
            state.config.intro.provider.clone(),
            state.config.intro.model.clone(),
            disk_sub_p.clone(),
            disk_sub_m.clone(),
        ),
    };

    let switchable =
        available_models_from_roster(lead_provider.as_deref(), lead_model.as_deref(), &models);

    let mut body = json!({
        "mode": state.config.intro.mode,
        "orchestrator_provider": lead_provider,
        "orchestrator_model": lead_model,
        "subagent_provider": mem_sub_p.or(disk_sub_p),
        "subagent_model": mem_sub_m.or(disk_sub_m),
        "providers": providers,
        "models": models,
        "custom_models": custom_models,
        "available_models": switchable,
    });
    if let Some(message) = chatgpt_models_error {
        body["chatgpt_models_error"] = json!(message);
    }
    if let Some(message) = chatgpt_notice {
        body["chatgpt_notice"] = json!(message);
    }
    json_response(state, StatusCode::OK, body)
}

pub(crate) async fn connect_provider(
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
    let Ok(req) = serde_json::from_value::<ConnectProviderRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid provider connection payload." }),
        );
    };
    let Some(provider) = valid_provider(&req.provider) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Unsupported provider." }),
        );
    };

    let base_url = match req.base_url.as_deref().map(str::trim) {
        Some("") | None => Ok(None),
        Some(raw) => match valid_http_url(raw) {
            Some(clean) => Ok(Some(clean)),
            None => Err("Base URL must start with http:// or https://."),
        },
    };
    let base_url = match base_url {
        Ok(u) => u,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": msg }),
            );
        }
    };

    let clear = req.clear.unwrap_or(false);
    let token = req
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if provider == "claude-agent" {
        if token.is_some() || base_url.is_some() {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "bad_request",
                    "message": "Claude plan uses your local Claude Code login. It takes no key and no address.",
                }),
            );
        }
        if !clear {
            return providers_response(&state, None).await;
        }
        return match state.claude_agent.disconnect(&state) {
            Ok(()) => providers_response(&state, None).await,
            Err(message) => json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "connect_failed",
                    "message": message,
                }),
            ),
        };
    }

    if provider == "gemini-agent" {
        if token.is_some() || base_url.is_some() {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "bad_request",
                    "message": "Gemini plan uses your local Gemini CLI login. It takes no key and no address.",
                }),
            );
        }
        if !clear {
            return providers_response(&state, None).await;
        }
        return match state.gemini_agent.disconnect(&state) {
            Ok(()) => providers_response(&state, None).await,
            Err(message) => json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "connect_failed",
                    "message": message,
                }),
            ),
        };
    }

    // The ChatGPT plan is connected by signing in. It takes no key and no address, and
    // disconnecting removes its tokens (the host id and issued client id are kept).
    if provider == "chatgpt" {
        if token.is_some() || base_url.is_some() {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "bad_request",
                    "message": "A ChatGPT plan is connected by signing in. It takes no key and no address.",
                }),
            );
        }
        if !clear {
            return providers_response(&state, None).await;
        }
        return match state.chatgpt.disconnect(&state).await {
            Ok(notice) => providers_response(&state, notice).await,
            Err(error) => json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "connect_failed",
                    "message": crate::chatgpt_api::plain_message(&error),
                }),
            ),
        };
    }

    let dirs_opt = state.resolve_dirs();
    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dirs = dirs_opt.ok_or_else(|| "User directories are unavailable.".to_string())?;
        // What `clear` removes. A pasted token is always stored as the first, the API key.
        let key_names: &[&str] = match provider {
            "anthropic" => &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"],
            "openai" => &["OPENAI_API_KEY"],
            "openrouter" => &["OPENROUTER_API_KEY"],
            "gemini" => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            "local" => &["LOCAL_API_KEY"],
            _ => &[],
        };
        if clear {
            for name in key_names {
                secrets::set(&dirs, name, None)?;
            }
        } else if let (Some(tok), Some(name)) = (token, key_names.first()) {
            secrets::set(&dirs, name, Some(&tok))?;
        }

        if let Some(url) = base_url {
            let settings_file = dirs.settings_file();
            let conn = json!({
                "kind": default_connection_kind(provider),
                "base_url": url,
            });
            settings::write_setting(
                &settings_file,
                &["routing", "connections", provider],
                Some(&conn),
            )
            .map_err(|err| format!("Could not save endpoint URL: {err}"))?;
        }
        Ok(())
    })
    .await;

    match result {
        Ok(Ok(())) => providers_response(&state, None).await,
        Ok(Err(msg)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "connect_failed", "message": msg }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "connect_failed", "message": "Could not update provider credentials." }),
        ),
    }
}

pub(crate) async fn manage_custom_model(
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
    let Ok(req) = serde_json::from_value::<CustomModelRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing action, provider, or model." }),
        );
    };
    let Some(provider) = valid_provider(&req.provider) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Unsupported provider." }),
        );
    };
    let Some(model) = valid_model_id(&req.model) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid model identifier." }),
        );
    };
    let action = req.action.trim().to_ascii_lowercase();
    if action != "add" && action != "remove" {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Action must be `add` or `remove`." }),
        );
    }
    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .map(|s| s.chars().take(64).collect::<String>());
    let dirs_opt = state.resolve_dirs();

    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dirs = dirs_opt.ok_or_else(|| "User directories are unavailable.".to_string())?;
        // The person's own list only: a project's models never get copied into their file.
        let loaded = settings::load(&dirs, None, None)
            .map_err(|err| format!("Could not read settings: {err}"))?;
        let mut entries = loaded.merged_untrusted().ui.custom_models.clone();
        if action == "remove" {
            entries.retain(|item| !(item.provider == provider && item.model == model));
        } else {
            entries.retain(|item| !(item.provider == provider && item.model == model));
            if entries.len() >= MAX_CUSTOM_MODELS {
                return Err(format!("Custom model limit ({MAX_CUSTOM_MODELS}) reached."));
            }
            entries.push(CustomModelEntry {
                provider: provider.to_string(),
                model,
                label,
            });
        }
        let val: Value = serde_json::to_value(&entries)
            .map_err(|err| format!("Could not serialize custom models: {err}"))?;
        let write_val = if entries.is_empty() { None } else { Some(&val) };
        settings::write_setting(&dirs.settings_file(), &["ui", "custom_models"], write_val)
            .map_err(|err| format!("Could not update custom models: {err}"))?;
        Ok(())
    })
    .await;

    match result {
        Ok(Ok(())) => get_providers(State(state), headers).await,
        Ok(Err(msg)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "custom_model_failed", "message": msg }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "custom_model_failed", "message": "Could not update custom models." }),
        ),
    }
}

pub(crate) async fn set_orchestrator_models(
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
    let Ok(req) = serde_json::from_value::<OrchestratorModelsRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid model routing payload." }),
        );
    };

    let lead_provider = match req.provider.as_deref() {
        Some(raw) => match valid_provider(raw) {
            Some(p) => Some(p.to_string()),
            None => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Unsupported lead provider." }),
                );
            }
        },
        None => None,
    };
    let lead_model = match req.model.as_deref() {
        Some(raw) => match valid_model_id(raw) {
            Some(m) => Some(m),
            None => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Invalid lead model identifier." }),
                );
            }
        },
        None => None,
    };

    let (sub_provider, sub_model) = match (
        req.subagent_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        req.subagent_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(sp), Some(sm)) => {
            let Some(valid_sp) = valid_provider(sp) else {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Unsupported sub-agent provider." }),
                );
            };
            let Some(valid_sm) = valid_model_id(sm) else {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Invalid sub-agent model identifier." }),
                );
            };
            (Some(valid_sp.to_string()), Some(valid_sm))
        }
        _ => (None, None),
    };

    let sp_save = sub_provider.clone();
    let sm_save = sub_model.clone();
    let dirs_opt = state.resolve_dirs();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(dirs) = dirs_opt {
            let file = dirs.settings_file();
            let sp_val = sp_save.map(Value::String);
            let sm_val = sm_save.map(Value::String);
            let _ = settings::write_setting(&file, &["ui", "subagent_provider"], sp_val.as_ref());
            let _ = settings::write_setting(&file, &["ui", "subagent_model"], sm_val.as_ref());
        }
    })
    .await;

    if let Ok(mut guard) = state.routing_state.lock() {
        if let Some(ref p) = lead_provider {
            guard.provider = Some(p.clone());
        }
        if let Some(ref m) = lead_model {
            guard.model = Some(m.clone());
        }
        guard.subagent_provider = sub_provider.clone();
        guard.subagent_model = sub_model.clone();
    }

    if let Some(manager) = state.live_manager.clone()
        && let Err(msg) = manager
            .switch_orchestrator_models(&state, lead_provider, lead_model, sub_provider, sub_model)
            .await
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "routing_failed", "message": msg }),
        );
    }

    get_providers(State(state), headers).await
}

#[cfg(test)]
mod tests {
    use super::built_in_catalog;

    // The 2.5 models are deprecated and closed to new users (aistudio.google.com/docs/models and
    // /docs/deprecations, read 2026-12-05), so the dashboard offers models a new key can call.
    #[test]
    fn built_in_gemini_choices_are_open_to_new_users() {
        let gemini: Vec<_> = built_in_catalog()
            .into_iter()
            .filter(|(provider, _, _)| *provider == "gemini")
            .map(|(_, model, label)| (model, label))
            .collect();
        assert_eq!(
            gemini,
            [
                ("gemini-4-neon", "Gemini 4 Neon"),
                ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
                ("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
            ]
        );
    }
}
