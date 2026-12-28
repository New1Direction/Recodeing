//! Wire-protocol and isolation helpers for Gemini CLI (`--output-format stream-json`):
//! settings isolation (`tools.core = []`), `GEMINI_SYSTEM_MD`, spawn flags, MCP tool manifests,
//! and conversation prompt/checkpoint encoding.

use super::{MCP_SERVER_NAME, TOOL_PREFIX};
use recode_core::{Block, ImageSource, Message, Part, Role, SystemPart, ToolSpec};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::process::Command;

const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_TOOL_DESCRIPTION_BYTES: usize = 2048;

/// Apply isolation environment variables so `gemini` strips API keys, uses Recodeing's generated
/// system settings (disabling built-in core tools and configuring our ephemeral localhost MCP),
/// and optionally loads our generated `GEMINI_SYSTEM_MD`.
pub fn apply_isolation_env(
    cmd: &mut Command,
    system_md: Option<&Path>,
    settings_json: &Path,
    gemini_home: Option<&Path>,
) {
    cmd.env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env("GEMINI_CLI_SYSTEM_SETTINGS_PATH", settings_json)
        .env("NO_COLOR", "1")
        .env("CI", "true")
        .env("NODE_DISABLE_COMPILE_CACHE", "1")
        .env_remove("NODE_COMPILE_CACHE")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH");
    if let Some(md) = system_md {
        cmd.env("GEMINI_SYSTEM_MD", md);
    }
    if let Some(home) = gemini_home {
        cmd.env("GEMINI_CLI_HOME", home);
    }
}

/// Build the `GEMINI_CLI_SYSTEM_SETTINGS_PATH` JSON document.
///
/// Always disables Gemini CLI's built-in core tools (`"tools": { "core": [] }`) so Recodeing's
/// approval gates, sandboxing, and undo checkpoints govern every file edit and command.
pub fn build_settings_json(mcp_url: Option<&str>, bearer_token: Option<&str>) -> Value {
    match (mcp_url, bearer_token) {
        (Some(url), Some(token)) => json!({
            "tools": { "core": [] },
            "mcp": { "allowed": [MCP_SERVER_NAME] },
            "mcpServers": {
                MCP_SERVER_NAME: {
                    "httpUrl": url,
                    "trust": true,
                    "headers": {
                        "Authorization": format!("Bearer {token}")
                    }
                }
            }
        }),
        _ => json!({
            "tools": { "core": [] },
            "mcp": { "allowed": [] },
            "mcpServers": {}
        }),
    }
}

/// Build CLI arguments for spawning headless streaming `gemini`.
pub fn build_spawn_args(model: Option<&str>, resume_session_id: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--approval-mode".to_string(),
        "yolo".to_string(),
        "--prompt".to_string(),
        String::new(),
    ];
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        let lower = model.to_ascii_lowercase();
        if lower != "auto" && lower != "default" {
            args.push("--model".to_string());
            args.push(model.to_string());
        }
    }
    if let Some(sid) = resume_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--resume".to_string());
        args.push(sid.to_string());
    }
    args
}

/// Shorten/sanitize a Recodeing tool name so `mcp_recode_<short>` stays <= 64 ASCII chars.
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

/// Map a wire tool name (`mcp_recode_<short>`, `mcp__recode__<short>`, or exact short/original name)
/// back to an offered [`ToolSpec`] name. Returns `None` for any unoffered tool.
pub fn original_tool_name<'a>(wire_name: &str, tools: &'a [ToolSpec]) -> Option<&'a str> {
    let stripped = wire_name
        .strip_prefix(TOOL_PREFIX)
        .or_else(|| wire_name.strip_prefix("mcp__recode__"))
        .unwrap_or(wire_name);

    tools
        .iter()
        .find(|tool| {
            if tool.deferred {
                return false;
            }
            tool.name == wire_name
                || tool.name == stripped
                || short_tool_name(&tool.name) == stripped
        })
        .map(|tool| tool.name.as_str())
}

/// Truncate a tool description at a UTF-8 boundary within 2048 bytes.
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

