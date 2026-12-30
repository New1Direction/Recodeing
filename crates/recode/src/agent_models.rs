//! The models that work beside the one that leads: for helpers, for a second look at changes and for a
//! helper's work that failed its check. Each comes from the first of a flag, `--pair`, the environment and
//! the settings.
//!
//! One that `--fast-model` or `--pair` names and that cannot be used ends the run before anything is sent.
//! One from the environment or the settings is left out, and the run says so and goes on: it was not chosen
//! for this run, and every session would stop until it is put right.

use crate::args::Args;
use crate::flags::{ProviderArg, parse_provider_arg, provider_arg_name};
use crate::providers::{Connection, Pair, make_provider_with_settings, non_empty_env};
use crate::{needle, on_refusal};
use anyhow::{Context, Result};
use recode_agent::Agent;
use recode_core::Provider;
use recode_core::config::Settings;
use std::path::Path;
use std::sync::Arc;

/// A model that works beside the one that leads, and the provider that has it.
pub(crate) type SideModel = (Arc<dyn Provider>, String);

pub(crate) fn choose(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    notices: &mut Vec<String>,
) -> Result<()> {
    agent.set_on_refusal(on_refusal::choose(
        args.on_refusal.as_deref(),
        settings,
        args.mock.as_ref().map(|_| Arc::clone(&connection.provider)),
        notices,
    ));
    match helper_model(args, settings, connection, notices)? {
        Some((provider, model)) => agent.set_delegate_backend(provider, model),
        None => set_needle(agent, args, settings, connection, notices),
    }
    set_second_model_review(agent, args, settings, connection, notices)?;
    set_helper_verification(agent, args, settings, connection, notices)?;
    set_external_worker(agent, settings);
    Ok(())
}

/// Says on stderr, and when the full-screen session opens, that a model from the settings is left out.
fn tell(notices: &mut Vec<String>, notice: String) {
    eprintln!("{notice}");
    notices.push(notice);
}

/// The model for helpers that `--fast-model` names, if it names one.
pub(crate) fn fast_model(
    model: Option<&str>,
    provider: Option<ProviderArg>,
    lead: ProviderArg,
    mock: Option<&Path>,
    settings: &Settings,
) -> Result<Option<SideModel>> {
    let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) else {
        return Ok(None);
    };
    // The helpers of a scripted session read the same script, unless they have a provider of their own.
    let mock = mock.filter(|_| provider.is_none());
    let arg = provider.unwrap_or(lead);
    let backend = make_provider_with_settings(arg, mock, settings).with_context(|| {
        format!(
            "--fast-model: {}/{model} cannot be used for helpers, so nothing was sent",
            provider_arg_name(arg)
        )
    })?;
    Ok(Some((backend, model.to_owned())))
}

/// The other model of `--pair`, for one of its jobs.
fn partner(pair: &Pair, job: &str, settings: &Settings) -> Result<SideModel> {
    let (arg, model) = &pair.partner;
    let backend = make_provider_with_settings(*arg, None, settings).with_context(|| {
        format!(
            "--pair {}: {}/{model} cannot be used for {job}, so nothing was sent",
            pair.slug,
            provider_arg_name(*arg)
        )
    })?;
    Ok((backend, model.clone()))
}

/// The provider that the environment or the settings name for a model.
fn configured(name: &str, settings: &Settings) -> Result<(ProviderArg, Arc<dyn Provider>)> {
    let arg = parse_provider_arg(name).with_context(|| format!("`{name}` is not a provider"))?;
    Ok((arg, make_provider_with_settings(arg, None, settings)?))
}

/// The model for helpers, when one is chosen for them.
pub(crate) fn helper_model(
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    notices: &mut Vec<String>,
) -> Result<Option<SideModel>> {
    let named = fast_model(
        args.fast_model.as_deref(),
        args.fast_provider,
        connection.arg,
        args.mock.as_deref(),
        settings,
    )?;
    if named.is_some() || args.mock.is_some() {
        return Ok(named);
    }
    if let Some(pair) = &connection.pair {
        return partner(pair, "helpers", settings).map(Some);
    }
    if let Some(name) =
        non_empty_env("RECODE_SUBAGENT_PROVIDER").or_else(|| settings.ui.subagent_provider.clone())
        && let Some(model) =
            non_empty_env("RECODE_SUBAGENT_MODEL").or_else(|| settings.ui.subagent_model.clone())
    {
        match configured(&name, settings) {
            Ok((_, provider)) => return Ok(Some((provider, model))),
            Err(err) => tell(
                notices,
                format!("[sub-agent model skipped; using main model instead: {err:#}]"),
            ),
        }
    }
    Ok(None)
}

fn set_needle(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    notices: &mut Vec<String>,
) {
    let session = connection.arg.choice();
    let is_mock = args.mock.is_some();
    let notice = needle::give_needle(
        agent,
        settings,
        args.needle,
        session,
        &connection.provider,
        |choice| {
            // A scripted session never reaches a real provider.
            if is_mock {
                return Ok(Arc::clone(&connection.provider));
            }
            make_provider_with_settings(ProviderArg::from(choice), None, settings)
        },
    );
    if let Some(notice) = notice {
        tell(notices, notice);
    }
}

