//! What each known model can do and what it costs.
//!
//! The table is filled from the provider documentation read on 2026-11-10 (research notes 07,
//! section 11, for Anthropic; 08 for OpenAI, Google and xAI). A model that is not in the table
//! has empty caps: every limit is `None`, every flag `false`, no price. Nothing is guessed from
//! a model's name.
//!
//! Prices are micro-dollars per million tokens (`$1.00` is `1_000_000`).
//!
//! | Rule | Where it applies |
//! | --- | --- |
//! | A longer prompt moves the whole request to a higher rate | Haiku 5.5 above 100,000 tokens; several OpenAI models above 272,000; Gemini 3.1 Pro above 200,000; xAI from 200,000 |
//! | The list price changes on a published date | Gemini 4 on 2026-12-01; Gemini 3.8 and 3.6 Flash on 2027-01-01 |
//! | A fast tier costs more | Not priced here: [`ModelInfo::price`] returns `None` for `Tempo::Brisk` |
//!
//! `ModelCaps::price` (what [`Provider::caps`](recode_core::Provider::caps) returns) is the
//! short-prompt, standard-speed rate in force now. For the exact rate of one request use
//! [`cost_micro_usd`] or [`ModelInfo::price`], which apply the rules above.
//!
//! # Limits
//!
//! - Web-search fees, image-output tokens and batch discounts are not modelled.
//! - Where a provider bills cache writes as ordinary input, `cache_write` equals `input`.
//! - `vision` and `tools` are `false` when the research did not say, even if the model can.
//! - The table goes stale. A provider's live model list always wins over it when an adapter has
//!   one.

use recode_core::model::Price;
use recode_core::{Effort, ModelCaps, Tempo, Usage};
use std::time::{SystemTime, UNIX_EPOCH};

/// Who makes a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vendor {
    /// Claude models.
    Anthropic,
    /// GPT models.
    OpenAi,
    /// Gemini models.
    Google,
    /// Grok models.
    Xai,
}

/// What a model produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelKind {
    /// Text in, text and tool calls out.
    Chat,
    /// Generates or edits images. Not usable as a chat model.
    Image,
}

/// One row of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    /// The provider's model id.
    pub id: &'static str,
    /// Who makes it.
    pub vendor: Vendor,
    /// Chat or image generation.
    pub kind: ModelKind,
    /// Tokens the model can read and write in one request, when known.
    pub context_window: Option<u64>,
    /// Most tokens one reply can hold, when known.
    pub max_output_tokens: Option<u32>,
    /// Whether it reads images.
    pub vision: bool,
    /// Whether it can call tools.
    pub tools: bool,
    /// Efforts the model accepts, lowest first. Empty when it has none or the research did not
    /// list them.
    pub efforts: &'static [Effort],
    /// Whether the provider sells a faster tier for this model.
    pub brisk: bool,
    /// The short-prompt rate at standard speed.
    pub base_price: Option<Price>,
    /// `(tokens, rate)`: a prompt of more than `tokens` is billed at `rate` instead.
    pub long_prompt: Option<(u64, Price)>,
    /// `(unix seconds, rate)`: from that moment `rate` replaces `base_price`.
    pub price_change: Option<(u64, Price)>,
}

impl ModelInfo {
    /// The caps as `recode-core` describes them, with the short-prompt rate in force at
    /// `now_unix`.
    pub fn caps(&self, now_unix: u64) -> ModelCaps {
        ModelCaps {
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            vision: self.vision,
            tools: self.tools,
            efforts: self.efforts.to_vec(),
            brisk: self.brisk,
            price: self.short_prompt_price(now_unix),
            // A model's own trait: the connection that sends its requests sets this.
            ignores_output_cap: false,
        }
    }

    fn short_prompt_price(&self, now_unix: u64) -> Option<Price> {
        match self.price_change {
            Some((from, price)) if now_unix >= from => Some(price),
            _ => self.base_price,
        }
    }

    /// The rate for one request. `None` when it cannot be known: the model has no price, the
    /// request used the fast tier, or the model has a long-prompt rate and `usage` does not say
    /// how long the prompt was.
    pub fn price(&self, usage: &Usage, tempo: Tempo, now_unix: u64) -> Option<Price> {
        if tempo == Tempo::Brisk {
            return None;
        }
        let short = self.short_prompt_price(now_unix)?;
        match self.long_prompt {
            None => Some(short),
            Some((threshold, long)) => {
                let prompt = usage.context_tokens()?;
                Some(if prompt > threshold { long } else { short })
            }
        }
    }
}

