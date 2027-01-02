//! Choosing the provider and the model of a run, and building the provider, from the command line's
//! choices and the trusted settings.
//!
//! # Limits
//!
//! - Building a provider sends nothing; a connection that is signed out or out of credit fails
//!   on its first request (see `recode_llm::connect`).

use crate::args::Args;
use crate::flags::{ProviderArg, parse_provider_arg};
use crate::optional::Feature;
use crate::pair::resolve_pair_from_env;
use crate::sign_in;
use anyhow::{Context, Result, bail};
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_core::spend_ceiling::{self, CeilingInvalid, MAX_COST_ENV};
use recode_core::{Coded, Provider};
use recode_ext::settings;
use recode_llm::MockProvider;
use recode_llm::connect::{Lookups, connect};
use recode_llm::offers;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::sync::Arc;

/// The connection and model a run was told to use. Nothing is built yet.
pub(crate) struct ModelChoice {
    pub(crate) provider: ProviderArg,
    pub(crate) model: Option<String>,
    pub(crate) pair: Option<Pair>,
}

/// What `--pair` adds to the model that leads.
pub(crate) struct Pair {
    pub(crate) partner: (ProviderArg, String),
    pub(crate) slug: &'static str,
}

/// The model a run talks to.
pub(crate) struct Connection {
    pub(crate) arg: ProviderArg,
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) model: String,
    pub(crate) pair: Option<Pair>,
}

impl ModelChoice {
    /// What a run with these flags uses: the model named; else the saved default (its model unless
    /// another was named); else Anthropic when its key is set. `None` on a first run, which has to look.
    pub(crate) fn known(args: &Args) -> Option<Self> {
        if let Some(pair) = args.pair
            && args.mock.is_none()
        {
            let ((provider, lead_model), partner) = resolve_pair_from_env(pair);
            return Some(Self {
                provider,
                model: Some(args.model.clone().unwrap_or(lead_model)),
                pair: Some(Pair {
                    partner,
                    slug: pair.slug(),
                }),
            });
        }
        let of = |provider, model| Self {
            provider,
            model,
            pair: None,
        };
        if args.mock.is_some() {
            let provider = args.provider.unwrap_or(ProviderArg::Anthropic);
            return Some(of(provider, args.model.clone()));
        }
        if let Some(provider) = args.provider {
            return Some(of(provider, args.model.clone()));
        }
        let (saved_provider, saved_model) = saved_default();
        if let Some(provider) = saved_provider {
            return Some(of(provider, args.model.clone().or(saved_model)));
        }
        anthropic_key_is_set().then(|| of(ProviderArg::Anthropic, args.model.clone()))
    }

    /// What is known or, on a first run, the first plan found signed in on this computer or what the
    /// person answers. That becomes the saved default.
    pub(crate) async fn of_run(args: &Args, cwd: &Path) -> Result<Self> {
        if let Some(known) = Self::known(args) {
            return Ok(known);
        }
        let can_prompt = io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && !args.stream_json
            && !args.stream_input
            && !args.live_input;
        let dirs = Dirs::from_env().context("cannot find the user directories")?;
        let (provider, model) =
            sign_in::first_run(&dirs, cwd, &sign_in::Tools::default(), can_prompt).await?;
        Ok(Self {
            provider,
            model: Some(args.model.clone().unwrap_or(model)),
            pair: None,
        })
    }

    /// The choice with its provider, once its model is settled.
    pub(crate) fn connected(self, provider: Arc<dyn Provider>, mock: bool) -> Result<Connection> {
        Ok(Connection {
            model: resolve_model(self.model, self.provider, mock)?,
            arg: self.provider,
            provider,
            pair: self.pair,
        })
    }
}

/// The model to use: the one named, or the provider's default. Some providers have no default
/// and need one named, except for a scripted (`--mock`) run.
pub(crate) fn resolve_model(
    model: Option<String>,
    provider: ProviderArg,
    mock: bool,
) -> Result<String> {
    if let Some(model) = model {
        if model.trim().is_empty() {
            bail!("model must not be empty");
        }
        return Ok(model);
    }
    // A scripted run shows the default of a provider that is reached with its own API key.
    let own_key = matches!(
        provider,
        ProviderArg::Anthropic | ProviderArg::Openai | ProviderArg::Gemini | ProviderArg::Deepseek
    );
    if mock && !own_key {
        return Ok("mock".into());
    }
    match (offers::default_model(provider.choice()), provider) {
        (Some(model), _) => Ok(model.into()),
        (None, ProviderArg::Chatgpt) => bail!(
            "pass --model with a model from your ChatGPT plan; {}",
            Feature::Dashboard.advice(
                "the dashboard's Models panel lists them",
                "`recode setup` chooses one for you"
            )
        ),
        (None, _) => bail!("pass --model for the selected provider"),
    }
}

/// `settings` under the spend ceiling in the environment, if there is one. A run acts on these.
pub(crate) fn under_ceiling(settings: Settings) -> Result<Settings> {
    spend_ceiling::applied(settings).map_err(ceiling_error)
}

