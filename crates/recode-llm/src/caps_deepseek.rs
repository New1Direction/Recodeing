//! DeepSeek model capabilities and conservative (peak-rate) pricing table.
//!
//! `deepseek-flash` routes to `DeepSeek-V4.1-Flash-1214` on DeepSeek's native API
//! (`https://api.deepseek.com/v1`), with a 1M context window (`1_048_576`), 384K max output
//! (`393_216`), parallel tool calling, and peak pricing ($0.30/1M input miss, $0.006/1M cache hit,
//! $1.20/1M output; off-peak is 50% cheaper, so peak rates stay conservative for Spend Fuse).

use crate::caps::{ModelInfo, ModelKind, Vendor};
use recode_core::Effort;
use recode_core::model::Price;

const DEEPSEEK_EFFORTS: &[Effort] = &[
    Effort::None,
    Effort::Minimal,
    Effort::Low,
    Effort::Medium,
    Effort::High,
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

const fn deepseek(
    id: &'static str,
    context: u64,
    output: u32,
    efforts: &'static [Effort],
    rate: Price,
) -> ModelInfo {
    ModelInfo {
        id,
        vendor: Vendor::DeepSeek,
        kind: ModelKind::Chat,
        context_window: Some(context),
        max_output_tokens: Some(output),
        vision: false,
        tools: true,
        efforts,
        brisk: false,
        base_price: Some(rate),
        long_prompt: None,
        price_change: None,
    }
}

/// Peak pricing for DeepSeek-V4.1-Flash-1214 ($0.30 in / $1.20 out / $0.006 cache hit per 1M).
const V4_1_FLASH_PEAK: Price = price(300_000, 1_200_000, 6_000, 300_000);
/// Conservative standard pricing for `deepseek-chat` / `deepseek-reasoner`.
const DEEPSEEK_CHAT_RATE: Price = price(270_000, 1_100_000, 70_000, 270_000);
const DEEPSEEK_REASONER_RATE: Price = price(550_000, 2_190_000, 140_000, 550_000);

pub const MODELS: &[ModelInfo] = &[
    // Native DeepSeek API aliases for DeepSeek-V4.1-Flash-1214 (1M ctx, 384K max output).
    deepseek(
        "deepseek-flash",
        1_048_576,
        393_216,
        DEEPSEEK_EFFORTS,
        V4_1_FLASH_PEAK,
    ),
    deepseek(
        "deepseek-v4.1-flash-1214",
        1_048_576,
        393_216,
        DEEPSEEK_EFFORTS,
        V4_1_FLASH_PEAK,
    ),
    deepseek(
        "deepseek-v4.1-flash",
        1_048_576,
        393_216,
        DEEPSEEK_EFFORTS,
        V4_1_FLASH_PEAK,
    ),
    deepseek(
        "deepseek-v4-flash",
        1_048_576,
        393_216,
        DEEPSEEK_EFFORTS,
        V4_1_FLASH_PEAK,
    ),
    // OpenRouter model IDs for DeepSeek-V4.1-Flash-1214.
    deepseek(
        "deepseek/deepseek-v4.1-flash-1214",
        1_048_576,
        393_216,
        DEEPSEEK_EFFORTS,
        V4_1_FLASH_PEAK,
    ),
    deepseek(
        "deepseek/deepseek-v4.1-flash",
        1_048_576,
        393_216,
        DEEPSEEK_EFFORTS,
        V4_1_FLASH_PEAK,
    ),
    // General-purpose & reasoning DeepSeek native IDs.
    deepseek("deepseek-chat", 128_000, 8_192, &[], DEEPSEEK_CHAT_RATE),
    deepseek(
        "deepseek-reasoner",
        128_000,
        65_536,
        DEEPSEEK_EFFORTS,
        DEEPSEEK_REASONER_RATE,
    ),
];

pub fn lookup(model: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|info| info.id == model)
}

#[cfg(test)]
mod tests {
    use crate::caps::{caps, cost_micro_usd};
    use recode_core::{Tempo, Usage};

    #[test]
    fn deepseek_v4_1_flash_caps_and_conservative_pricing() {
        for id in [
            "deepseek-flash",
            "deepseek-v4.1-flash-1214",
            "deepseek/deepseek-v4.1-flash-1214",
        ] {
            let c = caps(id);
            assert_eq!(c.context_window, Some(1_048_576), "{id}");
            assert_eq!(c.max_output_tokens, Some(393_216), "{id}");
            assert!(c.tools, "{id}");
            let usage = Usage {
                input: Some(1_000_000),
                output: Some(1_000_000),
                ..Usage::default()
            };
            // $0.30 + $1.20 = $1.50 = 1_500_000 micro-USD.
            assert_eq!(cost_micro_usd(id, &usage, Tempo::Steady), Some(1_500_000));
        }
    }
}
