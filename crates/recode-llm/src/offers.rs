//! The models Recodeing offers by name: the one list that the terminal's `/model`, the dashboard's
//! Models panel and the walk-away page read, and the model each connection uses when nobody names one.
//!
//! What a model can do and what it costs is in [`caps`](crate::caps). A model here that is not there
//! has no known limits and no known price, so under a spend ceiling no request to it is sent, unless
//! the person declares a price on its connection.
//!
//! | List | Who reads it |
//! | --- | --- |
//! | [`OFFERS`] | the terminal and the dashboard, for each connection |
//! | [`default_model`] | a run that names no model |
//! | [`bench_model`] | `recode bench` |
//! | [`pick_first`] | the dashboard, when an account was just connected |
//! | [`LEAD_PAIR`] | `--pair` and the page's "Two models together" |
//! | [`AGENT_CLIS`] | walk-away runs, which start another company's agent |
//! | [`BROWSER_KEYS`] | the page's own chat with a key that stays in the browser |
//! | [`OLLAMA_PULLS`] | the page's button that downloads a local model |
//!
//! `tests/it/offered_models.rs` reads the source of both programs and of the pages and fails for a
//! model name that is in none of these lists.
//!
//! # Limits
//!
//! - It is a starting point and not what an account can use. What the providers themselves list is
//!   asked for by [`live_models`](crate::live_models) and shown after these rows; a person's custom
//!   models and `--model NAME` work without a row in either.
//! - A name goes stale when its provider retires it. A row goes when the provider's own list says
//!   that it did, which only Anthropic's does. No test can see the others by itself:
//!   `tests/it/current_models.rs` knows the names that were shut down by the day written there.

use crate::connect::Choice;

/// One model on one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    pub connection: Choice,
    /// The model's id, as the connection's provider spells it.
    pub model: &'static str,
    /// Its name for people.
    pub label: &'static str,
}

const fn offer(connection: Choice, model: &'static str, label: &'static str) -> Offer {
    Offer {
        connection,
        model,
        label,
    }
}

/// Every model offered by name. The rows of one connection are in the order they are shown.
pub const OFFERS: &[Offer] = &[
    offer(Choice::Anthropic, "claude-opus-5-6", "Claude Opus 5.6"),
    offer(Choice::Anthropic, "claude-sonnet-5-6", "Claude Sonnet 5.6"),
    offer(Choice::Anthropic, "claude-opus-5-5", "Claude Opus 5.5"),
    offer(Choice::Anthropic, "claude-sonnet-5-5", "Claude Sonnet 5.5"),
    offer(Choice::Anthropic, "claude-haiku-5-5", "Claude Haiku 5.5"),
    offer(Choice::Anthropic, "claude-fable-5-2", "Claude Fable 5.2"),
    // For a plan whose `claude` program named no models. The names are the program's own.
    offer(Choice::ClaudeAgent, "opus", "Claude Opus (plan)"),
    offer(Choice::ClaudeAgent, "sonnet", "Claude Sonnet (plan)"),
    offer(Choice::ClaudeAgent, "haiku", "Claude Haiku (plan)"),
    offer(Choice::ClaudeAgent, "fable", "Claude Fable (plan)"),
    // The terminal's rows for a ChatGPT plan. The dashboard reads the plan's own list instead.
    offer(Choice::Chatgpt, "gpt-6.2-sol", "GPT-6.2 Sol (ChatGPT plan)"),
    offer(
        Choice::Chatgpt,
        "gpt-6.3-astra",
        "GPT-6.3 Astra (ChatGPT plan)",
    ),
    offer(Choice::Chatgpt, "gpt-6.1-sol", "GPT-6.1 Sol (ChatGPT plan)"),
    offer(
        Choice::Chatgpt,
        "gpt-6.1-terra",
        "GPT-6.1 Terra (ChatGPT plan)",
    ),
    offer(Choice::Chatgpt, "gpt-6-luna", "GPT-6 Luna (ChatGPT plan)"),
    offer(Choice::Openai, "gpt-6-sol", "GPT-6 Sol"),
    offer(Choice::Openai, "gpt-6.3-astra", "GPT-6.3 Astra"),
    offer(Choice::Openai, "gpt-6.2-sol", "GPT-6.2 Sol"),
    offer(Choice::Openai, "gpt-6.1-terra", "GPT-6.1 Terra"),
    offer(Choice::Openai, "gpt-6-luna", "GPT-6 Luna"),
    offer(Choice::Gemini, "gemini-4-neon", "Gemini 4 Neon"),
    offer(Choice::Gemini, "gemini-4-hydrogen", "Gemini 4 Hydrogen"),
    offer(Choice::Gemini, "gemini-4-carbon", "Gemini 4 Carbon"),
    offer(Choice::Gemini, "gemini-3.8-flash", "Gemini 3.8 Flash"),
    offer(
        Choice::Gemini,
        "gemini-3.5-flash-lite",
        "Gemini 3.5 Flash-Lite",
    ),
    // What the `gemini` program is offered with, for a Google plan.
    offer(Choice::GeminiAgent, "gemini-4-neon", "Gemini 4 Neon"),
    offer(
        Choice::GeminiAgent,
        "gemini-4-hydrogen",
        "Gemini 4 Hydrogen",
    ),
    offer(Choice::GeminiAgent, "gemini-2.5-pro", "Gemini 2.5 Pro"),
    offer(Choice::GeminiAgent, "gemini-2.5-flash", "Gemini 2.5 Flash"),
    offer(Choice::GeminiAgent, "auto", "Gemini Auto"),
    offer(
        Choice::Deepseek,
        "deepseek-flash",
        "DeepSeek V4.1 Flash (1214)",
    ),
    offer(Choice::Deepseek, "deepseek-chat", "DeepSeek Chat"),
    offer(Choice::Deepseek, "deepseek-reasoner", "DeepSeek Reasoner"),
    offer(
        Choice::Openrouter,
        "anthropic/claude-sonnet-5.6",
        "Claude Sonnet 5.6 (OpenRouter)",
    ),
    offer(
        Choice::Openrouter,
        "anthropic/claude-opus-5.6",
        "Claude Opus 5.6 (OpenRouter)",
    ),
    offer(
        Choice::Openrouter,
        "openai/gpt-6.2-sol",
        "GPT-6.2 Sol (OpenRouter)",
    ),
    offer(
        Choice::Openrouter,
        "openai/gpt-6.3-astra",
        "GPT-6.3 Astra (OpenRouter)",
    ),
    offer(
        Choice::Openrouter,
        "deepseek/deepseek-v4.1-flash-1214",
        "DeepSeek V4.1 Flash 1214 (OpenRouter)",
    ),
    offer(
        Choice::Openrouter,
        "deepseek/deepseek-r1-0528",
        "DeepSeek R1 (OpenRouter)",
    ),
    offer(
        Choice::Local,
        "qwen2.5-coder:14b",
        "Local Qwen 2.5 Coder 14B",
    ),
];

