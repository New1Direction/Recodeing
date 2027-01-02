//! Deterministic wire-prefix metering and longest-common-prefix (LCP) cache simulation.
//!
//! Used by `recode bench --offline` to measure real prompt-cache hit rates, cache-busting bugs
//! (such as mid-turn `effort` or `tools` mutations), and tool-output token bloat without calling
//! external paid APIs. Every request is priced through the exact same `caps::request_cost_micro_usd`
//! rate tables used in live runs.

use crate::caps::{self, request_cost_micro_usd};
use recode_core::{Block, Message, ModelRequest, Part, Role, Tempo, Usage};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Cache block granularity (tokens) for simulated prefix matching (matches DeepSeek/OpenAI 64-tok blocks).
const CACHE_BLOCK_TOKENS: u64 = 64;

/// Canonical wire representation of a `ModelRequest` prefix.
///
/// Order matches provider KV-cache prefix order (`effort` / top-level config → active `tools` →
/// `system` → `messages`), so mutating `effort`, `tools`, or `system` mid-session invalidates
/// the cached prefix just as Anthropic/OpenAI/Gemini servers do.
pub fn canonical_prefix_bytes(request: &ModelRequest) -> Vec<u8> {
    let mut out = Vec::with_capacity(4096);
    // Top-level reasoning/effort config sits at the front: mutating it mid-turn busts KV cache.
    out.extend_from_slice(b"EFFORT:");
    match request.effort {
        Some(e) => out.extend_from_slice(e.as_str().as_bytes()),
        None => out.extend_from_slice(b"default"),
    }
    out.push(0);

    out.extend_from_slice(b"TOOLS:");
    for tool in &request.tools {
        if !tool.deferred {
            out.extend_from_slice(tool.name.as_bytes());
            out.push(0);
            out.extend_from_slice(tool.description.as_bytes());
            out.push(0);
            let schema = serde_json::to_string(&tool.input_schema).unwrap_or_default();
            out.extend_from_slice(schema.as_bytes());
            out.push(0);
        }
    }

    out.extend_from_slice(b"SYSTEM:");
    for part in &request.system {
        out.extend_from_slice(part.text.as_bytes());
        out.push(0);
    }

    out.extend_from_slice(b"MESSAGES:");
    for msg in &request.messages {
        append_message_bytes(&mut out, msg);
        out.push(0);
    }
    out
}

fn append_message_bytes(out: &mut Vec<u8>, msg: &Message) {
    out.extend_from_slice(format!("{:?}:", msg.role).as_bytes());
    if let Some(origin) = &msg.origin {
        let wire = serde_json::to_string(&origin.wire).unwrap_or_default();
        out.extend_from_slice(wire.as_bytes());
        return;
    }
    for block in &msg.blocks {
        match block {
            Block::Text { text } => {
                out.extend_from_slice(b"T:");
                out.extend_from_slice(text.as_bytes());
            }
            Block::Thinking { text } => {
                out.extend_from_slice(b"K:");
                out.extend_from_slice(text.as_bytes());
            }
            Block::ToolCall { id, name, input } => {
                out.extend_from_slice(b"C:");
                out.extend_from_slice(id.as_bytes());
                out.push(b':');
                out.extend_from_slice(name.as_bytes());
                out.push(b':');
                out.extend_from_slice(input.to_string().as_bytes());
            }
            Block::ToolResult {
                call_id,
                is_error,
                parts,
            } => {
                out.extend_from_slice(if *is_error { b"E:" } else { b"R:" });
                out.extend_from_slice(call_id.as_bytes());
                for part in parts {
                    match part {
                        Part::Text { text } => out.extend_from_slice(text.as_bytes()),
                        Part::Image { .. } => out.extend_from_slice(b"[IMG]"),
                    }
                }
            }
            Block::Image { .. } => out.extend_from_slice(b"[IMG]"),
            Block::Document { .. } => out.extend_from_slice(b"[DOC]"),
            Block::Opaque { .. } => out.extend_from_slice(b"[OPAQUE]"),
        }
        out.push(0);
    }
}

/// Metrics for a single simulated request step.
#[derive(Clone, Debug)]
pub struct StepMeter {
    pub prompt_bytes: u64,
    pub matched_prefix_bytes: u64,
    pub usage: Usage,
    pub cost_micro_usd: Option<u64>,
    pub cache_busted: bool,
}

/// Stateful longest-common-prefix meter across sequential requests in one benchmark arm.
#[derive(Clone, Debug)]
pub struct PrefixMeter {
    price_model: String,
    uses_cache_write: bool,
    last_prefix: Vec<u8>,
}

impl PrefixMeter {
    pub fn new(price_model: impl Into<String>) -> Self {
        let price_model = price_model.into();
        let uses_cache_write = caps::caps(&price_model)
            .price
            .is_some_and(|p| p.cache_write > p.input);
        Self {
            price_model,
            uses_cache_write,
            last_prefix: Vec::new(),
        }
    }

