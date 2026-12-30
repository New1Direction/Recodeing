//! Shared types and traits for Recodeing.
//!
//! This crate is the contract every other crate compiles against. It does no I/O: no files, no
//! network, no clock except where a caller passes one in. Anything with an effect lives behind a
//! trait defined here (`Provider`, `Tool`, `Host`) and is implemented elsewhere.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`names`] | Product name, binary name, directory names, env prefix. Rename here. |
//! | [`ids`] | Take, message and run identifiers. |
//! | [`content`] | Messages and the blocks inside them. |
//! | [`model`] | Model requests, stream events, usage, the `Provider` trait. |
//! | [`tool`] | Tool specs, tool output, the `Tool` trait. |
//! | [`host`] | What a tool may ask of the agent that is running it. |
//! | [`event`] | What the agent tells a front end, and what a front end tells the agent. |
//! | [`gain`] | Gain and tempo. |
//! | [`config`] | The typed settings tree. |
//! | [`booth_platform`] | What this system's command booth can promise. |
//! | [`paths`] | Where settings, data and cache live. |
//! | [`home_folder`] | What differs when the project is the person's home folder. |
//! | [`spend_ceiling`] | The spend ceiling an environment variable gives, or a person on a page. |
//! | [`dollars`] | How an amount of dollars is written for people, and read from them. |
//! | [`error`] | Stable error codes. |

pub mod booth_platform;
pub mod checklist;
pub mod config;
pub mod content;
pub mod decision;
pub mod dollars;
pub mod error;
pub mod event;
pub mod gain;
pub mod home_folder;
pub mod host;
pub mod ids;
pub mod model;
pub mod names;
pub mod paths;
pub mod riff_config;
pub mod sandbox;
pub mod spend_ceiling;
pub mod theme;
pub mod tool;
#[cfg(feature = "labs")]
pub mod walkaway;
pub mod work_mode;

pub use content::{Block, ImageSource, Message, MessageKind, MessageMeta, Origin, Part, Role};
pub use decision::{
    Decider, Decision, DecisionError, DecisionOption, DecisionRequest, DecisionUsage,
};
pub use error::{Coded, CoreError};
pub use event::{AgentCommand, AgentEvent, Delivery, GateVerdict, NoticeLevel};
pub use gain::{Channel, Effort, Gain, Tempo};
pub use host::{
    Answer, Host, HostError, OverdubReport, OverdubRequest, Question, QuestionKind, TakeOp,
};
pub use ids::{MessageId, RunId, TakeId};
pub use model::{
    Completion, EventStream, LlmError, ModelCaps, ModelRef, ModelRequest, Provider, ServerTool,
    StopReason, StreamEvent, SystemPart, Usage,
};
pub use tool::{
    CallFacts, Display, Effect, Tool, ToolCall, ToolCx, ToolOutput, ToolProgress, ToolSource,
    ToolSpec,
};

/// Re-exported so every crate cancels work the same way.
pub use tokio_util::sync::CancellationToken;
