//! Talking to a model: requests, stream events, usage, and the [`Provider`] trait.
//!
//! Adapters in `recode-llm` speak each provider's wire format directly over HTTP. Everything the
//! rest of the product sees is the provider-neutral shape defined here.

use crate::content::Message;
use crate::error::{Coded, CoreError};
use crate::gain::{Channel, Effort, Tempo};
use crate::ids::TakeId;
use crate::tool::ToolSpec;
use async_trait::async_trait;
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

/// `connection/model`, for example `anthropic/claude-opus-5-5`. The connection names an entry in
/// routing settings; the model is whatever id that provider expects (it may contain slashes).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModelRef {
    pub connection: String,
    pub model: String,
}

impl ModelRef {
    pub fn new(connection: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            connection: connection.into(),
            model: model.into(),
        }
    }

    pub fn parse(text: &str) -> Result<Self, CoreError> {
        match text.trim().split_once('/') {
            Some((connection, model)) if !connection.is_empty() && !model.is_empty() => {
                Ok(Self::new(connection, model))
            }
            _ => Err(CoreError::BadModelRef(text.to_string())),
        }
    }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.connection, self.model)
    }
}

impl TryFrom<String> for ModelRef {
    type Error = CoreError;
    fn try_from(text: String) -> Result<Self, CoreError> {
        ModelRef::parse(&text)
    }
}

impl From<ModelRef> for String {
    fn from(model: ModelRef) -> String {
        model.to_string()
    }
}

/// Breakdown of cache writes, already included in [`Usage::cache_write`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCreation {
    pub ephemeral_5m_input_tokens: u64,
    pub ephemeral_1h_input_tokens: u64,
}

impl CacheCreation {
    pub fn total(self) -> Option<u64> {
        self.ephemeral_5m_input_tokens
            .checked_add(self.ephemeral_1h_input_tokens)
    }

    /// Add the reported splits. Check against the aggregate before reporting a total.
    pub fn combine(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(x), Some(y)) => Some(Self {
                ephemeral_5m_input_tokens: x
                    .ephemeral_5m_input_tokens
                    .checked_add(y.ephemeral_5m_input_tokens)?,
                ephemeral_1h_input_tokens: x
                    .ephemeral_1h_input_tokens
                    .checked_add(y.ephemeral_1h_input_tokens)?,
            }),
            _ => a.or(b),
        }
    }

    pub fn matches(self, total: Option<u64>) -> bool {
        total.is_some() && self.total() == total
    }
}

/// Token counts and searches for one request. Counts the provider did not report are `None`,
/// never zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens billed at the normal rate (not read from or written to the cache).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
    /// Absent on providers or earlier records that do not distinguish cache lifetimes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<CacheCreation>,
    /// How many of `output` the model used for reasoning, where the provider says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<u64>,
    /// Searches the provider's own web search tool ran for this request. Each is billed on top
    /// of the tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_searches: Option<u64>,
}

impl Usage {
    /// Everything the model read for this request: fresh input plus cache reads and writes.
    /// `None` when the provider reported no input figure at all, or counts too large to add up.
    pub fn context_tokens(&self) -> Option<u64> {
        self.input?
            .checked_add(self.cache_read.unwrap_or(0))?
            .checked_add(self.cache_write.unwrap_or(0))
    }

    /// Add another request's usage. A field stays `None` only if both sides are `None`, and at the
    /// largest number if the sum does not fit: the counts are what a provider says.
    pub fn add(&mut self, other: &Usage) {
        fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
            }
        }
        self.input = sum(self.input, other.input);
        self.output = sum(self.output, other.output);
        self.cache_read = sum(self.cache_read, other.cache_read);
        self.cache_write = sum(self.cache_write, other.cache_write);
        self.cache_creation = CacheCreation::combine(self.cache_creation, other.cache_creation)
            .filter(|split| split.matches(self.cache_write));
        self.reasoning = sum(self.reasoning, other.reasoning);
        self.web_searches = sum(self.web_searches, other.web_searches);
    }
}

