//! Connected model discovery and live in-session `/model` switching for the TUI, plain REPL, and
//! local Dashboard.

use crate::{
    ProviderArg, make_provider_with_settings, provider_arg_name, resolve_credential, resolve_model,
    sign_in,
};
use recode_core::Provider;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_llm::connect::Choice;
use recode_tui::{ModelSwitchHook, TuiModelOption, TuiModelSwitchOutcome};
use std::sync::Arc;

/// Discover every switchable provider + model currently connected on this machine (including
/// Claude plan, Gemini plan, ChatGPT plan, API keys, custom settings models, and local servers).
pub(crate) fn discover_tui_models(
    active_provider: Option<&str>,
    active_model: Option<&str>,
    settings: Option<&Settings>,
) -> Vec<TuiModelOption> {
    let mut out: Vec<TuiModelOption> = Vec::new();
    let mut push = |prov: &str, model: &str, label: &str| {
        if !prov.is_empty()
            && !model.is_empty()
            && !out.iter().any(|m| m.provider == prov && m.model == model)
        {
            out.push(TuiModelOption {
                provider: prov.to_owned(),
                model: model.to_owned(),
                label: label.to_owned(),
            });
        }
    };

    if let (Some(p), Some(m)) = (active_provider, active_model) {
        push(p, m, &format!("{p} / {m}"));
    }

    if let Ok(dirs) = Dirs::from_env() {
        if let Ok(state) =
            recode_llm::claude_agent::StateStore::new(dirs.claude_agent_state_file()).load()
            && state.enabled
        {
            let mut added = 0usize;
            for entry in &state.models {
                if entry.value != "default" {
                    let lbl = if entry.display_name.trim().is_empty() {
                        entry.value.clone()
                    } else {
                        entry.display_name.clone()
                    };
                    push("claude-agent", &entry.value, &lbl);
                    added += 1;
                }
            }
            if added == 0 {
                push("claude-agent", "opus", "Claude Opus (plan)");
                push("claude-agent", "sonnet", "Claude Sonnet (plan)");
                push("claude-agent", "haiku", "Claude Haiku (plan)");
            }
        }

        if let Ok(state) =
            recode_llm::gemini_agent::StateStore::new(dirs.gemini_agent_state_file()).load()
            && state.enabled
        {
            let entries = if state.models.is_empty() {
                recode_llm::gemini_agent::default_gemini_plan_models()
            } else {
                state.models
            };
            for entry in entries {
                let lbl = if entry.display_name.trim().is_empty() {
                    entry.value.clone()
                } else {
                    entry.display_name.clone()
                };
                push("gemini-agent", &entry.value, &lbl);
            }
        }

        if let Ok(record) = recode_llm::chatgpt::AuthStore::new(dirs.chatgpt_auth_file()).load()
            && record.usable_tokens().is_ok()
        {
            push("chatgpt", "gpt-5.4", "GPT-5.4 (ChatGPT plan)");
            push("chatgpt", "gpt-5.3-codex", "GPT-5.3 Codex (ChatGPT plan)");
            push("chatgpt", "gpt-5.4-mini", "GPT-5.4 Mini (ChatGPT plan)");
        }
    }

    if resolve_credential("ANTHROPIC_API_KEY").is_some()
        || resolve_credential("ANTHROPIC_AUTH_TOKEN").is_some()
    {
        push("anthropic", "claude-opus-5-6", "Claude Opus 5.6");
        push("anthropic", "claude-sonnet-5-6", "Claude Sonnet 5.6");
        push("anthropic", "claude-opus-5-5", "Claude Opus 5.5");
        push("anthropic", "claude-sonnet-5-5", "Claude Sonnet 5.5");
        push("anthropic", "claude-haiku-5-5", "Claude Haiku 5.5");
    }
    if resolve_credential("OPENAI_API_KEY").is_some() {
        push("openai", "gpt-6-sol", "GPT-6 Sol");
        push("openai", "gpt-5", "GPT-5");
        push("openai", "gpt-5-mini", "GPT-5 Mini");
    }
    if resolve_credential("GEMINI_API_KEY").is_some()
        || resolve_credential("GOOGLE_API_KEY").is_some()
    {
        push("gemini", "gemini-4-neon", "Gemini 4 Neon");
        push("gemini", "gemini-4-hydrogen", "Gemini 4 Hydrogen");
        push("gemini", "gemini-2.5-pro", "Gemini 2.5 Pro");
        push("gemini", "gemini-2.5-flash", "Gemini 2.5 Flash");
        push("gemini", "gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite");
    }
    if resolve_credential("DEEPSEEK_API_KEY").is_some() {
        push("deepseek", "deepseek-flash", "DeepSeek V4.1 Flash");
        push("deepseek", "deepseek-chat", "DeepSeek Chat");
        push("deepseek", "deepseek-reasoner", "DeepSeek Reasoner");
    }
    if resolve_credential("OPENROUTER_API_KEY").is_some() {
        push(
            "openrouter",
            "anthropic/claude-sonnet-4",
            "Claude Sonnet 4 (OpenRouter)",
        );
        push(
            "openrouter",
            "deepseek/deepseek-v4.1-flash-1214",
            "DeepSeek V4.1 Flash (OpenRouter)",
        );
    }

    if let Some(cfg) = settings {
        for entry in &cfg.ui.custom_models {
            let lbl = entry
                .label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} / {}", entry.provider, entry.model));
            push(&entry.provider, &entry.model, &lbl);
        }
        if cfg
            .routing
            .connections
            .get("local")
            .and_then(|c| c.base_url.as_deref())
            .is_some_and(|u| !u.trim().is_empty())
            || std::env::var("RECODE_LOCAL_CHAT_URL")
                .ok()
                .is_some_and(|u| !u.trim().is_empty())
        {
            push("local", "qwen2.5-coder:14b", "Local Qwen 2.5 Coder 14B");
        }
    }

    out
}

