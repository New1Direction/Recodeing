//! OpenRouter's prices: dollars for one token as decimal text, turned into whole micro-dollars for a
//! million tokens, rounded up.
//!
//! A price is only taken when it cannot be too low. A model can have several rates, for long prompts
//! or by the time of day, and the highest of each kind is the one that is kept. A model with a fee
//! that is not for a token of text has no price here.

use recode_core::model::Price;
use serde_json::Value;

/// The rate of `pricing`, or `None` when it does not say what every token costs at most.
pub(super) fn openrouter_price(pricing: &Value) -> Option<Price> {
    let mut highest = rate(pricing)?;
    let others = match pricing.get("overrides") {
        None | Some(Value::Null) => &[],
        Some(overrides) => overrides.as_array()?.as_slice(),
    };
    for other in others {
        let other = rate(other)?;
        highest = Price {
            input: highest.input.max(other.input),
            output: highest.output.max(other.output),
            cache_read: highest.cache_read.max(other.cache_read),
            cache_write: highest.cache_write.max(other.cache_write),
        };
    }
    Some(highest)
}

fn rate(pricing: &Value) -> Option<Price> {
    let input = micro_per_million(pricing.get("prompt")?)?;
    let output = micro_per_million(pricing.get("completion")?)?;
    // Not said is the price of the prompt itself, which reading a cache never exceeds.
    let mut price = Price {
        input,
        output,
        cache_read: input,
        cache_write: input,
    };
    for (name, value) in pricing.as_object()? {
        match name.as_str() {
            "prompt" | "completion" | "overrides" => {}
            // When a rate applies, and what is never asked for: searches, sound, a cache for an hour.
            "min_prompt_tokens" | "utc_days" | "utc_start" | "utc_end" => {}
            "web_search" | "audio" | "input_audio_cache" | "input_cache_write_1h" => {}
            "input_cache_read" => price.cache_read = micro_per_million(value)?,
            "input_cache_write" => price.cache_write = micro_per_million(value)?,
            "internal_reasoning" => price.output = price.output.max(micro_per_million(value)?),
            // A picture that is read for more than its tokens, or one that is made, is not counted.
            "image" | "image_token" if micro_per_million(value)? <= input => {}
            "image_output" | "audio_output" if micro_per_million(value)? <= output => {}
            // A fee for each request, or one that is not known here.
            _ if micro_per_million(value)? == 0 => {}
            _ => return None,
        }
    }
    Some(price)
}

/// `"0.000004"` dollars for a token is `4_000_000` micro-dollars for a million of them: the decimal
/// point moves twelve places, and a rest rounds up. `None` for anything but a plain decimal number,
/// and so for the `-1` of a router whose price depends on the model it picks.
fn micro_per_million(value: &Value) -> Option<u64> {
    const PLACES: usize = 12;
    let text = value.as_str()?.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) {
        return None;
    }
    let kept: String = fraction.chars().take(PLACES).collect();
    let rest = fraction.get(kept.len()..)?;
    let moved = format!("{whole}{kept:0<PLACES$}").parse::<u64>().ok()?;
    moved.checked_add(u64::from(rest.bytes().any(|byte| byte != b'0')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn price(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Option<Price> {
        Some(Price {
            input,
            output,
            cache_read,
            cache_write,
        })
    }

    #[test]
    fn a_price_per_token_is_moved_twelve_places_and_rounded_up() {
        let of = |text: &str| micro_per_million(&json!(text));
        assert_eq!(of("0.000004"), Some(4_000_000));
        assert_eq!(of("0.0000000028"), Some(2_800));
        assert_eq!(of("0.0000000000021"), Some(3), "a rest rounds up");
        assert_eq!(of("0.0000000000020000000000"), Some(2));
        assert_eq!(of("0"), Some(0));
        assert_eq!(of("1"), Some(1_000_000_000_000));
        for odd in ["-1", "", ".5", "1e-6", "0.00 1", "free", "99999999999999"] {
            assert_eq!(of(odd), None, "{odd}");
        }
        assert_eq!(
            micro_per_million(&json!(0.1)),
            None,
            "a number is not what they send"
        );
    }

    #[test]
    fn a_plain_price_is_taken_as_it_is() {
        let opus = json!({ "prompt": "0.000004", "completion": "0.00002", "web_search": "0.01",
            "input_cache_read": "0.0000002", "input_cache_write": "0.000005",
            "input_cache_write_1h": "0.000008" });
        assert_eq!(
            openrouter_price(&opus),
            price(4_000_000, 20_000_000, 200_000, 5_000_000)
        );
        let without_cache = json!({ "prompt": "0.000001", "completion": "0.000002" });
        assert_eq!(
            openrouter_price(&without_cache),
            price(1_000_000, 2_000_000, 1_000_000, 1_000_000)
        );
    }

    #[test]
    fn the_highest_rate_counts() {
        let long_prompt = json!({ "prompt": "0.0000001", "completion": "0.0000005",
            "overrides": [{ "min_prompt_tokens": 100_000, "prompt": "0.0000005",
                "completion": "0.0000025" }] });
        assert_eq!(
            openrouter_price(&long_prompt),
            price(500_000, 2_500_000, 500_000, 500_000)
        );
        let by_the_hour = json!({ "prompt": "0.00000015", "completion": "0.0000006", "overrides": [
            { "utc_days": ["monday"], "utc_start": 100, "utc_end": 400, "prompt": "0.0000003",
              "completion": "0.0000012", "input_cache_read": "0.000000006" }] });
        assert_eq!(
            openrouter_price(&by_the_hour),
            price(300_000, 1_200_000, 150_000, 300_000)
        );
    }

    /// An unknown price stays unknown: the spend limit then refuses the model.
    #[test]
    fn a_price_that_could_be_too_low_is_no_price() {
        let base = json!({ "prompt": "0.000001", "completion": "0.000002" });
        assert!(openrouter_price(&base).is_some());
        for (field, value) in [
            ("prompt", json!("-1")),
            ("completion", json!(null)),
            ("request", json!("0.04")),
            ("image", json!("0.002")),
            ("image_output", json!("0.00012")),
            ("some_new_fee", json!("0.5")),
            ("input_cache_read", json!("unknown")),
            ("overrides", json!([{ "min_prompt_tokens": 5 }])),
            ("overrides", json!("see the site")),
        ] {
            let mut pricing = base.clone();
            pricing[field] = value;
            assert_eq!(openrouter_price(&pricing), None, "{field}");
        }
        let mut free_of_fees = base.clone();
        free_of_fees["request"] = json!("0");
        free_of_fees["image"] = json!("0.000001");
        assert!(openrouter_price(&free_of_fees).is_some());
    }
}