const fn price(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write,
    }
}

const LOW_TO_MAX: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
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
const LOW_TO_HIGH: &[Effort] = &[Effort::Low, Effort::Medium, Effort::High];
const MINIMAL_TO_HIGH: &[Effort] = &[Effort::Minimal, Effort::Low, Effort::Medium, Effort::High];
const UNLISTED: &[Effort] = &[];

/// 2026-12-01T00:00:00Z.
const DEC_2026: u64 = 1_796_083_200;
/// 2027-01-01T00:00:00Z.
const JAN_2027: u64 = 1_798_761_600;

const fn anthropic(
    id: &'static str,
    brisk: bool,
    base_price: Price,
    long_prompt: Option<(u64, Price)>,
) -> ModelInfo {
    // 07 section 11: all four current models have a 1M window, 128K output, image and PDF input,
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

const fn openai(
    id: &'static str,
    context_window: u64,
    efforts: &'static [Effort],
    base_price: Price,
    surcharge: bool,
) -> ModelInfo {
    // 08 section 1.2. Above 272K input tokens some models bill 2x input and cache rates and 1.5x
    // output for the whole request. The 2x fast tier is listed for the priced chat models.
    let long_prompt = if surcharge {
        Some((
            272_000,
            price(
                base_price.input * 2,
                base_price.output * 3 / 2,
                base_price.cache_read * 2,
                base_price.cache_write * 2,
            ),
        ))
    } else {
        None
    };
    ModelInfo {
        id,
        vendor: Vendor::OpenAi,
        kind: ModelKind::Chat,
        context_window: Some(context_window),
        max_output_tokens: Some(128_000),
        vision: true,
        tools: true,
        efforts,
        brisk: true,
        base_price: Some(base_price),
        long_prompt,
        price_change: None,
    }
}

const fn gemini(
    id: &'static str,
    efforts: &'static [Effort],
    base_price: Price,
    long_prompt: Option<(u64, Price)>,
    price_change: Option<(u64, Price)>,
) -> ModelInfo {
    // 08 section 2.2. Gemini bills no separate cache-write rate, so cache_write equals input.
    ModelInfo {
        id,
        vendor: Vendor::Google,
        kind: ModelKind::Chat,
        context_window: Some(1_048_576),
        max_output_tokens: Some(65_536),
        vision: true,
        tools: true,
        efforts,
        brisk: false,
        base_price: Some(base_price),
        long_prompt,
        price_change,
    }
}

const fn xai(
    id: &'static str,
    context_window: u64,
    efforts: &'static [Effort],
    base_price: Price,
    long: Price,
) -> ModelInfo {
    // 08 section 5.2. The higher rate applies once the prompt reaches 200K tokens. No output
    // limit is stated. Cache writes are not billed apart from input.
    ModelInfo {
        id,
        vendor: Vendor::Xai,
        kind: ModelKind::Chat,
        context_window: Some(context_window),
        max_output_tokens: None,
        vision: true,
        tools: true,
        efforts,
        brisk: false,
        base_price: Some(base_price),
        long_prompt: Some((199_999, long)),
        price_change: None,
    }
}

const fn image(
    id: &'static str,
    vendor: Vendor,
    context_window: Option<u64>,
    max_output_tokens: Option<u32>,
) -> ModelInfo {
    ModelInfo {
        id,
        vendor,
        kind: ModelKind::Image,
        context_window,
        max_output_tokens,
        vision: false,
        tools: false,
        efforts: UNLISTED,
        brisk: false,
        base_price: None,
        long_prompt: None,
        price_change: None,
    }
}

/// Every model this build knows.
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
    // ---- OpenAI
    openai(
        "gpt-6-astra",
        1_050_000,
        LOW_TO_MAX,
        price(10_000_000, 50_000_000, 1_000_000, 12_500_000),
        true,
    ),
    openai(
        "gpt-6.1-sol",
        1_050_000,
        LOW_TO_MAX,
        price(2_000_000, 10_000_000, 100_000, 2_500_000),
        false,
    ),
    openai(
        "gpt-6.1-terra",
        1_050_000,
        NONE_TO_MAX,
        price(1_000_000, 5_000_000, 50_000, 1_250_000),
        true,
    ),
    openai(
        "gpt-6-sol",
        1_050_000,
        NONE_TO_MAX,
        price(2_000_000, 10_000_000, 200_000, 2_500_000),
        true,
    ),
    openai(
        "gpt-6-luna",
        1_050_000,
        NONE_TO_MAX,
        price(100_000, 500_000, 10_000, 125_000),
        true,
    ),
    openai(
        "gpt-5.6-sol",
        1_050_000,
        NONE_TO_MAX,
        price(4_000_000, 20_000_000, 400_000, 5_000_000),
        false,
    ),
    openai(
        "gpt-5.6",
        1_050_000,
        NONE_TO_MAX,
        price(4_000_000, 20_000_000, 400_000, 5_000_000),
        false,
    ),
    // Efforts for the two smaller 5.6 models were not read.
    openai(
        "gpt-5.6-terra",
        1_050_000,
        UNLISTED,
        price(2_000_000, 12_000_000, 200_000, 2_500_000),
        false,
    ),
    openai(
        "gpt-5.6-luna",
        1_050_000,
        UNLISTED,
        price(200_000, 1_200_000, 20_000, 250_000),
        false,
    ),
    // 5.5 and 5.4 do not bill cache writes apart from input.
    openai(
        "gpt-5.5",
        1_050_000,
        NONE_TO_XHIGH,
        price(5_000_000, 30_000_000, 500_000, 5_000_000),
        false,
    ),
    openai(
        "gpt-5.5-2026-04-23",
        1_050_000,
        NONE_TO_XHIGH,
        price(5_000_000, 30_000_000, 500_000, 5_000_000),
        false,
    ),
    openai(
        "gpt-5.4",
        1_050_000,
        NONE_TO_XHIGH,
        price(2_500_000, 15_000_000, 250_000, 2_500_000),
        true,
    ),
    openai(
        "gpt-5.4-2026-03-05",
        1_050_000,
        NONE_TO_XHIGH,
        price(2_500_000, 15_000_000, 250_000, 2_500_000),
        true,
    ),
    openai(
        "gpt-5.4-mini",
        400_000,
        NONE_TO_XHIGH,
        price(750_000, 4_500_000, 75_000, 750_000),
        false,
    ),
    openai(
        "gpt-5.4-mini-2026-03-17",
        400_000,
        NONE_TO_XHIGH,
        price(750_000, 4_500_000, 75_000, 750_000),
        false,
    ),
    image("gpt-image-2.6-sunburst", Vendor::OpenAi, None, None),
    image("gpt-image-2.6-flare", Vendor::OpenAi, None, None),
    image("gpt-image-2.5-sunburst", Vendor::OpenAi, None, None),
    image("gpt-image-2.5-flare", Vendor::OpenAi, None, None),
    // ---- Google
    gemini(
        "gemini-4-neon",
        LOW_TO_XHIGH,
        price(3_000_000, 15_000_000, 150_000, 3_000_000),
        None,
        None,
    ),
    gemini(
        "gemini-4-carbon",
        LOW_TO_HIGH,
        price(2_000_000, 10_000_000, 100_000, 2_000_000),
        None,
        Some((DEC_2026, price(4_000_000, 20_000_000, 200_000, 4_000_000))),
    ),
    gemini(
        "gemini-4-argon",
        LOW_TO_HIGH,
        price(2_000_000, 10_000_000, 100_000, 2_000_000),
        None,
        Some((DEC_2026, price(4_000_000, 20_000_000, 200_000, 4_000_000))),
    ),
    gemini(
        "gemini-3.8-flash",
        LOW_TO_HIGH,
        price(750_000, 3_750_000, 75_000, 750_000),
        None,
        Some((JAN_2027, price(1_500_000, 7_500_000, 150_000, 1_500_000))),
    ),
    gemini(
        "gemini-3.6-flash",
        MINIMAL_TO_HIGH,
        price(750_000, 3_750_000, 75_000, 750_000),
        None,
        Some((JAN_2027, price(1_500_000, 7_500_000, 150_000, 1_500_000))),
    ),
    gemini(
        "gemini-3.5-flash-lite",
        MINIMAL_TO_HIGH,
        price(300_000, 2_500_000, 30_000, 300_000),
        None,
        None,
    ),
    // Thinking levels for 3.1 Pro were not read.
    gemini(
        "gemini-3.1-pro-preview",
        UNLISTED,
        price(2_000_000, 12_000_000, 200_000, 2_000_000),
        Some((200_000, price(4_000_000, 18_000_000, 400_000, 4_000_000))),
        None,
    ),
    image(
        "gemini-nano-banana-2.1",
        Vendor::Google,
        Some(131_072),
        Some(32_768),
    ),
    image(
        "gemini-3-pro-image",
        Vendor::Google,
        Some(65_536),
        Some(32_768),
    ),
    // ---- xAI
    xai(
        "grok-4.7",
        500_000,
        LOW_TO_XHIGH,
        price(2_000_000, 6_000_000, 500_000, 2_000_000),
        price(4_000_000, 12_000_000, 1_000_000, 4_000_000),
    ),
    xai(
        "grok-4.6",
        500_000,
        LOW_TO_XHIGH,
        price(2_000_000, 6_000_000, 500_000, 2_000_000),
        price(4_000_000, 12_000_000, 1_000_000, 4_000_000),
    ),
    // 4.5 accepts `xhigh` but treats it as `high`.
    xai(
        "grok-4.5",
        500_000,
        LOW_TO_HIGH,
        price(2_000_000, 6_000_000, 300_000, 2_000_000),
        price(4_000_000, 12_000_000, 600_000, 4_000_000),
    ),
    xai(
        "grok-4.3",
        1_000_000,
        UNLISTED,
        price(1_250_000, 2_500_000, 200_000, 1_250_000),
        price(2_500_000, 5_000_000, 400_000, 2_500_000),
    ),
    xai(
        "grok-build-0.1",
        256_000,
        UNLISTED,
        price(1_000_000, 2_000_000, 200_000, 1_000_000),
        price(2_000_000, 4_000_000, 400_000, 2_000_000),
    ),
    image("grok-imagine-image-2.0", Vendor::Xai, None, None),
    image("grok-imagine-image", Vendor::Xai, None, None),
];

