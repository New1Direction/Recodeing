//! What a call of the engine costs: the prices that the person set, and the tokens that the provider reports.

use serde_json::Value;

/// USD per token (input, output) for engine calls. Only explicit operator
/// configuration counts; without it the gateway refuses (fail closed), since
/// a spend ceiling cannot be enforced against unknown prices.
pub fn engine_pricing() -> Option<(f64, f64)> {
    let env = |k: &str| price(&std::env::var(k).ok()?);
    Some((
        env("ORBD_PRICE_IN_PER_MTOK")? / 1e6,
        env("ORBD_PRICE_OUT_PER_MTOK")? / 1e6,
    ))
}

/// A price that a ceiling can be kept with.
fn price(text: &str) -> Option<f64> {
    let price = text.parse::<f64>().ok()?;
    (price.is_finite() && price >= 0.0).then_some(price)
}

/// (prompt tokens, completion tokens, cost) from an Anthropic usage block. `None` when it does not say how many
/// tokens there were: that is never taken for none.
pub fn usage_cost(u: &Value, p_in: f64, p_out: f64) -> Option<(i64, i64, f64)> {
    let counted = |tokens: &Value| tokens.as_i64().filter(|tokens| *tokens >= 0);
    // Only the two for the cache may be left out.
    let of_cache = |k: &str| match &u[k] {
        Value::Null => Some(0),
        tokens => counted(tokens),
    };
    let (inp, cw, cr, out) = (
        counted(&u["input_tokens"])?,
        of_cache("cache_creation_input_tokens")?,
        of_cache("cache_read_input_tokens")?,
        counted(&u["output_tokens"])?,
    );
    let cost =
        inp as f64 * p_in + cw as f64 * p_in * 1.25 + cr as f64 * p_in * 0.1 + out as f64 * p_out;
    Some((inp + cw + cr, out, cost))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_response_that_does_not_say_its_tokens_is_not_free() {
        assert_eq!(
            usage_cost(
                &json!({ "input_tokens": 0, "output_tokens": 0 }),
                3e-6,
                15e-6
            ),
            Some((0, 0, 0.0))
        );
        for unknown in [
            Value::Null,
            json!({}),
            json!({ "input_tokens": 100 }),
            json!({ "output_tokens": 7 }),
            json!({ "input_tokens": -100, "output_tokens": 7 }),
            json!({ "input_tokens": 100, "output_tokens": "7" }),
            json!({ "input_tokens": 100, "output_tokens": 7, "cache_read_input_tokens": -1 }),
        ] {
            assert_eq!(usage_cost(&unknown, 3e-6, 15e-6), None, "{unknown}");
        }
    }

    #[test]
    fn a_price_below_zero_or_that_is_no_number_is_no_price() {
        assert_eq!([price("3"), price("0")], [Some(3.0), Some(0.0)]);
        for text in ["-3", "NaN", "inf", "", "three"] {
            assert_eq!(price(text), None, "{text}");
        }
    }
}
