//! The counts a provider reports while a reply arrives.
//!
//! They are running totals, so within one reply they only grow. A proxy that repeats the start of
//! a reply would otherwise set what was used back to a known zero, and a spend ceiling would not
//! hold. The rule is the one of Solo; `recode-reply-counts-v1.json` has the cases for both.

use recode_core::model::CacheCreation;
use recode_core::{LlmError, Usage};
use serde_json::Value;

fn count(object: &Value, pointer: &str) -> Option<u64> {
    object.pointer(pointer).and_then(Value::as_u64)
}

/// What is known after `report`, for a format that counts what it read from its cache and what it wrote to it
/// as parts of the prompt. They then grow as one: `input` alone gets smaller when more of it was cached.
pub(crate) fn grown(known: Usage, report: Usage) -> Usage {
    let cache_read = known.cache_read.max(report.cache_read);
    let cache_write = known.cache_write.max(report.cache_write);
    let prompt = known.context_tokens().max(report.context_tokens());
    let kept = cache_read
        .unwrap_or(0)
        .saturating_add(cache_write.unwrap_or(0));
    Usage {
        input: prompt.map(|all| all.saturating_sub(kept)),
        output: known.output.max(report.output),
        cache_read,
        cache_write,
        cache_creation: None,
        reasoning: known.reasoning.max(report.reasoning),
        web_searches: known.web_searches.max(report.web_searches),
    }
}

/// Take the counts of one Anthropic event. False when it had none.
///
/// `message_start` has a number for the output too, from before the reply was written. That is not
/// what the reply used, so the output is known only from a `message_delta`.
pub(crate) fn anthropic(known: &mut Usage, usage: &Value, at_start: bool) -> bool {
    let mut any = false;
    let mut take = |slot: &mut Option<u64>, pointer: &str| {
        let count = count(usage, pointer);
        any |= count.is_some();
        *slot = (*slot).max(count);
    };
    take(&mut known.input, "/input_tokens");
    if !at_start {
        take(&mut known.output, "/output_tokens");
    }
    take(&mut known.cache_read, "/cache_read_input_tokens");
    take(&mut known.cache_write, "/cache_creation_input_tokens");
    let thinking = "/output_tokens_details/thinking_tokens";
    take(&mut known.reasoning, thinking);
    let searches = "/server_tool_use/web_search_requests";
    take(&mut known.web_searches, searches);
    // Start, delta and final messages can repeat the same counters. They are snapshots.
    if let (Some(short), Some(long)) = (
        count(usage, "/cache_creation/ephemeral_5m_input_tokens"),
        count(usage, "/cache_creation/ephemeral_1h_input_tokens"),
    ) {
        let split = CacheCreation {
            ephemeral_5m_input_tokens: short,
            ephemeral_1h_input_tokens: long,
        };
        if count(usage, "/cache_creation_input_tokens").is_none() {
            known.cache_write = known.cache_write.max(split.total());
        }
        if split.matches(known.cache_write) {
            known.cache_creation = Some(split);
        }
        any = true;
    }
    known.cache_creation = known
        .cache_creation
        .filter(|split| split.matches(known.cache_write));
    any
}

/// Whether the counts of one Anthropic event say that something is kept in the cache for an hour.
pub(crate) fn is_hourly(usage: &Value) -> bool {
    count(usage, "/cache_creation/ephemeral_1h_input_tokens").is_some_and(|tokens| tokens > 0)
}

/// What a whole reply of the Messages API left out of its counts, as a gateway may, where it is known all the same.
///
/// Each search is billed, so the searches that `reply` shows are counted and the fee is not priced as none. And Recodeing
/// asks this API for the cache of five minutes only, so what was written is kept that long, unless a count spoke of an hour.
pub(crate) fn anthropic_left_out(known: &mut Usage, reply: &[Value], has_hourly: bool) {
    let searches = reply.iter().filter(|block| is_web_search(block)).count();
    if known.web_searches.is_none() && searches > 0 {
        known.web_searches = Some(u64::try_from(searches).unwrap_or(u64::MAX));
    }
    let written = known.cache_write.filter(|tokens| *tokens > 0);
    if let (Some(written), None, false) = (written, known.cache_creation, has_hourly) {
        known.cache_creation = Some(CacheCreation {
            ephemeral_5m_input_tokens: written,
            ephemeral_1h_input_tokens: 0,
        });
    }
}

/// Whether a raw reply block is a search the server ran: a `server_tool_use` of `web_search`.
fn is_web_search(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("server_tool_use")
        && block.get("name").and_then(Value::as_str) == Some("web_search")
}

