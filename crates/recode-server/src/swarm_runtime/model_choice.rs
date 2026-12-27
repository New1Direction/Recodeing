//! Which provider and model a member runs on.

use crate::Shared;

pub(super) fn current_routing_model(state: &Shared) -> (Option<String>, String) {
    if let Ok(guard) = state.routing_state.lock() {
        let provider = guard
            .provider
            .clone()
            .or_else(|| state.config.intro.provider.clone());
        let model = guard
            .model
            .clone()
            .or_else(|| state.config.intro.model.clone())
            .unwrap_or_else(|| "default".to_string());
        return (provider, model);
    }
    (
        state.config.intro.provider.clone(),
        state
            .config
            .intro
            .model
            .clone()
            .unwrap_or_else(|| "default".to_string()),
    )
}

fn infer_provider_from_model(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    if lower.starts_with("gemini-") {
        Some("gemini")
    } else if lower.starts_with("claude-") {
        Some("anthropic")
    } else if lower.starts_with("gpt-") {
        Some("openai")
    } else {
        None
    }
}

pub(super) fn resolve_model_provider(
    state: &Shared,
    explicit_provider: Option<&str>,
    model: &str,
    default_provider: Option<String>,
) -> Option<String> {
    if let Some(p) = explicit_provider.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(p.to_string());
    }
    let live = crate::providers_api::live_available_models(state);
    if let Some(found) = live.iter().find(|m| m.model == model || m.label == model) {
        return Some(found.provider.clone());
    }
    if let Some(inferred) = infer_provider_from_model(model) {
        return Some(inferred.to_string());
    }
    default_provider
}
