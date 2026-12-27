//! What the Models panel takes from the list of offered models (`recode_llm::offers`): which
//! connections it shows before an account is connected, in its own order.

use recode_llm::connect::Choice;
use recode_llm::offers;
use std::collections::BTreeMap;

/// The panel's order. The page switches to the first model of an account that was just connected.
const PANEL: [Choice; 6] = [
    Choice::Anthropic,
    Choice::Openai,
    Choice::Deepseek,
    Choice::Openrouter,
    Choice::Gemini,
    Choice::Local,
];

/// Every offered model of those connections as `(provider, model, label)`.
pub(super) fn built_in_catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    PANEL
        .into_iter()
        .flat_map(offers::offers)
        .map(|offer| (offer.connection.as_str(), offer.model, offer.label))
        .collect()
}

/// For each connection with a preference, what the page switches to when it was just connected.
pub(super) fn pick_first() -> BTreeMap<&'static str, &'static [&'static str]> {
    Choice::ALL
        .into_iter()
        .map(|connection| (connection.as_str(), offers::pick_first(connection)))
        .filter(|(_, models)| !models.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // A new key can call all of these (aistudio.google.com/docs/models and /docs/deprecations, read
    // 2026-12-26). The 2.5 models were closed to new users first and are shut down now.
    #[test]
    fn built_in_gemini_choices_are_open_to_new_users() {
        let gemini: Vec<_> = built_in_catalog()
            .into_iter()
            .filter(|(provider, _, _)| *provider == "gemini")
            .map(|(_, model, label)| (model, label))
            .collect();
        assert_eq!(
            gemini,
            [
                ("gemini-4-neon", "Gemini 4 Neon"),
                ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
                ("gemini-4-carbon", "Gemini 4 Carbon"),
                ("gemini-3.8-flash", "Gemini 3.8 Flash"),
                ("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
            ]
        );
    }

    // The terminal offered `gpt-6-sol` with a key and the panel did not; the panel offered `o3` and
    // two OpenRouter models that the terminal did not.
    #[test]
    fn the_panel_offers_what_the_terminal_offers_and_keeps_its_own_order() {
        let models = |provider: &str| -> Vec<&str> {
            built_in_catalog()
                .into_iter()
                .filter(|(listed, _, _)| *listed == provider)
                .map(|(_, model, _)| model)
                .collect()
        };
        for connection in Choice::ALL {
            let listed = models(connection.as_str());
            if listed.is_empty() {
                // A plan: its rows come once it is signed in.
                assert!(
                    connection.as_str() == "chatgpt" || connection.as_str().ends_with("-agent")
                );
                continue;
            }
            for offer in offers::offers(connection) {
                assert!(listed.contains(&offer.model), "{} is missing", offer.model);
            }
        }
        // The first is what the page switches to when a key was just saved.
        assert_eq!(models("openai")[0], "gpt-6-sol");
        assert_eq!(models("openrouter")[0], "anthropic/claude-sonnet-5.6");
        let mut order: Vec<_> = built_in_catalog().into_iter().map(|row| row.0).collect();
        order.dedup();
        assert_eq!(
            order,
            [
                "anthropic",
                "openai",
                "deepseek",
                "openrouter",
                "gemini",
                "local"
            ]
        );
    }

    #[test]
    fn the_page_is_told_what_to_switch_to_after_a_plan_was_connected() {
        let picks = pick_first();
        assert_eq!(picks["claude-agent"][0], "opus");
        assert_eq!(picks["gemini-agent"][0], "gemini-4-neon");
        assert_eq!(picks["chatgpt"], ["gpt-6.2-sol", "gpt-6.1-sol"]);
        assert!(!picks.contains_key("openai"), "a key has no preference");
    }
}
