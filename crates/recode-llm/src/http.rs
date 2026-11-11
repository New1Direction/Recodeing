//! The HTTP layer every adapter shares: one way to build a client, one way to send a request, one
//! way to read a streamed reply.
//!
//! # The send-once rule
//!
//! A request to a model is sent once (`AGENTS.md` rule 7). [`Transport::post_json`] tries again
//! only when it is certain the provider did no work:
//!
//! | What happened | Retried? |
//! | --- | --- |
//! | The connection could not be made (refused, DNS, TLS, connect timeout), so the request was never written | yes |
//! | HTTP 429 | yes, after `retry-after` when the provider sends one |
//! | HTTP 5xx, including 529, as the status of the response | yes |
//! | `x-should-retry: false` on any of the above | no |
//! | `retry-after` longer than [`RetryPolicy::max_retry_after`] | no; the error carries the wait |
//! | Any other status | no |
//! | The connection broke after the request was written but before a status arrived | no; `LlmError::Network`, outcome unknown |
//! | No bytes for longer than the idle timeout, while waiting for the status or between chunks | no; `LlmError::Timeout` |
//! | The body ended, or the connection dropped, before the stream's last event | no; `LlmError::Incomplete` |
//! | An error event inside a 200 stream | no; mapped by the adapter |
//!
//! An adapter can veto a retry (Anthropic's spend-cap 429) but cannot ask for one the table does
//! not allow. Every retry sends the same bytes. Retries are at most [`RetryPolicy::max_retries`],
//! with exponential backoff and jitter. Cancelling the token ends any wait at once with
//! `LlmError::Cancelled`.
//!
//! A 5xx *status* is read as "no work done" even though its error body is then read to build the
//! message: for a streamed request the status line is sent before generation starts.
//!
//! # Reading a stream
//!
//! [`decode_sse`] drives a [`ResponseBody`] through [`crate::sse::SseFramer`] and an adapter's
//! [`FrameDecoder`], and yields `StreamEvent`s. Nothing runs in the background: the body is read
//! only while the caller polls the stream, and dropping the stream closes the connection.
//!
//! # Limits
//!
//! - Redirects are not followed. A 3xx is returned as an error.
//! - Proxies come from the usual environment variables (`HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`)
//!   and, on macOS, the system settings. A base URL on this machine (`localhost`, `127.0.0.0/8`,
//!   `::1`) never goes through a proxy.
//! - There is no total time limit on a streamed reply, only the idle limit.
//! - Error bodies are read up to 64 KiB.
//! - An error body has this request's own credentials taken out before it becomes error text
//!   ([`scrub`]): every request header marked sensitive, eight characters or longer. Error text
//!   that arrives inside a 200 stream is not scrubbed, and neither is a secret a server echoes in
//!   some other form (encoded, or cut short).
//! - All calls must run inside a tokio runtime.

use crate::conn::Secret;
use crate::json::truncate;
use crate::sse::{SseFrame, SseFramer, SseItem, SsePayload};
use bytes::Bytes;
use futures_util::stream;
use recode_core::config::Settings;
use recode_core::{CancellationToken, EventStream, LlmError, StreamEvent};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use std::collections::VecDeque;
use std::error::Error as StdError;
use std::hash::{BuildHasher, Hasher};
use std::time::Duration;

const ERROR_BODY_LIMIT: usize = 64 * 1024;
const ERROR_MESSAGE_CHARS: usize = 2_000;

/// When and how often a request that provably did no work is sent again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Extra attempts after the first. `0` turns retries off.
    pub max_retries: u32,
    /// Wait before the first retry when the provider names none. Doubles each time.
    pub base_delay: Duration,
    /// Longest backoff wait.
    pub max_delay: Duration,
    /// Longest `retry-after` that is waited out. A longer one ends the request with the error.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
            max_retry_after: Duration::from_secs(60),
        }
    }
}

impl RetryPolicy {
    /// No retries at all.
    pub fn none() -> Self {
        Self {
            max_retries: 0,
            ..Self::default()
        }
    }

