//! What a provider's refusal means, and whether asking again can help.

use crate::json::truncate;
use recode_core::LlmError;
use reqwest::header::HeaderMap;
use serde_json::Value;
use std::time::Duration;

const ERROR_MESSAGE_CHARS: usize = 2_000;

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
    /// top-level `message` or `detail`, or else the start of the raw body.
    pub fn message(&self) -> String {
        let from_json = self.json().and_then(|json| {
            json.pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| json.get("error").and_then(Value::as_str))
                .or_else(|| json.get("message").and_then(Value::as_str))
                .or_else(|| json.get("detail").and_then(Value::as_str))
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

/// OpenAI's code for an account without money left, which others copy. The words do not count: Gemini
/// sends the same ones for a limit per minute.
fn balance_is_used_up(failure: &HttpFailure) -> bool {
    failure
        .json()
        .is_some_and(|body| body["error"]["code"] == "insufficient_quota")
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
        429 => Verdict {
            error: LlmError::RateLimited {
                connection,
                retry_after_ms: failure
                    .retry_after()
                    .map(|wait| u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
            },
            retry: !balance_is_used_up(failure),
        },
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

#[cfg(test)]
mod tests {
    use super::super::set_header;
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
        // OpenAI answers a ChatGPT plan like this before a request begins (seen on 2027-01-01).
        assert_eq!(
            failure(400, &[], r#"{"detail":"Unsupported tool type: clock"}"#).message(),
            "Unsupported tool type: clock"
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
}
