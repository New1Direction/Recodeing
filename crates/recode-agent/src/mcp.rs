//! Opt-in MCP tools for the agent loop. The caller owns and starts the hub.
//!
//! The first few tools are sent with every request. A larger catalog is held back: the model finds
//! those tools with `find_mcp_tools` and calls them through `use_mcp_tool`. Both are always described in
//! the same words, so finding a tool never changes the tool list, which comes first in a request, and the
//! provider's prompt cache still holds. [`Snapshot::named`] turns such a call into a call of the tool
//! itself before anything records, checks or shows it.

use crate::agent::ToolChoice;
use crate::{Agent, AgentError, require_clean};
use async_trait::async_trait;
use recode_core::config::Settings;
use recode_core::{
    Answer, Block, Channel, Effect, Host, HostError, Message, OverdubReport, OverdubRequest,
    Question, TakeOp, Tool, ToolCall, ToolProgress, ToolSource, ToolSpec,
};
use recode_mcp::{Hub, McpError, McpTool};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

const MAX_TOOLS: usize = 64;
const MAX_SPECS_BYTES: usize = 1024 * 1024;
const INLINE_MCP_TOOLS: usize = 8;
const INLINE_MCP_BYTES: usize = 4 * 1024;

/// A small schema declaration is not a credential value. Keep this deliberately narrow: fields
/// such as `default`, `const`, `enum`, and `examples` can contain actual values and must not be
/// exempted from the ordinary metadata scan.
fn simple_sensitive_field(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    fields.get("type").and_then(Value::as_str) == Some("string")
        && fields.iter().all(|(key, value)| match key.as_str() {
            "type" => value.as_str() == Some("string"),
            "title" | "description" => value.is_string(),
            "format" => value.as_str() == Some("password"),
            "writeOnly" | "readOnly" | "deprecated" => value.is_boolean(),
            "minLength" | "maxLength" => value.as_u64().is_some(),
            _ => false,
        })
        && require_clean(value).is_ok()
}

/// Mask only safe property declarations in a copy used for redaction checks. Walk schema-bearing
/// keywords, not arbitrary objects: an example or default can itself look like a schema.
fn prepare_schema_scan(schema: &mut Value) {
    let mut pending = vec![schema];
    while let Some(node) = pending.pop() {
        let Some(fields) = node.as_object_mut() else {
            continue;
        };
        for (keyword, value) in fields {
            match keyword.as_str() {
                "properties" => {
                    if let Some(properties) = value.as_object_mut() {
                        for (name, declaration) in properties {
                            if recode_tape::redact::is_sensitive_key(name)
                                && simple_sensitive_field(declaration)
                            {
                                *declaration = Value::Null;
                            } else {
                                pending.push(declaration);
                            }
                        }
                    }
                }
                "$defs" | "definitions" | "dependentSchemas" | "patternProperties"
                | "dependencies" => {
                    if let Some(schemas) = value.as_object_mut() {
                        pending.extend(schemas.values_mut());
                    }
                }
                "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                    if let Some(schemas) = value.as_array_mut() {
                        pending.extend(schemas);
                    }
                }
                "items" => match value {
                    Value::Array(schemas) => pending.extend(schemas),
                    _ => pending.push(value),
                },
                "additionalProperties"
                | "additionalItems"
                | "contains"
                | "propertyNames"
                | "not"
                | "if"
                | "then"
                | "else"
                | "unevaluatedProperties"
                | "unevaluatedItems"
                | "contentSchema" => pending.push(value),
                _ => {}
            }
        }
    }
}

/// Apply the same narrow schema rule when checking a whole model request before it is hashed.
/// Only schemas belonging to MCP tools are changed in this scan copy.
pub(super) fn prepare_request_scan(request: &mut Value) {
    let Some(tools) = request.get_mut("tools").and_then(Value::as_array_mut) else {
        return;
    };
    for tool in tools {
        let is_mcp = tool
            .get("source")
            .and_then(|source| source.get("kind"))
            .and_then(Value::as_str)
            == Some("mcp");
        if is_mcp && let Some(schema) = tool.get_mut("input_schema") {
            prepare_schema_scan(schema);
        }
    }
}

