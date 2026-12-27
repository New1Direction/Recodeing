//! The counts a provider reports while a reply arrives.
//!
//! They are running totals, so within one reply they only grow. A proxy that repeats the start of
//! a reply would otherwise set what was used back to a known zero, and a spend ceiling would not
//! hold. The rule is the one of Solo; `recode-reply-counts-v1.json` has the cases for both.

use recode_core::Usage;
use serde_json::Value;

fn count(object: &Value, pointer: &str) -> Option<u64> {
    object.pointer(pointer).and_then(Value::as_u64)
}

/// What is known after `report`, for a format that counts what it read from its cache as part of
/// the prompt. The two then grow as one: `input` alone gets smaller when more of it was cached.
pub(crate) fn grown(known: Usage, report: Usage) -> Usage {
    let prompt = |usage: &Usage| {
        let cached = usage.cache_read.unwrap_or(0);
        usage.input.map(|fresh| fresh.saturating_add(cached))
    };
    let cache_read = known.cache_read.max(report.cache_read);
    let prompt = prompt(&known).max(prompt(&report));
    Usage {
        input: prompt.map(|all| all.saturating_sub(cache_read.unwrap_or(0))),
        output: known.output.max(report.output),
        cache_read,
        cache_write: known.cache_write.max(report.cache_write),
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
    any
}

/// What is known after one chunk of a chat completion, or after a whole one. `None` when it had no
/// counts; the error says what is wrong with them.
pub(crate) fn chat(value: &Value, known: Usage) -> Result<Option<Usage>, &'static str> {
    let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) else {
        return Ok(None);
    };
    let total = count(usage, "/prompt_tokens");
    let cached = count(usage, "/prompt_tokens_details/cached_tokens")
        .or_else(|| count(usage, "/prompt_cache_hit_tokens"));
    let fresh = match (total, cached) {
        (Some(total), Some(cached)) => Some(
            total
                .checked_sub(cached)
                .ok_or("reports more cached than prompt tokens")?,
        ),
        (total, _) => total,
    };
    let report = Usage {
        input: fresh,
        output: count(usage, "/completion_tokens"),
        cache_read: cached,
        cache_write: None,
        reasoning: count(usage, "/completion_tokens_details/reasoning_tokens"),
        // Chat Completions requests carry no provider tools.
        web_searches: None,
    };
    Ok(Some(grown(known, report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
