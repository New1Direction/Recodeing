//! What the Models panel takes from the list of offered models (`recode_llm::offers`): which
//! connections it shows, in its own order. And from all it shows, what can be switched to.

use super::{Chosen, RosterModelView, build_roster_sync};
use crate::{ModelOption, Shared};
use recode_llm::connect::Choice;
use recode_llm::offers;
use std::collections::BTreeMap;

/// The panel's order. The page switches to the first model of an account that was just connected.
pub(super) const MENU: [Choice; 9] = [
    Choice::Anthropic,
    Choice::Openai,
    Choice::Deepseek,
    Choice::Openrouter,
    Choice::Gemini,
    Choice::Local,
    Choice::ClaudeAgent,
    Choice::GeminiAgent,
    Choice::Chatgpt,
];

/// For each connection with a preference, what the page switches to when it was just connected.
pub(super) fn pick_first() -> BTreeMap<&'static str, &'static [&'static str]> {
    Choice::ALL
        .into_iter()
        .map(|connection| (connection.as_str(), offers::pick_first(connection)))
        .filter(|(_, models)| !models.is_empty())
        .collect()
}

/// `lead` first, by the name of its row, then the person's own models and those of connected accounts.
pub(super) fn available_models_from_roster(
    lead_provider: Option<&str>,
    lead_model: Option<&str>,
    roster: &[RosterModelView],
) -> Vec<ModelOption> {
    let mut out = Vec::new();
    let mut push = |p: &str, m: &str, label: &str| {
        if !out
            .iter()
            .any(|item: &ModelOption| item.provider == p && item.model == m)
        {
            out.push(ModelOption {
                provider: p.to_string(),
                model: m.to_string(),
                label: label.to_string(),
            });
        }
    };
    if let (Some(p), Some(m)) = (lead_provider, lead_model) {
        let known = roster
            .iter()
            .find(|row| row.provider == p && row.model == m);
        match known {
            Some(row) => push(p, m, &row.label),
            None => push(p, m, &format!("{p} / {m}")),
        }
    }
    for item in roster {
        if item.custom || item.connected {
            push(&item.provider, &item.model, &item.label);
        }
    }
    out
}

/// The models that can be switched to now, for the model that was chosen last. See [`models_beside`].
pub(crate) fn live_available_models(state: &Shared) -> Vec<ModelOption> {
    let (lead_provider, lead_model) = match state.routing_state.lock() {
        Ok(guard) => (
            guard
                .provider
                .clone()
                .or_else(|| state.config.intro.provider.clone()),
            guard
                .model
                .clone()
                .or_else(|| state.config.intro.model.clone()),
        ),
        Err(_) => (
            state.config.intro.provider.clone(),
            state.config.intro.model.clone(),
        ),
    };

    models_beside(state, (lead_provider, lead_model))
}

/// The models that can be switched to from `lead`: that one first, by the name it was chosen by, then the
/// person's own and those of every connected account, and what the launcher added.
pub(crate) fn models_beside(state: &Shared, lead: Chosen) -> Vec<ModelOption> {
    let dirs = state.resolve_dirs();
    let snapshot = build_roster_sync(&state.current_project(), dirs.as_ref(), &lead);
    let (lead_provider, lead_model) = lead;
    let mut out = available_models_from_roster(
        lead_provider.as_deref(),
        lead_model.as_deref(),
        &snapshot.models,
    );
    for item in &state.config.available_models {
        if !out
            .iter()
            .any(|existing| existing.provider == item.provider && existing.model == item.model)
        {
            out.push(item.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_llm::live_models::Menus;

    // A new key can call all of these (aistudio.google.com/docs/models and /docs/deprecations, read
    // 2026-12-26). The 2.5 models were closed to new users first and are shut down now.
    #[test]
    fn built_in_gemini_choices_are_open_to_new_users() {
        let gemini: Vec<_> = offers::offers(Choice::Gemini)
            .map(|offer| (offer.model, offer.label))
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

    // Every connection, and in this order: the first model of each is what the page switches to when a
    // key was just saved.
    #[test]
    fn the_panel_has_every_connection_in_its_own_order() {
        let menus = Menus::default();
        let first = |connection| menus.rows(connection, &[])[0].model.clone();
        assert_eq!(first(Choice::Openai), "gpt-6-sol");
        assert_eq!(first(Choice::Openrouter), "anthropic/claude-sonnet-5.6");
        let order: Vec<_> = MENU.iter().map(|connection| connection.as_str()).collect();
        assert_eq!(
            order,
            [
                "anthropic",
                "openai",
                "deepseek",
                "openrouter",
                "gemini",
                "local",
                "claude-agent",
                "gemini-agent",
                "chatgpt",
            ]
        );
        assert_eq!(order.len(), Choice::ALL.len());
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