fn set_second_model_review(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    notices: &mut Vec<String>,
) -> Result<()> {
    if let Some(pair) = &connection.pair {
        agent.set_verify_before_done(true);
        let (backend, model) = partner(pair, "the review of changes", settings)?;
        let pair_msg = format!(
            "[Two models together ({}): {}/{} lead + {}/{} helpers & second-model review of changes]",
            pair.slug,
            provider_arg_name(connection.arg),
            connection.model,
            provider_arg_name(pair.partner.0),
            model
        );
        agent.set_second_ear_backend(backend, model);
        tell(notices, pair_msg);
    } else if args.second_ear {
        let notice = review_by_named_model(agent, args, settings, connection);
        match notice {
            Ok(active) => notices.push(active),
            Err(off) => tell(notices, off),
        }
    }
    Ok(())
}

/// Gives the review to the second model that the environment or the settings name. Returns what to say of
/// it, or why there is no review.
fn review_by_named_model(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    connection: &Connection,
) -> Result<String, String> {
    let off = |why: &str| Err(format!("[second-model review of changes is off: {why}]"));
    let Some((name, model)) = second_model(settings) else {
        return off(
            "no second model is set; name one with `ui.subagent_provider` and `ui.subagent_model` in settings, or with RECODE_SECOND_EAR_PROVIDER and RECODE_SECOND_EAR_MODEL",
        );
    };
    if args.mock.is_some() {
        return off("a scripted run has one model");
    }
    if parse_provider_arg(&name) == Some(connection.arg) && model == connection.model {
        return off("the second model is the one that leads");
    }
    let (arg, backend) = configured(&name, settings).map_err(|err| {
        format!("[second-model review of changes skipped ({name}/{model}): {err:#}]")
    })?;
    agent.set_second_ear_backend(backend, model.clone());
    Ok(format!(
        "[second-model review of changes active: {}/{model}]",
        provider_arg_name(arg)
    ))
}

/// The provider and the model for the review, as the environment or the settings name them.
fn second_model(settings: &Settings) -> Option<(String, String)> {
    let provider = non_empty_env("RECODE_SECOND_EAR_PROVIDER")
        .or_else(|| non_empty_env("RECODE_SUBAGENT_PROVIDER"))
        .or_else(|| settings.ui.subagent_provider.clone())?;
    let model = non_empty_env("RECODE_SECOND_EAR_MODEL")
        .or_else(|| non_empty_env("RECODE_SUBAGENT_MODEL"))
        .or_else(|| settings.ui.subagent_model.clone())?;
    Some((provider, model))
}

fn set_helper_verification(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    notices: &mut Vec<String>,
) -> Result<()> {
    if let Some(verify_cmd) =
        non_empty_env("RECODE_VERIFY_CMD").or_else(|| settings.ui.verify_command.clone())
    {
        let max_retries = non_empty_env("RECODE_VERIFY_MAX_RETRIES")
            .and_then(|s| s.parse::<u8>().ok())
            .or(settings.ui.verify_max_retries)
            .unwrap_or(2)
            .clamp(1, 3);
        let use_sandbox = non_empty_env("RECODE_VERIFY_SANDBOX")
            .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
            .unwrap_or(settings.ui.verify_in_sandbox);
        let escalation_backend = escalation_model(args, settings, connection, notices)?;
        agent.set_delegate_verification(recode_agent::DelegateVerificationConfig {
            command: verify_cmd,
            max_retries,
            escalation_backend,
            use_sandbox,
        });
    }
    Ok(())
}

fn escalation_model(
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    notices: &mut Vec<String>,
) -> Result<Option<SideModel>> {
    if args.mock.is_some() {
        return Ok(None);
    }
    if let Some(name) = non_empty_env("RECODE_ESCALATION_PROVIDER")
        .or_else(|| settings.ui.escalation_provider.clone())
        && let Some(model) = non_empty_env("RECODE_ESCALATION_MODEL")
            .or_else(|| settings.ui.escalation_model.clone())
    {
        return Ok(match configured(&name, settings) {
            Ok((_, provider)) => Some((provider, model)),
            Err(err) => {
                tell(
                    notices,
                    format!(
                        "[escalation model skipped; retrying with primary sub-agent instead: {err:#}]"
                    ),
                );
                None
            }
        });
    }
    let pair = connection.pair.as_ref();
    pair.map(|pair| partner(pair, "escalation", settings))
        .transpose()
}

fn set_external_worker(agent: &mut Agent, settings: &Settings) {
    if let Some(cli_raw) = non_empty_env("RECODE_EXTERNAL_CLI_WORKER")
        .or_else(|| settings.ui.external_cli_worker.clone())
        && let Some(kind) = recode_agent::cli_worker::ExternalCliKind::parse(&cli_raw)
    {
        agent.set_external_cli_worker(recode_agent::cli_worker::ExternalCliWorkerConfig::new(kind));
    }
}