/// The exact handles and definitions offered for a turn. Never resolve a name again at dispatch.
pub(super) struct Snapshot {
    pub specs: Vec<ToolSpec>,
    pub external: HashMap<String, McpTool>,
    /// The person switched `use_mcp_tool` off, so no tool is reached through it.
    way_is_off: bool,
    changes: Option<tokio::sync::watch::Receiver<u64>>,
}

pub(super) fn find_mcp_tools_spec() -> ToolSpec {
    ToolSpec::builtin(
        "find_mcp_tools",
        "Search the MCP tools that are not listed here, by keyword in name or description. Returns their descriptions and inputs; call one with `use_mcp_tool`.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Case-insensitive keyword filter (empty string lists available deferred MCP tools)."
                }
            },
            "additionalProperties": false
        }),
        Effect::ReadOnly,
    )
}

pub(super) fn use_mcp_tool_spec() -> ToolSpec {
    ToolSpec::builtin(
        "use_mcp_tool",
        "Call an MCP tool that `find_mcp_tools` returned, with the input described there.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "tool": {"type": "string", "description": "The tool's full name, such as `mcp__server__tool`."},
                "input": {"type": "object"}
            },
            "required": ["tool", "input"],
            "additionalProperties": false
        }),
        Effect::NonIdempotentEffect,
    )
}

impl Snapshot {
    /// The calls a reply asks for, each as [`Snapshot::named`] gives it.
    pub fn calls_in(&self, reply: &Message) -> Vec<ToolCall> {
        let calls = reply.tool_calls().into_iter();
        calls.map(|call| self.named(call)).collect()
    }