/// Why the model stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum StopReason {
    /// The model finished its reply.
    EndTurn,
    /// The model wants tools run.
    ToolUse,
    /// The output limit was hit. Any tool call in the message may be cut short and must not run.
    MaxTokens,
    /// A server-side tool loop paused. Send the conversation back unchanged to continue.
    PauseTurn,
    /// The provider declined. Nothing in the message may be acted on.
    Refusal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        explanation: Option<String>,
    },
    /// The request was cancelled from our side.
    Cancelled,
    /// A reason this build does not know.
    Other { name: String },
}

impl StopReason {
    /// The name in [`StopReason::Other`] of a reply in persistent mode that ended because its time was over.
    pub const OUT_OF_TIME: &str = "reasoning_deadline_exceeded";
}

/// Tools the provider runs on its own servers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum ServerTool {
    WebSearch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_uses: Option<u32>,
    },
    WebFetch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_uses: Option<u32>,
    },
    /// Tells the model the time. [`Effort::Persistent`] needs it.
    Clock {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_uses: Option<u32>,
    },
}

/// One piece of the top-level system prompt. Pieces are sent in order; put text that never
/// changes first so the provider's prompt cache keeps hitting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemPart {
    pub text: String,
    /// Mark the end of this piece as a cache breakpoint.
    #[serde(default)]
    pub cache: bool,
}

impl SystemPart {
    pub fn stable(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            cache: true,
        }
    }

    pub fn volatile(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            cache: false,
        }
    }
}

/// One request to a model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    /// The provider's own model id (the part of a [`ModelRef`] after the connection).
    pub model: String,
    pub system: Vec<SystemPart>,
    /// The whole conversation so far. Adapters must not rewrite earlier messages.
    pub messages: Vec<Message>,
    /// Tools in a stable order. Changing the list between requests breaks the prompt cache.
    pub tools: Vec<ToolSpec>,
    #[serde(default)]
    pub server_tools: Vec<ServerTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    pub max_output_tokens: u32,
    #[serde(default)]
    pub tempo: Tempo,
    /// Ask for readable reasoning summaries where the provider offers them.
    #[serde(default)]
    pub show_thinking: bool,
    /// What this request is for. Used for logging and routing, never sent to the provider.
    pub channel: Channel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<TakeId>,
    /// The system parts are the whole prompt. A connection that runs another agent's harness
    /// (Claude Code) sends them in place of that harness's own prompt instead of after it.
    /// Unplugged mode sets this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system_is_whole: bool,
}

impl ModelRequest {
    /// A request with no tools and default knobs.
    pub fn simple(
        model: impl Into<String>,
        channel: Channel,
        system: impl Into<String>,
        messages: Vec<Message>,
    ) -> Self {
        Self {
            model: model.into(),
            system: vec![SystemPart::stable(system)],
            messages,
            tools: Vec::new(),
            server_tools: Vec::new(),
            effort: None,
            max_output_tokens: 16_000,
            tempo: Tempo::Steady,
            show_thinking: false,
            channel,
            take: None,
            system_is_whole: false,
        }
    }
}

/// The finished reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Completion {
    /// The assistant message, with [`crate::content::Origin`] filled in.
    pub message: Message,
    pub stop: StopReason,
    pub usage: Usage,
    /// The model that actually answered, when it differs from the one requested (a provider-side
    /// fallback). `None` means the requested model answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_by: Option<String>,
}

/// What arrives while a reply streams. `index` identifies a block within the reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    /// The provider accepted the request. A second one says that the reply starts over: what came before it is not part
    /// of the reply.
    Start {
        model: String,
    },
    Text {
        index: u32,
        delta: String,
    },
    Thinking {
        index: u32,
        delta: String,
    },
    ToolCallStart {
        index: u32,
        id: String,
        name: String,
    },
    /// A fragment of the tool input, as raw JSON text. Fragments are not valid JSON on their own.
    ToolCallInput {
        index: u32,
        delta: String,
    },
    BlockEnd {
        index: u32,
    },
    /// Running totals for this request.
    Usage {
        usage: Usage,
    },
    /// The stream was malformed and was repaired. `label` is one of the `okto.diagnostics@v1`
    /// anomaly labels, for example `bare_json_without_data_prefix`.
    Repair {
        label: String,
    },
    /// Always the last event of a successful stream.
    Done {
        completion: Box<Completion>,
    },
}

