//! Built-in connection tables for [`crate::routing`].

use crate::anthropic;
use crate::routing::{
    DEEPSEEK_BASE_URL, GOOGLE_BASE_URL, LOCAL_BASE_URL, OPENAI_BASE_URL, OPENROUTER_BASE_URL,
};
use recode_core::config::ConnectionKind;
use recode_core::{Effort, Gain};

pub(crate) struct Row {
    pub(crate) model: &'static str,
    pub(crate) effort: Effort,
}

const fn row(model: &'static str, effort: Effort) -> Row {
    Row { model, effort }
}

/// The models a built-in connection uses when settings name none.
pub(crate) struct Table {
    pub(crate) clean: Row,
    pub(crate) warm: Row,
    pub(crate) hot: Row,
    pub(crate) overdrive: Row,
    pub(crate) ear: Row,
    pub(crate) needle: Row,
}

impl Table {
    pub(crate) fn gain(&self, gain: Gain) -> &Row {
        match gain {
            Gain::Clean => &self.clean,
            Gain::Warm => &self.warm,
            Gain::Hot => &self.hot,
            Gain::Overdrive => &self.overdrive,
        }
    }
}

pub(crate) static ANTHROPIC_TABLE: Table = Table {
    clean: row("claude-haiku-5-5", Effort::Medium),
    warm: row("claude-opus-5-6", Effort::High),
    hot: row("claude-opus-5-6", Effort::Xhigh),
    overdrive: row("claude-fable-5-2", Effort::High),
    ear: row("claude-fable-5-2", Effort::High),
    needle: row("claude-haiku-5-5", Effort::Low),
};

pub(crate) static OPENAI_TABLE: Table = Table {
    clean: row("gpt-6-luna", Effort::Medium),
    warm: row("gpt-6.1-sol", Effort::High),
    hot: row("gpt-6.3-astra", Effort::High),
    overdrive: row("gpt-6.3-astra", Effort::Max),
    ear: row("gpt-6.3-astra", Effort::High),
    needle: row("gpt-6-luna", Effort::Low),
};

pub(crate) static GOOGLE_TABLE: Table = Table {
    clean: row("gemini-3.5-flash-lite", Effort::Medium),
    warm: row("gemini-4-neon", Effort::Medium),
    hot: row("gemini-4-neon", Effort::High),
    overdrive: row("gemini-4-neon", Effort::Xhigh),
    ear: row("gemini-4-neon", Effort::High),
    needle: row("gemini-3.5-flash-lite", Effort::Low),
};

pub(crate) static DEEPSEEK_TABLE: Table = Table {
    // DeepSeek-V4.1-Flash-1214 (`deepseek-flash`): fast agentic model with parallel tool calls.
    clean: row("deepseek-flash", Effort::Medium),
    warm: row("deepseek-flash", Effort::High),
    hot: row("deepseek-flash", Effort::High),
    overdrive: row("deepseek-reasoner", Effort::High),
    ear: row("deepseek-reasoner", Effort::High),
    needle: row("deepseek-flash", Effort::Low),
};

pub(crate) struct Builtin {
    pub(crate) name: &'static str,
    pub(crate) kind: ConnectionKind,
    pub(crate) base_url: &'static str,
    /// A variable that overrides `base_url` when settings do not.
    pub(crate) base_url_env: Option<&'static str>,
    pub(crate) key_envs: &'static [&'static str],
    pub(crate) table: Option<&'static Table>,
}

pub(crate) static BUILTINS: [Builtin; 6] = [
    Builtin {
        name: "anthropic",
        kind: ConnectionKind::Anthropic,
        base_url: anthropic::DEFAULT_BASE_URL,
        base_url_env: Some("ANTHROPIC_BASE_URL"),
        key_envs: &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"],
        table: Some(&ANTHROPIC_TABLE),
    },
    Builtin {
        name: "openai",
        kind: ConnectionKind::OpenaiResponses,
        base_url: OPENAI_BASE_URL,
        base_url_env: None,
        key_envs: &["OPENAI_API_KEY"],
        table: Some(&OPENAI_TABLE),
    },
    Builtin {
        name: "google",
        kind: ConnectionKind::Gemini,
        base_url: GOOGLE_BASE_URL,
        base_url_env: None,
        key_envs: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        table: Some(&GOOGLE_TABLE),
    },
    Builtin {
        name: "deepseek",
        kind: ConnectionKind::OpenaiChat,
        base_url: DEEPSEEK_BASE_URL,
        base_url_env: Some("DEEPSEEK_BASE_URL"),
        key_envs: &["DEEPSEEK_API_KEY"],
        table: Some(&DEEPSEEK_TABLE),
    },
    Builtin {
        name: "openrouter",
        kind: ConnectionKind::OpenaiChat,
        base_url: OPENROUTER_BASE_URL,
        base_url_env: None,
        key_envs: &["OPENROUTER_API_KEY"],
        table: None,
    },
    Builtin {
        name: "local",
        kind: ConnectionKind::OpenaiChat,
        base_url: LOCAL_BASE_URL,
        base_url_env: None,
        key_envs: &[],
        table: None,
    },
];

pub(crate) fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}
