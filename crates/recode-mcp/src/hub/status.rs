//! Where each server stands, and the listings that say so.

use super::{Hub, Slot, State};
use crate::client::ServerIdentity;
use crate::config::{self, Origin, Transport};
use crate::error::McpError;
use crate::util::lock;
use recode_core::ToolSpec;

/// Where one server stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    /// Switched off in settings.
    Disabled,
    /// Project MCP settings require separate project trust.
    AwaitingTrust,
    /// A project server that has not been approved, or whose definition changed since it was.
    AwaitingApproval,
    /// Not running: never started, or stopped on purpose.
    Stopped,
    /// Not started yet. The tools it listed last time are offered, and a call to one starts it.
    OnDemand,
    /// Connecting and listing tools.
    Starting,
    /// Connected. Its tools are offered.
    Ready,
    /// A remote server that wants an OAuth login. `authorization_url` is filled in once
    /// [`Hub::login`] has started the flow and is the page the person must open.
    NeedsLogin { authorization_url: Option<String> },
    /// Not usable. [`ServerStatus::error`] says why.
    Failed,
}

impl ServerState {
    /// A stable kebab-case name, for listings and scripts.
    pub fn as_str(&self) -> &'static str {
        match self {
            ServerState::Disabled => "disabled",
            ServerState::AwaitingTrust => "awaiting-trust",
            ServerState::AwaitingApproval => "awaiting-approval",
            ServerState::Stopped => "stopped",
            ServerState::OnDemand => "on-demand",
            ServerState::Starting => "starting",
            ServerState::Ready => "ready",
            ServerState::NeedsLogin { .. } => "needs-login",
            ServerState::Failed => "failed",
        }
    }
}

/// One server, as a status listing shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerStatus {
    pub name: String,
    pub origin: Origin,
    /// `None` when the definition names neither a command nor a URL, or both.
    pub transport: Option<Transport>,
    pub state: ServerState,
    /// Why the server is not ready, when it is not.
    pub error: Option<McpError>,
    /// The names the model sees for this server's tools, sorted.
    pub tools: Vec<String>,
    /// Things that were left out and why: a tool with an unusable schema, a name that could not
    /// be made unique.
    pub warnings: Vec<String>,
    /// What the server said about itself, once connected.
    pub identity: Option<ServerIdentity>,
    /// The end of a local server's stderr. Diagnostics only.
    pub stderr_tail: String,
    /// The approval fingerprint, or `None` if the definition contains credential-like text.
    pub fingerprint: Option<String>,
    /// How the server's process ended the last time it was stopped.
    pub last_exit: Option<String>,
    /// Whether its tools are offered through `find_tools` instead of up front.
    pub deferred: bool,
}

impl Hub {
    /// Every configured server, sorted by name, with its state, last error and tools.
    pub fn status(&self) -> Vec<ServerStatus> {
        let state = lock(&self.inner.state);
        state
            .slots
            .iter()
            .map(|(name, slot)| Self::status_of(&state, name, slot))
            .collect()
    }

    /// One server's status.
    pub fn server_status(&self, name: &str) -> Option<ServerStatus> {
        let state = lock(&self.inner.state);
        state
            .slots
            .get(name)
            .map(|slot| Self::status_of(&state, name, slot))
    }

    fn status_of(state: &State, name: &str, slot: &Slot) -> ServerStatus {
        ServerStatus {
            name: name.to_string(),
            origin: slot.origin,
            transport: config::transport_of(&slot.def),
            state: slot.state.clone(),
            error: slot.error.clone(),
            tools: state
                .catalog
                .entries
                .iter()
                .filter(|entry| entry.server == name)
                .map(|entry| entry.spec.name.clone())
                .collect(),
            warnings: slot.warnings.clone(),
            identity: slot.identity.clone(),
            stderr_tail: match &slot.client {
                Some(client) => client.stderr_tail(),
                None => slot.stderr_tail.clone(),
            },
            fingerprint: config::fingerprint(name, &slot.def).ok(),
            last_exit: slot.last_exit.clone(),
            deferred: slot.def.deferred,
        }
    }

    /// The spec of every MCP tool on offer, sorted by name.
    pub fn specs(&self) -> Vec<ToolSpec> {
        lock(&self.inner.state)
            .catalog
            .entries
            .iter()
            .map(|entry| entry.spec.clone())
            .collect()
    }

    /// Which server and which of its tools a public name stands for: the reverse of
    /// `mcp__<server>__<tool>`, exact even when the name was sanitized or suffixed.
    pub fn resolve(&self, public_name: &str) -> Option<(String, String)> {
        let state = lock(&self.inner.state);
        let index = *state.catalog.by_name.get(public_name)?;
        let entry = state.catalog.entries.get(index)?;
        Some((entry.server.clone(), entry.tool.clone()))
    }
}
