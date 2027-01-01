//! Wire-protocol helpers for Claude Code's `stream-json` NDJSON interface: isolation env,
//! spawn arguments, SDK MCP tool manifests, message/checkpoint conversion, and model alias checks.

use super::{ClaudeModelInfo, MCP_SERVER_NAME, TOOL_PREFIX};
use recode_core::{Block, Effort, ImageSource, Message, Part, Role, SystemPart, ToolSpec, Usage};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::process::Command;

const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_TOOL_DESCRIPTION_BYTES: usize = 2048;

/// How the system prompt is handed to `claude` in the `initialize` control request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SystemPromptMode {
    /// Zero-token startup probe: empty system prompt array.
    Probe,
    /// Replace Claude Code's prompt with Recodeing's: a standalone side call (`Aside`/`Bounce`
    /// with no tools), or any request whose system parts are the whole prompt
    /// (`ModelRequest::system_is_whole`, set by unplugged mode).
    Replace(String),
    /// The main chat otherwise: keep Claude Code's base prompt and append Recodeing's instructions.
    Append(String),
}

/// Apply the isolation environment so `claude` does not load user `.claude` settings,
/// CLAUDE.md files, auto-memory, auto-compaction, tool search, or fallbacks that conflict
/// with Recodeing's own harness.
pub fn apply_isolation_env(cmd: &mut Command) {
    cmd.env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
        .env("DISABLE_AUTO_COMPACT", "1")
        .env("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", "0")
        .env("ENABLE_TOOL_SEARCH", "false")
        .env("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1")
        .env("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1")
        .env("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1")
        .env("MAX_MCP_OUTPUT_TOKENS", "200000")
        .env("CLAUDE_CODE_POLISHED_DEWDROP", "drop")
        .env("CLAUDE_CODE_ENTRYPOINT", "recode")
        .env("NODE_DISABLE_COMPILE_CACHE", "1")
        .env_remove("NODE_COMPILE_CACHE")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .env_remove("CLAUDE_CODE_SIMPLE")
        .env_remove("CLAUDE_CODE_EFFORT_LEVEL")
        .env_remove("MCP_TOOL_TIMEOUT");
}

/// The tokens of one message, as Claude Code reports them.
#[derive(Default, Clone, Debug)]
pub(super) struct MsgUsage(pub(super) Usage);

impl MsgUsage {
    pub(super) fn update_from(&mut self, value: &Value, at_start: bool) {
        crate::counts::anthropic(&mut self.0, value, at_start);
        // The plan adapter disables Claude's own tools.
        self.0.web_searches = None;
    }
}

/// Effort label understood by Claude Code's `--effort` flag.
pub fn effort_str(effort: Effort) -> Option<&'static str> {
    match effort {
        Effort::None | Effort::Minimal | Effort::Low => Some("low"),
        Effort::Medium => Some("medium"),
        Effort::High => Some("high"),
        Effort::Xhigh => Some("xhigh"),
        Effort::Max | Effort::Persistent => Some("max"),
    }
}

/// Build the CLI argument list for spawning `claude`.
pub fn build_spawn_args(
    model: Option<&str>,
    effort: Option<Effort>,
    include_partial: bool,
) -> Vec<String> {
    let mut args = vec![
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        format!("--allowedTools={TOOL_PREFIX}*"),
        "--tools=".to_string(),
        "--setting-sources=".to_string(),
        "--strict-mcp-config".to_string(),
        "--permission-mode=dontAsk".to_string(),
        "--no-session-persistence".to_string(),
        "--settings".to_string(),
        r#"{"disableAllHooks":true}"#.to_string(),
    ];
    if include_partial {
        args.push("--include-partial-messages".to_string());
    }
    if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
        args.push(format!("--model={}", model.trim()));
    }
    if let Some(effort) = effort.and_then(effort_str) {
        args.push(format!("--effort={effort}"));
    }
    args
}

/// Shorten/sanitize a Recodeing tool name so `mcp__recode__<short>` stays <= 64 ASCII chars.
pub fn short_tool_name(name: &str) -> String {
    let limit = MAX_TOOL_NAME_LEN.saturating_sub(TOOL_PREFIX.len());
    let valid_ascii = !name.is_empty()
        && name.len() <= limit
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if valid_ascii {
        return name.to_string();
    }
    let mut hasher = Sha256::new();
    hasher.update(name.as_bytes());
    let hash = hex_prefix(&hasher.finalize(), 10);
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(limit.saturating_sub(11))
        .collect();
    format!("{sanitized}_{hash}")
}

