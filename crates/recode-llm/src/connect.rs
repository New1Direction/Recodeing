//! One way to build a provider for each kind of connection, shared by the `recode` binary and
//! the dashboard, so a model call made from either one reads the same settings, the same
//! credentials and the same addresses.
//!
//! The caller supplies what this crate cannot read by itself: credentials from the person's
//! stored keys, `${NAME}` expansion of header values, and the folders the ChatGPT sign-in and
//! the plan CLIs use. Everything else (base addresses, thinking settings) comes from the
//! environment and the settings passed in.
//!
//! # Limits
//!
//! - `settings` must be the trusted settings: a project's `routing.connections` already removed.
//!   This module does not check where settings came from.
//! - A scripted mock provider is not built here; the binary builds it from `--mock`.
//! - Building a provider sends nothing. A connection that is set up but signed out or out of
//!   credit fails on its first request, not here.

use crate::chatgpt::Endpoints as ChatGptEndpoints;
use crate::{
    AnthropicOptions, AnthropicProvider, ChatGptAuth, ChatGptProvider, ClaudeAgentConfig,
    ClaudeAgentProvider, ConnectionSpec, GeminiAgentConfig, GeminiAgentProvider, GeminiProvider,
    HttpOptions, OpenAiChatProvider, OpenAiResponsesProvider, ThinkingConfig,
};
use recode_core::config::{AnthropicThinkingMode, Connection, ConnectionKind, Settings};
use recode_core::paths::Dirs;
use recode_core::{Coded, LlmError, Provider};
use reqwest::header::HeaderMap;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// The kinds of connection a person can choose: one per way of reaching a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Anthropic,
    /// A Claude plan through the local `claude` CLI. Never an API key.
    ClaudeAgent,
    /// A ChatGPT plan through "Continue with ChatGPT". Never an API key.
    Chatgpt,
    Openai,
    Gemini,
    /// A Google plan through the local `gemini` CLI. Never an API key.
    GeminiAgent,
    Deepseek,
    Openrouter,
    Local,
}

impl Choice {
    /// Every choice, in the order settings and menus list them.
    pub const ALL: [Choice; 9] = [
        Choice::Anthropic,
        Choice::ClaudeAgent,
        Choice::Chatgpt,
        Choice::Openai,
        Choice::Gemini,
        Choice::GeminiAgent,
        Choice::Deepseek,
        Choice::Openrouter,
        Choice::Local,
    ];

    /// The choice a name means, ignoring case and surrounding space, including the older
    /// spellings `claude`, `google`, `claude-plan` and `gemini-plan`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Some(Self::Anthropic),
            "claude-agent" | "claude_agent" | "claude-plan" => Some(Self::ClaudeAgent),
            "chatgpt" => Some(Self::Chatgpt),
            "openai" => Some(Self::Openai),
            "gemini" | "google" => Some(Self::Gemini),
            "gemini-agent" | "gemini_agent" | "gemini-plan" => Some(Self::GeminiAgent),
            "deepseek" => Some(Self::Deepseek),
            "openrouter" => Some(Self::Openrouter),
            "local" => Some(Self::Local),
            _ => None,
        }
    }

    /// The name `--provider` and settings use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::ClaudeAgent => "claude-agent",
            Self::Chatgpt => "chatgpt",
            Self::Openai => "openai",
            Self::Gemini => "gemini",
            Self::GeminiAgent => "gemini-agent",
            Self::Deepseek => "deepseek",
            Self::Openrouter => "openrouter",
            Self::Local => "local",
        }
    }
}

/// What building a provider reads from outside this crate.
pub struct Lookups<'a> {
    /// A credential by its variable name: the environment first, then the person's stored keys.
    pub credential: &'a dyn Fn(&str) -> Option<String>,
    /// `${NAME}` expansion of a connection's header values. An error names the bad header.
    #[allow(clippy::type_complexity)]
    pub expand_headers:
        &'a dyn Fn(&BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String>,
    /// The person's Recodeing folders, which hold the ChatGPT sign-in and the settings that a Gemini session is given.
    /// `None` when unknown.
    pub dirs: Option<&'a Dirs>,
    /// The folder the plan CLIs (`claude-agent`, `gemini-agent`) run in.
    pub cwd: Option<PathBuf>,
    /// Whether the caller's program has the dashboard, where a connection can be made as well. Only the
    /// advice in an error depends on it.
    pub dashboard: bool,
}

