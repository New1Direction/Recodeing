//! A closed-choice decision. This is separate from the text-generating `Provider` contract.

use crate::Coded;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DecisionOption {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DecisionRequest {
    pub state: String,
    pub question: String,
    pub options: Vec<DecisionOption>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DecisionUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub model: String,
    pub choice: String,
    pub probabilities: BTreeMap<String, f64>,
    pub confidence: f64,
    pub usage: DecisionUsage,
    pub server_latency_ms: Option<f64>,
}

#[derive(Debug, thiserror::Error)]
pub enum DecisionError {
    #[error("invalid decision request: {0}")]
    InvalidRequest(String),
    #[error("invalid Decider endpoint: {0}")]
    InvalidEndpoint(String),
    #[error("Decider request failed: {0}")]
    Transport(String),
    #[error("Decider returned HTTP {0}")]
    Http(u16),
    #[error("invalid Decider response: {0}")]
    Protocol(String),
}

impl Coded for DecisionError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "decision_invalid_request",
            Self::InvalidEndpoint(_) => "decision_invalid_endpoint",
            Self::Transport(_) => "decision_transport",
            Self::Http(_) => "decision_http",
            Self::Protocol(_) => "decision_protocol",
        }
    }
}

#[async_trait]
pub trait Decider: Send + Sync {
    async fn decide(&self, request: &DecisionRequest) -> Result<Decision, DecisionError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_contract_round_trips_and_keeps_unknown_usage() {
        let decision = Decision {
            model: "example".into(),
            choice: "yes".into(),
            probabilities: BTreeMap::from([("yes".into(), 0.8), ("no".into(), 0.2)]),
            confidence: 0.6,
            usage: DecisionUsage {
                input_tokens: None,
                output_tokens: Some(0),
            },
            server_latency_ms: None,
        };
        let json = serde_json::to_string(&decision).unwrap();
        assert_eq!(serde_json::from_str::<Decision>(&json).unwrap(), decision);
        assert_eq!(
            DecisionError::Protocol("bad".into()).code(),
            "decision_protocol"
        );
    }
}