pub(crate) fn discover_server_models(
    active_provider: &str,
    active_model: Option<&str>,
    settings: Option<&Settings>,
) -> Vec<recode_server::ModelOption> {
    discover_tui_models(Some(active_provider), active_model, settings)
        .into_iter()
        .map(|opt| recode_server::ModelOption {
            provider: opt.provider,
            model: opt.model,
            label: opt.label,
        })
        .collect()
}

/// Resolve a user `/model <target>` argument into `(ProviderArg, model_id)`.
pub(crate) fn resolve_target(
    raw: &str,
    current_provider: &str,
    available: &[TuiModelOption],
    is_mock: bool,
) -> Result<(ProviderArg, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("missing model name — pass `/model <provider>/<model>` or `/model`".into());
    }
    if trimmed.starts_with('-') || trimmed.chars().any(char::is_control) {
        return Err(format!("invalid model identifier `{trimmed}`"));
    }

    // 1. 1-based numeric index into `available`.
    if let Ok(num) = trimmed.parse::<usize>()
        && let Some(idx) = num.checked_sub(1)
        && let Some(opt) = available.get(idx)
        && let Some(choice) = Choice::parse(&opt.provider)
    {
        return Ok((ProviderArg::from(choice), opt.model.clone()));
    }

    // 2. Explicit `<connection>/<model>` where `<connection>` is a known Recodeing provider.
    if let Some((left, right)) = trimmed.split_once('/') {
        let left_trim = left.trim();
        let right_trim = right.trim();
        if let Some(choice) = Choice::parse(left_trim) {
            if right_trim.is_empty() {
                return Err(format!("`{trimmed}` names no model after `/`"));
            }
            return Ok((ProviderArg::from(choice), right_trim.to_owned()));
        }
    }

    // 3. Bare provider name (e.g. `/model claude-agent`, `/model gemini-agent`, `/model deepseek`).
    if let Some(choice) = Choice::parse(trimmed) {
        let prov_arg = ProviderArg::from(choice);
        let prov_name = provider_arg_name(prov_arg);
        if let Some(first) = available.iter().find(|m| m.provider == prov_name) {
            return Ok((prov_arg, first.model.clone()));
        }
        let resolved = resolve_model(None, prov_arg, is_mock).map_err(|e| e.to_string())?;
        return Ok((prov_arg, resolved));
    }

    // 4. Exact or substring match against connected `available` models (preferring current provider).
    let needle = trimmed.to_ascii_lowercase();
    if let Some(exact) = available
        .iter()
        .find(|m| m.provider == current_provider && m.model.eq_ignore_ascii_case(trimmed))
        .or_else(|| {
            available
                .iter()
                .find(|m| m.model.eq_ignore_ascii_case(trimmed))
        })
        && let Some(choice) = Choice::parse(&exact.provider)
    {
        return Ok((ProviderArg::from(choice), exact.model.clone()));
    }
    if let Some(fuzzy) = available
        .iter()
        .find(|m| {
            m.provider == current_provider
                && (m.model.to_ascii_lowercase().contains(&needle)
                    || m.label.to_ascii_lowercase().contains(&needle))
        })
        .or_else(|| {
            available.iter().find(|m| {
                m.model.to_ascii_lowercase().contains(&needle)
                    || m.label.to_ascii_lowercase().contains(&needle)
            })
        })
        && let Some(choice) = Choice::parse(&fuzzy.provider)
    {
        return Ok((ProviderArg::from(choice), fuzzy.model.clone()));
    }

    // 5. Custom/arbitrary model ID on the active provider (or OpenRouter for `vendor/model`).
    if trimmed.contains('/')
        && available.iter().any(|m| m.provider == "openrouter")
        && current_provider != "openrouter"
    {
        return Ok((ProviderArg::Openrouter, trimmed.to_owned()));
    }
    let current_choice = Choice::parse(current_provider)
        .ok_or_else(|| format!("unknown current provider `{current_provider}`"))?;
    Ok((ProviderArg::from(current_choice), trimmed.to_owned()))
}