    /// Observe the next request + reply bytes, returning simulated cache-aware `Usage` and USD cost.
    pub fn observe(&mut self, request: &ModelRequest, output_bytes: u64) -> StepMeter {
        let current = canonical_prefix_bytes(request);
        let prompt_bytes = current.len() as u64;
        let total_input_tokens = prompt_bytes.div_ceil(4).max(1);

        let matched_bytes = longest_common_prefix_len(&self.last_prefix, &current) as u64;
        let had_prev = !self.last_prefix.is_empty();
        // A prefix match that drops below half the previous prefix indicates an upstream cache bust.
        let cache_busted = had_prev && matched_bytes < (self.last_prefix.len() as u64 / 2);

        let raw_cached_tokens = (matched_bytes / 4).min(total_input_tokens);
        let cache_read = (raw_cached_tokens / CACHE_BLOCK_TOKENS) * CACHE_BLOCK_TOKENS;
        let uncached = total_input_tokens.saturating_sub(cache_read);

        let (fresh_input, cache_write) = if self.uses_cache_write {
            // Anthropic bills new uncached prefix tokens at cache_write rate and writes the tail.
            (0, Some(uncached))
        } else {
            (uncached, None)
        };
        let output_tokens = output_bytes.div_ceil(4).max(1);

        let usage = Usage {
            input: Some(fresh_input),
            output: Some(output_tokens),
            cache_read: Some(cache_read),
            cache_write,
            // This offline simulation models five-minute writes.
            cache_creation: cache_write.map(|tokens| recode_core::model::CacheCreation {
                ephemeral_5m_input_tokens: tokens,
                ephemeral_1h_input_tokens: 0,
            }),
            reasoning: None,
            web_searches: None,
        };
        let cost_micro_usd = request_cost_micro_usd(&self.price_model, None, &usage, Tempo::Steady);

        self.last_prefix = current;
        StepMeter {
            prompt_bytes,
            matched_prefix_bytes: matched_bytes,
            usage,
            cost_micro_usd,
            cache_busted,
        }
    }
}

fn longest_common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

