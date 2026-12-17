//! `--pair`: a cross-provider pairing of a lead model and a partner model, chosen from the plans
//! and keys this machine has.

use crate::{ProviderArg, resolve_credential};
use clap::ValueEnum;
use recode_core::paths::Dirs;

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum PairPresetArg {
    #[value(name = "opus+neon")]
    OpusNeon,
    #[value(name = "neon+opus")]
    NeonOpus,
}

impl PairPresetArg {
    pub(crate) fn slug(self) -> &'static str {
        match self {
            Self::OpusNeon => "opus+neon",
            Self::NeonOpus => "neon+opus",
        }
    }
}

pub(crate) fn resolve_pair_preset(
    pair: PairPresetArg,
    has_anthropic_key: bool,
    claude_plan_enabled: bool,
    has_gemini_key: bool,
    gemini_plan_enabled: bool,
) -> ((ProviderArg, String), (ProviderArg, String)) {
    let claude = if !has_anthropic_key && claude_plan_enabled {
        (ProviderArg::ClaudeAgent, "opus".to_string())
    } else {
        (ProviderArg::Anthropic, "claude-opus-5-5".to_string())
    };
    let gemini_prov = if !has_gemini_key && gemini_plan_enabled {
        ProviderArg::GeminiAgent
    } else {
        ProviderArg::Gemini
    };
    let neon = (gemini_prov, "gemini-4-neon".to_string());
    match pair {
        PairPresetArg::OpusNeon => (claude, neon),
        PairPresetArg::NeonOpus => (neon, claude),
    }
}

pub(crate) fn resolve_pair_from_env(
    pair: PairPresetArg,
) -> ((ProviderArg, String), (ProviderArg, String)) {
    let has_anthropic_key = resolve_credential("ANTHROPIC_API_KEY").is_some()
        || resolve_credential("ANTHROPIC_AUTH_TOKEN").is_some();
    let claude_plan_enabled = Dirs::from_env().ok().is_some_and(|dirs| {
        recode_llm::claude_agent::StateStore::new(dirs.claude_agent_state_file())
            .load()
            .is_ok_and(|s| s.enabled)
    });
    let has_gemini_key = resolve_credential("GEMINI_API_KEY").is_some()
        || resolve_credential("GOOGLE_API_KEY").is_some();
    let gemini_plan_enabled = Dirs::from_env().ok().is_some_and(|dirs| {
        recode_llm::gemini_agent::StateStore::new(dirs.gemini_agent_state_file())
            .load()
            .is_ok_and(|s| s.enabled)
    });
    resolve_pair_preset(
        pair,
        has_anthropic_key,
        claude_plan_enabled,
        has_gemini_key,
        gemini_plan_enabled,
    )
}
