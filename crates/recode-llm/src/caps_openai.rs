//! OpenAI model limits and list prices, and those of the two makers' models that Recodeing offers
//! through OpenRouter.
//!
//! Prices from developers.openai.com/api/docs/pricing and openrouter.ai/api/v1/models, read on
//! 2026-12-26. OpenRouter passes the maker's own price on.
//!
//! `solo/tools/models.py` reads these rows by the names of the functions that make them, for the
//! table of `recode-solo`.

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
/// With the mode that decides itself how long the model works.
const LOW_TO_PERSISTENT: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
    Effort::Persistent,
];
const NONE_TO_MAX: &[Effort] = &[
    Effort::None,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];
const NONE_TO_XHIGH: &[Effort] = &[
    Effort::None,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
];
const LOW_TO_XHIGH: &[Effort] = &[Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh];
/// The provider's page does not list what the model accepts, so no effort is sent.
const UNLISTED: &[Effort] = &[];

/// The window of the models that bill a long prompt at a higher rate.
const LONG_WINDOW: u64 = 1_050_000;
/// A prompt of more tokens than this is a long one.
const LONG_PROMPT: u64 = 272_000;

const fn price(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write,
    }
}

/// What the whole request costs when its prompt is a long one: input and cache at twice the rate,
/// output at one and a half times.
const fn long_prompt(base: Price) -> Option<(u64, Price)> {
    let long = price(
        base.input * 2,
        base.output * 3 / 2,
        base.cache_read * 2,
        base.cache_write * 2,
    );
    Some((LONG_PROMPT, long))
}

/// A model with the long window. The fast tier at twice the price is listed for all of these.
const fn long(id: &'static str, efforts: &'static [Effort], base_price: Price) -> ModelInfo {
    ModelInfo {
        id,
        vendor: Vendor::OpenAi,
        kind: ModelKind::Chat,
        context_window: Some(LONG_WINDOW),
        max_output_tokens: Some(128_000),
        vision: true,
        tools: true,
        efforts,
        brisk: true,
        base_price: Some(base_price),
        long_prompt: long_prompt(base_price),
        price_change: None,
    }
}

/// A model with a window of 400,000 tokens, which has one rate for every prompt.
const fn short(id: &'static str, efforts: &'static [Effort], base_price: Price) -> ModelInfo {
    ModelInfo {
        context_window: Some(400_000),
        long_prompt: None,
        ..long(id, efforts, base_price)
    }
}

/// A model for which no fast tier is listed.
const fn without_fast(row: ModelInfo) -> ModelInfo {
    ModelInfo {
        brisk: false,
        ..row
    }
}

/// A Claude model under OpenRouter's name for it.
const fn claude_through_openrouter(id: &'static str, base_price: Price) -> ModelInfo {
    ModelInfo {
        vendor: Vendor::Anthropic,
        context_window: Some(1_000_000),
        brisk: false,
        ..short(id, UNLISTED, base_price)
    }
}

const fn image(id: &'static str) -> ModelInfo {
    ModelInfo {
        id,
        vendor: Vendor::OpenAi,
        kind: ModelKind::Image,
        context_window: None,
        max_output_tokens: None,
        vision: false,
        tools: false,
        efforts: UNLISTED,
        brisk: false,
        base_price: None,
        long_prompt: None,
        price_change: None,
    }
}

