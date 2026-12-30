//! Recodeing as an Agent Client Protocol (ACP) agent, so editors such as Zed and T3 Code can
//! drive it over stdio.
//!
//! [`serve_stdio`] answers `initialize`, `authenticate`, `session/new`, `session/load`,
//! `session/prompt` and `session/cancel` on stdin and stdout, until stdin closes. Each session
//! runs one [`recode_agent::Agent`], built by the caller's [`SessionFactory`], through the same
//! interactive turn the terminal UI uses: text and thinking deltas become message and thought
//! chunks, tool calls become ACP tool calls, and every gated action becomes a
//! `session/request_permission` that only a selected "Allow" lets run.
//!
//! Every use of the `agent-client-protocol` SDK in Recodeing's code is in this crate, so a
//! change of SDK touches one crate.
//!
//! # Limits
//!
//! - Protocol version 1 only. No session list, `session/resume`, modes or config options.
//! - `session/load` shows what was said and done, not notices or permission questions, and a
//!   `patch` applied by its review ID alone comes back without its diff.
//! - `/undo` and `/redo` are the only commands offered to the client.
//! - Prompts take text and resource links. Images, audio and embedded resources are refused,
//!   because they are not advertised.
//! - MCP servers the client passes in `session/new` are not started; one stderr line says so.
//! - The client's `fs/*` and `terminal/*` methods are not used: Recodeing reads files from disk,
//!   so unsaved editor buffers are not visible to it.
//! - The choice tool is off, so the model asks questions in plain text.
//! - Compaction, notices and usage meters are not sent to the client; notices go to stderr.
//! - After a turn ends with anything but `end_turn` or `cancelled`, the session takes no more
//!   prompts, as in every Recodeing front end; start a new session.

mod commands;
mod error;
mod mapping;
mod permission;
mod prompt;
mod replay;
mod server;
mod session;

pub use error::AcpError;
pub use server::{
    BoxFuture, OpenError, OpenedSession, ReopenedSession, SETUP_FLAG, SETUP_METHOD_ID,
    SessionFactory, serve_stdio,
};