    /// The wait before retry number `attempt` (counting from 0): half of the doubled delay plus a
    /// random share of the other half.
    fn backoff(&self, attempt: u32) -> Duration {
        let doubled = self
            .base_delay
            .saturating_mul(1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX));
        let ceiling = doubled.min(self.max_delay);
        let half = ceiling / 2;
        let spread = u64::try_from(half.as_millis()).unwrap_or(u64::MAX);
        let jitter = if spread == 0 {
            0
        } else {
            // Saturating: a caller may set delays so long that they do not fit in a `u64`.
            random_u64() % spread.saturating_add(1)
        };
        half.saturating_add(Duration::from_millis(jitter))
    }
}

/// A random number with no dependency: the standard library seeds each `RandomState` from the
/// operating system.
fn random_u64() -> u64 {
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// Timeouts and retry policy for one connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpOptions {
    /// Longest wait for the connection to be made.
    pub connect_timeout: Duration,
    /// Longest wait with no bytes from the provider, before the status and between body chunks.
    pub idle_timeout: Duration,
    /// When a request that did no work is sent again.
    pub retry: RetryPolicy,
    /// Read proxy settings from the environment. Loopback base URLs never use a proxy either way.
    pub env_proxy: bool,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            idle_timeout: Duration::from_millis(300_000),
            retry: RetryPolicy::default(),
            env_proxy: true,
        }
    }
}

impl HttpOptions {
    /// Options taken from settings: the idle timeout is `limits.idle_timeout_ms`.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            idle_timeout: Duration::from_millis(settings.limits.idle_timeout_ms.max(1)),
            ..Self::default()
        }
    }
}

/// `recode/<version>`.
pub fn user_agent() -> String {
    format!(
        "{}/{}",
        recode_core::names::BIN,
        recode_core::names::VERSION
    )
}

/// The one place an HTTP client is built. `direct` leaves out every proxy.
pub fn build_client(options: &HttpOptions, direct: bool) -> Result<reqwest::Client, LlmError> {
    let mut builder = reqwest::Client::builder()
        .user_agent(user_agent())
        .connect_timeout(options.connect_timeout)
        .tcp_keepalive(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none());
    if direct || !options.env_proxy {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|error| LlmError::Routing(format!("could not build the HTTP client: {error}")))
}

/// Whether `base_url` points at this machine.
pub fn is_loopback(base_url: &str) -> bool {
    let rest = base_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Add one header to `map`. `sensitive` keeps the value out of debug output. Fails without
/// echoing the value when the name or value cannot be sent as an HTTP header.
pub fn set_header(
    map: &mut HeaderMap,
    name: &str,
    value: &str,
    sensitive: bool,
) -> Result<(), LlmError> {
    let header_name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| LlmError::Routing(format!("`{name}` is not a valid HTTP header name")))?;
    let mut header_value = HeaderValue::from_str(value).map_err(|_| {
        LlmError::Routing(format!(
            "the value for header `{name}` contains characters that cannot be sent"
        ))
    })?;
    header_value.set_sensitive(sensitive);
    map.insert(header_name, header_value);
    Ok(())
}

/// Add a connection's extra headers, all marked sensitive. Names in `skip` (lowercase) are left
/// out, for headers an adapter merges itself.
pub fn set_extra_headers(
    map: &mut HeaderMap,
    headers: &[(String, Secret)],
    skip: &[&str],
) -> Result<(), LlmError> {
    for (name, value) in headers {
        if skip.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        set_header(map, name, value.expose(), true)?;
    }
    Ok(())
}

/// A response whose status was not 2xx.
#[derive(Clone, Debug)]
pub struct HttpFailure {
    /// The HTTP status code.
    pub status: u16,
    /// The response headers.
    pub headers: HeaderMap,
    /// The body as text, cut at 64 KiB. Empty when it could not be read.
    pub body: String,
    /// The connection name, for building errors.
    pub connection: String,
}

impl HttpFailure {
    /// A header's value, when present and printable.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// The body as JSON, when it is JSON.
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }

    /// How long the provider asked us to wait: `retry-after-ms`, else `retry-after` in seconds
    /// (fractions allowed). HTTP-date values are not understood and give `None`.
    pub fn retry_after(&self) -> Option<Duration> {
        if let Some(ms) = self
            .header("retry-after-ms")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|ms| ms.is_finite() && *ms >= 0.0)
        {
            return Some(Duration::from_millis(ms.ceil() as u64));
        }
        self.header("retry-after")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| Duration::from_millis((seconds * 1000.0).ceil() as u64))
    }

    /// The best human-readable message in the body: `error.message`, a string `error`, a
    /// top-level `message`, or else the start of the raw body.
    pub fn message(&self) -> String {
        let from_json = self.json().and_then(|json| {
            json.pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| json.get("error").and_then(Value::as_str))
                .or_else(|| json.get("message").and_then(Value::as_str))
                .map(str::to_string)
        });
        let text = from_json.unwrap_or_else(|| self.body.clone());
        let text = truncate(&text, ERROR_MESSAGE_CHARS);
        if text.is_empty() {
            "(no error message in the response)".to_string()
        } else {
            text
        }
    }
}

