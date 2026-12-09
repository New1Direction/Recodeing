//! Routing: which connection and model each gain position and each channel uses.
//!
//! A [`Router`] is built once from settings and the environment. Everything it will ever decide
//! is decided then, and [`Router::describe`] prints it with a reason for each row. There is no
//! fallback at request time: a route either resolves or returns an error that says what to set.
//!
//! # Connections
//!
//! These exist without any settings. A `routing.connections` entry with the same name replaces
//! one; an entry with a new name adds one.
//!
//! | Name | Wire format | Base URL | Key variable |
//! | --- | --- | --- | --- |
//! | `anthropic` | Anthropic Messages | `https://api.anthropic.com` (or `ANTHROPIC_BASE_URL`) | `ANTHROPIC_API_KEY`, then `ANTHROPIC_AUTH_TOKEN` |
//! | `openai` | OpenAI Responses | `https://api.openai.com/v1` | `OPENAI_API_KEY` |
//! | `google` | Gemini | `https://generativelanguage.googleapis.com` | `GEMINI_API_KEY`, then `GOOGLE_API_KEY` |
//! | `openrouter` | OpenAI Chat | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` |
//! | `local` | OpenAI Chat | `http://localhost:11434/v1` | none |
//!
//! # Precedence
//!
//! 1. An explicit setting always wins: `gain.modes.<gain>` for a gain, `routing.channels.<name>`
//!    for a channel.
//! 2. Otherwise a gain uses the built-in table of the **default connection**: the first of
//!    `anthropic`, `openai`, `google`, `openrouter`, `local` that has credentials (`local` needs
//!    none, so it always does). `openrouter` and `local` have no built-in table, because their
//!    model ids are not ours to guess; when one of them is the default, a gain with no explicit
//!    setting is an error that names the variables to set.
//! 3. A channel with no explicit setting uses the built-in table of the *main route's*
//!    connection. If that connection has no table, the channel uses the main route's own model.
//!    `sleeve` is the exception: it resolves only to a real image model, otherwise it is an error.
//!
//! A built-in table applies to a built-in name for as long as the connection keeps its built-in
//! wire format, even when settings change its base URL (a gateway in front of the same API).
//!
//! # Limits
//!
//! - The environment is read once, when the router is built. A key exported later is not seen.
//! - Building the router reads the script file of every `mock` connection with blocking I/O.
//!   Build it at start-up, not on an async worker in the middle of a turn.
//! - The built-in tables are judgment calls made on 2026-11-10; the reasoning is next to each row
//!   in this file. They are not benchmarks.
//! - A route to a connection is checked for credentials when it is resolved, not for whether the
//!   model exists. A wrong model id is reported by the provider on the first request.
//! - The ChatGPT plan connection (`chatgpt`) is not a built-in here, because the router has no
//!   sign-in file to read. Register a [`crate::ChatGptProvider`] with [`Router::with_provider`].
//!   A `chatgpt` entry in settings is an ordinary connection and never gets the plan's token.

use crate::anthropic::{self, AnthropicOptions, AnthropicProvider, ThinkingConfig};
use crate::caps::{self, ModelKind};
use crate::conn::{ConnectionSpec, name_list};
use crate::gemini::GeminiProvider;
use crate::http::HttpOptions;
use crate::mock::MockProvider;
use crate::openai_chat::OpenAiChatProvider;
use crate::openai_responses::OpenAiResponsesProvider;
use recode_core::config::{Connection, ConnectionKind, Route, Settings};
use recode_core::{Channel, Effort, Gain, LlmError, ModelRef, Provider};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Default base URL of the built-in `openai` connection.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// Default base URL of the built-in `google` connection.
pub const GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// Default base URL of the built-in `openrouter` connection.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// Default base URL of the built-in `local` connection (Ollama's OpenAI-compatible endpoint).
pub const LOCAL_BASE_URL: &str = "http://localhost:11434/v1";

/// The order in which built-in connections are tried when picking the default.
pub const DEFAULT_ORDER: [&str; 5] = ["anthropic", "openai", "google", "openrouter", "local"];

/// Set to `1`, `true`, `on` or `yes` to let Anthropic answer a declined request with its
/// recommended fallback model. See [`AnthropicOptions::refusal_fallback`].
pub const REFUSAL_FALLBACK_ENV: &str = "RECODE_ANTHROPIC_REFUSAL_FALLBACK";

struct Row {
    model: &'static str,
    effort: Effort,
}

const fn row(model: &'static str, effort: Effort) -> Row {
    Row { model, effort }
}

/// The models a built-in connection uses when settings name none.
struct Table {
    clean: Row,
    warm: Row,
    hot: Row,
    overdrive: Row,
    bounce: Row,
    ear: Row,
    needle: Row,
    scope: Row,
    aside: Row,
    /// An image-generation model, where the provider has one.
    sleeve: Option<&'static str>,
}

impl Table {
    fn gain(&self, gain: Gain) -> &Row {
        match gain {
            Gain::Clean => &self.clean,
            Gain::Warm => &self.warm,
            Gain::Hot => &self.hot,
            Gain::Overdrive => &self.overdrive,
        }
    }
}

static ANTHROPIC_TABLE: Table = Table {
    // The four gain rows are fixed by the product brief.
    clean: row("claude-haiku-5-5", Effort::Medium),
    warm: row("claude-opus-5-5", Effort::High),
    hot: row("claude-opus-5-5", Effort::Xhigh),
    overdrive: row("claude-fable-5-2", Effort::High),
    // A bounce summary is all the model keeps of the take, so it gets the middle model rather
    // than the cheapest one. (Re-reading the take on a second model misses the prompt cache;
    // that trade is accepted for a summary that is right.)
    bounce: row("claude-sonnet-5-5", Effort::Medium),
    // Second Ear is asked for a second opinion: the strongest model.
    ear: row("claude-fable-5-2", Effort::High),
    // Needle is many small searches: the fast, cheap model, thinking little.
    needle: row("claude-haiku-5-5", Effort::Low),
    // All four read images at full resolution. Misreading a dense screenshot or PDF costs more
    // than the tokens saved by the cheapest model.
    scope: row("claude-sonnet-5-5", Effort::Medium),
    // Titles and yes/no questions.
    aside: row("claude-haiku-5-5", Effort::Low),
    // Anthropic has no image-generation model.
    sleeve: None,
};

static OPENAI_TABLE: Table = Table {
    // Cheapest tool-capable model on the Responses API: $0.10 in, $0.50 out.
    clean: row("gpt-6-luna", Effort::Medium),
    // The newest Sol: the general-purpose model at $2/$10. High, to match the Anthropic row.
    warm: row("gpt-6.1-sol", Effort::High),
    // The flagship. It is priced five times above Sol, so hot starts at high effort.
    hot: row("gpt-6-astra", Effort::High),
    // The flagship with everything it has.
    overdrive: row("gpt-6-astra", Effort::Max),
    // Half the price of Sol with the same window; a summary does not need more.
    bounce: row("gpt-6.1-terra", Effort::Medium),
    ear: row("gpt-6-astra", Effort::High),
    needle: row("gpt-6-luna", Effort::Low),
    // Takes image input; mid-priced.
    scope: row("gpt-6.1-terra", Effort::Medium),
    aside: row("gpt-6-luna", Effort::Low),
    // First of the current image models in the provider's list.
    sleeve: Some("gpt-image-2.6-sunburst"),
};