/// A bad ceiling as the person reads it, with its code.
pub(crate) fn ceiling_error(error: CeilingInvalid) -> anyhow::Error {
    anyhow::anyhow!("{error} ({})", error.code())
}

/// The provider of a request that is made outside any run, such as a compaction draft. Nothing
/// counts what these cost, so under a ceiling from the environment there is none.
pub(crate) fn make_provider(
    provider: ProviderArg,
    mock: Option<&Path>,
) -> Result<Arc<dyn Provider>> {
    if spend_ceiling::from_env().map_err(ceiling_error)?.is_some() {
        bail!(
            "{MAX_COST_ENV} sets a spend ceiling, and this command does not count what it spends, so nothing was sent; unset it to go on (spend_unmetered)"
        );
    }
    make_provider_with_settings(provider, mock, &Settings::default())
}

pub(crate) fn make_provider_with_settings(
    provider: ProviderArg,
    mock: Option<&Path>,
    settings: &Settings,
) -> Result<Arc<dyn Provider>> {
    if let Some(path) = mock {
        return Ok(Arc::new(
            MockProvider::from_file("mock", path).context("cannot load mock script")?,
        ));
    }
    let dirs = Dirs::from_env().ok();
    let credential = |name: &str| recode_ext::secrets::resolve(dirs.as_ref(), name);
    Ok(with_lookups(dirs.as_ref(), &credential, |lookups| {
        connect(provider.choice(), settings, lookups)
    })?)
}

/// Does `f` with where this program finds header values, the folders and, through `credential`, keys.
pub(crate) fn with_lookups<T>(
    dirs: Option<&Dirs>,
    credential: &dyn Fn(&str) -> Option<String>,
    f: impl FnOnce(&Lookups<'_>) -> T,
) -> T {
    let expand_headers = |headers: &std::collections::BTreeMap<String, String>| {
        settings::expand_env_map(headers, &|name| std::env::var(name).ok())
            .map_err(|error| error.to_string())
    };
    f(&Lookups {
        credential,
        expand_headers: &expand_headers,
        dirs,
        cwd: std::env::current_dir().ok(),
        codex: recode_llm::chatgpt::codex::find,
        dashboard: Feature::Dashboard.is_built(),
    })
}

pub(crate) fn resolve_credential(name: &str) -> Option<String> {
    let dirs = Dirs::from_env().ok();
    recode_ext::secrets::resolve(dirs.as_ref(), name)
}

pub(crate) fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Resolves the dashboard provider and model with strict precedence:
/// CLI flags -> `RECODE_MODEL` env var -> user settings (`ui.default_provider`/`ui.default_model`)
/// -> provider default. Saved settings only supply a model when the provider wasn't overridden
/// to a different provider on the CLI.
#[cfg(any(test, feature = "dashboard"))]
pub(crate) fn resolve_dashboard_provider_and_model(
    cli_provider: Option<ProviderArg>,
    cli_model: Option<String>,
    env_model: Option<String>,
    saved_provider: Option<&str>,
    saved_model: Option<&str>,
    demo: bool,
    mock: bool,
) -> Result<(ProviderArg, Option<String>)> {
    if demo || mock {
        return Ok((cli_provider.unwrap_or(ProviderArg::Anthropic), cli_model));
    }

    let parsed_saved_provider = saved_provider.and_then(parse_provider_arg);
    let valid_saved_model = saved_model
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.starts_with('-') && !m.chars().any(char::is_control))
        .map(str::to_string);

    let resolved_provider = cli_provider
        .or(parsed_saved_provider)
        .unwrap_or(ProviderArg::Anthropic);
    let same_provider = cli_provider.is_none() || cli_provider == parsed_saved_provider;
    let clean_env_model = env_model
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let chosen_model = match cli_model {
        Some(m) => resolve_model(Some(m), resolved_provider, false)?,
        None => match clean_env_model {
            Some(m) => m,
            None if same_provider => match valid_saved_model {
                Some(m) => m,
                None => resolve_model(None, resolved_provider, false)?,
            },
            None => resolve_model(None, resolved_provider, false)?,
        },
    };

    Ok((resolved_provider, Some(chosen_model)))
}

/// A saved model name that is safe to pass on: not empty, not flag-like, no control characters.
fn clean_saved_model(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.starts_with('-') && !m.chars().any(char::is_control))
        .map(str::to_string)
}

/// The provider and model saved as the default in the user's own settings. A project's settings
/// never choose them.
pub(crate) fn saved_default() -> (Option<ProviderArg>, Option<String>) {
    let ui = Dirs::from_env()
        .ok()
        .and_then(|dirs| settings::load(&dirs, None, None).ok())
        .map(|loaded| loaded.merged_untrusted().ui.clone());
    let provider = ui
        .as_ref()
        .and_then(|ui| ui.default_provider.as_deref())
        .and_then(parse_provider_arg);
    let model = clean_saved_model(ui.as_ref().and_then(|ui| ui.default_model.as_deref()));
    (provider, model)
}

pub(crate) fn anthropic_key_is_set() -> bool {
    resolve_credential("ANTHROPIC_API_KEY").is_some()
        || resolve_credential("ANTHROPIC_AUTH_TOKEN").is_some()
}