/// A stream of events for one request. Ends after `Done`, or with an `Err`.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>;

/// What a model can do. Unknown limits are `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCaps {
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub vision: bool,
    pub tools: bool,
    /// Efforts the model accepts, lowest first. Empty means effort cannot be set.
    pub efforts: Vec<Effort>,
    /// Whether the provider offers a faster tier for this model.
    pub brisk: bool,
    /// Prices in micro-dollars per million tokens, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Price>,
    /// The connection does not pass a request's `max_output_tokens` on, so a reply is bounded
    /// only by the model's own `max_output_tokens`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignores_output_cap: bool,
    /// The connection does not pass on how often a request may use a server tool, so one reply can
    /// search any number of times.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignores_search_cap: bool,
    /// Canonical list-price table model ID when a connection accepts a plan alias (e.g. Claude
    /// Code `"opus"` -> `"claude-opus-5-5"`). Lets `--max-cost` price aliased runs at list price
    /// while keeping `price: None` on subscription connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_model: Option<String>,
}

impl ModelCaps {
    /// Model ID to look up in the list-price table when computing spend ceilings or request costs.
    pub fn price_lookup_model<'a>(&'a self, requested: &'a str) -> &'a str {
        self.price_model.as_deref().unwrap_or(requested)
    }
}

/// Prices in micro-dollars (millionths of a dollar) per million tokens. Integers only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Price {
    /// Cost of one request in micro-dollars. `None` if the usage lacks an input or output count,
    /// because an unknown cost must never be shown as zero.
    pub fn cost_micro_usd(&self, usage: &Usage) -> Option<u64> {
        self.cost_with_hourly_rate(usage, self.cache_write)
    }

    /// Apply the provider's one-hour rate to that part of the writes only. Round once per request.
    pub fn cost_with_hourly_rate(&self, usage: &Usage, hourly: u64) -> Option<u64> {
        let (short, long) = match usage.cache_creation {
            Some(split) if split.total()? == usage.cache_write? => (
                split.ephemeral_5m_input_tokens,
                split.ephemeral_1h_input_tokens,
            ),
            Some(_) => return None,
            None => (usage.cache_write.unwrap_or(0), 0),
        };
        let total = [
            (usage.input?, self.input),
            (usage.output?, self.output),
            (usage.cache_read.unwrap_or(0), self.cache_read),
            (short, self.cache_write),
            (long, hourly),
        ]
        .into_iter()
        .try_fold(0u128, |sum, (count, rate)| {
            sum.checked_add(u128::from(count) * u128::from(rate))
        })?;
        u64::try_from(total / 1_000_000).ok()
    }
}

/// A connection to one model provider.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Wire family: `anthropic`, `openai-responses`, `openai-chat`, `gemini`, `mock`.
    fn family(&self) -> &'static str;

    /// The connection name from routing settings.
    fn connection(&self) -> &str;

    /// What `model` can do, as far as this build knows.
    fn caps(&self, model: &str) -> ModelCaps;

    /// A folder outside the project that the model behind this connection was told it may use
    /// for throwaway files, made for this connection and removed with it. Its path is resolved:
    /// whoever goes there follows no link on the way. The agent lets `write_file` and `read_file`
    /// work inside it. None by default: most connections tell the model of no such folder.
    fn scratch_dir(&self) -> Option<&std::path::Path> {
        None
    }

    /// Send one request and stream the reply. The request is sent at most once: adapters retry only
    /// failures that provably happened before the provider started work (connection refused, 429,
    /// 5xx before any byte of the body). Cancelling ends the stream with [`LlmError::Cancelled`].
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError>;
}