impl Lookups<'_> {
    /// Another way to give the connection `name` its key, for the error that asks for one.
    fn or_connect(&self, name: &str) -> String {
        if self.dashboard {
            format!("(or connect {name} in Dashboard -> Models)")
        } else {
            "(or run `recode setup`)".to_owned()
        }
    }
}

/// Why a provider could not be built.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// No key or token for the connection.
    #[error("{0}")]
    NoCredentials(String),
    /// The plan needs a sign-in that is missing or unreadable.
    #[error("{0}")]
    NotSignedIn(String),
    /// The plan's CLI is not installed.
    #[error("{0}")]
    NotInstalled(String),
    /// A setting or environment variable has a value that cannot be used.
    #[error("{0}")]
    Settings(String),
    /// The adapter refused the connection it was given.
    #[error(transparent)]
    Provider(#[from] LlmError),
}

impl Coded for ConnectError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoCredentials(_) | Self::NotSignedIn(_) => "no_credentials",
            Self::NotInstalled(_) => "config_error",
            Self::Settings(_) => "invalid_settings",
            Self::Provider(error) => error.code(),
        }
    }
}

type Built = Result<Arc<dyn Provider>, ConnectError>;

/// Build the provider for `choice` from trusted `settings`.
pub fn connect(choice: Choice, settings: &Settings, lookups: &Lookups<'_>) -> Built {
    let http = HttpOptions::from_settings(settings);
    match choice {
        Choice::Anthropic => Ok(Arc::new(anthropic(settings, lookups, &http)?)),
        Choice::ClaudeAgent => Ok(Arc::new(claude_agent(lookups)?)),
        Choice::GeminiAgent => Ok(Arc::new(gemini_agent(lookups)?)),
        Choice::Chatgpt => Ok(Arc::new(chatgpt(settings, lookups, &http)?)),
        Choice::Openai => {
            let spec = openai_spec(settings, lookups)?;
            Ok(Arc::new(OpenAiResponsesProvider::new(spec, &http)?))
        }
        Choice::Gemini => {
            let spec = gemini_spec(settings, lookups)?;
            Ok(Arc::new(GeminiProvider::new(spec, &http)?))
        }
        Choice::Local | Choice::Openrouter | Choice::Deepseek => {
            let spec = chat_spec(choice, settings, lookups)?;
            Ok(Arc::new(OpenAiChatProvider::new(spec, &http)?))
        }
    }
}

fn chat_spec(
    choice: Choice,
    settings: &Settings,
    lookups: &Lookups<'_>,
) -> Result<ConnectionSpec, ConnectError> {
    match choice {
        Choice::Openrouter => openrouter_spec(settings, lookups),
        Choice::Deepseek => deepseek_spec(settings, lookups),
        _ => local_spec(settings, lookups),
    }
}

/// What a connection with a key is asked for its models with: the address, the key and the headers of
/// its requests. A plan has none of these.
pub(crate) fn list_request(
    choice: Choice,
    settings: &Settings,
    lookups: &Lookups<'_>,
) -> Result<(ConnectionSpec, HeaderMap), ConnectError> {
    Ok(match choice {
        Choice::Anthropic => {
            let provider = anthropic(settings, lookups, &HttpOptions::default())?;
            (provider.spec.clone(), provider.headers(Vec::new())?)
        }
        Choice::Openai => {
            let spec = openai_spec(settings, lookups)?;
            let headers = crate::openai_chat_impl::headers(&spec)?;
            (spec, headers)
        }
        Choice::Gemini => {
            let spec = gemini_spec(settings, lookups)?;
            let headers = crate::gemini::headers(&spec)?;
            (spec, headers)
        }
        Choice::Local | Choice::Openrouter | Choice::Deepseek => {
            let spec = chat_spec(choice, settings, lookups)?;
            let headers = crate::openai_chat_impl::headers(&spec)?;
            (spec, headers)
        }
        Choice::ClaudeAgent | Choice::GeminiAgent | Choice::Chatgpt => {
            let name = choice.as_str();
            return Err(ConnectError::NoCredentials(format!("{name} has no key")));
        }
    })
}