/// Stable session-scoped `prompt_cache_key` for OpenAI Responses (`Shape::Api` and `Shape::ChatGptPlan`).
pub(crate) fn prompt_cache_key(request: &ModelRequest, instructions: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(request.model.as_bytes());
    hasher.update([0]);
    hasher.update(instructions.as_bytes());
    hasher.update([0]);
    for tool in &request.tools {
        if !tool.deferred {
            hasher.update(tool.name.as_bytes());
            hasher.update([0]);
        }
    }
    if let Some(take) = &request.take {
        hasher.update(take.as_str().as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("recode:{hex}")
}

/// GPT-6.2+ models (including `gpt-6.3-astra`) append top-level Responses `instructions` after
/// `input`, outside the cached prefix. Moving stable instructions into a leading `developer`
/// message in `input` keeps them inside the prompt cache.
pub(crate) fn responses_developer_instructions(model: &str) -> bool {
    let bare = model.rsplit('/').next().unwrap_or(model);
    let Some(rest) = bare.strip_prefix("gpt-") else {
        return false;
    };
    let mut parts = rest.split(|c: char| !c.is_ascii_digit());
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    major > 6 || (major == 6 && minor >= 2)
}

/// Apply OpenAI Responses prompt-cache placement and keys onto `body`.
pub(crate) fn apply_responses_cache(
    request: &ModelRequest,
    instructions: &str,
    body: &mut Value,
    with_retention: bool,
) {
    if responses_developer_instructions(&request.model)
        && let Some(obj) = body.as_object_mut()
    {
        obj.remove("instructions");
        if !instructions.is_empty()
            && let Some(items) = obj.get_mut("input").and_then(Value::as_array_mut)
        {
            items.insert(0, json!({"role": "developer", "content": instructions}));
        }
    }
    body["prompt_cache_key"] = json!(prompt_cache_key(request, instructions));
    if with_retention {
        body["prompt_cache_retention"] = json!("24h");
    }
}

/// Attach `session_id` header matching `body["prompt_cache_key"]` for sticky cache routing.
pub(crate) fn attach_responses_session_header(
    headers: &mut reqwest::header::HeaderMap,
    body: &Value,
) -> Result<(), recode_core::LlmError> {
    if !headers.contains_key("session_id")
        && let Some(key) = body.get("prompt_cache_key").and_then(Value::as_str)
    {
        crate::http::set_header(headers, "session_id", key, false)?;
    }
    Ok(())
}

/// Index of the most recent user message containing text or images (not purely tool results).
pub(crate) fn last_user_turn_index(messages: &[Message]) -> Option<usize> {
    messages.iter().rposition(|m| {
        m.role == Role::User
            && m.blocks
                .iter()
                .any(|b| matches!(b, Block::Text { .. } | Block::Image { .. }))
    })
}

/// Coalesce cached system parts for OpenRouter Anthropic or join them into a single system string.
pub(crate) fn openrouter_system_content(
    request: &ModelRequest,
    openrouter_anthropic: bool,
) -> Option<Value> {
    if openrouter_anthropic && request.system.iter().any(|p| p.cache && !p.text.is_empty()) {
        let mut coalesced: Vec<(String, bool)> = Vec::new();
        for part in request.system.iter().filter(|p| !p.text.is_empty()) {
            if part.cache
                && let Some((prev_text, true)) = coalesced.last_mut()
            {
                prev_text.push_str("\n\n");
                prev_text.push_str(&part.text);
            } else {
                coalesced.push((part.text.clone(), part.cache));
            }
        }
        if coalesced.is_empty() {
            return None;
        }
        let marked = coalesced.iter().filter(|(_, c)| *c).count();
        let mut to_skip = marked.saturating_sub(3);
        let blocks: Vec<Value> = coalesced
            .into_iter()
            .map(|(text, cache)| {
                let mut block = json!({ "type": "text", "text": text });
                if cache {
                    if to_skip > 0 {
                        to_skip -= 1;
                    } else {
                        block["cache_control"] = json!({ "type": "ephemeral" });
                    }
                }
                block
            })
            .collect();
        return Some(Value::Array(blocks));
    }

    let system = request
        .system
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!system.is_empty()).then_some(Value::String(system))
}

/// Place OpenRouter Anthropic ephemeral cache breakpoints on the final tool schema and the
/// trailing user/tool message so `tools + system + history` clear Anthropic's minimum cache floor.
pub(crate) fn apply_openrouter_cache_control(tools: &mut [Value], messages: &mut [Value]) {
    if let Some(last_tool) = tools.last_mut().and_then(Value::as_object_mut) {
        last_tool.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    }
    let Some(tail) = messages
        .iter_mut()
        .rev()
        .find(|m| matches!(m.get("role").and_then(Value::as_str), Some("user" | "tool")))
    else {
        return;
    };
    let Some(content) = tail.as_object_mut().and_then(|o| o.get_mut("content")) else {
        return;
    };
    match content {
        Value::String(text) if !text.is_empty() => {
            let owned = std::mem::take(text);
            *content = json!([{
                "type": "text",
                "text": owned,
                "cache_control": { "type": "ephemeral" },
            }]);
        }
        Value::Array(parts) => {
            if let Some(last) = parts.last_mut().and_then(Value::as_object_mut) {
                last.insert("cache_control".into(), json!({ "type": "ephemeral" }));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Channel, Effort};

    #[test]
    fn invariant_effort_hits_prefix_cache_while_toggling_effort_busts_it() {
        let long_sys = "system instruction ".repeat(120);
        let mut req1 = ModelRequest::simple(
            "claude-sonnet-5-5",
            Channel::Main,
            &long_sys,
            vec![Message::user("step 1 ".repeat(80))],
        );
        let mut req2 = req1.clone();
        req2.messages.push(Message::user("step 2 ".repeat(80)));

        // Stable effort -> high cache hit on step 2.
        let mut stable = PrefixMeter::new("claude-sonnet-5-5");
        let s1 = stable.observe(&req1, 400);
        assert_eq!(s1.usage.cache_read, Some(0));
        let s2 = stable.observe(&req2, 400);
        assert!(!s2.cache_busted);
        assert!(s2.usage.cache_read.unwrap() > 500);

        // Mutating effort on step 2 -> complete prefix cache bust (0 cache_read).
        req1.effort = None;
        let mut req2_busted = req2.clone();
        req2_busted.effort = Some(Effort::Low);
        let mut busted = PrefixMeter::new("claude-sonnet-5-5");
        let _ = busted.observe(&req1, 400);
        let b2 = busted.observe(&req2_busted, 400);
        assert!(b2.cache_busted);
        assert_eq!(b2.usage.cache_read, Some(0));
        assert!(b2.cost_micro_usd.unwrap() > s2.cost_micro_usd.unwrap());
    }

    #[test]
    fn gpt_6_2_plus_places_instructions_in_leading_developer_input_for_caching() {
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.3-astra",
            "openai/gpt-6.3-astra",
            "gpt-7-sol",
        ] {
            assert!(responses_developer_instructions(model), "{model}");
        }
        for model in ["gpt-6.1-sol", "gpt-6-astra", "gpt-5.6", "o3"] {
            assert!(!responses_developer_instructions(model), "{model}");
        }

        let req = ModelRequest::simple(
            "gpt-6.3-astra",
            Channel::Main,
            "be brief",
            vec![Message::user("hi")],
        );
        let mut body = json!({
            "instructions": "be brief",
            "input": [{"role": "user", "content": "hi"}],
        });
        apply_responses_cache(&req, "be brief", &mut body, false);
        assert!(body.get("instructions").is_none());
        assert_eq!(
            body["input"][0],
            json!({"role": "developer", "content": "be brief"})
        );
        assert_eq!(body["input"][1], json!({"role": "user", "content": "hi"}));
        assert!(
            body["prompt_cache_key"]
                .as_str()
                .is_some_and(|k| k.starts_with("recode:"))
        );
        assert!(body.get("prompt_cache_retention").is_none());
    }
}
