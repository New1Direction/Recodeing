//! MCP client for Recodeing: tools from MCP servers appear to the agent as ordinary
//! [`recode_core::Tool`] values.
//!
//! The page for people building on this crate is `src/INTERFACE.md`.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`hub`] | [`Hub`]: every configured server, started, watched and offered as tools |
//! | [`tool`] | [`McpTool`], one MCP tool as a [`recode_core::Tool`], and [`tools`] |
//! | [`client`] | [`McpClient`], the small trait a connection is used through, and its data types |
//! | [`rmcp_client`] | The implementation of that trait on the official SDK |
//! | [`config`] | Checking one settings entry, expanding it, fingerprinting it |
//! | [`expand`] | `${NAME}` and `${NAME:-default}`, and [`Secrets`]: what was read, so it can be redacted |
//! | [`approval`] | Which project servers the person approved |
//! | [`trust`] | The person's trust in a project: its MCP settings, and its settings file's exact contents |
//! | [`naming`] | `mcp__<server>__<tool>` names that are valid, unique and stable |
//! | [`convert`] | MCP tool listings and results into `recode_core` specs and outputs |
//! | [`elicit`] | Answering a server that asks for input in the middle of a call |
//! | [`oauth`] | OAuth login for remote servers and the token files |
//! | [`error`] | [`McpError`] |
//!
//! Everything a server sends (tool descriptions, results, resources, prompts, instructions) is
//! outside content. This crate labels it and passes it on as data; nothing in it is acted on.

pub mod approval;
pub mod client;
pub mod config;
pub mod convert;
pub mod elicit;
pub mod error;
pub mod expand;
pub mod hub;
pub mod naming;
pub mod oauth;
pub mod rmcp_client;
pub mod saved_tools;
pub mod server;
pub mod tool;
pub mod trust;
mod util;

pub use approval::{Approval, Approvals};
pub use client::{
    Asker, CallOptions, CallResult, ClientEvent, Connector, Content, EventSink, HostAsker,
    McpClient, PromptArgument, PromptInfo, PromptMessage, PromptResult, ResourceContent,
    ResourceInfo, ServerIdentity, ToolHints, ToolInfo,
};
pub use config::{HttpTarget, Origin, StdioTarget, Target, Transport, fingerprint};
pub use convert::OutputLimits;
pub use error::McpError;
pub use expand::{EnvReader, Secrets, process_env};
pub use hub::{Hub, HubOptions, ServerState, ServerStatus};
pub use oauth::LoginOptions;
pub use rmcp_client::RmcpConnector;
pub use tool::{McpTool, tools};
pub use trust::ProjectTrust;
