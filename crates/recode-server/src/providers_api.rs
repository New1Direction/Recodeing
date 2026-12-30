//! Authenticated REST endpoints for the Models panel: connecting provider API keys (`0600`
//! lockbox), the ChatGPT plan sign-in's place in the list, custom model IDs, and the lead and
//! sub-agent model choice.
//!
//! Providers are listed in a fixed order: `anthropic`, `chatgpt`, `openai`, `deepseek`,
//! `openrouter`, `gemini`, `local`. `chatgpt` (a ChatGPT plan, connected by signing in) and
//! `openai` (an API key) are separate providers. One never stands in for the other.
//!
//! # Limits
//!
//! - `connected` means a credential is stored or set in the environment. Nothing here checks it
//!   with the provider.
//! - A pasted Claude subscription token is not accepted. A token in `ANTHROPIC_AUTH_TOKEN` from
//!   the environment still counts as connected, and `clear` removes a stored one.
//! - The models of a connected account are the built-in ones and then what its provider listed when it
//!   was last asked (`model_lists_api`). Each account's `list` says when that was and why it failed.

use crate::model_lists_api::{self, ListStatus};
use crate::project_switch::RoutingSelectionState;
use crate::state_reply::not_kept;
use crate::{Shared, api_authenticated, json_response, status_response};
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
use recode_llm::connect::Choice;
use recode_llm::live_models::Menus;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;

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
    /// When its models were asked for, and what came of it.
    list: ListStatus,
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
        "deepseek" => Some("deepseek"),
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

#[path = "providers_catalog.rs"]
mod catalog;
use catalog::{MENU, available_models_from_roster, pick_first};
pub(crate) use catalog::{live_available_models, models_beside};

struct RosterSnapshot {
    providers: Vec<ProviderStatusView>,
    models: Vec<RosterModelView>,
    custom_models: Vec<CustomModelEntry>,
    subagent_provider: Option<String>,
    subagent_model: Option<String>,
}

/// A provider and a model, as they are chosen and saved.
pub(crate) type Chosen = (Option<String>, Option<String>);

/// The accounts and their models. The model of `lead`, and the one for helpers, keep the names they
/// were chosen by.
fn build_roster_sync(
    project: &std::path::Path,
    dirs: Option<&Dirs>,
    lead: &Chosen,
) -> RosterSnapshot {
    // What the project's settings file may decide, with the person's trust in it checked: the
    // sub-agent choice shown here is handed to every run the dashboard starts.
    let loaded = crate::project_settings::applied(dirs, project).map(|applied| applied.settings);

    let key = |name: &str| secrets::resolve(dirs, name);
    // A key first; a token from the environment (or one stored by an older version) second.
    let anthropic = key("ANTHROPIC_API_KEY").or_else(|| key("ANTHROPIC_AUTH_TOKEN"));
    let openai = key("OPENAI_API_KEY");
    let deepseek = key("DEEPSEEK_API_KEY");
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
            list: ListStatus::default(),
        };
    let mut providers = vec![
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
            list: ListStatus::default(),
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
            list: ListStatus::default(),
        },
        with_key("openai", "OpenAI API", openai),
        with_key("deepseek", "DeepSeek", deepseek),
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
            list: ListStatus::default(),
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
            list: ListStatus::default(),
        },
    ];

    let settings = loaded.clone().unwrap_or_default();
    let menus = Menus::read(dirs, &settings);
    for provider in &mut providers {
        let connection = Choice::parse(provider.id);
        provider.list.answered_at = connection.and_then(|of| menus.answered_at(of));
    }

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

    let helper = (
        settings.ui.subagent_provider.clone(),
        settings.ui.subagent_model.clone(),
    );
    // Without an account the panel shows what a key would give, and no plan: that has its own button.
    let offered = Menus::default();
    for connection in MENU {
        let name = connection.as_str();
        let connected = is_connected(name);
        let has_rows = match connection {
            Choice::ClaudeAgent | Choice::GeminiAgent => connected,
            // What this plan has is known once it was asked.
            Choice::Chatgpt => connected && menus.answered_at(connection).is_some(),
            _ => true,
        };
        if !has_rows {
            continue;
        }
        let of_this =
            |(provider, model): &'_ &Chosen| provider.as_deref() == Some(name) && model.is_some();
        let chosen = [lead, &helper].into_iter().filter(of_this);
        let chosen: Vec<&str> = chosen.filter_map(|(_, model)| model.as_deref()).collect();
        let rows = if connected { &menus } else { &offered }.rows(connection, &chosen);
        for row in rows {
            let listed = |known: &RosterModelView| {
                known.provider == name && menus.is_same(connection, &known.model, &row.model)
            };
            if !models.iter().any(listed) {
                models.push(RosterModelView {
                    provider: name.to_string(),
                    model: row.model,
                    label: row.label,
                    custom: false,
                    connected,
                });
            }
        }
    }

    let (subagent_provider, subagent_model) = helper;
    RosterSnapshot {
        providers,
        models,
        custom_models,
        subagent_provider,
        subagent_model,
    }
}

pub(crate) async fn get_providers(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    model_lists_api::ask_when_due(&state);
    providers_response(&state, &headers, None).await
}