/// The table row for `model`, matched on the exact id.
pub fn lookup(model: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|info| info.id == model)
}

/// The table row for `model` when it belongs to `vendor`.
pub fn lookup_vendor(vendor: Vendor, model: &str) -> Option<&'static ModelInfo> {
    lookup(model).filter(|info| info.vendor == vendor)
}

/// Caps for `model` as of now. Empty caps for a model that is not in the table.
pub fn caps(model: &str) -> ModelCaps {
    lookup(model)
        .map(|info| info.caps(now_unix()))
        .unwrap_or_default()
}

/// Caps for `model` when it belongs to `vendor`; empty otherwise.
pub fn caps_for_vendor(vendor: Vendor, model: &str) -> ModelCaps {
    lookup_vendor(vendor, model)
        .map(|info| info.caps(now_unix()))
        .unwrap_or_default()
}

/// What one request cost, in micro-dollars. `None` whenever the rate or the token counts are not
/// known; an unknown cost is never zero.
pub fn cost_micro_usd(model: &str, usage: &Usage, tempo: Tempo) -> Option<u64> {
    lookup(model)?
        .price(usage, tempo, now_unix())?
        .cost_micro_usd(usage)
}

/// What one search by a provider's own web search tool costs, in micro-dollars, on top of the
/// tokens: $10 for 1,000 searches, on Anthropic and on OpenAI.
pub const WEB_SEARCH_FEE_MICRO_USD: u64 = 10_000;