/// Why a model request failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlmError {
    #[error("no credentials for connection `{connection}`: {hint}")]
    NoCredentials { connection: String, hint: String },
    #[error("the provider rejected the credentials for `{connection}` (HTTP {status})")]
    Auth { connection: String, status: u16 },
    #[error("rate limited by `{connection}`{}", retry_after_ms.map(|ms| format!("; retry after {ms} ms")).unwrap_or_default())]
    RateLimited {
        connection: String,
        retry_after_ms: Option<u64>,
    },
    #[error("`{connection}` is overloaded (HTTP {status})")]
    Overloaded { connection: String, status: u16 },
    #[error("the provider rejected the request (HTTP {status}): {message}")]
    InvalidRequest { status: u16, message: String },
    #[error("the conversation no longer fits the model's context window: {message}")]
    ContextOverflow { message: String },
    #[error("the provider returned HTTP {status}: {message}")]
    Server { status: u16, message: String },
    #[error("network error talking to `{connection}`: {message}")]
    Network { connection: String, message: String },
    #[error("no bytes from `{connection}` for {idle_ms} ms")]
    Timeout { connection: String, idle_ms: u64 },
    #[error("the reply stream broke: {message}")]
    Stream { message: String },
    /// The stream ended without a final event. The provider may or may not have done work; the
    /// outcome is unknown and the request must not be re-sent automatically.
    #[error("the reply stream ended early; the outcome of the request is unknown")]
    Incomplete,
    #[error("the request was cancelled")]
    Cancelled,
    #[error("model `{model}` is not available on connection `{connection}`")]
    UnknownModel { connection: String, model: String },
    #[error("routing is not configured: {0}")]
    Routing(String),
    /// The account's plan refused the request: its usage limit is reached, the plan may not be
    /// used this way, or plan usage is switched off. `code` is the provider's own code. Never
    /// retried, and never answered by another connection or another kind of credential.
    #[error("{message}")]
    Plan {
        connection: String,
        code: String,
        message: String,
    },
}

impl Coded for LlmError {
    fn code(&self) -> &'static str {
        match self {
            LlmError::NoCredentials { .. } => "no_credentials",
            LlmError::Auth { .. } => "auth_failed",
            LlmError::RateLimited { .. } => "rate_limited",
            LlmError::Overloaded { .. } => "overloaded",
            LlmError::InvalidRequest { .. } => "invalid_request",
            LlmError::ContextOverflow { .. } => "context_overflow",
            LlmError::Server { .. } => "provider_error",
            LlmError::Network { .. } => "network_error",
            LlmError::Timeout { .. } => "timeout",
            LlmError::Stream { .. } => "stream_error",
            LlmError::Incomplete => "outcome_unknown",
            LlmError::Cancelled => "cancelled",
            LlmError::UnknownModel { .. } => "unknown_model",
            LlmError::Routing(_) => "routing_error",
            LlmError::Plan { .. } => "plan_refused",
        }
    }

    /// Only failures that provably happened before the provider did any work.
    fn retryable(&self) -> bool {
        matches!(
            self,
            LlmError::RateLimited { .. } | LlmError::Overloaded { .. }
        )
    }
}

impl LlmError {
    /// Whether the request failed before the provider did any work it bills for: nothing was
    /// sent (no credentials, no route, no such model), or the provider refused the request with a
    /// rate limit, an overload, a credential or plan refusal, or a client error, before any reply
    /// began. A provider error reported after the reply began arrives as [`LlmError::Stream`].
    /// Server errors, network errors, timeouts, broken or unfinished streams and cancellations
    /// may come after the provider started work, so they are not. Neither is a context overflow:
    /// one is also reported after a local server has answered a request it cut short.
    pub fn provably_unbilled(&self) -> bool {
        match self {
            LlmError::NoCredentials { .. }
            | LlmError::Auth { .. }
            | LlmError::RateLimited { .. }
            | LlmError::Overloaded { .. }
            | LlmError::InvalidRequest { .. }
            | LlmError::UnknownModel { .. }
            | LlmError::Routing(_)
            | LlmError::Plan { .. } => true,
            LlmError::ContextOverflow { .. }
            | LlmError::Server { .. }
            | LlmError::Network { .. }
            | LlmError::Timeout { .. }
            | LlmError::Stream { .. }
            | LlmError::Incomplete
            | LlmError::Cancelled => false,
        }
    }

