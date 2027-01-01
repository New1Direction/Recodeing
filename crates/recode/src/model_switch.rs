//! Switching the model of a running conversation with `/model`, in the full-screen terminal and the
//! plain chat. What they offer comes from `model_list`.

use crate::model_list::ModelLists;
use crate::optional::{Feature, NotBuilt};
use crate::{ProviderArg, make_provider_with_settings, provider_arg_name, resolve_model, sign_in};
use recode_core::Provider;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_llm::connect::Choice;
use recode_tui::{ModelSwitchHook, SwitchedModel, TuiModelOption, TuiModelSwitchOutcome};
use std::sync::Arc;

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
    // What a scripted model is called is no choice to keep.
    let not_saved = match mock {
        Some(_) => None,
        None => not_kept(prov_arg, &model),
    };
    Ok(SwitchedModel {
        provider: backend,
        connection: conn_name,
        model,
        not_saved,
    })
}

/// Saves the choice for the next start and says why that failed, if it did.
fn not_kept(provider: ProviderArg, model: &str) -> Option<String> {
    let saved = Dirs::from_env()
        .map_err(anyhow::Error::from)
        .and_then(|dirs| sign_in::save_default(&dirs, provider, model));
    let why = saved.err()?;
    Some(format!(
        "This choice is forgotten when Recodeing ends: {why:#}"
    ))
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
        if !Feature::Dashboard.is_built() {
            let asked = "/web".to_owned();
            let feature = Feature::Dashboard;
            return Err(NotBuilt { feature, asked }.to_string());
        }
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
    lists: &ModelLists,
    mock: Option<&Arc<dyn Provider>>,
) {
    use crate::terminal_safe;
    let avail = lists.rows(repl_provider, repl_model);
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
        if let Some(why) = lists.problem() {
            eprintln!("{}", terminal_safe(&why));
        }
        eprintln!("Switch with: /model <number | model | provider/model>");
        return;
    }
    match switch_live_backend(target, repl_provider, &avail, settings, mock) {
        Ok(new) => {
            let told = agent.switch_model(new.provider, &new.connection, &new.model);
            *repl_provider = new.connection;
            *repl_model = new.model;
            eprintln!(
                "[switched active model to {} / {}]",
                terminal_safe(repl_provider),
                terminal_safe(repl_model)
            );
            for note in [new.not_saved, told].into_iter().flatten() {
                eprintln!("[{}]", terminal_safe(&note));
            }
        }
        Err(err) => {
            eprintln!("[could not switch model: {}]", terminal_safe(&err));
        }
    }
}
