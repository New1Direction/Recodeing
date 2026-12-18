//! On refusal (`--on-refusal`, `routing.on_refusal`): which model answers when the session's
//! model declines a request. What the agent then does is `recode_agent::OnRefusal`.
//!
//! The choice is a connection (`deepseek`, with its default model) or `connection/model`. The flag
//! wins over the setting. The other model's provider is built when the session starts. A choice
//! that cannot be used (an unknown connection, no key) goes in the session's start notices, which
//! only the full-screen terminal shows, and its reason ends the turn when a refusal comes.
//!
//! # Limits
//!
//! - Only the session `recode` runs itself and the dashboard's agent; not editors over ACP,
//!   swarms, evals or bots.
//! - With `--mock`, the scripted provider answers for the other model too, so a script can test
//!   the switch.
//! - A connection with no default model (`local`, `openrouter`, `chatgpt`) needs
//!   `connection/model`.

use crate::{ProviderArg, make_provider_with_settings, resolve_model};
use recode_agent::OnRefusal;
use recode_core::Provider;
use recode_core::config::Settings;
use recode_llm::connect::Choice;
use std::sync::Arc;

/// Checks a `--on-refusal` value, for clap.
pub(crate) fn parse_flag(raw: &str) -> Result<String, String> {
    split(raw).map(|_| raw.trim().to_string())
}

/// The connection a choice names and, when it names one, the model.
fn split(raw: &str) -> Result<(Choice, Option<String>), String> {
    let raw = raw.trim();
    let (connection, model) = match raw.split_once('/') {
        Some((connection, model)) => (connection.trim(), Some(model.trim())),
        None => (raw, None),
    };
    if model == Some("") {
        return Err(format!("`{raw}` names no model after the `/`"));
    }
    let choice = Choice::parse(connection).ok_or_else(|| {
        let names: Vec<&str> = Choice::ALL.iter().map(|c| c.as_str()).collect();
        format!(
            "`{connection}` is not a connection; use one of {}",
            names.join(", ")
        )
    })?;
    Ok((choice, model.map(str::to_string)))
}

/// What the agent does on a refusal: the flag's choice, else the setting's; `None` when neither
/// names a model. `mock` is the session's scripted provider under `--mock`. A choice that cannot
/// be used is also put in `notices`.
pub(crate) fn choose(
    flag: Option<&str>,
    settings: &Settings,
    mock: Option<Arc<dyn Provider>>,
    notices: &mut Vec<String>,
) -> Option<OnRefusal> {
    let raw = flag.or(settings.routing.on_refusal.as_deref())?.trim();
    if raw.is_empty() {
        return None;
    }
    let built = split(raw).and_then(|(choice, model)| {
        let provider = ProviderArg::from(choice);
        let model =
            resolve_model(model, provider, mock.is_some()).map_err(|error| error.to_string())?;
        let backend = match mock {
            Some(mock) => mock,
            None => make_provider_with_settings(provider, None, settings)
                .map_err(|error| format!("{error:#}"))?,
        };
        Ok(OnRefusal::Switch {
            provider: backend,
            connection: choice.as_str().to_string(),
            model,
        })
    });
    match built {
        Ok(on_refusal) => Some(on_refusal),
        Err(reason) => {
            notices.push(format!("[on refusal: `{raw}` cannot be used: {reason}]"));
            Some(OnRefusal::Unavailable {
                connection: raw.to_string(),
                reason,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with(on_refusal: Option<&str>) -> Settings {
        let mut settings = Settings::default();
        settings.routing.on_refusal = on_refusal.map(str::to_string);
        settings
    }

    fn mock() -> Option<Arc<dyn Provider>> {
        Some(Arc::new(recode_llm::MockProvider::with_steps(
            "mock",
            Vec::new(),
        )))
    }

    #[test]
    fn a_choice_is_a_connection_or_connection_slash_model() {
        assert_eq!(split("deepseek"), Ok((Choice::Deepseek, None)));
        assert_eq!(
            split(" DeepSeek / deepseek-reasoner "),
            Ok((Choice::Deepseek, Some("deepseek-reasoner".into())))
        );
        assert!(split("deepseek/").unwrap_err().contains("names no model"));
        assert!(split("nope").unwrap_err().contains("is not a connection"));
    }

    #[test]
    fn the_flag_wins_over_the_setting_and_neither_means_no_switch() {
        let mut notices = Vec::new();
        let settings = settings_with(Some("anthropic"));
        let Some(OnRefusal::Switch {
            connection, model, ..
        }) = choose(Some("deepseek"), &settings, mock(), &mut notices)
        else {
            panic!("expected a switch");
        };
        assert_eq!(
            (connection.as_str(), model.as_str()),
            ("deepseek", "deepseek-flash")
        );
        assert!(choose(None, &settings_with(None), mock(), &mut notices).is_none());
        assert!(choose(None, &settings_with(Some(" ")), mock(), &mut notices).is_none());
        assert!(notices.is_empty(), "{notices:?}");
    }

    #[test]
    fn a_setting_that_cannot_be_used_is_said_at_once_and_kept_for_the_refusal() {
        let mut notices = Vec::new();
        let chosen = choose(None, &settings_with(Some("nope")), mock(), &mut notices);
        let Some(OnRefusal::Unavailable { connection, reason }) = chosen else {
            panic!("expected an unusable choice");
        };
        assert_eq!(connection, "nope");
        assert!(reason.contains("is not a connection"), "{reason}");
        assert_eq!(
            notices,
            vec![format!("[on refusal: `nope` cannot be used: {reason}]")]
        );
    }
}