    /// What the failed request cost: zero exactly when the failure provably happened before the
    /// provider did any work ([`LlmError::provably_unbilled`]), otherwise unknown, because it may
    /// have been billed.
    pub fn failure_cost_micro_usd(&self) -> Option<u64> {
        self.provably_unbilled().then_some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_writes_are_counted_once_and_partial_breakdowns_are_unknown() {
        let old: Usage = serde_json::from_str(r#"{"cache_write":5}"#).unwrap();
        let single = Usage {
            input: Some(2),
            output: Some(1),
            cache_read: Some(4),
            cache_write: Some(5),
            cache_creation: Some(CacheCreation {
                ephemeral_5m_input_tokens: 2,
                ephemeral_1h_input_tokens: 3,
            }),
            ..Usage::default()
        };
        let mut total = Usage::default();
        total.add(&single);
        total.add(&single);
        assert_eq!(total.context_tokens(), Some(22));
        assert_eq!(total.cache_creation.unwrap().ephemeral_1h_input_tokens, 6);
        let price = Price {
            input: 8000000,
            output: 40000000,
            cache_read: 200000,
            cache_write: 10000000,
        };
        assert_eq!(price.cost_with_hourly_rate(&total, 16000000), Some(249));
        total.add(&old);
        assert_eq!((total.cache_write, total.cache_creation), (Some(15), None));
        assert_eq!(
            CacheCreation {
                ephemeral_5m_input_tokens: u64::MAX,
                ephemeral_1h_input_tokens: 1
            }
            .total(),
            None
        );
    }

    #[test]
    fn caps_saved_before_the_output_cap_flag_read_as_sending_the_cap() {
        let saved = r#"{"context_window":null,"max_output_tokens":8000,"vision":false,"tools":true,"efforts":[],"brisk":false}"#;
        let caps: ModelCaps = serde_json::from_str(saved).unwrap();
        assert!(!caps.ignores_output_cap && !caps.ignores_search_cap);
        assert!(!serde_json::to_string(&caps).unwrap().contains("ignores_"));
        let uncapped = ModelCaps {
            ignores_output_cap: true,
            ignores_search_cap: true,
            ..caps
        };
        let json = serde_json::to_string(&uncapped).unwrap();
        assert_eq!(serde_json::from_str::<ModelCaps>(&json).unwrap(), uncapped);
    }

    #[test]
    fn model_ref_parses_and_keeps_inner_slashes() {
        let model = ModelRef::parse("openrouter/anthropic/claude-opus-5-5").unwrap();
        assert_eq!(model.connection, "openrouter");
        assert_eq!(model.model, "anthropic/claude-opus-5-5");
        assert_eq!(model.to_string(), "openrouter/anthropic/claude-opus-5-5");
        assert!(ModelRef::parse("no-slash").is_err());
        assert!(ModelRef::parse("/x").is_err());
        let json = serde_json::to_string(&model).unwrap();
        assert_eq!(json, "\"openrouter/anthropic/claude-opus-5-5\"");
        assert_eq!(serde_json::from_str::<ModelRef>(&json).unwrap(), model);
    }

    #[test]
    fn only_failures_before_any_billed_work_cost_zero() {
        let unbilled = [
            LlmError::NoCredentials {
                connection: "c".into(),
                hint: String::new(),
            },
            LlmError::Auth {
                connection: "c".into(),
                status: 401,
            },
            LlmError::RateLimited {
                connection: "c".into(),
                retry_after_ms: None,
            },
            LlmError::Overloaded {
                connection: "c".into(),
                status: 529,
            },
            LlmError::InvalidRequest {
                status: 400,
                message: String::new(),
            },
            LlmError::UnknownModel {
                connection: "c".into(),
                model: "m".into(),
            },
            LlmError::Routing(String::new()),
        ];
        for error in &unbilled {
            assert_eq!(error.failure_cost_micro_usd(), Some(0), "{error:?}");
        }
        let ambiguous = [
            LlmError::ContextOverflow {
                message: String::new(),
            },
            LlmError::Server {
                status: 500,
                message: String::new(),
            },
            LlmError::Network {
                connection: "c".into(),
                message: String::new(),
            },
            LlmError::Timeout {
                connection: "c".into(),
                idle_ms: 1,
            },
            LlmError::Stream {
                message: String::new(),
            },
            LlmError::Incomplete,
            LlmError::Cancelled,
        ];
        for error in &ambiguous {
            assert_eq!(error.failure_cost_micro_usd(), None, "{error:?}");
        }
        // Retrying is a separate rule: a rejected request is not retried just because it was
        // not billed.
        assert!(
            !LlmError::InvalidRequest {
                status: 400,
                message: String::new()
            }
            .retryable()
        );
    }

    #[test]
    fn usage_keeps_unknown_apart_from_zero() {
        let mut total = Usage::default();
        assert_eq!(total.context_tokens(), None);
        total.add(&Usage {
            input: Some(10),
            output: Some(5),
            ..Usage::default()
        });
        total.add(&Usage {
            input: Some(1),
            cache_read: Some(100),
            ..Usage::default()
        });
        assert_eq!(total.input, Some(11));
        assert_eq!(total.output, Some(5));
        assert_eq!(total.cache_read, Some(100));
        assert_eq!(total.cache_write, None);
        assert_eq!(total.context_tokens(), Some(111));
    }

    #[test]
    fn counts_too_large_to_add_up_do_not_start_again_at_zero() {
        let huge = Usage {
            input: Some(u64::MAX),
            cache_read: Some(2),
            ..Usage::default()
        };
        assert_eq!(huge.context_tokens(), None);
        let mut total = huge;
        total.add(&huge);
        assert_eq!((total.input, total.cache_read), (Some(u64::MAX), Some(4)));
    }

    #[test]
    fn price_is_unknown_when_usage_is_unknown() {
        let price = Price {
            input: 4_000_000,
            output: 20_000_000,
            cache_read: 200_000,
            cache_write: 5_000_000,
        };
        assert_eq!(price.cost_micro_usd(&Usage::default()), None);
        let usage = Usage {
            input: Some(1_000_000),
            output: Some(500_000),
            cache_read: Some(2_000_000),
            ..Usage::default()
        };
        // $4 + $10 + $0.40
        assert_eq!(price.cost_micro_usd(&usage), Some(14_400_000));
    }

    #[test]
    fn only_pre_work_failures_are_retryable() {
        assert!(
            LlmError::RateLimited {
                connection: "a".into(),
                retry_after_ms: Some(10)
            }
            .retryable()
        );
        assert!(!LlmError::Incomplete.retryable());
        assert!(
            !LlmError::Timeout {
                connection: "a".into(),
                idle_ms: 1
            }
            .retryable()
        );
        assert_eq!(LlmError::Incomplete.code(), "outcome_unknown");
    }

    #[test]
    fn a_plan_refusal_has_its_own_code_and_is_never_retried() {
        let error = LlmError::Plan {
            connection: "chatgpt".into(),
            code: "subscription_sharing_usage_limit_exceeded".into(),
            message: "the plan's usage limit is reached".into(),
        };
        assert_eq!(error.code(), "plan_refused");
        assert!(!error.retryable());
        assert_eq!(error.to_string(), "the plan's usage limit is reached");
    }

    #[test]
    fn stop_reason_serializes_with_a_reason_tag() {
        let stop = StopReason::Refusal {
            category: Some("cyber".into()),
            explanation: None,
        };
        let value = serde_json::to_value(&stop).unwrap();
        assert_eq!(value["reason"], "refusal");
        assert_eq!(value["category"], "cyber");
        assert_eq!(
            serde_json::to_value(StopReason::EndTurn).unwrap()["reason"],
            "end_turn"
        );
    }
}