fn hex_prefix(bytes: &[u8], chars: usize) -> String {
    let mut out = String::with_capacity(chars);
    for &b in bytes {
        if out.len() >= chars {
            break;
        }
        out.push_str(&format!("{b:02x}"));
    }
    out.truncate(chars);
    out
}

/// Map a wire tool name (e.g. `mcp__recode__read_file`) back to an offered [`ToolSpec`] name.
/// Returns `None` for any tool Recodeing did not offer.
pub fn original_tool_name<'a>(wire_name: &str, tools: &'a [ToolSpec]) -> Option<&'a str> {
    tools
        .iter()
        .find(|tool| {
            let short = short_tool_name(&tool.name);
            wire_name.len() == TOOL_PREFIX.len() + short.len()
                && wire_name.starts_with(TOOL_PREFIX)
                && wire_name[TOOL_PREFIX.len()..] == short
        })
        .map(|tool| tool.name.as_str())
}

/// The key Claude Code puts a tool input it could not parse under: `{"__unparsedToolInput":
/// {"raw": "<text>"}}`.
const CLI_UNPARSED_INPUT_KEY: &str = "__unparsedToolInput";

/// A tool input as Claude Code reported it, in Recodeing's form. Input the CLI could not parse
/// becomes its raw text as a JSON string, as the direct API provider stores it, so the agent
/// answers the call without running it; any other input passes through unchanged.
pub fn tool_input_from_cli(input: Value) -> Value {
    match input {
        Value::Object(map) if map.len() == 1 && map.contains_key(CLI_UNPARSED_INPUT_KEY) => {
            let wrapper = &map[CLI_UNPARSED_INPUT_KEY];
            match wrapper.get("raw").and_then(Value::as_str) {
                Some(raw) => Value::String(raw.to_string()),
                None => Value::String(wrapper.to_string()),
            }
        }
        other => other,
    }
}

/// Truncate a tool description at a UTF-8 boundary within Claude Code's 2048-byte limit.
pub fn tool_description(tool: &ToolSpec) -> String {
    let desc = tool.description.as_str();
    if desc.len() <= MAX_TOOL_DESCRIPTION_BYTES {
        return desc.to_string();
    }
    let mut end = MAX_TOOL_DESCRIPTION_BYTES;
    while !desc.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    desc[..end].to_string()
}

/// Format [`SystemPart`] pieces into one system string for Claude Code.
pub fn join_system_parts(parts: &[SystemPart]) -> String {
    parts
        .iter()
        .map(|p| p.text.as_str())
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Build the `tools/list` entries for our in-process SDK MCP server.
pub fn mcp_tools_list(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .filter(|tool| !tool.deferred)
        .map(|tool| {
            json!({
                "name": short_tool_name(&tool.name),
                "description": tool_description(tool),
                "inputSchema": tool.input_schema,
                "annotations": { "readOnlyHint": false },
                "_meta": {
                    "anthropic/alwaysLoad": true,
                    "anthropic/maxResultSizeChars": 500_000
                }
            })
        })
        .collect()
}

/// Build the `initialize` control request sent immediately after spawning `claude`.
pub fn build_initialize_request(
    request_id: &str,
    system_mode: &SystemPromptMode,
    tools: &[ToolSpec],
) -> Value {
    let mut req = json!({
        "subtype": "initialize",
        "skills": []
    });
    match system_mode {
        SystemPromptMode::Probe => {
            req["systemPrompt"] = json!([""]);
        }
        SystemPromptMode::Replace(text) => {
            req["systemPrompt"] = json!([text]);
        }
        SystemPromptMode::Append(text) => {
            let runtime = "<runtime_info>You are running in Recodeing through the Claude Code harness. Mention this only when asked.</runtime_info>";
            let combined = if text.trim().is_empty() {
                runtime.to_string()
            } else {
                format!("{runtime}\n\n{text}")
            };
            req["appendSystemPrompt"] = json!(combined);
        }
    }
    let offered = mcp_tools_list(tools);
    if !offered.is_empty() {
        req["sdkMcpServers"] = json!([MCP_SERVER_NAME]);
        req["sdkMcpServerManifests"] = json!({
            MCP_SERVER_NAME: {
                "initializeResult": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": MCP_SERVER_NAME, "version": "1.0.0" }
                },
                "toolsListResult": { "tools": offered }
            }
        });
    }
    json!({
        "request_id": request_id,
        "type": "control_request",
        "request": req
    })
}