    /// The call to record, check and run for what the model asked: a `use_mcp_tool` call becomes a
    /// call of the MCP tool it names. Only MCP tools are reached this way. Any other name leaves the
    /// call as it is, and it is answered with an error.
    fn named(&self, call: ToolCall) -> ToolCall {
        if call.name != "use_mcp_tool" || self.way_is_off {
            return call;
        }
        let Some(name) = call.input.get("tool").and_then(Value::as_str) else {
            return call;
        };
        // An unknown name with this beginning may belong to a server that is turned off, and is
        // answered as such.
        let may_be_off = name.starts_with("mcp__") && recode_core::tool::valid_tool_name(name);
        if !self.external.contains_key(name) && !may_be_off {
            return call;
        }
        let input = match call.input.get("input") {
            // Some models send the input as text.
            Some(Value::String(text)) => {
                serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))
            }
            Some(input) => input.clone(),
            None => Value::Object(serde_json::Map::new()),
        };
        ToolCall {
            name: name.to_string(),
            input,
            ..call
        }
    }

    /// Keep each reply bound to the catalog the model saw. Refresh only before the next
    /// request, including when an already-running MCP server changes its listing.
    pub(super) fn changed(&self) -> bool {
        self.changes
            .as_ref()
            .is_some_and(|rx| rx.has_changed().unwrap_or(true))
    }

    /// On a large catalog, a newly listed name that sorts early must not displace the
    /// tools already in the prompt. Only reuse *placement*. Definitions, permissions and
    /// dispatch handles always come from the fresh, validated snapshot.
    pub(super) fn refresh(&mut self, mut next: Self) -> Result<(), AgentError> {
        let can_search = |snapshot: &Self| {
            ["find_mcp_tools", "use_mcp_tool"].iter().all(|name| {
                snapshot
                    .specs
                    .iter()
                    .any(|spec| spec.name == *name && !spec.deferred)
            })
        };
        if can_search(self) && can_search(&next) {
            let inline: HashSet<_> = self
                .specs
                .iter()
                .filter(|s| !s.deferred && matches!(s.source, ToolSource::Mcp { .. }))
                .map(|s| s.name.as_str())
                .collect();
            let mut used = 0;
            for spec in next
                .specs
                .iter_mut()
                .filter(|s| matches!(s.source, ToolSource::Mcp { .. }))
            {
                spec.deferred = !inline.contains(spec.name.as_str());
                if !spec.deferred {
                    used += serde_json::to_vec(&spec)?.len();
                    spec.deferred = used > INLINE_MCP_BYTES;
                }
            }
        }
        *self = next;
        Ok(())
    }

    /// `off` names servers this conversation turned off: their tools are left out and their
    /// state is not checked. `choice` leaves out the tools that the settings switch off.
    pub fn capture(
        mut specs: Vec<ToolSpec>,
        hub: Option<&Hub>,
        off: &BTreeSet<String>,
        choice: &ToolChoice,
    ) -> Result<Self, AgentError> {
        let riff_tools = Agent::riff_tool_names();
        specs.retain(|spec| match spec.name.as_str() {
            "use_riff_tool" => choice.keeps_way("use_riff_tool", &riff_tools),
            // A research helper has some of them under their own names.
            name if riff_tools.contains(&name) => choice.keeps_behind("use_riff_tool", name),
            name => choice.keeps(name),
        });
        let mut external = HashMap::new();
        let mut names: HashSet<String> = specs.iter().map(|spec| spec.name.clone()).collect();
        // Subscribe before the snapshot so an intervening change cannot be lost.
        let changes = hub.map(Hub::subscribe);
        let mut deferred_any = false;
        if let Some(hub) = hub {
            let mut tools = hub.ready_tools_except(off).map_err(catalog_error)?;
            tools.retain(|tool| choice.keeps_behind("use_mcp_tool", &tool.spec().name));
            if tools.len() > MAX_TOOLS {
                return Err(AgentError::Session(format!(
                    "the MCP tool catalog exceeds the limit of {MAX_TOOLS} tools"
                )));
            }
            let mut size = 0usize;
            let mut mcp_count = 0usize;
            for tool in tools {
                let mut spec = tool.spec();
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
                let mut scan_value = value.clone();
                if let Some(schema) = scan_value.get_mut("input_schema") {
                    prepare_schema_scan(schema);
                }
                require_clean(&scan_value)?;
                size = size.saturating_add(serde_json::to_vec(&value)?.len());
                if size > MAX_SPECS_BYTES {
                    return Err(AgentError::Session(
                        "the MCP tool catalog is too large to send to the model".into(),
                    ));
                }
                mcp_count += 1;
                if mcp_count > INLINE_MCP_TOOLS || size > INLINE_MCP_BYTES {
                    spec.deferred = true;
                    deferred_any = true;
                }
                external.insert(spec.name.clone(), tool);
                specs.push(spec);
            }
        }
        if deferred_any && !names.contains("find_mcp_tools") {
            let behind: Vec<&str> = external.keys().map(String::as_str).collect();
            let ways = [find_mcp_tools_spec(), use_mcp_tool_spec()].into_iter();
            specs.extend(ways.filter(|way| choice.keeps_way(&way.name, &behind)));
        }
        Ok(Self {
            specs,
            external,
            way_is_off: choice.is_off("use_mcp_tool"),
            changes,
        })
    }
}

fn catalog_error(error: McpError) -> AgentError {
    let reason = match &error {
        McpError::NotReady { state, .. } if state == "awaiting-trust" => {
            "project MCP trust is no longer valid"
        }
        McpError::NotReady { state, .. } if state == "awaiting-approval" => {
            "a project MCP server approval is no longer valid"
        }
        McpError::NotReady { state, .. } if state == "project trust could not be verified" => {
            "project MCP trust could not be verified"
        }
        McpError::NotReady { state, .. } if state == "project approval could not be verified" => {
            "a project MCP server approval could not be verified"
        }
        _ => "inspect the hub status before continuing",
    };
    AgentError::Session(format!(
        "an MCP server or its tool list is not ready: {reason}"
    ))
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
