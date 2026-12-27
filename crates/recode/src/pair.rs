//! `--pair`: a cross-provider pairing of a lead model and a partner model, chosen from the plans
//! and keys this machine has.

use crate::{ProviderArg, resolve_credential};
use clap::ValueEnum;
use recode_core::paths::Dirs;
use recode_llm::offers::LEAD_PAIR;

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
        (ProviderArg::ClaudeAgent, LEAD_PAIR.claude_plan.to_string())
    } else {
        (ProviderArg::Anthropic, LEAD_PAIR.claude.to_string())
    };
    let gemini_prov = if !has_gemini_key && gemini_plan_enabled {
        ProviderArg::GeminiAgent
    } else {
        ProviderArg::Gemini
    };
    let neon = (gemini_prov, LEAD_PAIR.gemini.to_string());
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

/// The value of `RECODE_SECOND_EAR`. The dashboard sets it to `1` for its agent. Empty is like not
/// set. A word that says neither is refused, since the review it turns on costs money.
pub(crate) fn yes_or_no(word: &str) -> Result<bool, String> {
    match word.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "y" | "t" => Ok(true),
        "" | "0" | "false" | "no" | "off" | "n" | "f" => Ok(false),
        _ => Err("use 1 or 0".into()),
    }
}
