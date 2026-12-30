//! No list offers a model that its provider has shut down, and every model offered for a key has a
//! price, so a spend ceiling can hold.
//!
//! Limit: no test can ask a provider. [`SHUT_DOWN`] is what the providers' own pages said on the day
//! above it; a model that is shut down later stays offered until someone adds it here.

use recode_core::{Channel, Message, ModelRequest};
use recode_llm::connect::Choice;
use recode_llm::worst_case::worst_case_cost_micro_usd;
use recode_llm::{caps, offers};

/// Who serves the models, and which of theirs answer no more. Read on 2026-12-26, and
/// OpenRouter's list again on 2026-12-30:
/// developers.openai.com/api/docs/deprecations, learn.chatgpt.com/docs/models,
/// platform.claude.com/docs/en/about-claude/model-deprecations, aistudio.google.com/docs/deprecations and
/// openrouter.ai/api/v1/models.
const SHUT_DOWN: &[(&str, &[&str])] = &[
    (
        "openai",
        &["gpt-5", "gpt-5-mini", "o3", "o4-mini", "gpt-5.2-codex"],
    ),
    // With a ChatGPT login. A key still reaches the first four.
    (
        "chatgpt",
        &[
            "gpt-5.5",
            "gpt-5.4",
            "gpt-5.4-mini",
            "gpt-5.3-codex",
            "gpt-5.2-codex",
            "gpt-5",
        ],
    ),
    (
        "anthropic",
        &[
            "claude-sonnet-4-5",
            "claude-opus-4-1",
            "claude-sonnet-4-20250514",
        ],
    ),
    // Google answers these with another model, at that model's price.
    (
        "gemini",
        &["gemini-2.5-pro", "gemini-2.5-flash", "gemini-4-argon"],
    ),
    // Names that OpenRouter does not list. It writes a version with a dot.
    (
        "openrouter",
        &[
            "anthropic/claude-sonnet-4",
            "anthropic/claude-sonnet-5-5",
            "deepseek/deepseek-r1",
        ],
    ),
];

/// Models offered for a key without a price, each with the reason. Under a spend ceiling no request
/// is sent to them until the person declares a price.
const WITHOUT_A_PRICE: [(&str, &str); 1] = [(
    "deepseek/deepseek-r1-0528",
    "several companies serve it through OpenRouter, each at a price of its own",
)];

/// Every model that a list names, with who serves it.
fn named() -> Vec<(&'static str, &'static str)> {
    let mut named = Vec::new();
    for connection in Choice::ALL {
        let models = offers::offers(connection)
            .map(|offer| offer.model)
            .chain(offers::default_model(connection))
            .chain(offers::bench_model(connection))
            .chain(offers::pick_first(connection).iter().copied());
        named.extend(models.map(|model| (connection.as_str(), model)));
    }
    let served_by = |who, models: &'static [&'static str]| models.iter().map(move |m| (who, *m));
    named.extend(served_by("anthropic", offers::CLAUDE_CODE.models));
    // `codex` runs with a key or with a ChatGPT login.
    named.extend(served_by("openai", offers::CODEX.models));
    named.extend(served_by("chatgpt", offers::CODEX.models));
    named.extend(
        offers::OPENCODE
            .models
            .iter()
            .filter_map(|m| m.split_once('/')),
    );
    named.extend(offers::BROWSER_KEYS);
    named
}

#[test]
fn no_list_names_a_model_that_was_shut_down() {
    let named = named();
    assert!(named.len() > 40, "only {} names were found", named.len());
    let dead: Vec<_> = named
        .iter()
        .filter(|(who, model)| {
            SHUT_DOWN
                .iter()
                .any(|(server, models)| server == who && models.contains(model))
        })
        .collect();
    assert!(dead.is_empty(), "these answer no more: {dead:?}");
}

#[test]
fn every_model_offered_for_a_key_has_a_price() {
    let with_a_key = [
        Choice::Anthropic,
        Choice::Openai,
        Choice::Gemini,
        Choice::Deepseek,
        Choice::Openrouter,
    ];
    let has_price = |model: &str| {
        let ask = ModelRequest::simple(
            model,
            Channel::Main,
            "Be brief.".to_owned(),
            vec![Message::user("Hello")],
        );
        worst_case_cost_micro_usd(model, &caps::caps(model), &ask).is_some()
    };
    let without: Vec<_> = with_a_key
        .into_iter()
        .flat_map(offers::offers)
        .map(|offer| offer.model)
        .filter(|model| !has_price(model))
        .collect();
    let expected: Vec<_> = WITHOUT_A_PRICE.iter().map(|(model, _)| *model).collect();
    assert_eq!(
        without, expected,
        "a model without a price is refused under a spend ceiling: give it a row in the price table"
    );
}

/// The words of a model's name without its version, and the version: `claude-opus` and `[5, 6]`.
fn line_and_version(model: &str) -> (String, Vec<u32>) {
    let parts = || model.split(['-', '.']);
    let line: Vec<&str> = parts()
        .filter(|part| part.parse::<u32>().is_err())
        .collect();
    let version = parts().filter_map(|part| part.parse().ok()).collect();
    (line.join("-"), version)
}

/// What nobody chose is the newest of its line that the same list offers, so a list that gets a new
/// Opus moves the default and the pair with it.
#[test]
fn what_nobody_chose_is_the_newest_of_its_line() {
    let unchosen = [
        (Choice::Anthropic, offers::default_model(Choice::Anthropic)),
        (Choice::Anthropic, Some(offers::LEAD_PAIR.claude)),
        (Choice::Gemini, Some(offers::LEAD_PAIR.gemini)),
        (Choice::Anthropic, offers::claude_plan_name("opus")),
        (Choice::Anthropic, offers::claude_plan_name("sonnet")),
        (Choice::Anthropic, offers::claude_plan_name("haiku")),
        (Choice::Anthropic, offers::claude_plan_name("fable")),
    ];
    for (connection, model) in unchosen {
        let model = model.unwrap();
        let (line, version) = line_and_version(model);
        let newest = offers::offers(connection)
            .map(|offer| line_and_version(offer.model))
            .filter(|(of, _)| *of == line)
            .map(|(_, version)| version)
            .max();
        assert_eq!(Some(version), newest, "{model}");
    }
}

/// A plan whose program named no models is offered one row for every line that a key has.
#[test]
fn a_silent_claude_plan_is_offered_every_line() {
    let plan: Vec<_> = offers::offers(Choice::ClaudeAgent)
        .map(|offer| offers::claude_plan_name(offer.model).unwrap())
        .collect();
    for offer in offers::offers(Choice::Anthropic) {
        let (line, _) = line_and_version(offer.model);
        let covered = plan.iter().any(|model| line_and_version(model).0 == line);
        assert!(covered, "the plan has no row for {}", offer.model);
    }
}
