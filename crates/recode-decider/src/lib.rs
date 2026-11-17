//! Optional client for Strands Decider's `POST /v1/systemone` choice API.
//! Nothing connects until `decide` is called. This crate never changes agent routing or permissions.

use async_trait::async_trait;
use recode_core::{Decider, Decision, DecisionError, DecisionRequest, DecisionUsage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

const RESPONSE_LIMIT: usize = 1_048_576;

/// A client for an explicitly configured local Strands server.
pub struct StrandsDecider {
    endpoint: Url,
    client: reqwest::Client,
}

impl StrandsDecider {
    /// Accepts the complete local endpoint, e.g. `http://127.0.0.1:8000/v1/systemone`.
    pub fn new(endpoint: &str, timeout: Duration) -> Result<Self, DecisionError> {
        let url = Url::parse(endpoint)
            .map_err(|_| DecisionError::InvalidEndpoint("expected a local HTTP URL".into()))?;
        let local = url.host_str().is_some_and(|h| {
            h == "localhost" || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        });
        if url.scheme() != "http"
            || !local
            || url.path() != "/v1/systemone"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || timeout.is_zero()
        {
            return Err(DecisionError::InvalidEndpoint(
                "use an HTTP loopback URL ending in /v1/systemone and a nonzero timeout".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|_| DecisionError::InvalidEndpoint("could not create HTTP client".into()))?;
        Ok(Self {
            endpoint: url,
            client,
        })
    }
}

#[derive(Serialize)]
struct WireRequest<'a> {
    questions: BTreeMap<&'static str, WireQuestion<'a>>,
    state: &'a str,
}

#[derive(Serialize)]
struct WireQuestion<'a> {
    criteria: BTreeMap<&'a str, Option<&'a str>>,
    instructions: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Deserialize)]
struct WireResponse {
    model: String,
    answers: BTreeMap<String, WireAnswer>,
    usage: Option<WireUsage>,
    latency_ms: Option<f64>,
}
#[derive(Deserialize)]
struct WireAnswer {
    #[serde(rename = "type")]
    kind: String,
    choice: String,
    probabilities: BTreeMap<String, f64>,
    confidence: f64,
}
#[derive(Deserialize)]
struct WireUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

fn validate_request(request: &DecisionRequest) -> Result<(), DecisionError> {
    if request.question.trim().is_empty() || !(2..=255).contains(&request.options.len()) {
        return Err(DecisionError::InvalidRequest(
            "a question and 2 to 255 options are required".into(),
        ));
    }
    let mut names = BTreeSet::new();
    for option in &request.options {
        if option.name.trim().is_empty() || !names.insert(&option.name) {
            return Err(DecisionError::InvalidRequest(
                "option names must be nonempty and unique".into(),
            ));
        }
    }
    Ok(())
}

fn parse_response(bytes: &[u8], request: &DecisionRequest) -> Result<Decision, DecisionError> {
    let mut response: WireResponse = serde_json::from_slice(bytes)
        .map_err(|_| DecisionError::Protocol("response does not match the choice schema".into()))?;
    let answer = response
        .answers
        .remove("decision")
        .ok_or_else(|| DecisionError::Protocol("missing decision answer".into()))?;
    let names: BTreeSet<&str> = request.options.iter().map(|o| o.name.as_str()).collect();
    let returned: BTreeSet<&str> = answer.probabilities.keys().map(String::as_str).collect();
    let valid_number = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
    let sum: f64 = answer.probabilities.values().sum();
    let max = answer
        .probabilities
        .values()
        .copied()
        .fold(0.0_f64, f64::max);
    if response.model.trim().is_empty()
        || answer.kind != "choice"
        || names != returned
        || !names.contains(answer.choice.as_str())
        || !valid_number(answer.confidence)
        || answer.probabilities.values().any(|p| !valid_number(*p))
        || (sum - 1.0).abs() > 0.01
        || answer
            .probabilities
            .get(&answer.choice)
            .is_none_or(|p| *p + 1e-8 < max)
        || response
            .latency_ms
            .is_some_and(|n| !n.is_finite() || n < 0.0)
    {
        return Err(DecisionError::Protocol(
            "invalid choice, probabilities, confidence, model, or latency".into(),
        ));
    }
    let usage = response.usage.unwrap_or(WireUsage {
        input_tokens: None,
        output_tokens: None,
    });
    Ok(Decision {
        model: response.model,
        choice: answer.choice,
        probabilities: answer.probabilities,
        confidence: answer.confidence,
        usage: DecisionUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
        },
        server_latency_ms: response.latency_ms,
    })
}

