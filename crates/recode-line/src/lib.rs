//! Line out: the `recode-line@v1` JSON stream for scripts, in and out.
//!
//! One-shot mode (`recode -x`) can describe what the agent does as one JSON object per line on
//! stdout, and can take user messages as one JSON object per line on stdin. This crate is the
//! conversion layer between that wire format and the types every front end shares:
//!
//! | Direction | From | To | With |
//! | --- | --- | --- | --- |
//! | out | [`recode_core::AgentEvent`] | [`OutMessage`] lines | [`Encoder`] |
//! | in | input lines | [`recode_core::AgentCommand`] | [`Decoder`], [`CommandReader`] |
//!
//! The format is specified in `spec/recode-line-v1.md`. Its top-level shapes (`system`/`init`,
//! `assistant`, `user`, `result`, `stream_event`) are those of the stream-json format other
//! coding agents write, so existing tooling can parse the stream. What that format lacks (gate
//! verdicts, the meter, bounce, notices, overdubs, questions) is written as `system` messages
//! with their own `subtype`, which a reader of the common format skips.
//!
//! The crate does no I/O except in [`io`]: helpers that write a message as one line to any
//! [`std::io::Write`] and read lines from any [`std::io::BufRead`]. Those block; the encoder and
//! the decoder themselves are plain synchronous state machines that are safe to call from async
//! code.
//!
//! ```
//! use recode_core::{AgentEvent, Gain, TakeId};
//! use recode_line::{Encoder, EncoderOptions, SessionInfo, write_messages};
//!
//! let mut encoder = Encoder::new(EncoderOptions::default(), SessionInfo::default());
//! let mut stdout = Vec::new();
//! let opened = AgentEvent::TakeOpened {
//!     take: TakeId::new(),
//!     gain: Gain::Warm,
//!     model: "mock/echo".into(),
//!     cwd: "/work".into(),
//!     title: None,
//!     resumed: false,
//! };
//! write_messages(&mut stdout, &encoder.encode(&opened)).unwrap();
//! write_messages(&mut stdout, &encoder.finish(42)).unwrap();
//! assert_eq!(encoder.exit_code(), Some(0));
//! assert_eq!(String::from_utf8(stdout).unwrap().lines().count(), 2);
//! ```
//!
//! # Limits
//!
//! - The encoder trusts the agent's event order. It enforces `init` first, `result` last and
//!   once, and tool lines after their `assistant` line; it cannot repair anything else.
//! - An overdub is linked to the `tool_use` that started it only when that can be told for
//!   sure, because the event does not carry the call id: by the call's `description` input, or by
//!   being the only tool running. Otherwise the link is `null`; it is never a guess. See
//!   `Scope::claim` in `encode.rs`.
//! - A run that reported a failure in a turn stays failed for that turn, even if the agent also
//!   reports the turn as finished. Only the next turn clears it.
//! - Image and document bytes are checked for base64 shape on input, never decoded; the declared
//!   media type is not compared with the bytes.
//! - Tool progress (live stdout and stderr) is not written.

mod draft;
pub mod encode;
pub mod error;
pub mod input;
pub mod io;
pub mod message;

pub use encode::{
    CANCELLED_CODE, CONFIGURATION_CODES, Encoder, EncoderOptions, Failure, HOLD_LIMIT,
    MAX_TURNS_CODES, SessionInfo, stop_name,
};
pub use error::LineError;
pub use input::{
    Decoder, DecoderOptions, IN_TYPES, InBlock, InMessage, decode_line, parse_in_line,
    parse_unique_json,
};
pub use io::{
    CommandReader, DEFAULT_MAX_LINE_BYTES, in_line, to_line, write_message, write_messages,
};
pub use message::{
    AssistantBody, AssistantLine, ContentBlock, Delta, DraftBody, DraftRole, EXIT_ERROR, EXIT_OK,
    EXIT_USAGE, Init, MCP_STATUSES, McpServerInfo, MediaSource, MessageType, OUT_TYPES, OutMessage,
    OverdubStatus, Parsed, PermissionDenial, Refusal, ResultLine, ResultSubtype, SYSTEM_SUBTYPES,
    StreamEvent, StreamEventLine, SystemMessage, ToolMeta, ToolResultContent, UserBody, UserLine,
    Verdict, WireUsage, parse_out_line,
};

/// The protocol name and version: `recode-line@v1`.
pub const PROTOCOL: &str = recode_core::names::LINE_PROTOCOL;