/// The rows of one connection, in order.
pub fn offers(connection: Choice) -> impl Iterator<Item = &'static Offer> {
    OFFERS
        .iter()
        .filter(move |offer| offer.connection == connection)
}

/// The model a connection uses when nobody names one. `None` where one has to be named: what a
/// ChatGPT plan, OpenRouter or a local server serves is not known here.
pub const fn default_model(connection: Choice) -> Option<&'static str> {
    match connection {
        Choice::Anthropic => Some("claude-sonnet-5-6"),
        Choice::ClaudeAgent => Some("opus"),
        Choice::Openai => Some("gpt-6-sol"),
        Choice::Gemini => Some("gemini-4-hydrogen"),
        Choice::GeminiAgent => Some("gemini-4-neon"),
        Choice::Deepseek => Some("deepseek-flash"),
        Choice::Chatgpt | Choice::Openrouter | Choice::Local => None,
    }
}

/// What `recode bench --provider NAME` runs when nobody names a model. It names one for every
/// connection, so it differs from [`default_model`] where that has none, and with a Claude plan. With
/// an Anthropic key it stays at the model of the published runs, so that a new one compares with them.
pub const fn bench_model(connection: Choice) -> Option<&'static str> {
    match connection {
        Choice::Anthropic => Some("claude-sonnet-5-5"),
        Choice::ClaudeAgent => Some("sonnet"),
        Choice::Chatgpt => Some("gpt-6.3-astra"),
        Choice::Openrouter => Some("anthropic/claude-sonnet-5.6"),
        Choice::Local => Some("local"),
        _ => default_model(connection),
    }
}

/// What the dashboard switches to when this account was just connected and nobody chose: the first of
/// these that the account lists. With none of them, the first model the account lists.
pub const fn pick_first(connection: Choice) -> &'static [&'static str] {
    match connection {
        Choice::ClaudeAgent => &["opus", "sonnet", "haiku"],
        Choice::GeminiAgent => &[
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-2.5-pro",
            "auto",
        ],
        Choice::Chatgpt => &["gpt-6.2-sol", "gpt-6.1-sol"],
        _ => &[],
    }
}

/// The model a short name of the `claude` program stands for, for a program that did not say.
pub fn claude_plan_name(short: &str) -> Option<&'static str> {
    match short.to_ascii_lowercase().as_str() {
        "opus" | "default" => Some("claude-opus-5-6"),
        "sonnet" => Some("claude-sonnet-5-6"),
        "haiku" => Some("claude-haiku-5-5"),
        "fable" => Some("claude-fable-5-2"),
        _ => None,
    }
}

/// The two models that work as a pair, one leading and one helping: Claude's id with a key, its name
/// with a Claude plan, and Gemini's id with either.
pub const LEAD_PAIR: LeadPair = LeadPair {
    claude: "claude-opus-5-6",
    claude_plan: "opus",
    gemini: "gemini-4-neon",
};

