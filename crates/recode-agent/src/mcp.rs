//! Opt-in MCP tools for the agent loop. The caller owns and starts the hub.

use crate::{AgentError, require_clean};
use async_trait::async_trait;
use recode_core::config::Settings;
use recode_core::{
    Answer, Block, Channel, Effect, Host, HostError, OverdubReport, OverdubRequest, Question,
    TakeOp, Tool, ToolProgress, ToolSource, ToolSpec,
};
use recode_mcp::{Hub, McpTool};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const MAX_TOOLS: usize = 64;
const MAX_SPECS_BYTES: usize = 1024 * 1024;

/// The exact handles and definitions offered for a turn. Never resolve a name again at dispatch.
pub(super) struct Snapshot {
    pub specs: Vec<ToolSpec>,
    pub external: HashMap<String, McpTool>,
}

impl Snapshot {
    pub fn capture(mut specs: Vec<ToolSpec>, hub: Option<&Hub>) -> Result<Self, AgentError> {
        let mut external = HashMap::new();
        let mut names: HashSet<String> = specs.iter().map(|spec| spec.name.clone()).collect();
        if let Some(hub) = hub {
            let tools = hub.ready_tools().map_err(|_| {
                AgentError::Session(
                    "an MCP server or its tool list is not ready; inspect the hub status before continuing".into(),
                )
            })?;
            if tools.len() > MAX_TOOLS {
                return Err(AgentError::Session(format!(
                    "the MCP tool catalog exceeds the limit of {MAX_TOOLS} tools"
                )));
            }
            let mut size = 0usize;
            for tool in tools {
                let spec = tool.spec();
                if spec.deferred {
                    return Err(AgentError::Session(
                        "deferred MCP tools are not supported by this agent; change the server settings before continuing".into(),
                    ));
                }
                if !recode_core::tool::valid_tool_name(&spec.name)
                    || spec.effect != Effect::NonIdempotentEffect
                    || !matches!(&spec.source, ToolSource::Mcp { server } if server == tool.server())
                    || !names.insert(spec.name.clone())
                {
                    return Err(AgentError::Session(
                        "the MCP tool catalog is invalid or has a duplicate name".into(),
                    ));
                }
                let value = serde_json::to_value(&spec)?;
                require_clean(&value)?;
                size = size.saturating_add(serde_json::to_vec(&value)?.len());
                if size > MAX_SPECS_BYTES {
                    return Err(AgentError::Session(
                        "the MCP tool catalog is too large to send to the model".into(),
                    ));
                }
                external.insert(spec.name.clone(), tool);
                specs.push(spec);
            }
        }
        Ok(Self { specs, external })
    }
}

/// The agent does not yet expose server-initiated questions, progress, or host operations.
pub(super) struct McpHost;

#[async_trait]
impl Host for McpHost {
    fn progress(&self, _call_id: &str, _update: ToolProgress) {}

    fn settings(&self) -> Arc<Settings> {
        Arc::new(Settings::default())
    }

    async fn ask(&self, _question: Question) -> Answer {
        Answer::Unavailable
    }

    async fn overdub(&self, _request: OverdubRequest) -> Result<OverdubReport, HostError> {
        Err(HostError::Unsupported(
            "MCP host overdubs are unavailable".into(),
        ))
    }

    async fn take_op(&self, _op: TakeOp) -> Result<Value, HostError> {
        Err(HostError::Unsupported(
            "MCP host take operations are unavailable".into(),
        ))
    }

    async fn complete(
        &self,
        _channel: Channel,
        _system: &str,
        _parts: Vec<Block>,
        _max_output_tokens: u32,
    ) -> Result<String, HostError> {
        Err(HostError::Unsupported(
            "MCP host model calls are unavailable".into(),
        ))
    }
}