pub(crate) fn switch_live_backend(
    target: &str,
    current_provider: &str,
    available: &[TuiModelOption],
    settings: &Settings,
    mock: Option<&Arc<dyn Provider>>,
) -> TuiModelSwitchOutcome {
    let (prov_arg, model) = resolve_target(target, current_provider, available, mock.is_some())?;
    let conn_name = provider_arg_name(prov_arg).to_owned();
    let backend: Arc<dyn Provider> = match mock {
        Some(m) => Arc::clone(m),
        None => make_provider_with_settings(prov_arg, None, settings)
            .map_err(|err| format!("{err:#}"))?,
    };
    if mock.is_none()
        && let Ok(dirs) = Dirs::from_env()
    {
        let _ = sign_in::save_default(&dirs, prov_arg, &model);
    }
    Ok((backend, conn_name, model))
}

pub(crate) fn build_tui_hook(
    settings: Settings,
    mock: Option<Arc<dyn Provider>>,
) -> ModelSwitchHook {
    ModelSwitchHook::new(move |target, current_provider, available| {
        switch_live_backend(
            target,
            current_provider,
            available,
            &settings,
            mock.as_ref(),
        )
    })
}

pub(crate) fn build_web_teleport_hook(project: std::path::PathBuf) -> recode_tui::WebTeleportHook {
    recode_tui::WebTeleportHook::new(move |take_id, provider, model| {
        let exe = std::env::current_exe()
            .map_err(|e| format!("cannot resolve recode executable: {e}"))?;
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("desktop")
            .arg("--browser-window")
            .arg("--project")
            .arg(&project);
        if !provider.trim().is_empty() {
            cmd.arg("--provider").arg(provider);
        }
        if !model.trim().is_empty() {
            cmd.arg("--model").arg(model);
        }
        if !take_id.trim().is_empty() {
            cmd.env("RECODE_INITIAL_TAKE", take_id);
        }
        cmd.current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd.spawn()
            .map_err(|e| format!("cannot spawn `recode desktop`: {e}"))?;
        Ok(format!(
            "Opening conversation {take_id} live in Recodeing Studio…"
        ))
    })
}

pub(crate) fn handle_repl_model_command(
    target: &str,
    agent: &mut recode_agent::Agent,
    repl_provider: &mut String,
    repl_model: &mut String,
    settings: &Settings,
    mock: Option<&Arc<dyn Provider>>,
) {
    use crate::terminal_safe;
    let avail = discover_tui_models(Some(repl_provider), Some(repl_model), Some(settings));
    if target.is_empty() {
        eprintln!(
            "Active model: {} / {}",
            terminal_safe(repl_provider),
            terminal_safe(repl_model)
        );
        for (i, opt) in avail.iter().enumerate() {
            eprintln!(
                "  {}. {} / {}  ({})",
                i + 1,
                terminal_safe(&opt.provider),
                terminal_safe(&opt.model),
                terminal_safe(&opt.label)
            );
        }
        eprintln!("Switch with: /model <number | model | provider/model>");
        return;
    }
    match switch_live_backend(target, repl_provider, &avail, settings, mock) {
        Ok((backend, conn, m)) => {
            agent.switch_model(backend, &conn, &m);
            *repl_provider = conn;
            *repl_model = m;
            eprintln!(
                "[switched active model to {} / {}]",
                terminal_safe(repl_provider),
                terminal_safe(repl_model)
            );
        }
        Err(err) => {
            eprintln!("[could not switch model: {}]", terminal_safe(&err));
        }
    }
}