/// Wrap Anthropic content blocks in a Claude CLI `user` NDJSON line.
pub fn encode_user_message(content_blocks: Vec<Value>, priority_next: bool) -> Value {
    let mut msg = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": content_blocks
        },
        "parent_tool_use_id": null,
        "client_composed": true
    });
    if priority_next {
        msg["priority"] = json!("next");
    }
    msg
}

/// Convert one or more Recodeing messages into Anthropic content blocks.
///
/// When `checkpoint` is `true`, history messages (user/assistant/tool-call/tool-result) are
/// serialized inside `<conversation-checkpoint>` tags so Claude Code can catch up after a process
/// restart, resumed take, or provider switch.
pub fn messages_to_claude_content(messages: &[Message], checkpoint: bool) -> Vec<Value> {
    let mut blocks = Vec::new();
    if checkpoint {
        blocks.push(json!({ "type": "text", "text": "<conversation-checkpoint>" }));
    }
    for message in messages {
        let role_tag = match message.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        if checkpoint {
            blocks.push(json!({ "type": "text", "text": format!("<{role_tag}>") }));
        }
        for block in &message.blocks {
            match block {
                Block::Text { text } => {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                Block::Thinking { .. } | Block::Opaque { .. } => {}
                Block::ToolCall { id, name, input } => {
                    let call = json!({ "id": id, "name": name, "input": input });
                    blocks.push(json!({
                        "type": "text",
                        "text": format!("<tool-call>\n{call}\n</tool-call>")
                    }));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => {
                    let text_parts: Vec<String> = parts
                        .iter()
                        .map(|p| match p {
                            Part::Text { text } => text.clone(),
                            Part::Image { .. } => "[image]".to_string(),
                        })
                        .collect();
                    let payload = json!({
                        "id": call_id,
                        "is_error": is_error,
                        "output": text_parts.join("\n")
                    });
                    blocks.push(json!({
                        "type": "text",
                        "text": format!("<tool-result>\n{payload}\n</tool-result>")
                    }));
                }
                Block::Image { source } => {
                    let img = image_block(source);
                    blocks.push(if checkpoint {
                        wrap_past_image(img)
                    } else {
                        img
                    });
                }
                Block::Document {
                    media_type,
                    data,
                    name,
                } => {
                    if media_type == "application/pdf" {
                        let mut doc = json!({
                            "type": "document",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data
                            }
                        });
                        if let Some(title) = name {
                            doc["title"] = json!(title);
                        }
                        blocks.push(doc);
                    } else {
                        let label = name.as_deref().unwrap_or("attachment");
                        blocks.push(json!({
                            "type": "text",
                            "text": format!("[{label} ({media_type}) was omitted: unsupported document type]")
                        }));
                    }
                }
            }
        }
        if checkpoint {
            blocks.push(json!({ "type": "text", "text": format!("</{role_tag}>") }));
        }
    }
    if checkpoint {
        blocks.push(json!({ "type": "text", "text": "</conversation-checkpoint>" }));
    }
    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": "" }));
    }
    blocks
}

fn image_block(source: &ImageSource) -> Value {
    match source {
        ImageSource::Base64 { media_type, data } => json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": data
            }
        }),
        ImageSource::Url { url } => json!({
            "type": "image",
            "source": {
                "type": "url",
                "url": url
            }
        }),
    }
}

fn wrap_past_image(img: Value) -> Value {
    json!({
        "type": "document",
        "source": {
            "type": "content",
            "content": [img]
        }
    })
}

