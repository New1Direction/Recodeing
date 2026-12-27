//! The values `recode`'s flags take: output format, compaction, booth, gate and provider.

use clap::ValueEnum;
use recode_llm::connect::Choice;

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum OutputFormatArg {
    Text,
    Json,
    #[value(name = "stream-json")]
    StreamJson,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CompactModeArg {
    Deterministic,
    Llm,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum BoothArg {
    Off,
    Auto,
    Required,
}

/// `--booth-network`: what a command inside the booth may reach.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum BoothNetworkArg {
    Deny,
    Loopback,
    Allow,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum GateArg {
    Free,
    Workspace,
    Dev,
    Ask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProviderArg {
    Anthropic,
    /// A Claude Pro/Max/Ultra plan via the local `claude` CLI harness. Never an API key.
    #[value(name = "claude-agent")]
    ClaudeAgent,
    /// A ChatGPT plan through "Continue with ChatGPT". Never an API key.
    Chatgpt,
    Openai,
    Gemini,
    /// A Google / Gemini plan via the local `gemini` CLI harness. Never an API key.
    #[value(name = "gemini-agent")]
    GeminiAgent,
    Deepseek,
    Local,
    Openrouter,
}

impl ProviderArg {
    /// Every value `--provider` takes, in the order of its help.
    pub(crate) fn names() -> Vec<String> {
        Self::value_variants()
            .iter()
            .filter_map(Self::to_possible_value)
            .map(|value| value.get_name().to_owned())
            .collect()
    }

    /// The connection kind this flag value chooses.
    pub(crate) fn choice(self) -> Choice {
        match self {
            Self::Anthropic => Choice::Anthropic,
            Self::ClaudeAgent => Choice::ClaudeAgent,
            Self::Chatgpt => Choice::Chatgpt,
            Self::Openai => Choice::Openai,
            Self::Gemini => Choice::Gemini,
            Self::GeminiAgent => Choice::GeminiAgent,
            Self::Deepseek => Choice::Deepseek,
            Self::Local => Choice::Local,
            Self::Openrouter => Choice::Openrouter,
        }
    }
}

impl From<Choice> for ProviderArg {
    fn from(choice: Choice) -> Self {
        match choice {
            Choice::Anthropic => Self::Anthropic,
            Choice::ClaudeAgent => Self::ClaudeAgent,
            Choice::Chatgpt => Self::Chatgpt,
            Choice::Openai => Self::Openai,
            Choice::Gemini => Self::Gemini,
            Choice::GeminiAgent => Self::GeminiAgent,
            Choice::Deepseek => Self::Deepseek,
            Choice::Local => Self::Local,
            Choice::Openrouter => Self::Openrouter,
        }
    }
}

pub(crate) fn provider_arg_name(provider: ProviderArg) -> &'static str {
    match provider {
        ProviderArg::Anthropic => "anthropic",
        ProviderArg::ClaudeAgent => "claude-agent",
        ProviderArg::Chatgpt => "chatgpt",
        ProviderArg::Openai => "openai",
        ProviderArg::Gemini => "gemini",
        ProviderArg::GeminiAgent => "gemini-agent",
        ProviderArg::Deepseek => "deepseek",
        ProviderArg::Openrouter => "openrouter",
        ProviderArg::Local => "local",
    }
}

pub(crate) fn parse_provider_arg(raw: &str) -> Option<ProviderArg> {
    Choice::parse(raw).map(ProviderArg::from)
}