#[async_trait]
impl Decider for StrandsDecider {
    async fn decide(&self, request: &DecisionRequest) -> Result<Decision, DecisionError> {
        validate_request(request)?;
        let criteria = request
            .options
            .iter()
            .map(|o| (o.name.as_str(), o.description.as_deref()))
            .collect();
        let wire = WireRequest {
            questions: BTreeMap::from([(
                "decision",
                WireQuestion {
                    criteria,
                    instructions: &request.question,
                    kind: "choice",
                },
            )]),
            state: &request.state,
        };
        // No retries: an interrupted request has an unknown outcome.
        let mut response = self
            .client
            .post(self.endpoint.clone())
            .json(&wire)
            .send()
            .await
            .map_err(|_| {
                DecisionError::Transport(
                    "could not complete the local request; outcome may be unknown".into(),
                )
            })?;
        if !response.status().is_success() {
            return Err(DecisionError::Http(response.status().as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            DecisionError::Transport("response interrupted; outcome is unknown".into())
        })? {
            if body.len().saturating_add(chunk.len()) > RESPONSE_LIMIT {
                return Err(DecisionError::Protocol(
                    "response exceeds size limit".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        parse_response(&body, request)
    }
}

/// An explicitly labelled, human-reviewable case. Labels are exact option names.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    pub id: String,
    pub request: DecisionRequest,
    pub expected: String,
}

/// One observed result. Client elapsed time includes network and server work.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    pub expected: String,
    pub choice: String,
    pub confidence: f64,
    pub elapsed_ms: f64,
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub cases: usize,
    pub correct: usize,
    pub accuracy: Option<f64>,
    pub confidence_threshold: f64,
    pub accepted: usize,
    pub coverage: Option<f64>,
    pub accepted_accuracy: Option<f64>,
    pub mean_elapsed_ms: Option<f64>,
    pub observations: Vec<Observation>,
}

/// Calculate accuracy and threshold coverage without calling a model or accessing the network.
pub fn report(observations: Vec<Observation>, threshold: f64) -> Result<Report, DecisionError> {
    if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
        return Err(DecisionError::InvalidRequest(
            "threshold must be between 0 and 1".into(),
        ));
    }
    if observations.iter().any(|o| {
        !o.confidence.is_finite()
            || !(0.0..=1.0).contains(&o.confidence)
            || !o.elapsed_ms.is_finite()
            || o.elapsed_ms < 0.0
    }) {
        return Err(DecisionError::InvalidRequest(
            "invalid observation confidence or latency".into(),
        ));
    }
    let n = observations.len();
    let correct = observations
        .iter()
        .filter(|o| o.choice == o.expected)
        .count();
    let accepted = observations
        .iter()
        .filter(|o| o.confidence >= threshold)
        .count();
    let accepted_correct = observations
        .iter()
        .filter(|o| o.confidence >= threshold && o.choice == o.expected)
        .count();
    let ratio = |a: usize, b: usize| {
        if b == 0 {
            None
        } else {
            Some(a as f64 / b as f64)
        }
    };
    let mean_elapsed_ms = if n == 0 {
        None
    } else {
        Some(observations.iter().map(|o| o.elapsed_ms).sum::<f64>() / n as f64)
    };
    Ok(Report {
        cases: n,
        correct,
        accuracy: ratio(correct, n),
        confidence_threshold: threshold,
        accepted,
        coverage: ratio(accepted, n),
        accepted_accuracy: ratio(accepted_correct, accepted),
        mean_elapsed_ms,
        observations,
    })
}

pub fn validate_case(case: &Case) -> Result<(), DecisionError> {
    validate_request(&case.request)?;
    if case.id.trim().is_empty() || !case.request.options.iter().any(|o| o.name == case.expected) {
        return Err(DecisionError::InvalidRequest(
            "case needs an id and an expected option".into(),
        ));
    }
    Ok(())
}
