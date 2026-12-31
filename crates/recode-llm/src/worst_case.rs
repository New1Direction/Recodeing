//! The most one request can cost: what is held against a spend ceiling while it is in flight.
//!
//! The input is counted as a token for every byte of text, every image at the most a provider
//! bills for one, and a little for the wrapping of each part. That is priced as fresh input or as
//! a cache write, whichever costs more, the whole output cap at the output price, and every use
//! its server tools may make at the search fee.
//!
//! # Limits
//!
//! - A byte a token holds for the byte-level tokenizers of the providers Recodeing talks to: none
//!   makes a token of less than one byte. It is two to four times what most text counts as, so a
//!   ceiling refuses requests before the spend itself reaches it.
//! - An image counts as [`IMAGE_TOKEN_BOUND`] tokens, the most a provider bills for one today.
//!   A document counts by its decoded size, which bounds most PDFs but not every one: a short
//!   file of many pages can count more.
//! - A provider's own instructions are allowed [`TOOL_PROMPT_TOKENS`] when tools are offered.
//! - Every use a server tool may make is counted at the search fee, a web fetch too: OpenAI runs
//!   one as a search, and Anthropic's, which costs only its tokens, is counted high. After each use
//!   the model reads the conversation with the results again, billed as input, and no provider says
//!   how long the results can be. So each use also counts as the model's whole context window, which
//!   is far above what most searches read. A model that goes on asking after its last use reads once
//!   more for every refusal, and that is not counted.
//! - A server tool offered with no most uses, or to a model whose window is not known, gives the
//!   request no worst case. Neither does one on a connection that does not send the most uses
//!   ([`ModelCaps::ignores_search_cap`]).
//! - A connection that does not send the output cap ([`ModelCaps::ignores_output_cap`]) is held
//!   to the model's longest reply instead, which can be many times the cap.
//! - `None` when the model has no price, is not in the price table and runs at the brisk tempo, or
//!   its connection does not send the output cap and its longest reply is not known: no worst
//!   case can be held for it.

use crate::caps::request_cost_micro_usd;
use recode_core::{ModelCaps, ModelRequest, ServerTool, Usage};

/// The most tokens counted for one image. Providers bill images by pixel area, from a few
/// hundred tokens to about five thousand.
pub const IMAGE_TOKEN_BOUND: u64 = 5_000;

/// Tokens allowed for the wrapping of each system part and each message: role markers and the
/// separators a provider puts around them.
pub const FRAMING_TOKENS: u64 = 16;

/// Tokens allowed for the instructions a provider adds when tools are offered.
pub const TOOL_PROMPT_TOKENS: u64 = 1_000;

/// The most input tokens `request` can count as: every byte of text a token, every image
/// [`IMAGE_TOKEN_BOUND`], [`FRAMING_TOKENS`] for each system part and message, and
/// [`TOOL_PROMPT_TOKENS`] when it offers tools.
pub fn input_token_bound(request: &ModelRequest) -> u64 {
    let (bytes, images) = crate::counted(request);
    let parts = request.system.len().saturating_add(request.messages.len());
    let framing = FRAMING_TOKENS.saturating_mul(u64::try_from(parts).unwrap_or(u64::MAX));
    let offers_tools =
        request.tools.iter().any(|tool| !tool.deferred) || !request.server_tools.is_empty();
    bytes
        .saturating_add(images.saturating_mul(IMAGE_TOKEN_BOUND))
        .saturating_add(framing)
        .saturating_add(if offers_tools { TOOL_PROMPT_TOKENS } else { 0 })
}

/// The most uses `tools` can make in one request: the sum of each one's most uses, every use
/// counted as a billed search. `None` when a tool has no limit.
pub fn server_tool_uses_bound(tools: &[ServerTool]) -> Option<u64> {
    tools.iter().try_fold(0u64, |sum, tool| {
        let (ServerTool::WebSearch { max_uses } | ServerTool::WebFetch { max_uses }) = tool;
        Some(sum.saturating_add(u64::from((*max_uses)?)))
    })
}