/// See [`LEAD_PAIR`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeadPair {
    pub claude: &'static str,
    pub claude_plan: &'static str,
    pub gemini: &'static str,
}

impl LeadPair {
    /// Both names for people: `Claude Opus 5.6 and Gemini 4 Neon`.
    pub fn names(&self) -> String {
        let name = |connection, model| {
            let row = offers(connection).find(|offer| offer.model == model);
            row.map_or(model, |offer| offer.label)
        };
        let claude = name(Choice::Anthropic, self.claude);
        format!("{claude} and {}", name(Choice::Gemini, self.gemini))
    }
}

/// Another company's agent that a walk-away run can start, with the models offered for it. These
/// are names for that program and not for a connection of Recodeing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentCli {
    pub id: &'static str,
    /// The first is the one used when nobody names one.
    pub models: &'static [&'static str],
}

impl AgentCli {
    /// The model used when nobody names one.
    pub const fn default_model(&self) -> &'static str {
        self.models[0]
    }
}

pub const CLAUDE_CODE: AgentCli = AgentCli {
    id: "claude",
    // The program's own names for the newest of each, which do not go stale.
    models: &["sonnet", "opus", "haiku"],
};
pub const CODEX: AgentCli = AgentCli {
    id: "codex",
    models: &["gpt-6.2-sol", "gpt-6.3-astra", "gpt-6-luna"],
};
pub const OPENCODE: AgentCli = AgentCli {
    id: "opencode",
    models: &[
        "opencode/default",
        "anthropic/claude-sonnet-5-6",
        "openai/gpt-6.2-sol",
    ],
};

/// Every agent a walk-away run can start.
pub const AGENT_CLIS: &[AgentCli] = &[CLAUDE_CODE, CODEX, OPENCODE];

/// The model that the page's own chat starts with, for each provider whose key a person keeps in the
/// browser. The page calls the provider itself and works without the server, so it holds its own copy;
/// the test checks that copy against this one.
pub const BROWSER_KEYS: &[(&str, &str)] = &[
    ("openrouter", "anthropic/claude-sonnet-5.6"),
    ("anthropic", "claude-sonnet-5-6"),
    ("openai", "gpt-6-luna"),
    ("gemini", "gemini-3.5-flash-lite"),
    ("ollama", "qwen3:8b"),
];

/// The local models the page offers to download with Ollama.
pub const OLLAMA_PULLS: &[&str] = &["qwen2.5-coder:7b", "qwen3:8b", "llama3.2:3b"];

#[cfg(test)]
mod tests {
    use super::*;

    fn models(connection: Choice) -> Vec<&'static str> {
        offers(connection).map(|offer| offer.model).collect()
    }

    #[test]
    fn no_model_is_listed_twice_on_a_connection() {
        for (index, offer) in OFFERS.iter().enumerate() {
            assert!(
                !OFFERS[index + 1..]
                    .iter()
                    .any(|later| (later.connection, later.model)
                        == (offer.connection, offer.model)),
                "{} / {} is listed twice",
                offer.connection.as_str(),
                offer.model
            );
        }
    }

    #[test]
    fn every_connection_offers_something_and_its_default_is_offered() {
        for connection in Choice::ALL {
            let listed = models(connection);
            let name = connection.as_str();
            assert!(!listed.is_empty(), "{name} offers no model");
            if let Some(model) = default_model(connection) {
                assert!(
                    listed.contains(&model),
                    "{name}: the default {model} is not offered"
                );
            }
            assert!(bench_model(connection).is_some(), "{name}: no bench model");
            for model in pick_first(connection) {
                assert!(listed.contains(model), "{name}: {model} is not offered");
            }
        }
    }

    #[test]
    fn the_pair_is_offered_with_a_key_and_with_a_plan() {
        assert_eq!(LEAD_PAIR.names(), "Claude Opus 5.6 and Gemini 4 Neon");
        assert!(models(Choice::Anthropic).contains(&LEAD_PAIR.claude));
        assert!(models(Choice::ClaudeAgent).contains(&LEAD_PAIR.claude_plan));
        assert!(models(Choice::Gemini).contains(&LEAD_PAIR.gemini));
        assert!(models(Choice::GeminiAgent).contains(&LEAD_PAIR.gemini));
    }

    // The first row is what `/model openai` means.
    #[test]
    fn the_first_model_of_a_connection_is_the_one_its_name_stands_for() {
        for (connection, first) in [
            (Choice::Openai, "gpt-6-sol"),
            (Choice::Gemini, "gemini-4-neon"),
            (Choice::Chatgpt, "gpt-6.2-sol"),
            (Choice::Openrouter, "anthropic/claude-sonnet-5.6"),
        ] {
            assert_eq!(models(connection)[0], first);
        }
    }
}