pub const MODELS: &[ModelInfo] = &[
    long(
        "gpt-6.3-astra",
        LOW_TO_PERSISTENT,
        price(8_000_000, 40_000_000, 400_000, 10_000_000),
    ),
    long(
        "gpt-6.2-astra",
        UNLISTED,
        price(8_000_000, 40_000_000, 400_000, 10_000_000),
    ),
    long(
        "gpt-6-astra",
        LOW_TO_MAX,
        price(10_000_000, 50_000_000, 1_000_000, 12_500_000),
    ),
    long(
        "gpt-6.2-sol",
        UNLISTED,
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
    ),
    long(
        "gpt-6.1-sol",
        LOW_TO_MAX,
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
    ),
    long(
        "gpt-6.1-terra",
        NONE_TO_MAX,
        price(1_000_000, 5_000_000, 50_000, 1_250_000),
    ),
    long(
        "gpt-6-sol",
        NONE_TO_MAX,
        price(2_000_000, 10_000_000, 200_000, 2_500_000),
    ),
    long(
        "gpt-6-luna",
        NONE_TO_MAX,
        price(100_000, 500_000, 10_000, 125_000),
    ),
    long(
        "gpt-5.6-sol",
        NONE_TO_MAX,
        price(5_000_000, 30_000_000, 500_000, 6_250_000),
    ),
    // Another name for Sol. The price page has only the full name.
    long(
        "gpt-5.6",
        NONE_TO_MAX,
        price(5_000_000, 30_000_000, 500_000, 6_250_000),
    ),
    // Efforts for the two smaller 5.6 models were not read.
    long(
        "gpt-5.6-terra",
        UNLISTED,
        price(2_000_000, 12_000_000, 200_000, 2_500_000),
    ),
    long(
        "gpt-5.6-luna",
        UNLISTED,
        price(200_000, 1_200_000, 20_000, 250_000),
    ),
    // 5.5 and older do not bill cache writes apart from input.
    long(
        "gpt-5.5",
        NONE_TO_XHIGH,
        price(5_000_000, 30_000_000, 500_000, 5_000_000),
    ),
    long(
        "gpt-5.5-2026-04-23",
        NONE_TO_XHIGH,
        price(5_000_000, 30_000_000, 500_000, 5_000_000),
    ),
    long(
        "gpt-5.4",
        NONE_TO_XHIGH,
        price(2_500_000, 15_000_000, 250_000, 2_500_000),
    ),
    long(
        "gpt-5.4-2026-03-05",
        NONE_TO_XHIGH,
        price(2_500_000, 15_000_000, 250_000, 2_500_000),
    ),
    short(
        "gpt-5.4-mini",
        NONE_TO_XHIGH,
        price(750_000, 4_500_000, 75_000, 750_000),
    ),
    short(
        "gpt-5.4-mini-2026-03-17",
        NONE_TO_XHIGH,
        price(750_000, 4_500_000, 75_000, 750_000),
    ),
    // Shuts down on 2027-04-01. No fast tier is listed for it.
    without_fast(short(
        "gpt-5.3-codex",
        LOW_TO_XHIGH,
        price(1_750_000, 14_000_000, 175_000, 1_750_000),
    )),
    image("gpt-image-2.6-sunburst"),
    image("gpt-image-2.6-flare"),
    image("gpt-image-2.5-sunburst"),
    image("gpt-image-2.5-flare"),
    // ---- Through OpenRouter, under its names.
    claude_through_openrouter(
        "anthropic/claude-sonnet-5.6",
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
    ),
    claude_through_openrouter(
        "anthropic/claude-opus-5.6",
        price(4_000_000, 20_000_000, 200_000, 5_000_000),
    ),
    without_fast(long(
        "openai/gpt-6.2-sol",
        UNLISTED,
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
    )),
    without_fast(long(
        "openai/gpt-6.3-astra",
        UNLISTED,
        price(8_000_000, 40_000_000, 400_000, 10_000_000),
    )),
    // OpenRouter lists it until 2027-02-09; OpenAI itself shut it down on 2026-12-11.
    without_fast(short(
        "openai/gpt-5",
        UNLISTED,
        price(1_250_000, 10_000_000, 125_000, 1_250_000),
    )),
];

pub fn lookup(model: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|info| info.id == model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::cost_micro_usd;
    use recode_core::{Tempo, Usage};

    fn million_in_and_out(model: &str) -> Option<u64> {
        let usage = Usage {
            input: Some(1_000_000),
            output: Some(1_000_000),
            ..Usage::default()
        };
        cost_micro_usd(model, &usage, Tempo::Steady)
    }

    #[test]
    fn ids_are_unique() {
        for (index, model) in MODELS.iter().enumerate() {
            assert!(
                MODELS[index + 1..].iter().all(|other| other.id != model.id),
                "{} is listed twice",
                model.id
            );
        }
    }

    #[test]
    fn efforts_are_listed_lowest_first() {
        for model in MODELS {
            assert!(
                model.efforts.windows(2).all(|pair| pair[0] < pair[1]),
                "{}",
                model.id
            );
        }
    }

    // The price page: "Prompts over 272K input tokens cost 2x on input and cache rates and 1.5x on
    // output", for every model with the long window. Six of them had no such rate here, so a long
    // conversation was counted at about half of what it cost.
    #[test]
    fn every_model_with_the_long_window_costs_more_for_a_long_prompt() {
        let with_it: Vec<_> = MODELS
            .iter()
            .filter(|row| row.context_window == Some(LONG_WINDOW))
            .collect();
        assert!(with_it.len() > 10, "only {}", with_it.len());
        for row in with_it {
            let base = row.base_price.unwrap();
            let (threshold, long) = row.long_prompt.unwrap_or_else(|| panic!("{}", row.id));
            assert_eq!(threshold, 272_000, "{}", row.id);
            assert_eq!(
                long,
                price(
                    base.input * 2,
                    base.output * 3 / 2,
                    base.cache_read * 2,
                    base.cache_write * 2
                ),
                "{}",
                row.id
            );
        }
    }

    // A million tokens in is a long prompt: twice the input rate and one and a half times the output.
    #[test]
    fn a_long_request_costs_what_the_price_page_says() {
        assert_eq!(million_in_and_out("gpt-5.6-sol"), Some(55_000_000));
        assert_eq!(million_in_and_out("gpt-6.1-sol"), Some(19_000_000));
        assert_eq!(million_in_and_out("gpt-6.3-astra"), Some(76_000_000));
        // One rate for every prompt.
        assert_eq!(million_in_and_out("gpt-5.4-mini"), Some(5_250_000));
        assert_eq!(
            million_in_and_out("anthropic/claude-sonnet-5.6"),
            Some(12_000_000)
        );
    }
}
