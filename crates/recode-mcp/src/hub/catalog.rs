//! From the tools a server lists to the tools on offer: checked, filtered and named.

use super::{Catalog, Entry, Hub, NAME_IN_WARNING_BYTES, ServerState, State};
use crate::client::ToolInfo;
use crate::convert;
use crate::error::McpError;
use crate::naming;
use crate::util::clip;
use globset::GlobSet;
use serde_json::Value;
use std::collections::BTreeSet;

impl Hub {
    fn text_has_credential(text: &str) -> bool {
        !recode_tape::redact::redact_string(text).1.is_empty()
    }

    /// The ordinary redactor does not rewrite JSON keys. Refuse credential-like schema keys
    /// rather than changing the schema or sending such a key to a model.
    fn schema_has_credential_key(schema: &Value) -> bool {
        let mut pending = vec![schema];
        while let Some(value) = pending.pop() {
            match value {
                Value::Object(members) => {
                    for (key, value) in members {
                        if Self::text_has_credential(key) {
                            return true;
                        }
                        pending.push(value);
                    }
                }
                Value::Array(items) => pending.extend(items),
                _ => {}
            }
        }
        false
    }

    /// Check raw text before filtering, rewriting or shortening. A prefix or truncation could
    /// otherwise hide a recognizable credential from later scans.
    pub(super) fn checked_tool_metadata(
        server: &str,
        tools: Vec<ToolInfo>,
    ) -> Result<Vec<ToolInfo>, McpError> {
        if tools.iter().any(|tool| {
            Self::text_has_credential(&tool.name)
                || tool.title.as_deref().is_some_and(Self::text_has_credential)
                || tool
                    .description
                    .as_deref()
                    .is_some_and(Self::text_has_credential)
                || Self::schema_has_credential_key(&tool.input_schema)
        }) {
            return Err(McpError::SensitiveToolMetadata {
                server: recode_tape::redact::redact_string(server).0,
            });
        }
        Ok(tools)
    }

    pub(super) fn filtered(tools: Vec<ToolInfo>, filter: Option<&GlobSet>) -> Vec<ToolInfo> {
        let mut seen = BTreeSet::new();
        tools
            .into_iter()
            .filter(|tool| filter.is_none_or(|filter| filter.is_match(&tool.name)))
            // A server that lists the same name twice gets the first one; the name is the only
            // way to call it, so the second could never be reached.
            .filter(|tool| seen.insert(tool.name.clone()))
            .collect()
    }

    /// Work out every tool's public name and spec from the servers that are ready.
    pub(super) fn rebuild(state: &mut State) {
        let mut pairs = Vec::new();
        let mut sources = Vec::new();
        for (server, slot) in state.slots.iter_mut() {
            slot.warnings.clear();
            if !matches!(slot.state, ServerState::Ready | ServerState::OnDemand) {
                continue;
            }
            for tool in &slot.listed {
                // Check the schema first, so a tool that will be left out cannot force a suffix
                // onto a tool that stays.
                match convert::usable_schema(&tool.input_schema) {
                    Ok(_) => {
                        pairs.push((server.clone(), tool.name.clone()));
                        sources.push((tool.clone(), slot.def.deferred, slot.tool_revision));
                    }
                    Err(reason) => {
                        // The name is the server's own text and may be any length.
                        let shown = clip(&tool.name, NAME_IN_WARNING_BYTES);
                        tracing::warn!(%server, tool = %shown, "MCP tool left out: {reason}");
                        slot.warnings
                            .push(format!("tool `{shown}` was left out: {reason}"));
                    }
                }
            }
        }
        let names = naming::assign(&pairs);
        let mut entries = Vec::with_capacity(pairs.len());
        for (((server, tool_name), public), (tool, deferred, revision)) in
            pairs.into_iter().zip(names).zip(sources)
        {
            let warn = |state: &mut State, reason: String| {
                let shown = clip(&tool_name, NAME_IN_WARNING_BYTES);
                tracing::warn!(%server, tool = %shown, "MCP tool left out: {reason}");
                if let Some(slot) = state.slots.get_mut(&server) {
                    slot.warnings
                        .push(format!("tool `{shown}` was left out: {reason}"));
                }
            };
            let Some(public) = public else {
                warn(state, "no unique name could be made for it".to_string());
                continue;
            };
            match convert::tool_spec(&server, &public, &tool, deferred) {
                Ok(spec) => entries.push(Entry {
                    spec,
                    server: server.clone(),
                    tool: tool_name.clone(),
                    revision,
                }),
                Err(reason) => warn(state, reason),
            }
        }
        entries.sort_by(|a, b| a.spec.name.cmp(&b.spec.name));
        let by_name = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.spec.name.clone(), index))
            .collect();
        state.catalog = Catalog { entries, by_name };
    }
}