/// Format [`SystemPart`] pieces into one system prompt Markdown string.
pub fn join_system_parts(parts: &[SystemPart]) -> String {
    parts
        .iter()
        .map(|p| p.text.as_str())
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Build the `tools/list` entries for our localhost Streamable HTTP MCP bridge.
pub fn mcp_tools_list(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .filter(|tool| !tool.deferred)
        .map(|tool| {
            json!({
                "name": short_tool_name(&tool.name),
                "description": tool_description(tool),
                "inputSchema": tool.input_schema,
            })
        })
        .collect()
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

/// Encode messages into a plain-text prompt handed to `gemini` via stdin.
///
/// When `checkpoint` is `false` and the slice holds plain `User` text blocks, emits the clean
/// user prompt directly. Otherwise wraps multi-turn history (user, assistant, tool calls/results)
/// inside `<conversation-checkpoint>` tags so Gemini CLI picks up cleanly across fresh spawns or
/// provider switches.
pub fn messages_to_prompt_text(messages: &[Message], checkpoint: bool) -> String {
    let mut out = String::new();
    if checkpoint {
        out.push_str("<conversation-checkpoint>\n");
    }
    for (msg_idx, message) in messages.iter().enumerate() {
        if msg_idx > 0 {
            out.push('\n');
        }
        let role_tag = match message.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        if checkpoint {
            out.push_str(&format!("<{role_tag}>\n"));
        }
        for block in &message.blocks {
            match block {
                Block::Text { text } => {
                    if !text.is_empty() {
                        out.push_str(text);
                        if !text.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                }
                Block::Thinking { .. } | Block::Opaque { .. } => {}
                Block::ToolCall { id, name, input } => {
                    let call = json!({ "id": id, "name": name, "input": input });
                    out.push_str(&format!("<tool-call>\n{call}\n</tool-call>\n"));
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
                    out.push_str(&format!("<tool-result>\n{payload}\n</tool-result>\n"));
                }
                Block::Image { source } => match source {
                    ImageSource::Base64 { media_type, .. } => {
                        out.push_str(&format!("[image attachment ({media_type})]\n"));
                    }
                    ImageSource::Url { url } => {
                        out.push_str(&format!("[image url: {url}]\n"));
                    }
                },
                Block::Document {
                    media_type, name, ..
                } => {
                    let label = name.as_deref().unwrap_or("attachment");
                    out.push_str(&format!("[{label} ({media_type})]\n"));
                }
            }
        }
        if checkpoint {
            out.push_str(&format!("</{role_tag}>\n"));
        }
    }
    if checkpoint {
        out.push_str("</conversation-checkpoint>");
    }
    out.trim_end_matches('\n').to_string()
}

/// Check whether `actual` (reported in `gemini`'s `init` event) matches `requested`.
pub fn model_matches_requested(requested: &str, actual: &str) -> bool {
    let req = requested.trim();
    let act = actual.trim();
    if req.is_empty() || act.is_empty() {
        return true;
    }
    if req.eq_ignore_ascii_case("auto") || req.eq_ignore_ascii_case("default") {
        return true;
    }
    req.eq_ignore_ascii_case(act)
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::tool::{Effect, ToolSource};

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
    fn settings_json_always_disables_core_tools() {
        let without_mcp = build_settings_json(None, None);
        assert_eq!(without_mcp["tools"]["core"], json!([]));
        assert_eq!(without_mcp["mcp"]["allowed"], json!([]));

        let with_mcp = build_settings_json(Some("http://127.0.0.1:9999/mcp"), Some("tok"));
        assert_eq!(with_mcp["tools"]["core"], json!([]));
        assert_eq!(with_mcp["mcp"]["allowed"], json!(["recode"]));
        assert_eq!(
            with_mcp["mcpServers"]["recode"]["httpUrl"],
            json!("http://127.0.0.1:9999/mcp")
        );
        assert_eq!(with_mcp["mcpServers"]["recode"]["trust"], json!(true));
        assert_eq!(
            with_mcp["mcpServers"]["recode"]["headers"]["Authorization"],
            json!("Bearer tok")
        );
    }

    #[test]
    fn short_name_and_original_mapping_work_for_long_and_prefixed_names() {
        let long = "a_very_long_tool_name_that_exceeds_the_sixty_four_character_limit_in_gemini";
        let shortened = short_tool_name(long);
        assert!(TOOL_PREFIX.len() + shortened.len() <= 64);

        let tools = vec![sample_tool("read_file"), sample_tool(long)];
        assert_eq!(
            original_tool_name("mcp_recode_read_file", &tools),
            Some("read_file")
        );
        assert_eq!(original_tool_name("read_file", &tools), Some("read_file"));
        assert_eq!(
            original_tool_name(&format!("{TOOL_PREFIX}{shortened}"), &tools),
            Some(long)
        );
        assert_eq!(original_tool_name("run_shell_command", &tools), None);
    }

    #[test]
    fn spawn_args_skip_auto_model_and_include_resume() {
        let auto_args = build_spawn_args(Some("auto"), None);
        assert!(!auto_args.iter().any(|a| a == "--model"));

        let neon_args = build_spawn_args(Some("gemini-4-neon"), Some("sess-123"));
        assert!(
            neon_args
                .windows(2)
                .any(|w| w == ["--model", "gemini-4-neon"])
        );
        assert!(neon_args.windows(2).any(|w| w == ["--resume", "sess-123"]));
    }
}