/// The most `request` to `model` can cost, in micro-dollars, on a connection with `caps`:
/// [`input_token_bound`] tokens priced as fresh input or as a cache write, whichever costs more,
/// plus the longest reply at the output price: `request.max_output_tokens`, or the model's own
/// maximum when the connection does not send that cap, plus the search fee and a whole context
/// window of input for each use its server tools can make ([`server_tool_uses_bound`]). `None` when
/// any of these is not known.
pub fn worst_case_cost_micro_usd(
    model: &str,
    caps: &ModelCaps,
    request: &ModelRequest,
) -> Option<u64> {
    let uses = server_tool_uses_bound(&request.server_tools)?;
    let results = match uses {
        0 => 0,
        _ if caps.ignores_search_cap => return None,
        uses => uses.saturating_mul(caps.context_window?),
    };
    let input = input_token_bound(request).saturating_add(results);
    let longest_reply = if caps.ignores_output_cap {
        caps.max_output_tokens?
    } else {
        request.max_output_tokens
    };
    let output = Some(u64::from(longest_reply));
    let web_searches = Some(uses);
    let fresh = Usage {
        input: Some(input),
        output,
        web_searches,
        ..Usage::default()
    };
    let written = Usage {
        input: Some(0),
        output,
        cache_write: Some(input),
        // The provider can choose the longer lifetime. Reserve it before admitting a call.
        cache_creation: Some(recode_core::model::CacheCreation {
            ephemeral_5m_input_tokens: 0,
            ephemeral_1h_input_tokens: input,
        }),
        web_searches,
        ..Usage::default()
    };
    let price_model = caps.price_lookup_model(model);
    let price =
        |usage: &Usage| request_cost_micro_usd(price_model, caps.price, usage, request.tempo);
    Some(price(&fresh)?.max(price(&written)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::content::{Block, ImageSource};
    use recode_core::model::Price;
    use recode_core::tool::Effect;
    use recode_core::{Channel, Message, ModelCaps, Tempo, ToolSpec};
    use serde_json::json;

    /// $3 and $15 a million tokens for input and output; $3.75 for cache writes.
    const PRICE: Price = Price {
        input: 3_000_000,
        output: 15_000_000,
        cache_read: 300_000,
        cache_write: 3_750_000,
    };

    fn priced(price: Price) -> ModelCaps {
        ModelCaps {
            price: Some(price),
            ..ModelCaps::default()
        }
    }

    fn request(system: usize, user: usize, output: u32) -> ModelRequest {
        let mut request = ModelRequest::simple(
            "no-such-model",
            Channel::Main,
            "s".repeat(system),
            vec![Message::user("u".repeat(user))],
        );
        request.max_output_tokens = output;
        request
    }

    #[test]
    fn every_byte_of_text_counts_as_a_token_and_each_part_gets_its_framing() {
        assert_eq!(
            input_token_bound(&request(1_000, 3_000, 1)),
            4_000 + 2 * FRAMING_TOKENS
        );
    }

    #[test]
    fn an_image_counts_its_bound_and_tools_count_the_providers_tool_prompt() {
        let plain = input_token_bound(&request(10, 10, 1));
        let mut with_image = request(10, 10, 1);
        with_image
            .messages
            .push(Message::user_blocks(vec![Block::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "A".repeat(4_000_000),
                },
            }]));
        assert_eq!(
            input_token_bound(&with_image),
            plain + IMAGE_TOKEN_BOUND + FRAMING_TOKENS
        );
        let mut with_tool = request(10, 10, 1);
        with_tool.tools.push(ToolSpec::builtin(
            "read_file",
            "Read a file.",
            json!({}),
            Effect::ReadOnly,
        ));
        assert!(input_token_bound(&with_tool) >= plain + TOOL_PROMPT_TOKENS + 21);
    }

    #[test]
    fn one_hour_writes_fit_under_the_reserved_ceiling() {
        let model = "claude-fable-5-2";
        let req = request(10, 10, 25);
        let worst = worst_case_cost_micro_usd(model, &crate::caps::caps(model), &req);
        assert_eq!(worst, Some(input_token_bound(&req) * 16 + 25 * 40));
    }

    #[test]
    fn the_worst_case_prices_the_input_at_its_dearest_rate_and_the_whole_output_cap() {
        // 4,032 input tokens as cache writes at $3.75, dearer than fresh input at $3: 15,120.
        // 500 output tokens at $15: 7,500.
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &priced(PRICE), &request(1_000, 3_000, 500)),
            Some(22_620)
        );
    }

    #[test]
    fn each_offered_server_tool_adds_its_most_uses_at_the_search_fee() {
        use crate::caps::WEB_SEARCH_FEE_MICRO_USD;
        use recode_core::ServerTool;

        let window = ModelCaps {
            context_window: Some(100_000),
            ..priced(PRICE)
        };
        let worst = |tools: Vec<ServerTool>| {
            let mut request = request(10, 10, 100);
            request.server_tools = tools;
            worst_case_cost_micro_usd("no-such-model", &window, &request)
        };
        // A window of 100,000 tokens, read again after each use, as cache writes at $3.75 a million.
        const EACH: u64 = WEB_SEARCH_FEE_MICRO_USD + 375_000;
        let search = |uses| ServerTool::WebSearch { max_uses: uses };
        let fetch = |uses| ServerTool::WebFetch { max_uses: uses };
        let none_used = worst(vec![search(Some(0))]).unwrap();
        assert_eq!(worst(vec![search(Some(3))]), Some(none_used + 3 * EACH));
        // A fetch can run as a search: OpenAI has no fetch tool of its own.
        assert_eq!(
            worst(vec![search(Some(3)), fetch(Some(2))]),
            Some(none_used + 5 * EACH)
        );
        // With no most uses, the fees have no bound and neither has the request.
        assert_eq!(worst(vec![search(None)]), None);
        assert_eq!(worst(vec![search(Some(3)), fetch(None)]), None);
    }

    #[test]
    fn what_a_search_reads_in_is_in_the_worst_case() {
        use recode_core::ServerTool;

        let caps = ModelCaps {
            context_window: Some(200_000),
            ..priced(PRICE)
        };
        let mut request = request(1_000, 3_000, 500);
        request.server_tools = vec![ServerTool::WebSearch { max_uses: Some(2) }];
        let worst = worst_case_cost_micro_usd("no-such-model", &caps, &request).unwrap();
        // Two searches: the request is read, then twice again with ever more results, up to a full
        // window. The provider reports all of it as the input of one reply.
        let usage = recode_core::Usage {
            input: Some(4_000 + 120_000 + 199_000),
            output: Some(500),
            web_searches: Some(2),
            ..Default::default()
        };
        let billed = request_cost_micro_usd("no-such-model", caps.price, &usage, Tempo::Steady);
        assert!(billed.unwrap() <= worst, "{billed:?} is over {worst}");
        // Without the size of the window nothing bounds it, unless nothing is searched.
        let unknown = priced(PRICE);
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &unknown, &request),
            None
        );
        request.server_tools.clear();
        assert!(worst_case_cost_micro_usd("no-such-model", &unknown, &request).is_some());
    }

    #[test]
    fn a_model_with_no_price_has_no_worst_case() {
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &ModelCaps::default(), &request(10, 10, 10)),
            None
        );
        let mut fast = request(10, 10, 10);
        fast.tempo = Tempo::Brisk;
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &priced(PRICE), &fast),
            None
        );
    }

    #[test]
    fn the_worst_case_is_never_below_what_a_reply_can_report() {
        let request = request(2_000, 6_000, 700);
        let worst = worst_case_cost_micro_usd("no-such-model", &priced(PRICE), &request).unwrap();
        // A reply of 8,000 input tokens split between fresh input and cache, all output used.
        for cached in [0, 4_000, 8_000] {
            let usage = recode_core::Usage {
                input: Some(8_000 - cached),
                output: Some(700),
                cache_write: Some(cached),
                ..Default::default()
            };
            assert!(PRICE.cost_micro_usd(&usage).unwrap() <= worst);
        }
    }

    #[test]
    fn a_connection_that_does_not_send_the_output_cap_is_bounded_by_the_models_longest_reply() {
        let request = request(10, 10, 500);
        let capped = worst_case_cost_micro_usd("no-such-model", &priced(PRICE), &request).unwrap();
        let uncapped = ModelCaps {
            max_output_tokens: Some(8_000),
            ignores_output_cap: true,
            ..priced(PRICE)
        };
        // 7,500 more output tokens than the request's cap, at $15 a million.
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &uncapped, &request),
            Some(capped + 112_500)
        );
    }

    #[test]
    fn a_connection_that_does_not_limit_searches_has_no_worst_case_with_one() {
        let caps = ModelCaps {
            context_window: Some(100_000),
            ignores_search_cap: true,
            ..priced(PRICE)
        };
        let mut request = request(10, 10, 500);
        assert!(worst_case_cost_micro_usd("no-such-model", &caps, &request).is_some());
        request.server_tools = vec![ServerTool::WebSearch { max_uses: Some(1) }];
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &caps, &request),
            None
        );
    }

    #[test]
    fn a_connection_that_does_not_send_the_output_cap_has_no_worst_case_without_a_longest_reply() {
        let uncapped = ModelCaps {
            max_output_tokens: None,
            ignores_output_cap: true,
            ..priced(PRICE)
        };
        assert_eq!(
            worst_case_cost_micro_usd("no-such-model", &uncapped, &request(10, 10, 500)),
            None
        );
    }
}