/// An adapter's reading of a failed response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// What the failure means.
    pub error: LlmError,
    /// `false` vetoes a retry the transport would otherwise make.
    pub retry: bool,
}

impl Verdict {
    /// An error the transport may retry if its own rules allow.
    pub fn retryable(error: LlmError) -> Self {
        Self { error, retry: true }
    }

    /// An error that ends the request.
    pub fn fatal(error: LlmError) -> Self {
        Self {
            error,
            retry: false,
        }
    }
}

/// Text that providers use when the conversation is too long for the model.
pub fn looks_like_context_overflow(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "prompt is too long",
        "context window",
        "context length",
        "context_length_exceeded",
        "maximum context",
        "input context too long",
        "too many tokens",
        "exceeds the maximum number of tokens",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// The status table most providers share. Adapters call this for whatever they do not treat
/// specially.
///
/// | Status | Error |
/// | --- | --- |
/// | 400, 413, 422 with overflow wording | `ContextOverflow` |
/// | 401, 403 | `Auth` |
/// | 429 | `RateLimited` |
/// | 503, 529 | `Overloaded` |
/// | other 5xx | `Server` |
/// | other 4xx | `InvalidRequest` |
/// | anything else | `Server` |
pub fn classify_generic(failure: &HttpFailure) -> Verdict {
    let message = failure.message();
    let connection = failure.connection.clone();
    match failure.status {
        400 | 413 | 422 if looks_like_context_overflow(&message) => {
            Verdict::fatal(LlmError::ContextOverflow { message })
        }
        401 | 403 => Verdict::fatal(LlmError::Auth {
            connection,
            status: failure.status,
        }),
        429 => Verdict::retryable(LlmError::RateLimited {
            connection,
            retry_after_ms: failure
                .retry_after()
                .map(|wait| u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
        }),
        503 | 529 => Verdict::retryable(LlmError::Overloaded {
            connection,
            status: failure.status,
        }),
        status if status >= 500 => Verdict::retryable(LlmError::Server { status, message }),
        status if (400..500).contains(&status) => {
            Verdict::fatal(LlmError::InvalidRequest { status, message })
        }
        status => Verdict::fatal(LlmError::Server { status, message }),
    }
}

/// Sends requests for one connection.
#[derive(Clone, Debug)]
pub struct Transport {
    client: reqwest::Client,
    connection: String,
    idle_timeout: Duration,
    retry: RetryPolicy,
}

impl Transport {
    /// A transport for the connection named `connection` at `base_url`.
    pub fn new(connection: &str, base_url: &str, options: &HttpOptions) -> Result<Self, LlmError> {
        Ok(Self {
            client: build_client(options, is_loopback(base_url))?,
            connection: connection.to_string(),
            idle_timeout: options.idle_timeout,
            retry: options.retry.clone(),
        })
    }

    /// The connection name this transport reports in errors.
    pub fn connection(&self) -> &str {
        &self.connection
    }

    /// POST `body` (already serialized JSON) to `url` and return the response once its status is
    /// 2xx. `classify` turns any other status into an error and may veto a retry. See the module
    /// documentation for exactly what is retried.
    pub async fn post_json(
        &self,
        url: &str,
        headers: &HeaderMap,
        body: Bytes,
        classify: &(dyn Fn(&HttpFailure) -> Verdict + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<ResponseBody, LlmError> {
        let mut attempt: u32 = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(LlmError::Cancelled);
            }
            let request = self
                .client
                .post(url)
                .headers(headers.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone());
            let sent = tokio::select! {
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                sent = tokio::time::timeout(self.idle_timeout, request.send()) => sent,
            };
            let (error, may_retry, retry_after) = match sent {
                Err(_elapsed) => return Err(self.timeout()),
                Ok(Err(error)) => {
                    let network = LlmError::Network {
                        connection: self.connection.clone(),
                        message: describe(&error),
                    };
                    if !error.is_connect() {
                        // The request may have reached the provider. Unknown outcome: stop.
                        return Err(network);
                    }
                    (network, true, None)
                }
                Ok(Ok(response)) => {
                    let status = response.status().as_u16();
                    if (200..300).contains(&status) {
                        return Ok(ResponseBody {
                            response,
                            connection: self.connection.clone(),
                            idle_timeout: self.idle_timeout,
                        });
                    }
                    let response_headers = response.headers().clone();
                    let body = self.read_error_body(response, cancel).await?;
                    let failure = HttpFailure {
                        status,
                        headers: response_headers,
                        // The body ends up in an error message, which is shown and stored.
                        body: scrub(body, headers),
                        connection: self.connection.clone(),
                    };
                    let verdict = classify(&failure);
                    let allowed = (status == 429 || status >= 500)
                        && verdict.retry
                        && !failure
                            .header("x-should-retry")
                            .is_some_and(|value| value.trim().eq_ignore_ascii_case("false"));
                    (verdict.error, allowed, failure.retry_after())
                }
            };
            if !may_retry || attempt >= self.retry.max_retries {
                return Err(error);
            }
            let wait = match retry_after {
                Some(wait) if wait > self.retry.max_retry_after => return Err(error),
                Some(wait) => wait,
                None => self.retry.backoff(attempt),
            };
            attempt += 1;
            tokio::select! {
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }

    fn timeout(&self) -> LlmError {
        LlmError::Timeout {
            connection: self.connection.clone(),
            idle_ms: u64::try_from(self.idle_timeout.as_millis()).unwrap_or(u64::MAX),
        }
    }

    /// Read the body of an error response for its message. A body that cannot be read gives an
    /// empty string: the status alone still decides what happens.
    async fn read_error_body(
        &self,
        mut response: reqwest::Response,
        cancel: &CancellationToken,
    ) -> Result<String, LlmError> {
        let limit = self.idle_timeout.min(Duration::from_secs(30));
        let mut bytes: Vec<u8> = Vec::new();
        let read = async {
            while bytes.len() < ERROR_BODY_LIMIT {
                match response.chunk().await {
                    Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                    Ok(None) | Err(_) => break,
                }
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            _ = tokio::time::timeout(limit, read) => {}
        }
        bytes.truncate(ERROR_BODY_LIMIT);
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// What replaces a credential in text that came back from a server.
pub const REDACTED: &str = "[redacted]";

/// The shortest header value that is treated as a secret. Shorter values (`1`, `true`) are left
/// alone: removing them would mangle ordinary words in a message and hide nothing.
const MIN_SECRET_LEN: usize = 8;

/// Take this request's own credentials out of text a server sent back. Debugging proxies and
/// some gateways print the request they rejected, headers included, and that text becomes an
/// error message. Every header value marked sensitive is removed, and for `Bearer <token>` the
/// bare token too.
pub fn scrub(text: String, request_headers: &HeaderMap) -> String {
    let mut out = text;
    for value in request_headers.values() {
        if !value.is_sensitive() {
            continue;
        }
        let Ok(value) = value.to_str() else {
            continue;
        };
        let bare = value.rsplit(' ').next().unwrap_or(value);
        for secret in [value, bare] {
            if secret.len() >= MIN_SECRET_LEN && out.contains(secret) {
                out = out.replace(secret, REDACTED);
            }
        }
    }
    out
}

/// The error and its causes on one line, without the URL (a URL can carry a key).
fn describe(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    if let Some(url) = error.url() {
        text = text.replace(url.as_str(), "the provider");
    }
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    truncate(&text, 500)
}

/// A 2xx response whose body has not been read yet.
#[derive(Debug)]
pub struct ResponseBody {
    response: reqwest::Response,
    connection: String,
    idle_timeout: Duration,
}

impl ResponseBody {
    /// The HTTP status (always 2xx).
    pub fn status(&self) -> u16 {
        self.response.status().as_u16()
    }

    /// The response headers.
    pub fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    /// The next chunk of the body, or `None` at its end. Waits at most the idle timeout
    /// (`LlmError::Timeout`); a connection that breaks is `LlmError::Incomplete`; cancelling gives
    /// `LlmError::Cancelled`.
    pub async fn chunk(&mut self, cancel: &CancellationToken) -> Result<Option<Bytes>, LlmError> {
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            next = tokio::time::timeout(self.idle_timeout, self.response.chunk()) => next,
        };
        match next {
            Err(_elapsed) => Err(self.timeout()),
            Ok(Ok(chunk)) => Ok(chunk),
            Ok(Err(error)) if error.is_timeout() => Err(self.timeout()),
            // The body stopped part-way. Whatever the provider did, we did not see the end of it.
            Ok(Err(_)) => Err(LlmError::Incomplete),
        }
    }

    /// Read the whole body, for replies that are one JSON document rather than a stream. Fails
    /// with `LlmError::Stream` when the body is larger than `limit` bytes.
    pub async fn collect(
        mut self,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, LlmError> {
        let mut bytes = Vec::new();
        while let Some(chunk) = self.chunk(cancel).await? {
            if bytes.len() + chunk.len() > limit {
                return Err(LlmError::Stream {
                    message: format!("the reply is larger than {limit} bytes"),
                });
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    fn timeout(&self) -> LlmError {
        LlmError::Timeout {
            connection: self.connection.clone(),
            idle_ms: u64::try_from(self.idle_timeout.as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// What a decoder tells the pump after one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Keep reading.
    Continue,
    /// The reply is complete (the decoder has pushed `StreamEvent::Done`). Stop reading.
    Finished,
}

/// An adapter's side of stream decoding: it is handed whole, valid frames and pushes the
/// provider-neutral events they amount to.
pub trait FrameDecoder: Send + 'static {
    /// Handle one frame. Its payload is `SsePayload::Json` or `SsePayload::Done`, never
    /// `Invalid`. Push zero or more events onto `out`. Returning `Err` ends the stream with that
    /// error.
    fn frame(&mut self, frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError>;

    /// The body ended before `frame` returned [`Flow::Finished`]. The default says the reply is
    /// incomplete. A provider whose streams simply end (Gemini) overrides this to push `Done` when
    /// it has seen everything it needs.
    fn eof(&mut self, _out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        Err(LlmError::Incomplete)
    }
}

struct Pump<D> {
    body: Option<ResponseBody>,
    framer: SseFramer,
    decoder: D,
    queue: VecDeque<Result<StreamEvent, LlmError>>,
    cancel: CancellationToken,
    done: bool,
}

impl<D: FrameDecoder> Pump<D> {
    fn fail(&mut self, error: LlmError) {
        self.queue.push_back(Err(error));
        self.done = true;
        self.body = None;
    }

    fn feed(&mut self, items: Vec<SseItem>) {
        for item in items {
            if self.done {
                return;
            }
            match item {
                SseItem::Repair(label) => self.queue.push_back(Ok(StreamEvent::Repair {
                    label: label.as_str().to_string(),
                })),
                SseItem::Frame(frame) => {
                    if frame.payload == SsePayload::Invalid {
                        self.fail(LlmError::Stream {
                            message: format!(
                                "malformed_json_in_sse_frame: an event's data was not valid JSON ({} bytes)",
                                frame.data.len()
                            ),
                        });
                        return;
                    }
                    let mut out = Vec::new();
                    let result = self.decoder.frame(frame, &mut out);
                    self.queue.extend(out.into_iter().map(Ok));
                    match result {
                        Ok(Flow::Continue) => {}
                        Ok(Flow::Finished) => {
                            self.done = true;
                            self.body = None;
                        }
                        Err(error) => self.fail(error),
                    }
                }
            }
        }
    }

    fn end(&mut self) {
        let items = self.framer.finish();
        self.feed(items);
        if self.done {
            return;
        }
        let mut out = Vec::new();
        let result = self.decoder.eof(&mut out);
        self.queue.extend(out.into_iter().map(Ok));
        self.done = true;
        self.body = None;
        if let Err(error) = result {
            self.queue.push_back(Err(error));
        }
    }
}

/// Read `body` as an SSE stream and decode it with `decoder`.
///
/// The stream yields a `StreamEvent::Repair` for every repair the framer made, then whatever the
/// decoder pushes. It ends after the decoder reports [`Flow::Finished`], or with one `Err`:
/// `Stream` for a frame that is not JSON, `Timeout`, `Incomplete`, `Cancelled`, or whatever the
/// decoder returned. Nothing follows an `Err`.
pub fn decode_sse<D: FrameDecoder>(
    body: ResponseBody,
    decoder: D,
    cancel: CancellationToken,
) -> EventStream {
    let pump = Pump {
        body: Some(body),
        framer: SseFramer::new(),
        decoder,
        queue: VecDeque::new(),
        cancel,
        done: false,
    };
    Box::pin(stream::unfold(pump, |mut pump| async move {
        loop {
            if let Some(item) = pump.queue.pop_front() {
                if item.is_err() {
                    pump.queue.clear();
                }
                return Some((item, pump));
            }
            if pump.done {
                return None;
            }
            let body = pump.body.as_mut()?;
            match body.chunk(&pump.cancel).await {
                Ok(Some(bytes)) => match pump.framer.push(&bytes) {
                    Ok(items) => pump.feed(items),
                    Err(error) => pump.fail(error),
                },
                Ok(None) => pump.end(),
                Err(error) => pump.fail(error),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(status: u16, headers: &[(&str, &str)], body: &str) -> HttpFailure {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            set_header(&mut map, name, value, false).unwrap();
        }
        HttpFailure {
            status,
            headers: map,
            body: body.to_string(),
            connection: "test".to_string(),
        }
    }

    #[test]
    fn user_agent_names_the_binary_and_version() {
        let agent = user_agent();
        assert!(agent.starts_with("recode/"), "{agent}");
        assert!(agent.len() > "recode/".len());
    }

    #[test]
    fn loopback_hosts_are_recognised() {
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080",
            "http://127.5.5.5/x",
            "http://[::1]:9000/v1",
            "https://api.localhost",
            "http://user:pw@LOCALHOST:1/",
        ] {
            assert!(is_loopback(url), "{url}");
        }
        for url in [
            "https://api.anthropic.com",
            "http://localhost.example.com",
            "http://10.0.0.1",
            "https://notlocalhost:1",
        ] {
            assert!(!is_loopback(url), "{url}");
        }
    }

    #[test]
    fn retry_after_is_read_in_seconds_and_milliseconds() {
        assert_eq!(
            failure(429, &[("retry-after", "2")], "").retry_after(),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            failure(429, &[("retry-after", "0.25")], "").retry_after(),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            failure(429, &[("retry-after-ms", "40"), ("retry-after", "9")], "").retry_after(),
            Some(Duration::from_millis(40))
        );
        assert_eq!(
            failure(429, &[("retry-after", "Wed, 21 Oct 2026 07:28:00 GMT")], "").retry_after(),
            None
        );
        assert_eq!(failure(429, &[], "").retry_after(), None);
    }

    #[test]
    fn messages_come_from_the_usual_places() {
        assert_eq!(
            failure(400, &[], r#"{"error":{"type":"x","message":"bad thing"}}"#).message(),
            "bad thing"
        );
        assert_eq!(
            failure(400, &[], r#"{"error":"plain string"}"#).message(),
            "plain string"
        );
        assert_eq!(
            failure(400, &[], r#"{"message":"top level"}"#).message(),
            "top level"
        );
        assert_eq!(
            failure(413, &[], "<html>too big</html>").message(),
            "<html>too big</html>"
        );
        assert_eq!(
            failure(500, &[], "").message(),
            "(no error message in the response)"
        );
    }

    #[test]
    fn generic_table_maps_each_status() {
        let verdict = classify_generic(&failure(
            400,
            &[],
            r#"{"error":{"message":"prompt is too long: 1200000 tokens > 1000000 maximum"}}"#,
        ));
        assert!(matches!(verdict.error, LlmError::ContextOverflow { .. }));
        assert!(!verdict.retry);

        let verdict = classify_generic(&failure(400, &[], r#"{"error":{"message":"bad field"}}"#));
        assert_eq!(
            verdict.error,
            LlmError::InvalidRequest {
                status: 400,
                message: "bad field".into()
            }
        );

        assert_eq!(
            classify_generic(&failure(401, &[], "")).error,
            LlmError::Auth {
                connection: "test".into(),
                status: 401
            }
        );
        let verdict = classify_generic(&failure(429, &[("retry-after", "3")], ""));
        assert_eq!(
            verdict.error,
            LlmError::RateLimited {
                connection: "test".into(),
                retry_after_ms: Some(3000)
            }
        );
        assert!(verdict.retry);
        assert_eq!(
            classify_generic(&failure(529, &[], "")).error,
            LlmError::Overloaded {
                connection: "test".into(),
                status: 529
            }
        );
        let verdict = classify_generic(&failure(502, &[], "bad gateway"));
        assert_eq!(
            verdict.error,
            LlmError::Server {
                status: 502,
                message: "bad gateway".into()
            }
        );
        assert!(verdict.retry);
        assert!(!classify_generic(&failure(404, &[], "nope")).retry);
        assert!(matches!(
            classify_generic(&failure(302, &[], "")).error,
            LlmError::Server { status: 302, .. }
        ));
    }

    #[test]
    fn overflow_wording_is_recognised() {
        assert!(looks_like_context_overflow("Prompt is too long"));
        assert!(looks_like_context_overflow(
            "This model's maximum context length is 400000 tokens"
        ));
        assert!(looks_like_context_overflow("code: context_length_exceeded"));
        assert!(!looks_like_context_overflow("max_tokens must be positive"));
    }

    #[test]
    fn backoff_grows_and_stays_within_bounds() {
        let policy = RetryPolicy {
            max_retries: 5,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(350),
            max_retry_after: Duration::from_secs(1),
        };
        for _ in 0..50 {
            let first = policy.backoff(0);
            assert!(first >= Duration::from_millis(50) && first <= Duration::from_millis(100));
            let second = policy.backoff(1);
            assert!(second >= Duration::from_millis(100) && second <= Duration::from_millis(200));
            let capped = policy.backoff(10);
            assert!(capped >= Duration::from_millis(175) && capped <= Duration::from_millis(350));
        }
        assert_eq!(RetryPolicy::none().max_retries, 0);
    }

    #[test]
    fn backoff_with_absurd_delays_does_not_panic() {
        let policy = RetryPolicy {
            max_retries: u32::MAX,
            base_delay: Duration::MAX,
            max_delay: Duration::MAX,
            max_retry_after: Duration::MAX,
        };
        for attempt in [0, 1, 16, 17, u32::MAX] {
            assert!(policy.backoff(attempt) >= Duration::MAX / 2, "{attempt}");
        }
        let zero = RetryPolicy {
            base_delay: Duration::ZERO,
            ..RetryPolicy::default()
        };
        assert_eq!(zero.backoff(3), Duration::ZERO);
    }

    #[test]
    fn credentials_are_scrubbed_from_text_a_server_sent_back() {
        let mut headers = HeaderMap::new();
        set_header(&mut headers, "x-api-key", "sk-ant-api03-very-secret", true).unwrap();
        set_header(&mut headers, "authorization", "Bearer tok-0123456789", true).unwrap();
        set_header(&mut headers, "x-short", "1", true).unwrap();
        set_header(&mut headers, "anthropic-version", "2026-10-21", false).unwrap();
        let echoed = "bad request: x-api-key=sk-ant-api03-very-secret, \
                      authorization: Bearer tok-0123456789, token tok-0123456789, \
                      version 2026-10-21, 1 error";
        let cleaned = scrub(echoed.to_string(), &headers);
        assert_eq!(
            cleaned,
            "bad request: x-api-key=[redacted], authorization: [redacted], token [redacted], \
             version 2026-10-21, 1 error"
        );
        // Values that are not marked sensitive, and values too short to be a secret, stay.
        assert_eq!(scrub("nothing here".to_string(), &headers), "nothing here");
        assert_eq!(scrub(String::new(), &HeaderMap::new()), "");
    }

    #[test]
    fn bad_header_values_fail_without_echoing_the_value() {
        let mut map = HeaderMap::new();
        let error = set_header(&mut map, "x-api-key", "secret\nvalue", true).unwrap_err();
        assert!(!error.to_string().contains("secret"), "{error}");
        assert!(set_header(&mut map, "bad name", "v", false).is_err());
        set_header(&mut map, "x-api-key", "secret-value", true).unwrap();
        assert!(!format!("{map:?}").contains("secret-value"));
    }

    #[test]
    fn options_take_the_idle_timeout_from_settings() {
        let mut settings = Settings::default();
        settings.limits.idle_timeout_ms = 1234;
        assert_eq!(
            HttpOptions::from_settings(&settings).idle_timeout,
            Duration::from_millis(1234)
        );
    }
}