/// The address that requests of `choice` go to now. `None` for a plan that runs a program, and for a
/// local address that cannot be used.
pub fn address(choice: Choice, settings: &Settings) -> Option<String> {
    let conn = settings.routing.connections.get(choice.as_str());
    let (env, default) = match choice {
        Choice::Anthropic => (Some("ANTHROPIC_BASE_URL"), "https://api.anthropic.com"),
        Choice::Openai => (Some("OPENAI_BASE_URL"), "https://api.openai.com"),
        Choice::Gemini => (Some("GEMINI_BASE_URL"), crate::routing::GOOGLE_BASE_URL),
        Choice::Deepseek => (Some("DEEPSEEK_BASE_URL"), crate::routing::DEEPSEEK_BASE_URL),
        Choice::Openrouter => (None, crate::routing::OPENROUTER_BASE_URL),
        Choice::Local => return local_address(settings).ok(),
        Choice::Chatgpt => {
            let endpoints = chatgpt_endpoints(settings).ok()?;
            return Some(endpoints.api_base_url);
        }
        Choice::ClaudeAgent | Choice::GeminiAgent => return None,
    };
    Some(base_url(env, conn, default))
}

/// Whether the person set up a server on this machine: gave an address or a key for it. Without
/// either, nothing is asked at the usual address.
pub fn local_is_set_up(settings: &Settings, lookups: &Lookups<'_>) -> bool {
    let connection = settings.routing.connections.get("local");
    let address = connection.and_then(|connection| connection.base_url.as_deref());
    address.is_some_and(|url| !url.trim().is_empty())
        || non_empty_env("RECODE_LOCAL_CHAT_URL").is_some()
        || (lookups.credential)("LOCAL_API_KEY").is_some()
}

/// The base address: the environment variable, else the connection's setting, else `default`.
fn base_url(env: Option<&str>, connection: Option<&Connection>, default: &str) -> String {
    env.and_then(non_empty_env)
        .or_else(|| {
            connection
                .and_then(|c| c.base_url.clone())
                .filter(|u| !u.trim().is_empty())
        })
        .unwrap_or_else(|| default.to_owned())
}

/// Add the connection's own key variable, when it names one.
fn with_connection_key(
    spec: ConnectionSpec,
    connection: Option<&Connection>,
    lookups: &Lookups<'_>,
) -> (ConnectionSpec, bool) {
    let Some(key_env) = connection.and_then(|c| c.key_env.as_deref()) else {
        return (spec, false);
    };
    let key = (lookups.credential)(key_env);
    let found = key.is_some();
    (spec.with_key(key_env, key.as_deref()), found)
}

/// The parts of `choice` that every adapter takes: its address, and what its provider's own list said
/// when it was last asked there.
fn spec_of(
    choice: Choice,
    kind: ConnectionKind,
    settings: &Settings,
    lookups: &Lookups<'_>,
) -> Result<ConnectionSpec, ConnectError> {
    let address = match choice {
        Choice::Local => local_address(settings)?,
        _ => address(choice, settings)
            .ok_or_else(|| ConnectError::Settings(format!("{} has no address", choice.as_str())))?,
    };
    let mut spec = ConnectionSpec::new(choice.as_str(), kind, address);
    if let Some(dirs) = lookups.dirs {
        spec.listed = crate::live_models::listed_models(dirs, choice, &spec.base_url);
    }
    Ok(spec)
}

