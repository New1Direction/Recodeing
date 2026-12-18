//! Building the provider and choosing the model for a connection, from the command line's
//! choices and the trusted settings.
//!
//! # Limits
//!
//! - Building a provider sends nothing; a connection that is signed out or out of credit fails
//!   on its first request (see `recode_llm::connect`).

use crate::ProviderArg;
use anyhow::{Context, Result, bail};
use recode_core::Provider;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_llm::MockProvider;
use recode_llm::connect::{Lookups, connect};
use std::path::Path;
use std::sync::Arc;

/// The model to use: the one named, or the provider's default. Some providers have no default
/// and need one named, except for a scripted (`--mock`) run.
pub(crate) fn resolve_model(
    model: Option<String>,
    provider: ProviderArg,
    mock: bool,
) -> Result<String> {
    Ok(match model {
        Some(model) if !model.trim().is_empty() => model,
        Some(_) => bail!("model must not be empty"),
        None => match provider {
            ProviderArg::Anthropic => "claude-sonnet-5-5".into(),
            ProviderArg::Openai => "gpt-6-sol".into(),
            ProviderArg::Gemini => "gemini-4-hydrogen".into(),
            ProviderArg::Deepseek => "deepseek-flash".into(),
            ProviderArg::Local
            | ProviderArg::Openrouter
            | ProviderArg::Chatgpt
            | ProviderArg::ClaudeAgent
            | ProviderArg::GeminiAgent
                if mock =>
            {
                "mock".into()
            }
            ProviderArg::GeminiAgent => "gemini-4-neon".into(),
            ProviderArg::ClaudeAgent => "opus".into(),
            ProviderArg::Chatgpt => bail!(
                "pass --model with a model from your ChatGPT plan; the dashboard's Models panel lists them"
            ),
            ProviderArg::Local | ProviderArg::Openrouter => {
                bail!("pass --model for the selected provider")
            }
        },
    })
}

pub(crate) fn make_provider(
    provider: ProviderArg,
    mock: Option<&Path>,
) -> Result<Arc<dyn Provider>> {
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
    let expand_headers = |headers: &std::collections::BTreeMap<String, String>| {
        settings::expand_env_map(headers, &|name| std::env::var(name).ok())
            .map_err(|error| error.to_string())
    };
    let lookups = Lookups {
        credential: &credential,
        expand_headers: &expand_headers,
        dirs: dirs.as_ref(),
        cwd: std::env::current_dir().ok(),
    };
    Ok(connect(provider.choice(), settings, &lookups)?)
}
