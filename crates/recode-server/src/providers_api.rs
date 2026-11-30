//! Authenticated REST endpoints for connecting provider keys/subscriptions (`0600` lockbox),
//! adding custom model IDs (`fable-5.2`, `gpt-6.2`, etc.), and configuring heterogeneous
//! orchestrator + sub-agent model routing.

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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_CUSTOM_MODELS: usize = 32;

#[derive(Debug, Clone, Serialize)]
struct ProviderStatusView {
    id: &'static str,
    name: &'static str,
    connected: bool,
    auth_mode: &'static str,
    masked: Option<String>,
    base_url: Option<String>,
    supports_subscription: bool,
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
    auth_mode: Option<String>,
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

fn valid_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => Some("anthropic"),
        "openai" => Some("openai"),
        "openrouter" => Some("openrouter"),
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
        _ => "openai-chat",
    }
}

fn built_in_catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("anthropic", "claude-sonnet-5-5", "Claude Sonnet 5.5"),
        ("anthropic", "claude-opus-4-6", "Claude Opus 4.6"),
        ("anthropic", "claude-haiku-4-5", "Claude Haiku 4.5"),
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
    let loaded = dirs.and_then(|d| settings::load(d, Some(project), None).ok());

    let anth_sub = secrets::resolve(dirs, "ANTHROPIC_AUTH_TOKEN");
    let anth_key = secrets::resolve(dirs, "ANTHROPIC_API_KEY");
    let openai_key = secrets::resolve(dirs, "OPENAI_API_KEY");
    let or_key = secrets::resolve(dirs, "OPENROUTER_API_KEY");
    let local_key = secrets::resolve(dirs, "LOCAL_API_KEY");

    let conn_url = |name: &str| -> Option<String> {
        loaded
            .as_ref()
            .and_then(|l| l.settings.routing.connections.get(name))
            .and_then(|c| c.base_url.clone())
            .filter(|u| !u.trim().is_empty())
    };

    let anth_connected = anth_sub.is_some() || anth_key.is_some();
    let anth_mode = if anth_sub.is_some() {
        "subscription"
    } else if anth_key.is_some() {
        "api_key"
    } else {
        "none"
    };
    let anth_masked = anth_sub
        .as_deref()
        .or(anth_key.as_deref())
        .map(secrets::mask);

    let local_base = conn_url("local").or_else(|| {
        std::env::var("RECODE_LOCAL_CHAT_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });

    let providers = vec![
        ProviderStatusView {
            id: "anthropic",
            name: "Claude (Anthropic)",
            connected: anth_connected,
            auth_mode: anth_mode,
            masked: anth_masked,
            base_url: conn_url("anthropic"),
            supports_subscription: true,
        },
        ProviderStatusView {
            id: "openai",
            name: "OpenAI",
            connected: openai_key.is_some(),
            auth_mode: if openai_key.is_some() {
                "api_key"
            } else {
                "none"
            },
            masked: openai_key.as_deref().map(secrets::mask),
            base_url: conn_url("openai"),
            supports_subscription: true,
        },
        ProviderStatusView {
            id: "openrouter",
            name: "OpenRouter (100+ Models)",
            connected: or_key.is_some(),
            auth_mode: if or_key.is_some() { "api_key" } else { "none" },
            masked: or_key.as_deref().map(secrets::mask),
            base_url: conn_url("openrouter"),
            supports_subscription: false,
        },
        ProviderStatusView {
            id: "local",
            name: "Local / Custom Server",
            connected: local_base.is_some() || local_key.is_some(),
            auth_mode: if local_base.is_some() {
                "endpoint"
            } else {
                "default"
            },
            masked: local_key.as_deref().map(secrets::mask),
            base_url: Some(local_base.unwrap_or_else(|| "http://127.0.0.1:11434/v1".to_string())),
            supports_subscription: false,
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
        .map(|l| l.settings.ui.custom_models.clone())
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

    let sub_prov = loaded
        .as_ref()
        .and_then(|l| l.settings.ui.subagent_provider.clone());
    let sub_model = loaded
        .as_ref()
        .and_then(|l| l.settings.ui.subagent_model.clone());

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

pub(crate) async fn get_providers(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.config.project.clone();
    let dirs_opt = state.resolve_dirs();
    let loaded =
        tokio::task::spawn_blocking(move || build_roster_sync(&project, dirs_opt.as_ref())).await;
    let Ok(RosterSnapshot {
        providers,
        models,
        custom_models,
        subagent_provider: disk_sub_p,
        subagent_model: disk_sub_m,
    }) = loaded
    else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "providers_unavailable", "message": "Could not load provider status." }),
        );
    };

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

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "mode": state.config.intro.mode,
            "orchestrator_provider": lead_provider,
            "orchestrator_model": lead_model,
            "subagent_provider": mem_sub_p.or(disk_sub_p),
            "subagent_model": mem_sub_m.or(disk_sub_m),
            "providers": providers,
            "models": models,
            "custom_models": custom_models,
            "available_models": switchable,
        }),
    )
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

    let auth_mode = req
        .auth_mode
        .as_deref()
        .unwrap_or("api_key")
        .trim()
        .to_ascii_lowercase();
    let clear = req.clear.unwrap_or(false);
    let token = req
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let dirs_opt = state.resolve_dirs();
    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dirs = dirs_opt.ok_or_else(|| "User directories are unavailable.".to_string())?;
        if clear {
            match provider {
                "anthropic" => {
                    secrets::set(&dirs, "ANTHROPIC_API_KEY", None)?;
                    secrets::set(&dirs, "ANTHROPIC_AUTH_TOKEN", None)?;
                }
                "openai" => secrets::set(&dirs, "OPENAI_API_KEY", None)?,
                "openrouter" => secrets::set(&dirs, "OPENROUTER_API_KEY", None)?,
                "local" => secrets::set(&dirs, "LOCAL_API_KEY", None)?,
                _ => {}
            }
        } else if let Some(tok) = token {
            match provider {
                "anthropic" if auth_mode == "subscription" => {
                    secrets::set(&dirs, "ANTHROPIC_AUTH_TOKEN", Some(&tok))?;
                }
                "anthropic" => secrets::set(&dirs, "ANTHROPIC_API_KEY", Some(&tok))?,
                "openai" => secrets::set(&dirs, "OPENAI_API_KEY", Some(&tok))?,
                "openrouter" => secrets::set(&dirs, "OPENROUTER_API_KEY", Some(&tok))?,
                "local" => secrets::set(&dirs, "LOCAL_API_KEY", Some(&tok))?,
                _ => {}
            }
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
        Ok(Ok(())) => get_providers(State(state), headers).await,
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
    let project = state.config.project.clone();
    let dirs_opt = state.resolve_dirs();

    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dirs = dirs_opt.ok_or_else(|| "User directories are unavailable.".to_string())?;
        let loaded = settings::load(&dirs, Some(&project), None)
            .map_err(|err| format!("Could not read settings: {err}"))?;
        let mut entries = loaded.settings.ui.custom_models;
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