/// The providers payload, with the models of the chat that `headers` name. `notice` is a sentence for the person,
/// with the top-level name it is sent under: `chatgpt_notice` about the ChatGPT sign-in, `not_saved` about a choice
/// that is not kept.
pub(crate) async fn providers_response(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    notice: Option<(&str, String)>,
) -> Response {
    let asks = state.model_lists.now();
    let project = state.current_project();
    let dirs_opt = state.resolve_dirs();
    let mix = RoutingSelectionState::of_request(state, headers).await;
    let lead = (mix.provider.clone(), mix.model.clone());
    let loaded =
        tokio::task::spawn_blocking(move || build_roster_sync(&project, dirs_opt.as_ref(), &lead))
            .await;
    let Ok(RosterSnapshot {
        mut providers,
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

    // The ChatGPT plan's own list, when it was not asked for and saved yet. It is read once and kept in
    // memory; this waits a few seconds at most, and a failure adds no models and says why.
    let chatgpt_connected = providers.iter().any(|p| p.id == "chatgpt" && p.connected);
    let mut chatgpt_models_error: Option<String> = None;
    if chatgpt_connected && !models.iter().any(|model| model.provider == "chatgpt") {
        let listed = match state.chatgpt.auth(state) {
            Ok(auth) => state.chatgpt.plan_models(auth).await,
            Err(error) => Err(recode_llm::chatgpt::callback::plain_message(&error)),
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

    for provider in providers.iter_mut().filter(|provider| provider.connected) {
        asks.add_to(provider.id, &mut provider.list);
    }
    let switchable =
        available_models_from_roster(mix.provider.as_deref(), mix.model.as_deref(), &models);

    let mut body = json!({
        "mode": state.config.intro.mode,
        "orchestrator_provider": mix.provider,
        "orchestrator_model": mix.model,
        "subagent_provider": mix.subagent_provider.or(disk_sub_p),
        "subagent_model": mix.subagent_model.or(disk_sub_m),
        "providers": providers,
        "models": models,
        "custom_models": custom_models,
        "available_models": switchable,
        "pick_first": pick_first(),
    });
    if let Some(message) = chatgpt_models_error {
        body["chatgpt_models_error"] = json!(message);
    }
    if let Some((name, message)) = notice {
        body[name] = json!(message);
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
            return providers_response(&state, &headers, None).await;
        }
        state.model_lists.forget(Choice::ClaudeAgent);
        return match state.claude_agent.disconnect(&state) {
            Ok(()) => providers_response(&state, &headers, None).await,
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
            return providers_response(&state, &headers, None).await;
        }
        state.model_lists.forget(Choice::GeminiAgent);
        return match state.gemini_agent.disconnect(&state) {
            Ok(()) => providers_response(&state, &headers, None).await,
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
            return providers_response(&state, &headers, None).await;
        }
        state.model_lists.forget(Choice::Chatgpt);
        return match state.chatgpt.disconnect(&state).await {
            Ok(notice) => {
                let notice = notice.map(|text| ("chatgpt_notice", text));
                providers_response(&state, &headers, notice).await
            }
            Err(error) => json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "connect_failed",
                    "message": recode_llm::chatgpt::callback::plain_message(&error),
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
            "deepseek" => &["DEEPSEEK_API_KEY"],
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
        Ok(Ok(())) => {
            if let Some(connection) = Choice::parse(provider) {
                match clear {
                    true => state.model_lists.forget(connection),
                    false => model_lists_api::ask_about(&state, connection),
                }
            }
            providers_response(&state, &headers, None).await
        }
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
        let named = CustomModelEntry {
            provider: provider.to_string(),
            model,
            label,
        };
        crate::chat_visuals_assets::provider_connect_api::change_custom_models(
            &dirs,
            &named,
            action != "remove",
        )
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

    let chat = crate::session::chats::asked_for(&state, &headers);
    if chat.is_none() && state.live_manager.is_some() {
        return crate::session::chats::chat_closed(&state);
    }
    let sp_save = sub_provider.clone();
    let sm_save = sub_model.clone();
    let dirs = state.resolve_dirs();
    let saving = tokio::task::spawn_blocking(move || {
        let named = |value: &Option<String>| value.clone().map(Value::String);
        let saved = settings::change_settings(&dirs?.settings_file(), |_| {
            vec![
                (vec!["ui", "subagent_provider"], named(&sp_save)),
                (vec!["ui", "subagent_model"], named(&sm_save)),
            ]
        });
        saved.err().map(|error| ("not_saved", not_kept(&error)))
    });
    let not_saved = saving.await.ok().flatten();

    if let Ok(mut guard) = state.routing_state.lock() {
        if let Some(ref p) = lead_provider {
            guard.provider = Some(p.clone());
        }
        if let Some(ref m) = lead_model {
            guard.model = Some(m.clone());
        }
        guard.choose_helper((sub_provider.clone(), sub_model.clone()));
    }

    if let Some(chat) = chat
        && let Err(msg) = chat
            .switch_orchestrator_models(&state, lead_provider, lead_model, sub_provider, sub_model)
            .await
    {
        return crate::session::chats::chat_failed(&state, "routing_failed", msg);
    }

    providers_response(&state, &headers, not_saved).await
}
