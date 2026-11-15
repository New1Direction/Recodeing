//! What a tool may ask of the agent that is running it.
//!
//! Tools live in `recode-tools` and must not depend on the agent loop. Anything a tool needs from
//! the loop (start an overdub, ask the person a question, talk to another take, borrow a model for
//! a side job) goes through this trait, which the agent implements.

use crate::config::Settings;
use crate::error::Coded;
use crate::gain::Channel;
use crate::ids::TakeId;
use crate::tool::ToolProgress;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// Distinguishes a permission decision from a question about the person's preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    /// A permission gate decision. Older serialized questions default to this kind.
    #[default]
    Permission,
    /// A model or tool asking the person to choose or provide text.
    Choice,
}

impl QuestionKind {
    fn is_permission(&self) -> bool {
        *self == Self::Permission
    }
}

/// A question put to the person at the keyboard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Omitted for permission questions for compatibility with older serialized data.
    #[serde(default, skip_serializing_if = "QuestionKind::is_permission")]
    pub kind: QuestionKind,
    pub title: String,
    /// Markdown shown under the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Two to five choices. Empty means free text.
    #[serde(default)]
    pub options: Vec<String>,
    /// Let the person type something that is not in `options`.
    #[serde(default)]
    pub allow_other: bool,
}

/// The reply to a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    /// One of the options, or the text typed.
    Chose { value: String },
    /// The person closed the question without answering.
    Dismissed,
    /// Nobody can answer: one-shot mode, or an overdub with no one watching.
    Unavailable,
}

/// A job handed to a helper agent with its own context.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverdubRequest {
    /// A few words shown to the person, for example `Find the retry logic`.
    pub description: String,
    /// The whole brief. The helper knows nothing else.
    pub prompt: String,
    /// A named player to run as. `None` means the take's own model and tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<String>,
    /// Do not wait. The report arrives later as a message in the take.
    #[serde(default)]
    pub background: bool,
    /// Continue an earlier overdub, keeping its context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
}

/// What a helper agent hands back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverdubReport {
    /// Pass this as `resume` to give the same helper another job.
    pub id: String,
    /// The helper's final message. Empty for a background overdub that has only just started.
    pub text: String,
    /// The helper ended normally. This is the helper's claim, not proof the work is right.
    pub ok: bool,
    /// Still running in the background.
    #[serde(default)]
    pub running: bool,
}

/// Operations on other takes (crosstalk, playback, reel search).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TakeOp {
    /// Start another take. Returns `{"take": "<id>"}` at once.
    Start {
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gain: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        player: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// Send a message to another take.
    Message { take: TakeId, text: String },
    /// `{"state": "idle|running|waiting|error", "title", "last_message"}`.
    Status { take: TakeId },
    /// Block until every listed take is idle, or the timeout passes.
    Wait { takes: Vec<TakeId>, timeout_ms: u64 },
    /// Search the reel. Returns `{"takes": [{"id", "title", "updated_ms", "snippet"}]}`.
    Find { query: String, limit: u32 },
    /// Read another take and answer a question about it. Returns `{"answer": "..."}`.
    Playback { take: TakeId, question: String },
}

/// Why a host call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("this agent cannot do that: {0}")]
    Unsupported(String),
    #[error("overdubs may not start overdubs more than {limit} deep")]
    TooDeep { limit: u8 },
    #[error("no take with id `{0}`")]
    NoSuchTake(String),
    #[error("no player named `{0}`")]
    NoSuchPlayer(String),
    #[error("the operation was cancelled")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

impl Coded for HostError {
    fn code(&self) -> &'static str {
        match self {
            HostError::Unsupported(_) => "unsupported",
            HostError::TooDeep { .. } => "overdub_too_deep",
            HostError::NoSuchTake(_) => "no_such_take",
            HostError::NoSuchPlayer(_) => "no_such_player",
            HostError::Cancelled => "cancelled",
            HostError::Failed(_) => "host_failed",
        }
    }
}

/// The agent, as a tool sees it.
#[async_trait]
pub trait Host: Send + Sync {
    /// Forward live output from a running tool to front ends. Must not block.
    fn progress(&self, call_id: &str, update: ToolProgress);

    /// The settings in force for this take.
    fn settings(&self) -> Arc<Settings>;

    /// Ask the person a question and wait for the answer.
    async fn ask(&self, question: Question) -> Answer;

    /// Run a helper agent.
    async fn overdub(&self, request: OverdubRequest) -> Result<OverdubReport, HostError>;

    /// Act on other takes.
    async fn take_op(&self, op: TakeOp) -> Result<Value, HostError>;

    /// One short request to the model routed for `channel`, with no tools. For side jobs such as
    /// describing an image or condensing a web page. `parts` is the user content.
    async fn complete(
        &self,
        channel: Channel,
        system: &str,
        parts: Vec<crate::content::Block>,
        max_output_tokens: u32,
    ) -> Result<String, HostError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_ops_serialize_with_an_op_tag() {
        let op = TakeOp::Find {
            query: "label:bug retry".into(),
            limit: 5,
        };
        let value = serde_json::to_value(&op).unwrap();
        assert_eq!(value["op"], "find");
        assert_eq!(value["limit"], 5);
    }

    #[test]
    fn answers_distinguish_dismissed_from_unavailable() {
        assert_ne!(Answer::Dismissed, Answer::Unavailable);
        assert_eq!(
            serde_json::to_value(Answer::Chose {
                value: "yes".into()
            })
            .unwrap()["kind"],
            "chose"
        );
    }

    #[test]
    fn question_kind_preserves_older_permission_questions() {
        let value =
            serde_json::json!({"title":"Allow?", "options":["Yes","No"], "allow_other":false});
        let question: Question = serde_json::from_value(value).unwrap();
        assert_eq!(question.kind, QuestionKind::Permission);
        assert!(
            serde_json::to_value(&question)
                .unwrap()
                .get("kind")
                .is_none()
        );
        let choice = Question {
            kind: QuestionKind::Choice,
            ..question
        };
        assert_eq!(serde_json::to_value(choice).unwrap()["kind"], "choice");
    }
}
