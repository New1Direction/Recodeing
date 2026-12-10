//! Opt-in MCP tools for the agent loop. The caller owns and starts the hub.

use crate::{AgentError, require_clean};
use async_trait::async_trait;
use recode_core::config::Settings;
use recode_core::{
    Answer, Block, Channel, Effect, Host, HostError, OverdubReport, OverdubRequest, Question,
    TakeOp, Tool, ToolProgress, ToolSource, ToolSpec,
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
}

pub(super) fn find_mcp_tools_spec() -> ToolSpec {
    ToolSpec::builtin(
        "find_mcp_tools",
        "Search deferred MCP tools by keyword in name or description and activate matching tools for the next steps in this turn.",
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

impl Snapshot {
    /// `off` names servers this conversation turned off: their tools are left out and their
    /// state is not checked.
    pub fn capture(
        mut specs: Vec<ToolSpec>,
        hub: Option<&Hub>,
        off: &BTreeSet<String>,
    ) -> Result<Self, AgentError> {
        let mut external = HashMap::new();
        let mut names: HashSet<String> = specs.iter().map(|spec| spec.name.clone()).collect();
        let mut deferred_any = false;
        if let Some(hub) = hub {
            let tools = hub.ready_tools_except(off).map_err(catalog_error)?;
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
            specs.push(find_mcp_tools_spec());
        }
        Ok(Self { specs, external })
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