static GOOGLE_TABLE: Table = Table {
    // Cheapest tool-capable model: $0.30 in, $2.50 out.
    clean: row("gemini-3.5-flash-lite", Effort::Medium),
    // Gemini 4 Neon at medium/high/xhigh gives the flagship coding & reasoning ladder.
    warm: row("gemini-4-neon", Effort::Medium),
    hot: row("gemini-4-neon", Effort::High),
    overdrive: row("gemini-4-neon", Effort::Xhigh),
    // Google's own pick for a fast general agent.
    bounce: row("gemini-3.8-flash", Effort::Medium),
    ear: row("gemini-4-neon", Effort::High),
    needle: row("gemini-3.5-flash-lite", Effort::Low),
    scope: row("gemini-3.8-flash", Effort::Medium),
    aside: row("gemini-3.5-flash-lite", Effort::Low),
    // Google's default recommendation for image generation.
    sleeve: Some("gemini-nano-banana-2.1"),
};

struct Builtin {
    name: &'static str,
    kind: ConnectionKind,
    base_url: &'static str,
    /// A variable that overrides `base_url` when settings do not.
    base_url_env: Option<&'static str>,
    key_envs: &'static [&'static str],
    table: Option<&'static Table>,
}

static BUILTINS: [Builtin; 5] = [
    Builtin {
        name: "anthropic",
        kind: ConnectionKind::Anthropic,
        base_url: anthropic::DEFAULT_BASE_URL,
        base_url_env: Some("ANTHROPIC_BASE_URL"),
        key_envs: &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"],
        table: Some(&ANTHROPIC_TABLE),
    },
    Builtin {
        name: "openai",
        kind: ConnectionKind::OpenaiResponses,
        base_url: OPENAI_BASE_URL,
        base_url_env: None,
        key_envs: &["OPENAI_API_KEY"],
        table: Some(&OPENAI_TABLE),
    },
    Builtin {
        name: "google",
        kind: ConnectionKind::Gemini,
        base_url: GOOGLE_BASE_URL,
        base_url_env: None,
        key_envs: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        table: Some(&GOOGLE_TABLE),
    },
    Builtin {
        name: "openrouter",
        kind: ConnectionKind::OpenaiChat,
        base_url: OPENROUTER_BASE_URL,
        base_url_env: None,
        key_envs: &["OPENROUTER_API_KEY"],
        table: None,
    },
    Builtin {
        name: "local",
        kind: ConnectionKind::OpenaiChat,
        base_url: LOCAL_BASE_URL,
        base_url_env: None,
        key_envs: &[],
        table: None,
    },
];

fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|builtin| builtin.name == name)
}

fn kind_name(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::Anthropic => "anthropic",
        ConnectionKind::OpenaiResponses => "openai-responses",
        ConnectionKind::OpenaiChat => "openai-chat",
        ConnectionKind::Gemini => "gemini",
        ConnectionKind::Mock => "mock",
    }
}

fn default_base_url(kind: ConnectionKind) -> Option<&'static str> {
    match kind {
        ConnectionKind::Anthropic => Some(anthropic::DEFAULT_BASE_URL),
        ConnectionKind::OpenaiResponses => Some(OPENAI_BASE_URL),
        ConnectionKind::Gemini => Some(GOOGLE_BASE_URL),
        ConnectionKind::OpenaiChat | ConnectionKind::Mock => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Builtin,
    BuiltinChanged,
    Settings,
    Injected,
}

impl Source {
    fn describe(self) -> &'static str {
        match self {
            Source::Builtin => "built in",
            Source::BuiltinChanged => "built in, changed in settings",
            Source::Settings => "settings",
            Source::Injected => "added by the program",
        }
    }
}

struct Entry {
    spec: ConnectionSpec,
    /// The wire format as shown by `describe`.
    kind_label: String,
    source: Source,
    table: Option<&'static Table>,
    /// Why the connection cannot be used at all, when its definition is broken.
    problem: Option<String>,
    mock: Option<MockProvider>,
}

/// A route that resolved: the provider to call and what to ask of it.
#[derive(Clone)]
pub struct Resolved {
    /// The provider for `model.connection`.
    pub provider: Arc<dyn Provider>,
    /// The connection and the model id to put in the request.
    pub model: ModelRef,
    /// The effort to request. `None` leaves it to the provider's default.
    pub effort: Option<Effort>,
    /// An output limit from settings, when one was set.
    pub max_output_tokens: Option<u32>,
    /// Why this route was chosen, in plain words.
    pub reason: String,
}

impl fmt::Debug for Resolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resolved")
            .field("model", &self.model.to_string())
            .field("effort", &self.effort)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("reason", &self.reason)
            .finish()
    }
}

/// One connection, as `describe` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConnectionRow {
    /// The connection name.
    pub name: String,
    /// The wire format: `anthropic`, `openai-responses`, `openai-chat`, `gemini`, `mock`.
    pub kind: String,
    /// Where requests go.
    pub base_url: String,
    /// Which variable holds the key and whether it is set. Never the key.
    pub credentials: String,
    /// `built in`, `built in, changed in settings`, `settings`, or `added by the program`.
    pub source: String,
    /// Whether a request could be sent through it now.
    pub usable: bool,
    /// Why not, when `usable` is false.
    pub problem: Option<String>,
}

/// One gain or channel, as `describe` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RouteRow {
    /// The gain or channel name.
    pub name: String,
    /// `connection/model`, when the route resolves.
    pub model: Option<String>,
    /// The effort that will be requested. `None` means the provider's default.
    pub effort: Option<Effort>,
    /// Whether the route resolves.
    pub ok: bool,
    /// Why this route was chosen, or why it does not resolve.
    pub reason: String,
}

/// Everything the router decided, for a `doctor` command to print.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RouteReport {
    /// The connection whose built-in table fills in gains that settings leave out.
    pub default_connection: Option<String>,
    /// Why that connection was picked.
    pub default_reason: String,
    /// Every connection, in alphabetical order.
    pub connections: Vec<ConnectionRow>,
    /// The four gain positions, lowest first.
    pub gains: Vec<RouteRow>,
    /// Channels as they resolve for a take at the default gain.
    pub channels: Vec<RouteRow>,
    /// Settings that were ignored, and switches that are on.
    pub notes: Vec<String>,
}

impl fmt::Display for RouteReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "default connection: {} ({})",
            self.default_connection.as_deref().unwrap_or("none"),
            self.default_reason
        )?;
        writeln!(f, "connections:")?;
        for row in &self.connections {
            write!(
                f,
                "  {:<11} {:<17} {}  [{}; {}]",
                row.name, row.kind, row.base_url, row.credentials, row.source
            )?;
            if let Some(problem) = &row.problem {
                write!(f, "  UNUSABLE: {problem}")?;
            }
            writeln!(f)?;
        }
        for (title, rows) in [("gains", &self.gains), ("channels", &self.channels)] {
            writeln!(f, "{title}:")?;
            for row in rows {
                match &row.model {
                    Some(model) => writeln!(
                        f,
                        "  {:<10} {} @ {}  ({})",
                        row.name,
                        model,
                        row.effort.map(Effort::as_str).unwrap_or("default"),
                        row.reason
                    )?,
                    None => writeln!(f, "  {:<10} NOT ROUTED: {}", row.name, row.reason)?,
                }
            }
        }
        for note in &self.notes {
            writeln!(f, "note: {note}")?;
        }
        Ok(())
    }
}

/// Decides which model answers what. See the module documentation.
pub struct Router {
    entries: BTreeMap<String, Entry>,
    http: HttpOptions,
    anthropic_options: AnthropicOptions,
    default_connection: Option<String>,
    default_reason: String,
    default_gain: Gain,
    gain_routes: BTreeMap<Gain, Route>,
    channel_routes: BTreeMap<&'static str, Route>,
    notes: Vec<String>,
    providers: Mutex<BTreeMap<String, Arc<dyn Provider>>>,
}

impl fmt::Debug for Router {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Router")
            .field("connections", &self.entries.keys().collect::<Vec<_>>())
            .field("default_connection", &self.default_connection)
            .finish_non_exhaustive()
    }
}