fn anthropic(
    settings: &Settings,
    lookups: &Lookups<'_>,
    http: &HttpOptions,
) -> Result<AnthropicProvider, ConnectError> {
    let conn = settings.routing.connections.get("anthropic");
    let api_key = (lookups.credential)("ANTHROPIC_API_KEY");
    let auth_token = (lookups.credential)("ANTHROPIC_AUTH_TOKEN");
    let spec = spec_of(
        Choice::Anthropic,
        ConnectionKind::Anthropic,
        settings,
        lookups,
    )?
    .with_key("ANTHROPIC_API_KEY", api_key.as_deref())
    .with_key("ANTHROPIC_AUTH_TOKEN", auth_token.as_deref());
    let (spec, conn_key) = with_connection_key(spec, conn, lookups);
    if api_key.is_none() && auth_token.is_none() && !conn_key {
        return Err(ConnectError::NoCredentials(format!(
            "set ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN {}, or use --mock with a local script",
            lookups.or_connect("Claude")
        )));
    }
    let spec = apply_connection_headers(spec, conn, lookups)?;
    let api_version =
        non_empty_env("ANTHROPIC_API_VERSION").or_else(|| settings.anthropic.api_version.clone());
    let thinking = resolve_anthropic_thinking(settings)?;
    let refusal_fallback = non_empty_env(crate::routing::REFUSAL_FALLBACK_ENV)
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"));
    let options = AnthropicOptions {
        refusal_fallback,
        api_version,
        thinking,
    };
    Ok(AnthropicProvider::new(spec, http)?.with_options(options))
}

fn openai_spec(settings: &Settings, lookups: &Lookups<'_>) -> Result<ConnectionSpec, ConnectError> {
    let conn = settings.routing.connections.get("openai");
    let api_key = (lookups.credential)("OPENAI_API_KEY");
    let kind = ConnectionKind::OpenaiResponses;
    let spec = spec_of(Choice::Openai, kind, settings, lookups)?
        .with_key("OPENAI_API_KEY", api_key.as_deref());
    let (spec, conn_key) = with_connection_key(spec, conn, lookups);
    if api_key.is_none() && !conn_key {
        return Err(ConnectError::NoCredentials(format!(
            "set OPENAI_API_KEY {} to use OpenAI",
            lookups.or_connect("OpenAI")
        )));
    }
    apply_connection_headers(spec, conn, lookups)
}

fn gemini_spec(settings: &Settings, lookups: &Lookups<'_>) -> Result<ConnectionSpec, ConnectError> {
    let conn = settings.routing.connections.get("gemini");
    let gemini_key = (lookups.credential)("GEMINI_API_KEY");
    let google_key = (lookups.credential)("GOOGLE_API_KEY");
    let spec = spec_of(Choice::Gemini, ConnectionKind::Gemini, settings, lookups)?
        .with_key("GEMINI_API_KEY", gemini_key.as_deref())
        .with_key("GOOGLE_API_KEY", google_key.as_deref());
    let (spec, conn_key) = with_connection_key(spec, conn, lookups);
    if gemini_key.is_none() && google_key.is_none() && !conn_key {
        return Err(ConnectError::NoCredentials(
            "set GEMINI_API_KEY or GOOGLE_API_KEY (or run `recode setup`) to use Gemini".into(),
        ));
    }
    apply_connection_headers(spec, conn, lookups)
}

fn local_address(settings: &Settings) -> Result<String, ConnectError> {
    let conn = settings.routing.connections.get("local");
    Ok(if std::env::var_os("RECODE_LOCAL_CHAT_URL").is_some() {
        local_chat_base_url()?
    } else if let Some(url) = conn
        .and_then(|c| c.base_url.as_ref())
        .map(|u| u.trim())
        .filter(|u| !u.is_empty())
    {
        url.to_owned()
    } else {
        local_chat_base_url()?
    })
}

fn local_spec(settings: &Settings, lookups: &Lookups<'_>) -> Result<ConnectionSpec, ConnectError> {
    let conn = settings.routing.connections.get("local");
    let key = (lookups.credential)("LOCAL_API_KEY");
    let mut spec = spec_of(Choice::Local, ConnectionKind::OpenaiChat, settings, lookups)?;
    if let Some(k) = key.as_deref() {
        spec = spec.with_key("LOCAL_API_KEY", Some(k));
    }
    apply_connection_headers(spec, conn, lookups)
}

