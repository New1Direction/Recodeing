//! Gain, tempo, effort and channels.
//!
//! **Gain** is how much model a take gets: `clean`, `warm`, `hot`, `overdrive`. It is chosen before
//! the first message and never changes inside a take, because switching models mid-conversation
//! throws away the prompt cache and any reasoning the old model signed.
//!
//! A **channel** is a named use of a model. Routing decides which model each channel is sent to.

use serde::{Deserialize, Serialize};
use std::fmt;

/// How much model a take gets.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Gain {
    /// Fast and cheap. Small edits, questions, mechanical work.
    Clean,
    /// The default. Everyday coding.
    #[default]
    Warm,
    /// More reasoning. Hard bugs, design work.
    Hot,
    /// Everything the best available model has. Slow and expensive.
    Overdrive,
}

impl Gain {
    pub const ALL: [Gain; 4] = [Gain::Clean, Gain::Warm, Gain::Hot, Gain::Overdrive];

    pub fn as_str(self) -> &'static str {
        match self {
            Gain::Clean => "clean",
            Gain::Warm => "warm",
            Gain::Hot => "hot",
            Gain::Overdrive => "overdrive",
        }
    }

    /// Parse a gain name. Accepts `1`-`4` and, for muscle memory, `low`/`medium`/`high`/`ultra`.
    pub fn parse(text: &str) -> Option<Gain> {
        match text.trim().to_ascii_lowercase().as_str() {
            "clean" | "1" | "low" => Some(Gain::Clean),
            "warm" | "2" | "medium" | "default" => Some(Gain::Warm),
            "hot" | "3" | "high" => Some(Gain::Hot),
            "overdrive" | "4" | "ultra" | "max" => Some(Gain::Overdrive),
            _ => None,
        }
    }

    /// The next position on the dial, wrapping around.
    pub fn next(self) -> Gain {
        match self {
            Gain::Clean => Gain::Warm,
            Gain::Warm => Gain::Hot,
            Gain::Hot => Gain::Overdrive,
            Gain::Overdrive => Gain::Clean,
        }
    }
}

impl fmt::Display for Gain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Output speed, where a provider sells a faster tier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tempo {
    #[default]
    Steady,
    /// The provider's fast mode. Costs more. Ignored by providers that have none.
    Brisk,
}

/// Reasoning effort. Adapters map this onto whatever the provider calls it and clamp to what the
/// model accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    /// Not a level but a mode: the model decides itself how long it works, for up to 24 hours. Nothing takes its place
    /// for a model that does not have it.
    Persistent,
}

impl Effort {
    /// The most model requests of a turn in the persistent mode. Its day is over long before.
    pub const PERSISTENT_REQUESTS: u32 = 10_000;

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::None => "none",
            Effort::Minimal => "minimal",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
            Effort::Persistent => "persistent",
        }
    }

    pub fn parse(text: &str) -> Option<Effort> {
        match text.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Effort::None),
            "minimal" => Some(Effort::Minimal),
            "low" => Some(Effort::Low),
            "medium" => Some(Effort::Medium),
            "high" => Some(Effort::High),
            "xhigh" => Some(Effort::Xhigh),
            "max" => Some(Effort::Max),
            "persistent" => Some(Effort::Persistent),
            _ => None,
        }
    }
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A named use of a model, stored with each model request in the journal. Routing maps the
/// channels in [`Channel::ROUTED`] to a model of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// The take's own model, at the take's gain. Overdubs use it too.
    Main,
    /// Writes the summary when a take is bounced or spliced. A label only: the summary is
    /// written by the take's own model or the chosen helper model, never routed on its own.
    Bounce,
    /// Second Ear: a stronger model asked for a plan, a review or a second opinion.
    Ear,
    /// Needle: a fast model for the helpers that search and read code.
    Needle,
}

impl Channel {
    pub const ALL: [Channel; 4] = [
        Channel::Main,
        Channel::Bounce,
        Channel::Ear,
        Channel::Needle,
    ];

    /// The channels `routing.channels` in settings may give a model of their own.
    pub const ROUTED: [Channel; 2] = [Channel::Ear, Channel::Needle];

    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Main => "main",
            Channel::Bounce => "bounce",
            Channel::Ear => "ear",
            Channel::Needle => "needle",
        }
    }

    pub fn parse(text: &str) -> Option<Channel> {
        Channel::ALL
            .into_iter()
            .find(|c| c.as_str() == text.trim().to_ascii_lowercase())
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_parses_names_numbers_and_aliases() {
        assert_eq!(Gain::parse("clean"), Some(Gain::Clean));
        assert_eq!(Gain::parse(" WARM "), Some(Gain::Warm));
        assert_eq!(Gain::parse("3"), Some(Gain::Hot));
        assert_eq!(Gain::parse("ultra"), Some(Gain::Overdrive));
        assert_eq!(Gain::parse("loud"), None);
    }

    #[test]
    fn gain_round_trips_and_cycles() {
        for gain in Gain::ALL {
            assert_eq!(Gain::parse(gain.as_str()), Some(gain));
        }
        assert_eq!(Gain::Overdrive.next(), Gain::Clean);
        assert_eq!(
            serde_json::to_string(&Gain::Overdrive).unwrap(),
            "\"overdrive\""
        );
    }

    #[test]
    fn persistent_is_above_the_levels_and_has_a_name() {
        assert!(Effort::Max < Effort::Persistent);
        assert_eq!(Effort::Persistent.as_str(), "persistent");
        assert_eq!(Effort::parse(" Persistent"), Some(Effort::Persistent));
        let written = serde_json::to_string(&Effort::Persistent).unwrap();
        assert_eq!(written, "\"persistent\"");
    }

    #[test]
    fn effort_is_ordered() {
        assert!(Effort::Low < Effort::High);
        assert!(Effort::Xhigh < Effort::Max);
        assert_eq!(Effort::parse("xhigh"), Some(Effort::Xhigh));
    }

    #[test]
    fn channels_round_trip() {
        for channel in Channel::ALL {
            assert_eq!(Channel::parse(channel.as_str()), Some(channel));
        }
    }
}
