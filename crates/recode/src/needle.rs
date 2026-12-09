//! Where helpers' Needle model comes from.
//!
//! In order: `routing.channels.needle` in settings, used as it is; else, when `--needle` or
//! `routing.needle` switches it on, the built-in Needle row of the session's connection; else no
//! Needle model. A helper model chosen with `--fast-model`, the pair partner or `ui.subagent_*`
//! comes before all of these, inside the agent.
//!
//! Limits
//!
//! - A Needle model that cannot be used is a notice, and helpers use the main model.
//! - A named Needle model must be on a connection the CLI connects to (`anthropic`,
//!   `claude-agent`, `chatgpt`, `openai`, `gemini`, `gemini-agent`, `openrouter`, `local`), not
//!   on a connection only defined under `routing.connections`.
//! - Only `anthropic`, `openai` and `gemini` have a built-in Needle row.

use recode_agent::Needle;
use recode_core::config::Settings;
use recode_core::{Channel, Effort, Provider};
use recode_llm::connect::Choice;
use recode_llm::routing::builtin_needle;
use std::sync::Arc;

/// What the Needle model will be, decided from settings alone.
#[derive(Debug, PartialEq)]
pub(crate) enum NeedlePlan {
    /// No Needle model.
    Off,
    /// `routing.channels.needle`, used as it is.
    Route {
        choice: Choice,
        model: String,
        effort: Option<Effort>,
        max_output_tokens: Option<u32>,
    },
    /// The built-in Needle row of the session's connection.
    Builtin { model: &'static str, effort: Effort },
    /// Asked for but not usable: the notice to show. Helpers use the main model.
    Unavailable(String),
}

/// Decide the Needle model for a session that connects with `session`.
pub(crate) fn needle_plan(settings: &Settings, switched_on: bool, session: Choice) -> NeedlePlan {
    let needle = Channel::Needle.as_str();
    if let Some(route) = settings.routing.channels.get(needle) {
        let connection = &route.model.connection;
        return match Choice::parse(connection) {
            Some(choice) => NeedlePlan::Route {
                choice,
                model: route.model.model.clone(),
                effort: route.effort,
                max_output_tokens: route.max_output_tokens,
            },
            None => NeedlePlan::Unavailable(format!(
                "[routing.channels.{needle} names connection `{connection}`, which helpers cannot connect to; they use the main model. Name a model on one of {}]",
                Choice::ALL.map(Choice::as_str).join(", ")
            )),
        };
    }
    if !switched_on {
        return NeedlePlan::Off;
    }
    match builtin_needle(session) {
        Some((model, effort)) => NeedlePlan::Builtin { model, effort },
        None => NeedlePlan::Unavailable(format!(
            "[Needle is on, but `{}` has no built-in Needle model, so helpers use the main model. Name one under routing.channels.{needle} in settings]",
            session.as_str()
        )),
    }
}

/// The Needle model for `plan`. The session's own connection reuses `main`; another connection
/// gets a provider from `connect`. `Err` is the notice to show when it cannot be used.
pub(crate) fn needle_for(
    plan: NeedlePlan,
    session: Choice,
    main: &Arc<dyn Provider>,
    connect: impl FnOnce(Choice) -> anyhow::Result<Arc<dyn Provider>>,
) -> Result<Option<Needle>, String> {
    match plan {
        NeedlePlan::Off => Ok(None),
        NeedlePlan::Unavailable(notice) => Err(notice),
        NeedlePlan::Builtin { model, effort } => Ok(Some(Needle {
            provider: Arc::clone(main),
            model: model.to_string(),
            effort: Some(effort),
            max_output_tokens: None,
        })),
        NeedlePlan::Route {
            choice,
            model,
            effort,
            max_output_tokens,
        } => {
            let provider = if choice == session {
                Arc::clone(main)
            } else {
                connect(choice).map_err(|error| {
                    format!("[Needle model skipped; helpers use the main model: {error:#}]")
                })?
            };
            Ok(Some(Needle {
                provider,
                model,
                effort,
                max_output_tokens,
            }))
        }
    }
}

/// Give `agent` its Needle model for a session on `session` whose own provider is `main`.
/// Returns the notice to show when one was asked for but cannot be used. Call it only when no
/// helper model was chosen: that one comes first.
pub(crate) fn give_needle(
    agent: &mut recode_agent::Agent,
    settings: &Settings,
    switched_on: bool,
    session: Choice,
    main: &Arc<dyn Provider>,
    connect: impl FnOnce(Choice) -> anyhow::Result<Arc<dyn Provider>>,
) -> Option<String> {
    let plan = needle_plan(settings, switched_on || settings.routing.needle, session);
    match needle_for(plan, session, main, connect) {
        Ok(Some(needle)) => {
            agent.set_needle(needle);
            None
        }
        Ok(None) => None,
        Err(notice) => Some(notice),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::config::{Route, Settings};
    use recode_core::{Effort, ModelRef};
    use recode_llm::MockProvider;
    use recode_llm::connect::Choice;
    use std::sync::Arc;

    fn with_route(connection: &str, model: &str) -> Settings {
        let mut settings = Settings::default();
        settings.routing.channels.insert(
            "needle".to_string(),
            Route {
                model: ModelRef::new(connection, model),
                effort: Some(Effort::Medium),
                max_output_tokens: Some(900),
            },
        );
        settings
    }

    fn main_provider() -> Arc<dyn recode_core::Provider> {
        Arc::new(MockProvider::with_steps("anthropic", vec![]))
    }

    #[test]
    fn helpers_use_no_needle_model_unless_it_is_switched_on_or_named() {
        assert_eq!(
            needle_plan(&Settings::default(), false, Choice::Anthropic),
            NeedlePlan::Off
        );
    }

    #[test]
    fn a_named_needle_model_is_used_as_it_is_whether_or_not_needle_is_switched_on() {
        for switched_on in [false, true] {
            let plan = needle_plan(
                &with_route("openai", "gpt-6-luna"),
                switched_on,
                Choice::Anthropic,
            );
            assert_eq!(
                plan,
                NeedlePlan::Route {
                    choice: Choice::Openai,
                    model: "gpt-6-luna".into(),
                    effort: Some(Effort::Medium),
                    max_output_tokens: Some(900),
                }
            );
        }
    }

    #[test]
    fn switching_needle_on_uses_the_built_in_row_of_the_sessions_connection() {
        assert_eq!(
            needle_plan(&Settings::default(), true, Choice::Anthropic),
            NeedlePlan::Builtin {
                model: "claude-haiku-5-5",
                effort: Effort::Low,
            }
        );
    }

    #[test]
    fn switching_needle_on_without_a_built_in_row_says_so() {
        let NeedlePlan::Unavailable(notice) =
            needle_plan(&Settings::default(), true, Choice::ClaudeAgent)
        else {
            panic!("expected a notice");
        };
        assert!(notice.contains("`claude-agent`"), "{notice}");
        assert!(notice.contains("routing.channels.needle"), "{notice}");
        assert!(notice.contains("main model"), "{notice}");
    }

    #[test]
    fn a_named_needle_model_on_a_connection_helpers_cannot_reach_says_so() {
        let NeedlePlan::Unavailable(notice) =
            needle_plan(&with_route("corp", "small"), false, Choice::Anthropic)
        else {
            panic!("expected a notice");
        };
        assert!(notice.contains("`corp`"), "{notice}");
        assert!(notice.contains("main model"), "{notice}");
    }

    #[test]
    fn the_built_in_row_runs_on_the_sessions_own_provider() {
        let main = main_provider();
        let plan = needle_plan(&Settings::default(), true, Choice::Anthropic);
        let needle = needle_for(plan, Choice::Anthropic, &main, |_| {
            panic!("no second provider for the session's own connection")
        })
        .unwrap()
        .unwrap();
        assert!(Arc::ptr_eq(&needle.provider, &main));
        assert_eq!(needle.model, "claude-haiku-5-5");
        assert_eq!(needle.effort, Some(Effort::Low));
        assert_eq!(needle.max_output_tokens, None);
    }

    #[test]
    fn a_named_needle_model_on_another_connection_gets_a_provider_of_its_own() {
        let main = main_provider();
        let other: Arc<dyn recode_core::Provider> =
            Arc::new(MockProvider::with_steps("openai", vec![]));
        let plan = needle_plan(
            &with_route("openai", "gpt-6-luna"),
            false,
            Choice::Anthropic,
        );
        let needle = needle_for(plan, Choice::Anthropic, &main, |choice| {
            assert_eq!(choice, Choice::Openai);
            Ok(Arc::clone(&other))
        })
        .unwrap()
        .unwrap();
        assert!(Arc::ptr_eq(&needle.provider, &other));
        assert_eq!(needle.model, "gpt-6-luna");
        assert_eq!(needle.max_output_tokens, Some(900));
    }

    #[test]
    fn a_needle_provider_that_cannot_be_built_is_a_notice_not_a_silent_fallback() {
        let main = main_provider();
        let plan = needle_plan(
            &with_route("openai", "gpt-6-luna"),
            false,
            Choice::Anthropic,
        );
        let notice = needle_for(plan, Choice::Anthropic, &main, |_| {
            Err(anyhow::anyhow!("no credentials for openai"))
        })
        .unwrap_err();
        assert!(notice.contains("no credentials for openai"), "{notice}");
        assert!(notice.contains("main model"), "{notice}");
    }
}