fn openrouter_spec(
    settings: &Settings,
    lookups: &Lookups<'_>,
) -> Result<ConnectionSpec, ConnectError> {
    let conn = settings.routing.connections.get("openrouter");
    let key = (lookups.credential)("OPENROUTER_API_KEY");
    if key.is_none() {
        return Err(ConnectError::NoCredentials(format!(
            "set OPENROUTER_API_KEY {}",
            lookups.or_connect("OpenRouter")
        )));
    }
    let kind = ConnectionKind::OpenaiChat;
    let spec = spec_of(Choice::Openrouter, kind, settings, lookups)?
        .with_key("OPENROUTER_API_KEY", key.as_deref());
    apply_connection_headers(spec, conn, lookups)
}

fn deepseek_spec(
    settings: &Settings,
    lookups: &Lookups<'_>,
) -> Result<ConnectionSpec, ConnectError> {
    let conn = settings.routing.connections.get("deepseek");
    let key = (lookups.credential)("DEEPSEEK_API_KEY");
    let kind = ConnectionKind::OpenaiChat;
    let spec = spec_of(Choice::Deepseek, kind, settings, lookups)?
        .with_key("DEEPSEEK_API_KEY", key.as_deref());
    let (spec, conn_key) = with_connection_key(spec, conn, lookups);
    if key.is_none() && !conn_key {
        return Err(ConnectError::NoCredentials(format!(
            "set DEEPSEEK_API_KEY {}",
            lookups.or_connect("DeepSeek")
        )));
    }
    apply_connection_headers(spec, conn, lookups)
}

fn chatgpt_endpoints(settings: &Settings) -> Result<ChatGptEndpoints, ConnectError> {
    match settings
        .routing
        .connections
        .get(crate::chatgpt::CONNECTION)
        .and_then(|connection| connection.base_url.as_deref())
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        Some(url) => ChatGptEndpoints::openai()
            .with_api_base_url(url)
            .map_err(|error| {
                ConnectError::Settings(format!(
                    "cannot use the ChatGPT plan address in your settings: {error}"
                ))
            }),
        None => Ok(ChatGptEndpoints::openai()),
    }
}

/// The plan's stored sign-in, when there is one.
pub(crate) fn chatgpt_auth(
    settings: &Settings,
    lookups: &Lookups<'_>,
    http: &HttpOptions,
) -> Result<ChatGptAuth, ConnectError> {
    let dirs = lookups.dirs.ok_or_else(|| {
        ConnectError::Settings("cannot find the directory that holds the ChatGPT sign-in".into())
    })?;
    let endpoints = chatgpt_endpoints(settings)?;
    let auth = ChatGptAuth::new(endpoints, dirs.chatgpt_auth_file(), http).map_err(|error| {
        ConnectError::NotSignedIn(format!("cannot open the ChatGPT sign-in: {error}"))
    })?;
    if let Err(error) = auth.account() {
        let how = if lookups.dashboard {
            "Open the dashboard (`recode dashboard`), go to Models and choose Continue with ChatGPT"
        } else {
            "Run `recode setup` and choose ChatGPT plan (Continue with ChatGPT)"
        };
        return Err(ConnectError::NotSignedIn(format!(
            "{error}. {how}. `--provider chatgpt` never uses an API key"
        )));
    }
    Ok(auth)
}

/// The `chatgpt` connection: the plan's stored sign-in, and nothing else. An API key that is set
/// is never used here, and there is no fallback to the `openai` connection.
///
/// Only the person's own settings file can name another API address, for a gateway of their own.
fn chatgpt(
    settings: &Settings,
    lookups: &Lookups<'_>,
    http: &HttpOptions,
) -> Result<ChatGptProvider, ConnectError> {
    let auth = chatgpt_auth(settings, lookups, http)?;
    Ok(ChatGptProvider::new(auth, http)?.with_dashboard(lookups.dashboard))
}