/// Replace `${NAME}` with the variable's value. Returns the names that were not set.
fn expand(value: &str, env: &dyn Fn(&str) -> Option<String>) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut unset = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let name_end = after.find('}');
        let name = name_end.map(|end| &after[..end]);
        match name {
            Some(name)
                if !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
            {
                match env(name).filter(|value| !value.is_empty()) {
                    Some(found) => out.push_str(&found),
                    None => unset.push(name.to_string()),
                }
                rest = &after[name.len() + 1..];
            }
            _ => {
                // Not a reference. Keep the text as it is.
                out.push_str("${");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    (out, unset)
}

impl Router {
    /// Build the router. `env` reads environment variables; empty values count as unset.
    ///
    /// Does blocking file I/O only when settings define a `mock` connection with a script.
    pub fn new(settings: &Settings, env: &dyn Fn(&str) -> Option<String>) -> Router {
        let read = |name: &str| env(name).filter(|value| !value.trim().is_empty());
        let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
        let mut notes: Vec<String> = Vec::new();

        for builtin in &BUILTINS {
            let configured = settings.routing.connections.get(builtin.name);
            let entry = match configured {
                None => {
                    let base_url = builtin
                        .base_url_env
                        .and_then(&read)
                        .unwrap_or_else(|| builtin.base_url.to_string());
                    let mut spec = ConnectionSpec::new(builtin.name, builtin.kind, base_url);
                    for key_env in builtin.key_envs {
                        spec = spec.with_key(*key_env, read(key_env).as_deref());
                    }
                    Entry {
                        spec,
                        kind_label: kind_name(builtin.kind).to_string(),
                        source: Source::Builtin,
                        table: builtin.table,
                        problem: None,
                        mock: None,
                    }
                }
                Some(connection) => {
                    Self::configured(builtin.name, connection, Some(builtin), &read)
                }
            };
            entries.insert(builtin.name.to_string(), entry);
        }
        for (name, connection) in &settings.routing.connections {
            if builtin(name).is_none() {
                entries.insert(
                    name.clone(),
                    Self::configured(name, connection, None, &read),
                );
            }
        }

        let refusal_fallback = read(REFUSAL_FALLBACK_ENV).is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            )
        });
        if refusal_fallback {
            notes.push(format!(
                "{REFUSAL_FALLBACK_ENV} is on: Anthropic may answer a declined request with another model, and says so when it does"
            ));
        }

        let mut gain_routes = BTreeMap::new();
        for (name, route) in &settings.gain.modes {
            match Gain::ALL.into_iter().find(|gain| gain.as_str() == name) {
                Some(gain) => {
                    gain_routes.insert(gain, route.clone());
                }
                None => notes.push(format!(
                    "gain.modes.{name} is ignored: the gains are clean, warm, hot and overdrive"
                )),
            }
        }
        let mut channel_routes = BTreeMap::new();
        for (name, route) in &settings.routing.channels {
            match Channel::ALL
                .into_iter()
                .find(|channel| channel.as_str() == name)
            {
                Some(Channel::Main) => notes.push(
                    "routing.channels.main is ignored: the main channel follows the take's gain"
                        .to_string(),
                ),
                Some(channel) => {
                    channel_routes.insert(channel.as_str(), route.clone());
                }
                None => notes.push(format!(
                    "routing.channels.{name} is ignored: the channels are bounce, ear, needle, scope, sleeve and aside"
                )),
            }
        }

        let default_connection = DEFAULT_ORDER
            .iter()
            .find(|name| {
                entries
                    .get(**name)
                    .is_some_and(|entry| entry.problem.is_none() && entry.spec.ready().is_ok())
            })
            .map(|name| name.to_string());
        let default_entry = default_connection
            .as_ref()
            .and_then(|name| entries.get(name));
        let default_reason = match default_entry {
            None => "no built-in connection is usable".to_string(),
            Some(entry) => {
                let tabled = if entry.table.is_some() {
                    "its built-in models fill in any gain that settings leave out"
                } else {
                    "it has no built-in models, so every gain needs gain.modes in settings"
                };
                format!(
                    "first of {} with credentials: {}; {tabled}",
                    DEFAULT_ORDER.join(", "),
                    entry.spec.credential_status()
                )
            }
        };

        let thinking = settings.anthropic.thinking.as_ref().and_then(|cfg| {
            use recode_core::config::AnthropicThinkingMode;
            match cfg.mode {
                Some(AnthropicThinkingMode::Adaptive) => Some(ThinkingConfig::Adaptive),
                Some(AnthropicThinkingMode::BudgetTokens) => Some(ThinkingConfig::BudgetTokens(
                    cfg.budget_tokens.unwrap_or(1024),
                )),
                Some(AnthropicThinkingMode::Off) => Some(ThinkingConfig::Disabled),
                None => cfg.budget_tokens.map(ThinkingConfig::BudgetTokens),
            }
        });
        Router {
            entries,
            http: HttpOptions::from_settings(settings),
            anthropic_options: AnthropicOptions {
                refusal_fallback,
                api_version: settings.anthropic.api_version.clone(),
                thinking,
            },
            default_connection,
            default_reason,
            default_gain: settings.gain.default,
            gain_routes,
            channel_routes,
            notes,
            providers: Mutex::new(BTreeMap::new()),
        }
    }

    /// Build the router from the process environment.
    pub fn from_process_env(settings: &Settings) -> Router {
        Router::new(settings, &|name| std::env::var(name).ok())
    }

    /// Replace the HTTP timeouts and retry policy used by providers built from now on.
    pub fn with_http_options(mut self, http: HttpOptions) -> Router {
        self.http = http;
        self
    }

    /// Register a ready-made provider under its own connection name, replacing any connection of
    /// that name. This is how tests hand the router a [`MockProvider`] built in code.
    pub fn with_provider(mut self, provider: Arc<dyn Provider>) -> Router {
        let name = provider.connection().to_string();
        self.entries.insert(
            name.clone(),
            Entry {
                spec: ConnectionSpec::new(name.clone(), ConnectionKind::Mock, ""),
                kind_label: provider.family().to_string(),
                source: Source::Injected,
                table: None,
                problem: None,
                mock: None,
            },
        );
        self.providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(name, provider);
        self
    }

    fn configured(
        name: &str,
        connection: &Connection,
        builtin: Option<&'static Builtin>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Entry {
        // A built-in keeps its defaults and its model table only while it keeps its wire format.
        let same_kind = builtin.filter(|builtin| builtin.kind == connection.kind);
        let mut problem = None;
        let base_url = connection
            .base_url
            .clone()
            .filter(|url| !url.trim().is_empty())
            .or_else(|| {
                same_kind
                    .and_then(|builtin| builtin.base_url_env)
                    .and_then(read)
            })
            .or_else(|| same_kind.map(|builtin| builtin.base_url.to_string()))
            .or_else(|| default_base_url(connection.kind).map(str::to_string));
        let base_url = match (base_url, connection.kind) {
            (Some(url), _) => url,
            (None, ConnectionKind::Mock) => String::new(),
            (None, _) => {
                problem = Some(format!(
                    "an {} connection needs `base_url`",
                    kind_name(connection.kind)
                ));
                String::new()
            }
        };
        let mut spec = ConnectionSpec::new(name, connection.kind, base_url);
        match (&connection.key_env, same_kind) {
            (Some(key_env), _) => spec = spec.with_key(key_env.clone(), read(key_env).as_deref()),
            (None, Some(builtin)) => {
                for key_env in builtin.key_envs {
                    spec = spec.with_key(*key_env, read(key_env).as_deref());
                }
            }
            (None, None) => {}
        }
        for (header, value) in &connection.headers {
            let (expanded, unset) = expand(value, read);
            for variable in unset {
                if !spec.unset.contains(&variable) {
                    spec.unset.push(variable);
                }
            }
            spec = spec.with_header(header.clone(), expanded);
        }
        spec.script = connection.script.clone();
        spec.price = connection.price.map(|price| price.price());

        let mut mock = None;
        if connection.kind == ConnectionKind::Mock {
            match &connection.script {
                Some(script) => match MockProvider::from_file(name, Path::new(script)) {
                    Ok(provider) => mock = Some(provider),
                    Err(error) => problem = Some(error.to_string()),
                },
                None => problem = Some("a mock connection needs `script`".to_string()),
            }
        }
        Entry {
            spec,
            kind_label: kind_name(connection.kind).to_string(),
            source: if builtin.is_some() {
                Source::BuiltinChanged
            } else {
                Source::Settings
            },
            table: same_kind.and_then(|builtin| builtin.table),
            problem,
            mock,
        }
    }

    /// The names of every connection, in alphabetical order.
    pub fn connection_names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// The resolved definition of one connection.
    pub fn connection(&self, name: &str) -> Option<&ConnectionSpec> {
        self.entries.get(name).map(|entry| &entry.spec)
    }

    /// The scripted provider behind a `mock` connection defined in settings, for reading back the
    /// requests it recorded.
    pub fn mock(&self, name: &str) -> Option<MockProvider> {
        self.entries.get(name).and_then(|entry| entry.mock.clone())
    }

    /// The connection whose built-in table fills in gains that settings leave out.
    pub fn default_connection(&self) -> Option<&str> {
        self.default_connection.as_deref()
    }

    /// The provider for a connection. Built on first use and then shared.
    pub fn provider(&self, name: &str) -> Result<Arc<dyn Provider>, LlmError> {
        let entry = self.entries.get(name).ok_or_else(|| {
            LlmError::Routing(format!(
                "there is no connection named `{name}`; the connections are {}",
                self.connection_names().join(", ")
            ))
        })?;
        if let Some(problem) = &entry.problem {
            return Err(LlmError::Routing(format!(
                "connection `{name}` cannot be used: {problem}"
            )));
        }
        entry.spec.ready()?;
        let mut providers = self
            .providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(provider) = providers.get(name) {
            return Ok(provider.clone());
        }
        let spec = entry.spec.clone();
        let provider: Arc<dyn Provider> = match (spec.kind, &entry.mock) {
            (ConnectionKind::Mock, Some(mock)) => Arc::new(mock.clone()),
            (ConnectionKind::Mock, None) => {
                return Err(LlmError::Routing(format!(
                    "connection `{name}` is a mock with no script"
                )));
            }
            (ConnectionKind::Anthropic, _) => Arc::new(
                AnthropicProvider::new(spec, &self.http)?
                    .with_options(self.anthropic_options.clone()),
            ),
            (ConnectionKind::OpenaiResponses, _) => {
                Arc::new(OpenAiResponsesProvider::new(spec, &self.http)?)
            }
            (ConnectionKind::OpenaiChat, _) => Arc::new(OpenAiChatProvider::new(spec, &self.http)?),
            (ConnectionKind::Gemini, _) => Arc::new(GeminiProvider::new(spec, &self.http)?),
        };
        providers.insert(name.to_string(), provider.clone());
        Ok(provider)
    }

    fn resolved(
        &self,
        model: ModelRef,
        effort: Option<Effort>,
        max_output_tokens: Option<u32>,
        reason: String,
    ) -> Result<Resolved, LlmError> {
        Ok(Resolved {
            provider: self.provider(&model.connection)?,
            model,
            effort,
            max_output_tokens,
            reason,
        })
    }

    fn explicit_route(&self, route: &Route, reason: String) -> Result<Resolved, LlmError> {
        self.resolved(
            route.model.clone(),
            route.effort,
            route.max_output_tokens,
            reason,
        )
    }

    /// The variables that would make a built-in table available, for error messages.
    fn key_hint(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for name in DEFAULT_ORDER {
            if let Some(entry) = self.entries.get(name)
                && entry.table.is_some()
            {
                names.extend(entry.spec.key_envs.iter().cloned());
            }
        }
        name_list(&names)
    }

    /// The model for a gain position: `gain.modes.<gain>` if set, else the default connection's
    /// built-in row.
    pub fn for_gain(&self, gain: Gain) -> Result<Resolved, LlmError> {
        if let Some(route) = self.gain_routes.get(&gain) {
            return self.explicit_route(route, format!("gain.modes.{gain} in settings"));
        }
        let unset = |why: String| {
            LlmError::Routing(format!(
                "no model is set for gain `{gain}`: {why}. Set {} to use the built-in models, or name a model under gain.modes.{gain} in settings (for example `local/<model>`)",
                self.key_hint()
            ))
        };
        let default = self
            .default_connection
            .as_ref()
            .and_then(|name| self.entries.get(name).map(|entry| (name, entry)));
        let Some((name, entry)) = default else {
            return Err(unset("no built-in connection is usable".to_string()));
        };
        let Some(table) = entry.table else {
            return Err(unset(format!(
                "the first connection with credentials is `{name}` ({}), which has no built-in models",
                entry.spec.credential_status()
            )));
        };
        let row = table.gain(gain);
        self.resolved(
            ModelRef::new(name.clone(), row.model),
            Some(row.effort),
            None,
            format!(
                "built-in `{gain}` row for `{name}`, the first connection with credentials ({})",
                entry.spec.credential_status()
            ),
        )
    }

    /// The model for a channel in a take whose main route is `main`: `routing.channels.<name>`
    /// if set, else the built-in row of the main route's connection, else (for a connection with
    /// no built-in table) the main route's own model. `Channel::Main` is `main` itself. `sleeve`
    /// resolves only to an image model.
    pub fn for_channel(&self, channel: Channel, main: &Resolved) -> Result<Resolved, LlmError> {
        if channel == Channel::Main {
            return Ok(main.clone());
        }
        if let Some(route) = self.channel_routes.get(channel.as_str()) {
            return self.explicit_route(route, format!("routing.channels.{channel} in settings"));
        }
        let connection = &main.model.connection;
        let table = self.entries.get(connection).and_then(|entry| entry.table);
        if channel == Channel::Sleeve {
            return match table.and_then(|table| table.sleeve) {
                Some(model) => self.resolved(
                    ModelRef::new(connection.clone(), model),
                    None,
                    None,
                    format!("built-in image model for `{connection}`"),
                ),
                None => Err(LlmError::Routing(format!(
                    "connection `{connection}` has no image-generation model, so the sleeve channel is not routed. Name one under routing.channels.sleeve in settings (for example `google/gemini-nano-banana-2.1`)"
                ))),
            };
        }
        match table {
            Some(table) => {
                let row = match channel {
                    Channel::Bounce => &table.bounce,
                    Channel::Ear => &table.ear,
                    Channel::Needle => &table.needle,
                    Channel::Scope => &table.scope,
                    Channel::Aside => &table.aside,
                    // Both returned above.
                    Channel::Main | Channel::Sleeve => return Ok(main.clone()),
                };
                self.resolved(
                    ModelRef::new(connection.clone(), row.model),
                    Some(row.effort),
                    None,
                    format!("built-in `{channel}` row for `{connection}`, the take's connection"),
                )
            }
            None => Ok(Resolved {
                reason: format!(
                    "`{connection}` has no built-in models, so `{channel}` uses the take's own model"
                ),
                ..main.clone()
            }),
        }
    }

    /// A model named directly, for example by a player definition.
    pub fn for_model(
        &self,
        model: &ModelRef,
        effort: Option<Effort>,
    ) -> Result<Resolved, LlmError> {
        self.resolved(model.clone(), effort, None, "named directly".to_string())
    }

    /// Whether a route's model is known to be an image-generation model rather than a chat model.
    pub fn is_image_model(model: &ModelRef) -> bool {
        caps::lookup(&model.model).is_some_and(|info| info.kind == ModelKind::Image)
    }

    /// Everything the router decided, with the reason for each row.
    pub fn describe(&self) -> RouteReport {
        let connections = self
            .entries
            .iter()
            .map(|(name, entry)| {
                let problem = entry
                    .problem
                    .clone()
                    .or_else(|| entry.spec.ready().err().map(|error| error.to_string()));
                ConnectionRow {
                    name: name.clone(),
                    kind: entry.kind_label.clone(),
                    base_url: entry.spec.base_url.clone(),
                    credentials: entry.spec.credential_status(),
                    source: entry.source.describe().to_string(),
                    usable: problem.is_none(),
                    problem,
                }
            })
            .collect();
        let row = |name: &str, result: Result<Resolved, LlmError>| match result {
            Ok(resolved) => RouteRow {
                name: name.to_string(),
                model: Some(resolved.model.to_string()),
                effort: resolved.effort,
                ok: true,
                reason: resolved.reason,
            },
            Err(error) => RouteRow {
                name: name.to_string(),
                model: None,
                effort: None,
                ok: false,
                reason: error.to_string(),
            },
        };
        let gains = Gain::ALL
            .into_iter()
            .map(|gain| row(gain.as_str(), self.for_gain(gain)))
            .collect();
        let main = self.for_gain(self.default_gain);
        let channels = Channel::ALL
            .into_iter()
            .map(|channel| {
                let result = match &main {
                    Ok(main) => self.for_channel(channel, main),
                    Err(error) => Err(error.clone()),
                };
                row(channel.as_str(), result)
            })
            .collect();
        RouteReport {
            default_connection: self.default_connection.clone(),
            default_reason: self.default_reason.clone(),
            connections,
            gains,
            channels,
            notes: self.notes.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockScript, MockStep};
    use recode_core::Coded;
    use serde_json::json;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn settings(value: serde_json::Value) -> Settings {
        Settings::from_value(value).unwrap()
    }

    fn router(value: serde_json::Value, pairs: &[(&str, &str)]) -> Router {
        Router::new(&settings(value), &env(pairs))
    }

    fn route(resolved: &Resolved) -> (String, Option<Effort>) {
        (resolved.model.to_string(), resolved.effort)
    }

    #[test]
    fn anthropic_built_in_gain_table() {
        let router = router(json!({}), &[("ANTHROPIC_API_KEY", "sk-ant-api03-x")]);
        assert_eq!(router.default_connection(), Some("anthropic"));
        let expected = [
            (Gain::Clean, "anthropic/claude-haiku-5-5", Effort::Medium),
            (Gain::Warm, "anthropic/claude-opus-5-5", Effort::High),
            (Gain::Hot, "anthropic/claude-opus-5-5", Effort::Xhigh),
            (Gain::Overdrive, "anthropic/claude-fable-5-2", Effort::High),
        ];
        for (gain, model, effort) in expected {
            let resolved = router.for_gain(gain).unwrap();
            assert_eq!(route(&resolved), (model.to_string(), Some(effort)));
            assert_eq!(resolved.provider.family(), "anthropic");
            assert_eq!(resolved.provider.connection(), "anthropic");
            assert_eq!(resolved.max_output_tokens, None);
            assert!(
                resolved.reason.contains("ANTHROPIC_API_KEY is set"),
                "{}",
                resolved.reason
            );
        }
    }

    #[test]
    fn default_connection_follows_the_fixed_order() {
        // Every key set: anthropic comes first.
        let all = [
            ("OPENROUTER_API_KEY", "or"),
            ("GOOGLE_API_KEY", "g"),
            ("OPENAI_API_KEY", "o"),
            ("ANTHROPIC_API_KEY", "a"),
        ];
        assert_eq!(
            router(json!({}), &all).default_connection(),
            Some("anthropic")
        );
        assert_eq!(
            router(json!({}), &all[..3]).default_connection(),
            Some("openai")
        );
        assert_eq!(
            router(json!({}), &all[..2]).default_connection(),
            Some("google")
        );
        assert_eq!(
            router(json!({}), &all[..1]).default_connection(),
            Some("openrouter")
        );
        assert_eq!(router(json!({}), &[]).default_connection(), Some("local"));
        // An empty value is not a key.
        assert_eq!(
            router(
                json!({}),
                &[("ANTHROPIC_API_KEY", "  "), ("OPENAI_API_KEY", "o")]
            )
            .default_connection(),
            Some("openai")
        );
    }

    #[test]
    fn openai_and_google_built_in_tables() {
        let openai = router(json!({}), &[("OPENAI_API_KEY", "o")]);
        assert_eq!(
            route(&openai.for_gain(Gain::Clean).unwrap()),
            ("openai/gpt-6-luna".into(), Some(Effort::Medium))
        );
        assert_eq!(
            route(&openai.for_gain(Gain::Hot).unwrap()),
            ("openai/gpt-6-astra".into(), Some(Effort::High))
        );
        assert_eq!(
            route(&openai.for_gain(Gain::Overdrive).unwrap()),
            ("openai/gpt-6-astra".into(), Some(Effort::Max))
        );
        assert_eq!(
            openai.for_gain(Gain::Warm).unwrap().provider.family(),
            "openai-responses"
        );

        // GEMINI_API_KEY is looked at before GOOGLE_API_KEY.
        let google = router(
            json!({}),
            &[("GOOGLE_API_KEY", "second"), ("GEMINI_API_KEY", "first")],
        );
        assert_eq!(
            google.connection("google").unwrap().key_source.as_deref(),
            Some("GEMINI_API_KEY")
        );
        assert_eq!(
            route(&google.for_gain(Gain::Clean).unwrap()),
            ("google/gemini-3.5-flash-lite".into(), Some(Effort::Medium))
        );
        assert_eq!(
            route(&google.for_gain(Gain::Overdrive).unwrap()),
            ("google/gemini-4-neon".into(), Some(Effort::Xhigh))
        );
        assert_eq!(
            google.for_gain(Gain::Hot).unwrap().provider.family(),
            "gemini"
        );
    }

    #[test]
    fn every_built_in_table_row_names_a_known_model_that_fits_its_job() {
        for (name, table) in [
            ("anthropic", &ANTHROPIC_TABLE),
            ("openai", &OPENAI_TABLE),
            ("google", &GOOGLE_TABLE),
        ] {
            let rows = [
                &table.clean,
                &table.warm,
                &table.hot,
                &table.overdrive,
                &table.bounce,
                &table.ear,
                &table.needle,
                &table.scope,
                &table.aside,
            ];
            for row in rows {
                let info = caps::lookup(row.model)
                    .unwrap_or_else(|| panic!("{name}: {} is not in the caps table", row.model));
                assert_eq!(info.kind, ModelKind::Chat, "{}", row.model);
                assert!(info.tools, "{}", row.model);
                assert!(
                    info.efforts.contains(&row.effort),
                    "{name}: {} does not accept {}",
                    row.model,
                    row.effort
                );
            }
            assert!(caps::lookup(table.scope.model).unwrap().vision);
            if let Some(sleeve) = table.sleeve {
                assert_eq!(caps::lookup(sleeve).unwrap().kind, ModelKind::Image);
            }
        }
    }

    #[test]
    fn explicit_gain_setting_wins_over_the_table() {
        let router = router(
            json!({"gain": {"modes": {
                "hot": {"model": "openai/gpt-6-sol", "effort": "low", "max_output_tokens": 4096},
                "loud": {"model": "openai/gpt-6-sol"}
            }}}),
            &[("ANTHROPIC_API_KEY", "a"), ("OPENAI_API_KEY", "o")],
        );
        let hot = router.for_gain(Gain::Hot).unwrap();
        assert_eq!(route(&hot), ("openai/gpt-6-sol".into(), Some(Effort::Low)));
        assert_eq!(hot.max_output_tokens, Some(4096));
        assert_eq!(hot.reason, "gain.modes.hot in settings");
        assert_eq!(hot.provider.connection(), "openai");
        // Gains that settings leave out still come from the default connection's table.
        assert_eq!(
            route(&router.for_gain(Gain::Warm).unwrap()).0,
            "anthropic/claude-opus-5-5"
        );
        assert!(
            router
                .describe()
                .notes
                .iter()
                .any(|note| note.contains("gain.modes.loud"))
        );
    }

    #[test]
    fn explicit_gain_setting_without_credentials_is_no_credentials() {
        let router = router(
            json!({"gain": {"modes": {"warm": {"model": "openai/gpt-6-sol"}}}}),
            &[("ANTHROPIC_API_KEY", "a")],
        );
        let error = router.for_gain(Gain::Warm).unwrap_err();
        assert_eq!(
            error,
            LlmError::NoCredentials {
                connection: "openai".into(),
                hint: "set OPENAI_API_KEY".into()
            }
        );
        // No fallback to the connection that does have a key.
        assert_eq!(error.code(), "no_credentials");
    }

    #[test]
    fn no_usable_connection_names_the_variables_to_set() {
        let router = router(json!({}), &[]);
        let error = router.for_gain(Gain::Warm).unwrap_err();
        let text = error.to_string();
        assert!(matches!(error, LlmError::Routing(_)), "{error:?}");
        for needed in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "gain.modes.warm",
            "`local`",
        ] {
            assert!(text.contains(needed), "missing {needed} in: {text}");
        }
        assert_eq!(
            text,
            "routing is not configured: no model is set for gain `warm`: the first connection with credentials is `local` (no key needed), which has no built-in models. Set ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN, OPENAI_API_KEY, GEMINI_API_KEY or GOOGLE_API_KEY to use the built-in models, or name a model under gain.modes.warm in settings (for example `local/<model>`)"
        );

        // OpenRouter has a key but no built-in table: same kind of error, different reason.
        let router = super::tests::router(json!({}), &[("OPENROUTER_API_KEY", "or")]);
        let text = router.for_gain(Gain::Clean).unwrap_err().to_string();
        assert!(
            text.contains("`openrouter` (OPENROUTER_API_KEY is set)"),
            "{text}"
        );
    }

    #[test]
    fn local_works_once_settings_name_a_model() {
        let router = router(
            json!({"gain": {"modes": {"warm": {"model": "local/qwen3-coder:30b", "effort": "medium"}}}}),
            &[],
        );
        let warm = router.for_gain(Gain::Warm).unwrap();
        assert_eq!(
            route(&warm),
            ("local/qwen3-coder:30b".into(), Some(Effort::Medium))
        );
        assert_eq!(warm.provider.family(), "openai-chat");
        assert_eq!(
            router.connection("local").unwrap().base_url,
            "http://localhost:11434/v1"
        );
        // Channels on a connection with no built-in table use the take's own model.
        for channel in [
            Channel::Bounce,
            Channel::Ear,
            Channel::Needle,
            Channel::Scope,
            Channel::Aside,
        ] {
            let resolved = router.for_channel(channel, &warm).unwrap();
            assert_eq!(route(&resolved), route(&warm), "{channel}");
            assert!(
                resolved.reason.contains("no built-in models"),
                "{}",
                resolved.reason
            );
        }
        let sleeve = router.for_channel(Channel::Sleeve, &warm).unwrap_err();
        assert!(
            sleeve.to_string().contains("routing.channels.sleeve"),
            "{sleeve}"
        );
    }

    #[test]
    fn channel_defaults_come_from_the_main_routes_connection() {
        let router = router(
            json!({}),
            &[("ANTHROPIC_API_KEY", "a"), ("GEMINI_API_KEY", "g")],
        );
        let main = router.for_gain(Gain::Warm).unwrap();
        let expected = [
            (
                Channel::Bounce,
                "anthropic/claude-sonnet-5-5",
                Effort::Medium,
            ),
            (Channel::Ear, "anthropic/claude-fable-5-2", Effort::High),
            (Channel::Needle, "anthropic/claude-haiku-5-5", Effort::Low),
            (
                Channel::Scope,
                "anthropic/claude-sonnet-5-5",
                Effort::Medium,
            ),
            (Channel::Aside, "anthropic/claude-haiku-5-5", Effort::Low),
        ];
        for (channel, model, effort) in expected {
            let resolved = router.for_channel(channel, &main).unwrap();
            assert_eq!(
                route(&resolved),
                (model.to_string(), Some(effort)),
                "{channel}"
            );
        }
        // Main is the take's own route.
        assert_eq!(
            route(&router.for_channel(Channel::Main, &main).unwrap()),
            route(&main)
        );
        // Anthropic has no image model, and nothing is borrowed from google.
        let error = router.for_channel(Channel::Sleeve, &main).unwrap_err();
        assert!(matches!(error, LlmError::Routing(_)));
        assert!(
            error.to_string().contains("no image-generation model"),
            "{error}"
        );

        // A take whose main route is on google gets google's channel models.
        let google_main = router
            .for_model(
                &ModelRef::new("google", "gemini-4-argon"),
                Some(Effort::High),
            )
            .unwrap();
        assert_eq!(
            route(&router.for_channel(Channel::Needle, &google_main).unwrap()),
            ("google/gemini-3.5-flash-lite".into(), Some(Effort::Low))
        );
        let sleeve = router.for_channel(Channel::Sleeve, &google_main).unwrap();
        assert_eq!(sleeve.model.to_string(), "google/gemini-nano-banana-2.1");
        assert!(Router::is_image_model(&sleeve.model));
        assert!(!Router::is_image_model(&google_main.model));
    }

    #[test]
    fn explicit_channel_setting_wins() {
        let router = router(
            json!({"routing": {"channels": {
                "needle": {"model": "google/gemini-3.8-flash", "effort": "low"},
                "sleeve": {"model": "google/gemini-nano-banana-2.1"},
                "main": {"model": "google/gemini-4-argon"},
                "trumpet": {"model": "google/gemini-4-argon"}
            }}}),
            &[("ANTHROPIC_API_KEY", "a"), ("GOOGLE_API_KEY", "g")],
        );
        let main = router.for_gain(Gain::Warm).unwrap();
        let needle = router.for_channel(Channel::Needle, &main).unwrap();
        assert_eq!(
            route(&needle),
            ("google/gemini-3.8-flash".into(), Some(Effort::Low))
        );
        assert_eq!(needle.reason, "routing.channels.needle in settings");
        assert_eq!(
            router
                .for_channel(Channel::Sleeve, &main)
                .unwrap()
                .model
                .to_string(),
            "google/gemini-nano-banana-2.1"
        );
        // `main` cannot be rerouted here, and unknown names are reported, not obeyed.
        assert_eq!(
            route(&router.for_channel(Channel::Main, &main).unwrap()),
            route(&main)
        );
        let notes = router.describe().notes;
        assert!(
            notes
                .iter()
                .any(|note| note.contains("routing.channels.main"))
        );
        assert!(
            notes
                .iter()
                .any(|note| note.contains("routing.channels.trumpet"))
        );
    }

    #[test]
    fn for_model_names_a_connection_directly() {
        let router = router(json!({}), &[("OPENROUTER_API_KEY", "or")]);
        let resolved = router
            .for_model(
                &ModelRef::new("openrouter", "anthropic/claude-opus-5.5"),
                Some(Effort::High),
            )
            .unwrap();
        assert_eq!(
            route(&resolved),
            (
                "openrouter/anthropic/claude-opus-5.5".into(),
                Some(Effort::High)
            )
        );
        assert_eq!(resolved.provider.family(), "openai-chat");
        let unknown = router
            .for_model(&ModelRef::new("nowhere", "m"), None)
            .unwrap_err();
        assert_eq!(
            unknown.to_string(),
            "routing is not configured: there is no connection named `nowhere`; the connections are anthropic, google, local, openai, openrouter"
        );
        let no_key = router
            .for_model(&ModelRef::new("google", "gemini-4-argon"), None)
            .unwrap_err();
        assert_eq!(
            no_key.to_string(),
            "no credentials for connection `google`: set GEMINI_API_KEY or GOOGLE_API_KEY"
        );
    }

    #[test]
    fn settings_override_and_add_connections() {
        let router = router(
            json!({"routing": {"connections": {
                "anthropic": {"kind": "anthropic", "base_url": "https://gateway.example/anthropic/", "key_env": "GATEWAY_KEY"},
                "local": {"kind": "openai-chat", "base_url": "http://127.0.0.1:9931/v1"},
                "groq": {"kind": "openai-chat", "base_url": "https://api.groq.example/v1", "key_env": "GROQ_KEY",
                         "headers": {"x-team": "${TEAM}-${MISSING}", "x-plain": "v$1 ${not a var}"}},
                "nokey": {"kind": "openai-chat"},
                "openai": {"kind": "openai-chat", "base_url": "https://proxy.example/v1"}
            }}}),
            &[
                ("GATEWAY_KEY", "gw"),
                ("ANTHROPIC_API_KEY", "ignored"),
                ("GROQ_KEY", "gq"),
                ("TEAM", "blue"),
                ("OPENAI_API_KEY", "o"),
            ],
        );
        let anthropic = router.connection("anthropic").unwrap();
        assert_eq!(anthropic.base_url, "https://gateway.example/anthropic");
        assert_eq!(anthropic.key_source.as_deref(), Some("GATEWAY_KEY"));
        assert_eq!(anthropic.key_envs, vec!["GATEWAY_KEY"]);
        // Same wire format, so the built-in table still applies.
        assert_eq!(router.default_connection(), Some("anthropic"));
        assert_eq!(
            router.for_gain(Gain::Clean).unwrap().model.to_string(),
            "anthropic/claude-haiku-5-5"
        );
        assert_eq!(
            router.connection("local").unwrap().base_url,
            "http://127.0.0.1:9931/v1"
        );

        // A header that needs an unset variable blocks the connection instead of sending half
        // a value.
        let groq = router.connection("groq").unwrap();
        assert_eq!(groq.unset, vec!["MISSING"]);
        let error = router
            .for_model(&ModelRef::new("groq", "llama"), None)
            .unwrap_err();
        assert!(matches!(error, LlmError::NoCredentials { .. }), "{error:?}");
        assert!(error.to_string().contains("MISSING"), "{error}");
        let header = |name: &str| {
            groq.headers
                .iter()
                .find(|(header, _)| header == name)
                .map(|(_, value)| value.expose().to_string())
        };
        assert_eq!(header("x-plain").as_deref(), Some("v$1 ${not a var}"));
        assert_eq!(header("x-team").as_deref(), Some("blue-"));

        // An openai-chat connection with nowhere to go is reported, not guessed.
        let error = router
            .for_model(&ModelRef::new("nokey", "m"), None)
            .unwrap_err();
        assert!(error.to_string().contains("needs `base_url`"), "{error}");

        // `openai` changed wire format, so it lost the built-in table and defaults.
        let openai = router.connection("openai").unwrap();
        assert_eq!(openai.kind, ConnectionKind::OpenaiChat);
        assert!(openai.key_envs.is_empty());
        assert_eq!(
            router
                .for_model(&ModelRef::new("openai", "x"), None)
                .unwrap()
                .provider
                .family(),
            "openai-chat"
        );
    }

    #[test]
    fn anthropic_base_url_and_auth_token_come_from_the_environment() {
        let router = router(
            json!({}),
            &[
                ("ANTHROPIC_BASE_URL", "http://127.0.0.1:4010/"),
                ("ANTHROPIC_AUTH_TOKEN", "tok"),
            ],
        );
        let spec = router.connection("anthropic").unwrap();
        assert_eq!(spec.base_url, "http://127.0.0.1:4010");
        assert_eq!(spec.key_source.as_deref(), Some("ANTHROPIC_AUTH_TOKEN"));
        assert_eq!(router.default_connection(), Some("anthropic"));
    }

    #[test]
    fn providers_are_built_once_and_shared() {
        let router = router(json!({}), &[("ANTHROPIC_API_KEY", "a")]);
        let first = router.provider("anthropic").unwrap();
        let second = router.for_gain(Gain::Hot).unwrap().provider;
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn mock_connection_from_settings_and_from_code() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("script.json");
        std::fs::write(
            &script,
            r#"{"format": "recode-mock@v1", "steps": [{"text": "scripted reply"}]}"#,
        )
        .unwrap();
        let router = router(
            json!({
                "gain": {"modes": {"warm": {"model": "fake/any-model"}, "hot": {"model": "injected/m"}}},
                "routing": {"connections": {
                    "fake": {"kind": "mock", "script": script.to_str().unwrap()},
                    "broken": {"kind": "mock", "script": "/nonexistent/script.json"},
                    "empty": {"kind": "mock"}
                }}
            }),
            &[],
        );
        let warm = router.for_gain(Gain::Warm).unwrap();
        assert_eq!(warm.provider.family(), "mock");
        let request = recode_core::ModelRequest::simple(
            warm.model.model.clone(),
            Channel::Main,
            "s",
            vec![recode_core::Message::user("hi")],
        );
        let stream = warm
            .provider
            .stream(request, recode_core::CancellationToken::new())
            .await
            .unwrap();
        let completion = crate::drain(stream).await.unwrap();
        assert_eq!(completion.message.text(), "scripted reply");
        // The handle from the router sees what the provider recorded.
        let handle = router.mock("fake").unwrap();
        assert_eq!(handle.request_count(), 1);
        assert_eq!(handle.requests()[0].model, "any-model");

        for (name, needle) in [("broken", "cannot read"), ("empty", "needs `script`")] {
            let error = router.provider(name).err().unwrap();
            assert!(error.to_string().contains(needle), "{error}");
        }

        // A mock built in code is registered under its own connection name.
        let injected = MockProvider::new("injected", MockScript::new().step(MockStep::text("x")));
        let router = router.with_provider(Arc::new(injected.clone()));
        let hot = router.for_gain(Gain::Hot).unwrap();
        assert_eq!(hot.provider.connection(), "injected");
        assert_eq!(hot.model.to_string(), "injected/m");
    }

    #[test]
    fn refusal_fallback_is_opt_in() {
        let off = router(json!({}), &[("ANTHROPIC_API_KEY", "a")]);
        assert!(!off.anthropic_options.refusal_fallback);
        assert!(off.describe().notes.is_empty());
        let on = router(
            json!({}),
            &[("ANTHROPIC_API_KEY", "a"), (REFUSAL_FALLBACK_ENV, "true")],
        );
        assert!(on.anthropic_options.refusal_fallback);
        assert!(on.describe().notes[0].contains(REFUSAL_FALLBACK_ENV));
    }

    #[test]
    fn describe_reports_every_row_with_its_reason() {
        let router = router(
            json!({
                "gain": {"default": "hot", "modes": {"clean": {"model": "openai/gpt-6-luna", "effort": "low"}}},
                "routing": {"channels": {"ear": {"model": "anthropic/claude-opus-5-5", "effort": "max"}}}
            }),
            &[("ANTHROPIC_API_KEY", "sk-ant-api03-secret-value")],
        );
        let report = router.describe();
        assert_eq!(report.default_connection.as_deref(), Some("anthropic"));
        assert_eq!(
            report.default_reason,
            "first of anthropic, openai, google, openrouter, local with credentials: ANTHROPIC_API_KEY is set; its built-in models fill in any gain that settings leave out"
        );

        let names: Vec<&str> = report
            .connections
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["anthropic", "google", "local", "openai", "openrouter"]
        );
        let anthropic = &report.connections[0];
        assert_eq!(anthropic.kind, "anthropic");
        assert_eq!(anthropic.base_url, "https://api.anthropic.com");
        assert_eq!(anthropic.credentials, "ANTHROPIC_API_KEY is set");
        assert_eq!(anthropic.source, "built in");
        assert!(anthropic.usable);
        let google = &report.connections[1];
        assert!(!google.usable);
        assert_eq!(
            google.credentials,
            "GEMINI_API_KEY or GOOGLE_API_KEY not set"
        );
        assert!(report.connections[2].usable, "local needs no key");

        let gains: Vec<(&str, Option<&str>, bool)> = report
            .gains
            .iter()
            .map(|row| (row.name.as_str(), row.model.as_deref(), row.ok))
            .collect();
        assert_eq!(
            gains,
            vec![
                // Explicit, but its connection has no key: reported, not replaced.
                ("clean", None, false),
                ("warm", Some("anthropic/claude-opus-5-5"), true),
                ("hot", Some("anthropic/claude-opus-5-5"), true),
                ("overdrive", Some("anthropic/claude-fable-5-2"), true),
            ]
        );
        assert_eq!(
            report.gains[0].reason,
            "no credentials for connection `openai`: set OPENAI_API_KEY"
        );
        assert_eq!(report.gains[2].effort, Some(Effort::Xhigh));

        let channels: Vec<(&str, Option<&str>)> = report
            .channels
            .iter()
            .map(|row| (row.name.as_str(), row.model.as_deref()))
            .collect();
        assert_eq!(
            channels,
            vec![
                ("main", Some("anthropic/claude-opus-5-5")),
                ("bounce", Some("anthropic/claude-sonnet-5-5")),
                ("ear", Some("anthropic/claude-opus-5-5")),
                ("needle", Some("anthropic/claude-haiku-5-5")),
                ("scope", Some("anthropic/claude-sonnet-5-5")),
                ("sleeve", None),
                ("aside", Some("anthropic/claude-haiku-5-5")),
            ]
        );
        // Main is the default gain (hot) here.
        assert_eq!(report.channels[0].effort, Some(Effort::Xhigh));
        assert_eq!(
            report.channels[2].reason,
            "routing.channels.ear in settings"
        );
        assert!(
            report.channels[5]
                .reason
                .contains("no image-generation model")
        );

        let text = report.to_string();
        assert!(text.contains("default connection: anthropic"), "{text}");
        let hot_line = format!("  {:<10} anthropic/claude-opus-5-5 @ xhigh", "hot");
        assert!(text.contains(&hot_line), "{text}");
        let clean_line = format!("  {:<10} NOT ROUTED: no credentials", "clean");
        assert!(text.contains(&clean_line), "{text}");
        let sleeve_line = format!("  {:<10} NOT ROUTED", "sleeve");
        assert!(text.contains(&sleeve_line), "{text}");
        // The key itself appears nowhere.
        assert!(!text.contains("secret-value"));
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("secret-value"));
        assert!(json.contains("\"default_connection\":\"anthropic\""));
        assert!(!format!("{router:?}").contains("secret-value"));
    }

    #[test]
    fn a_built_in_connection_can_carry_its_own_credential_header() {
        // The Anthropic API behind a gateway that wants its own token, with no Anthropic key.
        let gateway = json!({"routing": {"connections": {"anthropic": {
            "kind": "anthropic",
            "base_url": "https://gateway.example",
            "headers": {"Authorization": "Bearer ${GW_TOKEN}"}
        }}}});
        let router = router(gateway.clone(), &[("GW_TOKEN", "tok-from-the-gateway")]);
        let provider = router.provider("anthropic");
        assert!(provider.is_ok(), "{:?}", provider.err());
        assert_eq!(router.default_connection(), Some("anthropic"));
        assert_eq!(
            router.for_gain(Gain::Warm).unwrap().model.to_string(),
            "anthropic/claude-opus-5-5"
        );
        let report = router.describe();
        let row = report
            .connections
            .iter()
            .find(|row| row.name == "anthropic")
            .unwrap();
        assert!(row.usable, "{row:?}");
        assert_eq!(row.credentials, "`Authorization` header from settings");
        assert!(!report.to_string().contains("tok-from-the-gateway"));
        assert!(!format!("{router:?}").contains("tok-from-the-gateway"));

        // The header's own variable still has to be set, and the error names it.
        let router = super::tests::router(gateway, &[]);
        let error = router.provider("anthropic").err().unwrap();
        assert!(matches!(error, LlmError::NoCredentials { .. }), "{error:?}");
        assert!(error.to_string().contains("GW_TOKEN"), "{error}");
        assert_ne!(router.default_connection(), Some("anthropic"));
    }

    #[test]
    fn a_declared_price_covers_the_models_the_price_table_does_not_know() {
        let priced = router(
            json!({"routing": {"connections": {
                "local": {"kind": "openai-chat", "price": {"input": 500_000, "output": 2_000_000}},
                "box": {"kind": "openai-chat", "base_url": "http://10.0.0.2:8000/v1",
                    "price": {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0}}
            }}}),
            &[],
        );
        let local = priced.provider("local").unwrap();
        let price = local.caps("some-local-model:latest").price.unwrap();
        assert_eq!(
            (
                price.input,
                price.output,
                price.cache_read,
                price.cache_write
            ),
            (500_000, 2_000_000, 500_000, 500_000),
            "the cache rates are the input rate when left out"
        );
        // A model the table knows keeps its list price.
        assert_eq!(
            local.caps("claude-opus-5-5").price,
            crate::caps::caps("claude-opus-5-5").price
        );
        let free = priced
            .provider("box")
            .unwrap()
            .caps("qwen3:8b")
            .price
            .unwrap();
        assert_eq!((free.input, free.output, free.cache_read), (0, 0, 0));
        // Without a declared price the cost stays unknown.
        let plain = router(json!({}), &[]);
        assert_eq!(
            plain.provider("local").unwrap().caps("qwen3:8b").price,
            None
        );
        // A typo is an error, not a price that is quietly ignored.
        let typo = Settings::from_value(json!({"routing": {"connections": {
            "local": {"kind": "openai-chat", "price": {"input": 0, "ouput": 0}}}}}));
        assert!(typo.is_err());
    }

    #[test]
    fn expand_replaces_only_well_formed_references() {
        let env = env(&[("A", "1"), ("B_2", "two"), ("EMPTY", "")]);
        assert_eq!(expand("x${A}y${B_2}", &env), ("x1ytwo".to_string(), vec![]));
        assert_eq!(
            expand("${NOPE}-${EMPTY}", &env),
            (
                "-".to_string(),
                vec!["NOPE".to_string(), "EMPTY".to_string()]
            )
        );
        assert_eq!(expand("${}", &env), ("${}".to_string(), vec![]));
        assert_eq!(expand("${A", &env), ("${A".to_string(), vec![]));
        assert_eq!(expand("$A ${a-b}", &env), ("$A ${a-b}".to_string(), vec![]));
        assert_eq!(expand("plain", &env), ("plain".to_string(), vec![]));
    }
}
