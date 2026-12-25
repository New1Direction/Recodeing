//! One MCP tool as an ordinary [`recode_core::Tool`].

use crate::hub::Hub;
use async_trait::async_trait;
use recode_core::{Tool, ToolCx, ToolOutput, ToolSpec};
use serde_json::Value;
use std::sync::Arc;

/// A tool offered by an MCP server, callable like any built-in tool.
///
/// It keeps the server, remote name and offered definition. A server restart or a change notice
/// invalidates its old handles: obtain a fresh list before calling again. If its server has since
/// stopped, the call returns an error output saying so.
///
/// [`Tool::facts`] is left at its default: an outside tool cannot say what it will touch, and
/// the gate treats it as unknown.
#[derive(Clone)]
pub struct McpTool {
    hub: Hub,
    spec: ToolSpec,
    server: String,
    tool: String,
    revision: u64,
}

impl McpTool {
    pub(crate) fn new(hub: Hub, spec: ToolSpec, server: &str, tool: &str, revision: u64) -> Self {
        Self {
            hub,
            spec,
            server: server.to_string(),
            tool: tool.to_string(),
            revision,
        }
    }

    /// The name of the server this tool belongs to, as written in settings.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Whether calling this tool would start its server first.
    pub fn starts_server(&self) -> bool {
        self.hub.starts_on_call(&self.server)
    }

    /// The server's own name for the tool, before sanitizing.
    pub fn remote_name(&self) -> &str {
        &self.tool
    }
}

impl std::fmt::Debug for McpTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpTool")
            .field("name", &self.spec.name)
            .field("server", &self.server)
            .field("tool", &self.tool)
            .finish()
    }
}

#[async_trait]
impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    async fn call(&self, input: Value, cx: &ToolCx) -> ToolOutput {
        self.hub
            .call_registered(
                &self.server,
                &self.tool,
                &self.spec,
                self.revision,
                input,
                cx,
            )
            .await
    }
}

/// Every MCP tool the hub offers right now, sorted by name, ready to register next to the
/// built-in tools. Call it again after [`Hub::subscribe`] reports a change.
pub fn tools(hub: &Hub) -> Vec<Arc<dyn Tool>> {
    hub.tools()
        .into_iter()
        .map(|tool| Arc::new(tool) as Arc<dyn Tool>)
        .collect()
}