/// The `claude-agent` connection: runs the person's local `claude` CLI (`claude auth login`)
/// without ever reading or using `ANTHROPIC_API_KEY`.
fn claude_agent(lookups: &Lookups<'_>) -> Result<ClaudeAgentProvider, ConnectError> {
    crate::claude_agent::resolve_executable(None).map_err(|_| {
        ConnectError::NotInstalled(format!(
            "Claude Code CLI (`claude`) was not found on PATH. Install Claude Code and run `claude auth login`, or set {}. `--provider claude-agent` never uses ANTHROPIC_API_KEY",
            crate::claude_agent::EXECUTABLE_ENV
        ))
    })?;
    let provider = ClaudeAgentProvider::new(ClaudeAgentConfig {
        executable: None,
        cwd: lookups.cwd.clone(),
        ..ClaudeAgentConfig::default()
    });
    Ok(provider.with_models(crate::claude_agent::saved_models(lookups.dirs)))
}

/// The `gemini-agent` connection: runs the person's local `gemini` CLI without ever reading or
/// using `GEMINI_API_KEY` or `GOOGLE_API_KEY`.
fn gemini_agent(lookups: &Lookups<'_>) -> Result<GeminiAgentProvider, ConnectError> {
    crate::gemini_agent::resolve_executable(None).map_err(|_| {
        ConnectError::NotInstalled(format!(
            "Gemini CLI (`gemini`) was not found on PATH. Install with `npm install -g @google/gemini-cli` and run `gemini` to sign in with Google, or set {}. `--provider gemini-agent` never uses GEMINI_API_KEY",
            crate::gemini_agent::EXECUTABLE_ENV
        ))
    })?;
    Ok(GeminiAgentProvider::new(GeminiAgentConfig {
        executable: None,
        cwd: lookups.cwd.clone(),
        work_dir: lookups.dirs.map(Dirs::work_dir),
        ..GeminiAgentConfig::default()
    }))
}

