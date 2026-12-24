//! Claude model limits and list prices.

use crate::caps::{ModelInfo, ModelKind, Vendor};
use recode_core::Effort;
use recode_core::model::Price;

const LOW_TO_MAX: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

const fn price(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write,
    }
}

const fn anthropic(
    id: &'static str,
    brisk: bool,
    base_price: Price,
    long_prompt: Option<(u64, Price)>,
) -> ModelInfo {
    // 07 section 11: all of these models have a 1M window, 128K output, image and PDF input,
    // tools, and efforts low to max.
    ModelInfo {
        id,
        vendor: Vendor::Anthropic,
        kind: ModelKind::Chat,
        context_window: Some(1_000_000),
        max_output_tokens: Some(128_000),
        vision: true,
        tools: true,
        efforts: LOW_TO_MAX,
        brisk,
        base_price: Some(base_price),
        long_prompt,
        price_change: None,
    }
}

/// The models that accept `fallbacks: "default"`. Haiku 5.5 has no fallback.
pub(crate) const WITH_FALLBACK: [&str; 5] = [
    "claude-fable-5-2",
    "claude-opus-5-6",
    "claude-sonnet-5-6",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
];

/// Every Claude model this build knows.
pub const MODELS: &[ModelInfo] = &[
    // ---- Anthropic: $8/$40, $4/$20, $2/$10, $0.10/$0.50; cache read and 5-minute cache write
    // as listed. Fast mode exists on Fable 5.2 and Opus 5.5 only.
    anthropic(
        "claude-fable-5-2",
        true,
        price(8_000_000, 40_000_000, 200_000, 10_000_000),
        None,
    ),
    anthropic(
        "claude-opus-5-6",
        false,
        price(4_000_000, 20_000_000, 200_000, 5_000_000),
        None,
    ),
    anthropic(
        "claude-sonnet-5-6",
        false,
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
        None,
    ),
    anthropic(
        "claude-opus-5-5",
        true,
        price(4_000_000, 20_000_000, 200_000, 5_000_000),
        None,
    ),
    anthropic(
        "claude-sonnet-5-5",
        false,
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
        None,
    ),
    anthropic(
        "claude-haiku-5-5",
        false,
        price(100_000, 500_000, 10_000, 125_000),
        Some((100_000, price(500_000, 2_500_000, 50_000, 625_000))),
    ),
];

pub(crate) fn lookup(model: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|info| info.id == model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_fallback_models_are_known() {
        for (index, model) in MODELS.iter().enumerate() {
            assert!(MODELS[index + 1..].iter().all(|other| other.id != model.id));
        }
        assert!(WITH_FALLBACK.iter().all(|id| lookup(id).is_some()));
    }

    /// Sending the fast tier to a model without one is an error, and a wrong price makes every
    /// spend ceiling wrong.
    #[test]
    fn the_5_6_models_cost_what_the_5_5_models_do_and_have_no_fast_tier() {
        for family in ["opus", "sonnet"] {
            let new = lookup(&format!("claude-{family}-5-6")).unwrap();
            let old = lookup(&format!("claude-{family}-5-5")).unwrap();
            assert_eq!(new.base_price, old.base_price);
            assert_eq!(new.max_output_tokens, Some(128_000));
            assert!(!new.brisk);
        }
    }
}