/// What one request to `model` cost, in micro-dollars, for the spend ceiling and the take's totals:
/// its tokens and [`WEB_SEARCH_FEE_MICRO_USD`] for each search it ran. Only Anthropic and OpenAI
/// connections are sent server tools; each counts the searches a reply shows when its usage
/// leaves the count out, so a request with no count ran none. A model in the table is
/// priced by its rules ([`cost_micro_usd`]). Any other model is priced from `provider_price`, the
/// flat rate its provider declares, at standard speed only. `None` whenever the rate or the token
/// counts are not known; an unknown cost is never zero.
pub fn request_cost_micro_usd(
    model: &str,
    provider_price: Option<Price>,
    usage: &Usage,
    tempo: Tempo,
) -> Option<u64> {
    let tokens = if lookup(model).is_some() {
        cost_micro_usd(model, usage, tempo)?
    } else if tempo == Tempo::Steady {
        provider_price?.cost_micro_usd(usage)?
    } else {
        return None;
    };
    let searches = usage
        .web_searches
        .unwrap_or(0)
        .checked_mul(WEB_SEARCH_FEE_MICRO_USD)?;
    tokens.checked_add(searches)
}

/// Seconds since the Unix epoch. A clock set before 1970 reads as 0.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Pick the effort to send: `wanted` if the model accepts it, else the highest accepted effort
/// below it, else the lowest accepted effort. `None` when `accepted` is empty.
pub fn clamp_effort(wanted: Effort, accepted: &[Effort]) -> Option<Effort> {
    if accepted.contains(&wanted) {
        return Some(wanted);
    }
    accepted
        .iter()
        .copied()
        .filter(|effort| *effort < wanted)
        .max()
        .or_else(|| accepted.iter().copied().min())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_models_have_empty_caps() {
        assert_eq!(lookup("claude-opus-9"), None);
        assert_eq!(caps("some-local-model:latest"), ModelCaps::default());
        assert_eq!(caps("some-local-model:latest").context_window, None);
        assert_eq!(caps("some-local-model:latest").price, None);
        assert_eq!(
            cost_micro_usd("some-local-model:latest", &usage(10, 10), Tempo::Steady),
            None
        );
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

    fn usage(input: u64, output: u64) -> Usage {
        Usage {
            input: Some(input),
            output: Some(output),
            ..Usage::default()
        }
    }

    #[test]
    fn anthropic_rows_match_the_spec() {
        let opus = caps("claude-opus-5-5");
        assert_eq!(opus.context_window, Some(1_000_000));
        assert_eq!(opus.max_output_tokens, Some(128_000));
        assert!(opus.vision && opus.tools && opus.brisk);
        assert_eq!(opus.efforts, LOW_TO_MAX);
        assert_eq!(
            opus.price,
            Some(price(4_000_000, 20_000_000, 200_000, 5_000_000))
        );
        assert!(caps("claude-fable-5-2").brisk);
        assert!(!caps("claude-sonnet-5-5").brisk);
        assert!(!caps("claude-haiku-5-5").brisk);
        // $4 in, $20 out per million: 1M in and 0.5M out is $14.
        assert_eq!(
            cost_micro_usd("claude-opus-5-5", &usage(1_000_000, 500_000), Tempo::Steady),
            Some(14_000_000)
        );
    }

    #[test]
    fn haiku_switches_rate_card_above_100k_prompt_tokens() {
        let haiku = lookup("claude-haiku-5-5").unwrap();
        let short = Usage {
            input: Some(1_000),
            cache_read: Some(99_000),
            output: Some(10),
            ..Usage::default()
        };
        assert_eq!(
            haiku.price(&short, Tempo::Steady, 0).unwrap().input,
            100_000
        );
        let long = Usage {
            input: Some(1_001),
            cache_read: Some(99_000),
            output: Some(10),
            ..Usage::default()
        };
        assert_eq!(haiku.price(&long, Tempo::Steady, 0).unwrap().input, 500_000);
        // The prompt length is unknown, so the rate is too.
        assert_eq!(haiku.price(&Usage::default(), Tempo::Steady, 0), None);
    }

    #[test]
    fn a_request_is_priced_from_the_table_first_then_the_providers_own_price() {
        let provider = Some(price(1_000_000, 2_000_000, 0, 0));
        // In the table: the table's rules win over the provider's flat price.
        assert_eq!(
            request_cost_micro_usd(
                "claude-opus-5-5",
                provider,
                &usage(1_000_000, 500_000),
                Tempo::Steady
            ),
            Some(14_000_000)
        );
        // Not in the table: the price the provider declares.
        assert_eq!(
            request_cost_micro_usd(
                "some-local-model",
                provider,
                &usage(100, 100),
                Tempo::Steady
            ),
            Some(300)
        );
        // Never guessed: no price at all, or the fast tier, which no table prices.
        assert_eq!(
            request_cost_micro_usd("some-local-model", None, &usage(100, 100), Tempo::Steady),
            None
        );
        assert_eq!(
            request_cost_micro_usd("some-local-model", provider, &usage(100, 100), Tempo::Brisk),
            None
        );
    }

    #[test]
    fn each_web_search_adds_its_fee_to_the_request_cost() {
        let provider = Some(price(1_000_000, 2_000_000, 0, 0));
        let searched = |searches: Option<u64>| Usage {
            web_searches: searches,
            ..usage(100, 100)
        };
        for model in ["claude-opus-5-5", "some-local-model"] {
            let tokens =
                request_cost_micro_usd(model, provider, &searched(None), Tempo::Steady).unwrap();
            assert_eq!(
                request_cost_micro_usd(model, provider, &searched(Some(3)), Tempo::Steady),
                Some(tokens + 3 * WEB_SEARCH_FEE_MICRO_USD),
                "{model}"
            );
            assert_eq!(
                request_cost_micro_usd(model, provider, &searched(Some(0)), Tempo::Steady),
                Some(tokens),
                "{model}"
            );
        }
        assert_eq!(WEB_SEARCH_FEE_MICRO_USD, 10_000);
    }

    #[test]
    fn fast_tier_is_not_priced() {
        let opus = lookup("claude-opus-5-5").unwrap();
        assert_eq!(opus.price(&usage(10, 10), Tempo::Brisk, 0), None);
        assert_eq!(
            cost_micro_usd("claude-opus-5-5", &usage(10, 10), Tempo::Brisk),
            None
        );
    }

    #[test]
    fn scheduled_price_changes_apply_from_their_date() {
        let argon = lookup("gemini-4-argon").unwrap();
        assert_eq!(argon.caps(DEC_2026 - 1).price.unwrap().input, 2_000_000);
        assert_eq!(argon.caps(DEC_2026).price.unwrap().input, 4_000_000);
        assert_eq!(
            argon
                .price(&usage(5, 5), Tempo::Steady, DEC_2026 + 10)
                .unwrap()
                .output,
            20_000_000
        );
    }

    #[test]
    fn openai_long_prompt_surcharge() {
        let astra = lookup("gpt-6-astra").unwrap();
        let (threshold, long) = astra.long_prompt.unwrap();
        assert_eq!(threshold, 272_000);
        assert_eq!(long, price(20_000_000, 75_000_000, 2_000_000, 25_000_000));
        assert_eq!(lookup("gpt-6.1-sol").unwrap().long_prompt, None);
    }

    #[test]
    fn xai_higher_rate_starts_at_200k() {
        let grok = lookup("grok-4.7").unwrap();
        assert_eq!(
            grok.price(&usage(199_999, 1), Tempo::Steady, 0)
                .unwrap()
                .input,
            2_000_000
        );
        assert_eq!(
            grok.price(&usage(200_000, 1), Tempo::Steady, 0)
                .unwrap()
                .input,
            4_000_000
        );
        assert_eq!(grok.max_output_tokens, None);
    }

    #[test]
    fn vendor_filter() {
        assert!(lookup_vendor(Vendor::Anthropic, "claude-haiku-5-5").is_some());
        assert!(lookup_vendor(Vendor::Anthropic, "gpt-6-luna").is_none());
        assert_eq!(
            caps_for_vendor(Vendor::Anthropic, "gpt-6-luna"),
            ModelCaps::default()
        );
    }

    #[test]
    fn image_models_are_marked() {
        let banana = lookup("gemini-nano-banana-2.1").unwrap();
        assert_eq!(banana.kind, ModelKind::Image);
        assert!(!banana.tools);
        assert_eq!(banana.base_price, None);
    }

    #[test]
    fn effort_clamps_to_what_the_model_accepts() {
        assert_eq!(clamp_effort(Effort::High, LOW_TO_MAX), Some(Effort::High));
        assert_eq!(clamp_effort(Effort::None, LOW_TO_MAX), Some(Effort::Low));
        assert_eq!(clamp_effort(Effort::Minimal, LOW_TO_MAX), Some(Effort::Low));
        assert_eq!(clamp_effort(Effort::Max, LOW_TO_HIGH), Some(Effort::High));
        assert_eq!(
            clamp_effort(Effort::Xhigh, MINIMAL_TO_HIGH),
            Some(Effort::High)
        );
        assert_eq!(
            clamp_effort(Effort::Minimal, NONE_TO_MAX),
            Some(Effort::None)
        );
        assert_eq!(clamp_effort(Effort::High, &[]), None);
    }

    #[test]
    fn gemini_4_neon_supports_xhigh_and_pricing() {
        let neon = lookup("gemini-4-neon").expect("gemini-4-neon in caps");
        assert_eq!(
            clamp_effort(Effort::Xhigh, neon.efforts),
            Some(Effort::Xhigh)
        );
        assert_eq!(
            cost_micro_usd(
                "gemini-4-neon",
                &Usage {
                    input: Some(1_000_000),
                    output: Some(1_000_000),
                    cache_read: Some(1_000_000),
                    ..Usage::default()
                },
                Tempo::Steady,
            ),
            Some(18_150_000)
        );
    }
}