/// What of a prompt of `all` tokens was neither read from the cache nor written to it, in a format that counts both as
/// parts of the prompt. What was written has a price of its own at OpenAI, from GPT-5.6 on, and through OpenRouter.
fn fresh(
    all: Option<u64>,
    read: Option<u64>,
    written: Option<u64>,
) -> Result<Option<u64>, &'static str> {
    let Some(all) = all else { return Ok(None) };
    let rest = all
        .checked_sub(read.unwrap_or(0))
        .ok_or("reports more cached than prompt tokens")?;
    Ok(Some(rest.saturating_sub(written.unwrap_or(0))))
}

/// The counts of a whole reply of OpenAI's Responses API, which came from `whom`.
///
/// Writes that are kept for twelve hours cost twice as much as the others. Recodeing asks for none, so they are not told
/// apart here.
pub(crate) fn responses(whom: &str, reply: &Value) -> Result<Usage, LlmError> {
    let cache_read = count(reply, "/usage/input_tokens_details/cached_tokens");
    let cache_write = count(reply, "/usage/input_tokens_details/cache_write_tokens");
    let all = count(reply, "/usage/input_tokens");
    let input = fresh(all, cache_read, cache_write).map_err(|what| LlmError::Stream {
        message: format!("{whom} {what}"),
    })?;
    Ok(Usage {
        input,
        output: count(reply, "/usage/output_tokens"),
        cache_read,
        cache_write,
        reasoning: count(reply, "/usage/output_tokens_details/reasoning_tokens"),
        ..Usage::default()
    })
}

/// What is known after one chunk of a chat completion, or after a whole one. `None` when it had no
/// counts; the error says what is wrong with them.
pub(crate) fn chat(value: &Value, known: Usage) -> Result<Option<Usage>, &'static str> {
    let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) else {
        return Ok(None);
    };
    let cache_read = count(usage, "/prompt_tokens_details/cached_tokens")
        .or_else(|| count(usage, "/prompt_cache_hit_tokens"));
    let cache_write = count(usage, "/prompt_tokens_details/cache_write_tokens");
    let report = Usage {
        input: fresh(count(usage, "/prompt_tokens"), cache_read, cache_write)?,
        output: count(usage, "/completion_tokens"),
        cache_read,
        cache_write,
        reasoning: count(usage, "/completion_tokens_details/reasoning_tokens"),
        ..Usage::default()
    };
    Ok(Some(grown(known, report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_write_lifetimes_survive_repeated_and_partial_events() {
        let mut known = Usage::default();
        let report = json!({"input_tokens":2,"cache_read_input_tokens":15,
            "cache_creation_input_tokens":300,
            "cache_creation":{"ephemeral_5m_input_tokens":100,"ephemeral_1h_input_tokens":200}});
        assert!(anthropic(&mut known, &report, true));
        assert!(anthropic(&mut known, &report, false));
        assert!(anthropic(&mut known, &json!({"output_tokens":1}), false));
        let price = |usage: &Usage| {
            crate::caps::cost_micro_usd("claude-fable-5-2", usage, recode_core::Tempo::Steady)
        };
        assert_eq!(known.context_tokens(), Some(317));
        assert_eq!(price(&known), Some(4259));
        anthropic(
            &mut known,
            &json!({"cache_creation_input_tokens":301}),
            false,
        );
        assert_eq!(known.cache_creation, None);
        assert_eq!(price(&known), None);
        let mut bad = report;
        bad["cache_creation_input_tokens"] = json!(299);
        let mut other = Usage::default();
        anthropic(&mut other, &bad, false);
        assert_eq!(other.cache_creation, None);
    }

    #[test]
    fn a_known_count_never_goes_down() {
        let mut known = Usage::default();
        let first = json!({"input_tokens": 100, "output_tokens": 1, "cache_read_input_tokens": 30});
        assert!(anthropic(&mut known, &first, true));
        assert_eq!((known.input, known.output), (Some(100), None));
        assert!(anthropic(&mut known, &json!({"output_tokens": 20}), false));
        let again = json!({"input_tokens": 0, "output_tokens": 0, "cache_read_input_tokens": 0});
        assert!(anthropic(&mut known, &again, false));
        assert!(!anthropic(&mut known, &json!({}), false));
        let kept = (known.input, known.output, known.cache_read);
        assert_eq!(kept, (Some(100), Some(20), Some(30)));
    }

    #[test]
    fn more_from_the_cache_is_less_that_was_fresh() {
        let report = |input, cache_read| Usage {
            input: Some(input),
            cache_read,
            ..Usage::default()
        };
        let known = grown(report(100, None), report(60, Some(40)));
        assert_eq!((known.input, known.cache_read), (Some(60), Some(40)));
        let known = grown(known, report(0, Some(0)));
        assert_eq!((known.input, known.cache_read), (Some(60), Some(40)));
        assert_eq!(grown(Usage::default(), Usage::default()), Usage::default());
    }
}