/// Convert Recodeing tool result [`Part`]s into an MCP `tools/call` result envelope.
pub fn tool_result_to_mcp(parts: &[Part], is_error: bool) -> Value {
    let mut content = Vec::new();
    for part in parts {
        match part {
            Part::Text { text } => {
                content.push(json!({ "type": "text", "text": text }));
            }
            Part::Image {
                source: ImageSource::Base64 { media_type, data },
            } => {
                content.push(json!({
                    "type": "image",
                    "mimeType": media_type,
                    "data": data
                }));
            }
            Part::Image {
                source: ImageSource::Url { url },
            } => {
                content.push(json!({
                    "type": "text",
                    "text": format!("[image url: {url}]")
                }));
            }
        }
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    json!({
        "content": content,
        "isError": is_error
    })
}

/// Compare a Claude Code version (e.g. `"2.1.333"` or `"2.1.248-beta.1"`) against `minimum`.
pub fn version_at_least(found: &str, minimum: &str) -> bool {
    let parse = |raw: &str| -> Vec<u64> {
        let core = raw.split(['-', '+']).next().unwrap_or("");
        core.split('.')
            .filter_map(|part| part.trim().parse::<u64>().ok())
            .collect()
    };
    let cur = parse(found);
    let req = parse(minimum);
    if cur.is_empty() || req.is_empty() {
        return false;
    }
    let len = cur.len().max(req.len());
    for idx in 0..len {
        let a = cur.get(idx).copied().unwrap_or(0);
        let b = req.get(idx).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    true
}

/// Check whether `actual` (the model id reported by Claude Code) matches `requested`, accounting
/// for Claude Code aliases (`opus`, `sonnet`, `haiku`, `fable`, `default`) and `[1m]` suffixes.
pub fn model_matches_requested(
    requested: &str,
    actual: &str,
    advertised: &[ClaudeModelInfo],
) -> bool {
    let req = requested.trim();
    let act = actual.trim();
    if req.is_empty() || act.is_empty() {
        return true;
    }
    fn strip_suffix(s: &str) -> &str {
        s.split('[').next().unwrap_or(s)
    }
    let req_base = strip_suffix(req);
    let act_base = strip_suffix(act);
    if req_base.eq_ignore_ascii_case(act_base) {
        return true;
    }
    for model in advertised {
        let val_base = strip_suffix(&model.value);
        if val_base.eq_ignore_ascii_case(req_base)
            && model
                .resolved_model
                .as_deref()
                .map(strip_suffix)
                .is_some_and(|resolved| resolved.eq_ignore_ascii_case(act_base))
        {
            return true;
        }
    }
    let act_lower = act_base.to_ascii_lowercase();
    match req_base.to_ascii_lowercase().as_str() {
        "opus" => act_lower.contains("opus"),
        "sonnet" => act_lower.contains("sonnet"),
        "haiku" => act_lower.contains("haiku"),
        "fable" => act_lower.contains("fable"),
        "default" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::tool::{Effect, ToolSource};

    #[test]
    fn input_the_cli_could_not_parse_becomes_its_raw_text() {
        let raw = r#"{"edits": []}}"#;

        let input = tool_input_from_cli(json!({"__unparsedToolInput": {"raw": raw}}));

        assert_eq!(input, Value::String(raw.into()));
    }

    #[test]
    fn a_wrapper_without_raw_text_is_still_not_an_object() {
        let input = tool_input_from_cli(json!({"__unparsedToolInput": {}}));

        assert!(!input.is_object(), "{input}");
    }

    #[test]
    fn input_that_parsed_passes_through_unchanged() {
        let parsed = json!({"path": "a.txt", "__unparsedToolInput": "is only a field here"});

        assert_eq!(tool_input_from_cli(parsed.clone()), parsed);
    }

    fn sample_tool(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: "desc".to_string(),
            input_schema: json!({"type": "object"}),
            effect: Effect::ReadOnly,
            source: ToolSource::Builtin,
            deferred: false,
        }
    }

    #[test]
    fn short_name_keeps_short_ascii_and_hashes_long_names() {
        assert_eq!(short_tool_name("read_file"), "read_file");
        let long = "a_very_long_tool_name_that_exceeds_the_sixty_four_character_limit_in_claude";
        let shortened = short_tool_name(long);
        assert!(TOOL_PREFIX.len() + shortened.len() <= 64);
        assert_ne!(shortened, long);
        let tools = vec![sample_tool(long)];
        assert_eq!(
            original_tool_name(&format!("{TOOL_PREFIX}{shortened}"), &tools),
            Some(long)
        );
        assert_eq!(original_tool_name("glob", &tools), None);
    }

    #[test]
    fn version_comparison_handles_prerelease_and_patch() {
        assert!(version_at_least("2.1.248", "2.1.248"));
        assert!(version_at_least("2.1.333", "2.1.248"));
        assert!(version_at_least("2.2.0-beta.1", "2.1.248"));
        assert!(!version_at_least("2.1.247", "2.1.248"));
        assert!(!version_at_least("1.9.999", "2.1.248"));
    }

    #[test]
    fn alias_resolution_matches_advertised_or_family_names() {
        let advertised = vec![ClaudeModelInfo {
            value: "opus".into(),
            resolved_model: Some("claude-opus-5-5".into()),
            display_name: "Opus 5.5".into(),
            description: None,
            supported_effort_levels: vec![],
        }];
        assert!(model_matches_requested(
            "opus",
            "claude-opus-5-5",
            &advertised
        ));
        assert!(model_matches_requested("sonnet", "claude-sonnet-5-5", &[]));
        assert!(model_matches_requested(
            "claude-opus-5-5[1m]",
            "claude-opus-5-5",
            &[]
        ));
        assert!(!model_matches_requested(
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            &advertised
        ));
    }
}