/// The local chat address from `RECODE_LOCAL_CHAT_URL`, or the default one. Refused unless it
/// is a loopback HTTP(S) address with no credentials, query or fragment.
pub fn local_chat_base_url() -> Result<String, ConnectError> {
    let raw = match std::env::var("RECODE_LOCAL_CHAT_URL") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => crate::routing::LOCAL_BASE_URL.to_owned(),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(ConnectError::Settings(
                "RECODE_LOCAL_CHAT_URL must be UTF-8".into(),
            ));
        }
    };
    let invalid = || ConnectError::Settings("invalid RECODE_LOCAL_CHAT_URL".into());
    let url = url::Url::parse(&raw).map_err(|_| invalid())?;
    let local = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if !local
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "/" | "/v1" | "/v1/")
    {
        return Err(ConnectError::Settings(
            "RECODE_LOCAL_CHAT_URL must be a loopback HTTP(S) URL with no credentials, query, or fragment and an optional /v1 path".into(),
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The parts of a connection's settings every adapter takes: its extra headers and its declared
/// price.
fn apply_connection_headers(
    mut spec: ConnectionSpec,
    connection: Option<&Connection>,
    lookups: &Lookups<'_>,
) -> Result<ConnectionSpec, ConnectError> {
    spec.price = connection
        .and_then(|connection| connection.price)
        .map(|price| price.price());
    if let Some(connection) = connection
        && !connection.headers.is_empty()
    {
        let expanded = (lookups.expand_headers)(&connection.headers).map_err(|error| {
            ConnectError::Settings(format!("invalid header in connection settings: {error}"))
        })?;
        for (name, value) in expanded {
            spec = spec.with_header(name, value);
        }
    }
    Ok(spec)
}

fn parse_thinking_budget() -> Result<Option<u32>, ConnectError> {
    let raw = non_empty_env("RECODE_THINKING_BUDGET")
        .or_else(|| non_empty_env("ANTHROPIC_THINKING_BUDGET"));
    let Some(raw) = raw else {
        return Ok(None);
    };
    raw.parse().map(Some).map_err(|error| {
        ConnectError::Settings(format!("invalid thinking token budget `{raw}`: {error}"))
    })
}

fn resolve_anthropic_thinking(settings: &Settings) -> Result<Option<ThinkingConfig>, ConnectError> {
    let mode_env =
        non_empty_env("RECODE_ANTHROPIC_THINKING").or_else(|| non_empty_env("RECODE_THINKING"));
    let budget_env = parse_thinking_budget()?;
    if let Some(raw_mode) = mode_env {
        let normalized = raw_mode.to_ascii_lowercase();
        return match normalized.as_str() {
            "adaptive" => Ok(Some(ThinkingConfig::Adaptive)),
            "budget_tokens" | "budget" | "enabled" => {
                let budget = budget_env
                    .or_else(|| {
                        settings
                            .anthropic
                            .thinking
                            .as_ref()
                            .and_then(|t| t.budget_tokens)
                    })
                    .ok_or_else(|| {
                        ConnectError::Settings(
                            "budget_tokens thinking mode requires a budget".into(),
                        )
                    })?;
                Ok(Some(ThinkingConfig::BudgetTokens(budget)))
            }
            "off" | "disabled" | "none" | "false" | "0" => Ok(Some(ThinkingConfig::Disabled)),
            _ => Err(ConnectError::Settings(format!(
                "invalid Anthropic thinking mode `{raw_mode}`"
            ))),
        };
    }
    if let Some(budget) = budget_env {
        return Ok(Some(ThinkingConfig::BudgetTokens(budget)));
    }
    let Some(cfg) = &settings.anthropic.thinking else {
        return Ok(None);
    };
    match cfg.mode {
        Some(AnthropicThinkingMode::Adaptive) => Ok(Some(ThinkingConfig::Adaptive)),
        Some(AnthropicThinkingMode::BudgetTokens) => {
            let budget = cfg.budget_tokens.ok_or_else(|| {
                ConnectError::Settings(
                    "anthropic.thinking.budget_tokens must be set for budget_tokens mode".into(),
                )
            })?;
            Ok(Some(ThinkingConfig::BudgetTokens(budget)))
        }
        Some(AnthropicThinkingMode::Off) => Ok(Some(ThinkingConfig::Disabled)),
        None => Ok(cfg.budget_tokens.map(ThinkingConfig::BudgetTokens)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::config::Connection;

    fn no_headers(headers: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
        Ok(headers.clone())
    }

    fn lookups<'a>(credential: &'a dyn Fn(&str) -> Option<String>) -> Lookups<'a> {
        Lookups {
            credential,
            expand_headers: &no_headers,
            dirs: None,
            cwd: None,
            dashboard: false,
        }
    }

    #[test]
    fn every_choice_reads_back_from_its_own_name() {
        for choice in Choice::ALL {
            assert_eq!(Choice::parse(choice.as_str()), Some(choice));
        }
        assert_eq!(Choice::parse(" Google "), Some(Choice::Gemini));
        assert_eq!(Choice::parse("claude-plan"), Some(Choice::ClaudeAgent));
        assert_eq!(Choice::parse("gemini-plan"), Some(Choice::GeminiAgent));
        assert_eq!(Choice::parse("bedrock"), None);
    }

    #[test]
    fn a_key_connection_with_no_key_says_which_variable_to_set() {
        let none = |_: &str| None;
        for (choice, variable) in [
            (Choice::Anthropic, "ANTHROPIC_API_KEY"),
            (Choice::Openai, "OPENAI_API_KEY"),
            (Choice::Gemini, "GEMINI_API_KEY"),
            (Choice::Deepseek, "DEEPSEEK_API_KEY"),
            (Choice::Openrouter, "OPENROUTER_API_KEY"),
        ] {
            let error = connect(choice, &Settings::default(), &lookups(&none))
                .err()
                .unwrap_or_else(|| panic!("{choice:?} needs a key"));
            assert_eq!(error.code(), "no_credentials", "{choice:?}");
            assert!(error.to_string().contains(variable), "{error}");
        }
    }

    // A small build of `recode` has no dashboard, and was sent there by each of these errors.
    #[test]
    fn an_error_names_the_dashboard_only_for_a_program_that_has_one() {
        let none = |_: &str| None;
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().display().to_string();
        let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap();
        for choice in [
            Choice::Anthropic,
            Choice::Openai,
            Choice::Gemini,
            Choice::Deepseek,
            Choice::Openrouter,
            Choice::Chatgpt,
        ] {
            let said = |dashboard: bool| {
                let lookups = Lookups {
                    dirs: Some(&dirs),
                    dashboard,
                    ..lookups(&none)
                };
                connect(choice, &Settings::default(), &lookups)
                    .err()
                    .unwrap_or_else(|| panic!("{choice:?} is not connected"))
                    .to_string()
            };
            let without = said(false);
            assert!(!without.contains("ashboard"), "{without}");
            assert!(without.contains("`recode setup`"), "{without}");
            // Google's key was never sent to the dashboard: `recode setup` works in every build.
            assert_eq!(said(true).contains("ashboard"), choice != Choice::Gemini);
        }
        let plan = connect(
            Choice::Chatgpt,
            &Settings::default(),
            &Lookups {
                dirs: Some(&dirs),
                ..lookups(&none)
            },
        );
        let plan = plan
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(plan.contains("Continue with ChatGPT"), "{plan}");
        assert!(plan.contains("never uses an API key"), "{plan}");
    }

    #[test]
    fn the_key_comes_from_the_lookup_and_the_price_from_the_connection() {
        let key = |name: &str| (name == "OPENROUTER_API_KEY").then(|| "test-key".to_owned());
        let mut settings = Settings::default();
        let connection: Connection = serde_json::from_value(serde_json::json!({
            "kind": "openai-chat",
            "base_url": "http://127.0.0.1:9/v1",
            "price": { "input": 1, "output": 2 }
        }))
        .unwrap_or_else(|error| panic!("{error}"));
        settings
            .routing
            .connections
            .insert("openrouter".into(), connection);

        let spec = openrouter_spec(&settings, &lookups(&key)).unwrap_or_else(|e| panic!("{e}"));

        assert_eq!(spec.base_url, "http://127.0.0.1:9/v1");
        assert!(
            spec.price.is_some(),
            "the declared price travels with the spec"
        );
        assert!(connect(Choice::Openrouter, &settings, &lookups(&key)).is_ok());

        let ds_key = |name: &str| (name == "DEEPSEEK_API_KEY").then(|| "sk-ds-test".to_owned());
        let provider = connect(Choice::Deepseek, &Settings::default(), &lookups(&ds_key))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(provider.connection(), "deepseek");
        let flash_caps = provider.caps("deepseek-flash");
        assert_eq!(flash_caps.context_window, Some(1_048_576));
        assert!(flash_caps.tools);
        assert!(flash_caps.price.is_some());
    }

    #[test]
    fn a_header_that_does_not_expand_is_a_settings_error() {
        let key = |_: &str| Some("test-key".to_owned());
        let refuse = |_: &BTreeMap<String, String>| Err("`${MISSING}` is not set".to_owned());
        let mut settings = Settings::default();
        let connection: Connection = serde_json::from_value(serde_json::json!({
            "kind": "openai-chat",
            "headers": { "x-team": "${MISSING}" }
        }))
        .unwrap_or_else(|error| panic!("{error}"));
        settings
            .routing
            .connections
            .insert("openrouter".into(), connection);
        let lookups = Lookups {
            expand_headers: &refuse,
            ..lookups(&key)
        };

        let error = connect(Choice::Openrouter, &settings, &lookups)
            .err()
            .unwrap_or_else(|| panic!("the header must be refused"));

        assert_eq!(error.code(), "invalid_settings");
        assert!(
            error
                .to_string()
                .starts_with("invalid header in connection settings")
        );
    }

    #[test]
    fn chatgpt_without_folders_says_so_instead_of_guessing() {
        let none = |_: &str| None;
        let error = connect(Choice::Chatgpt, &Settings::default(), &lookups(&none))
            .err()
            .unwrap_or_else(|| panic!("no folders, no sign-in"));
        assert_eq!(error.code(), "invalid_settings");
    }
}
