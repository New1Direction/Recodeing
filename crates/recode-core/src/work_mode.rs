//! The modes a person picks for a conversation: Quick, Standard, Thorough, Plan and Auto.
//!
//! What a mode is called and what it changes is written here once, for every interface.
//!
//! # Limits
//!
//! - Quick and Standard differ in name only. How hard the model thinks is the effort setting.
//! - The terminal cannot switch helpers on in the middle of a conversation, so there Thorough works
//!   like Standard. Plan is the same everywhere.
//! - Plan asks before a change. It does not tell the model to plan, and a rule of the person's own
//!   that allows a tool still allows it.

/// How the agent goes about its work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkMode {
    Quick,
    Standard,
    Thorough,
    Plan,
    /// The helpers of Thorough, and a note on which mode would fit each message.
    Auto,
}

/// The helpers a mode offers the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Helpers {
    None,
    /// They read the project and report.
    ReadOnly,
    /// They also propose edits, several at a time.
    Editing,
}

impl WorkMode {
    /// The mode with this name, or with an id that older versions saved.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "quick" | "rush" | "fast" => Some(Self::Quick),
            "standard" | "smart" => Some(Self::Standard),
            "thorough" | "deep" | "team" => Some(Self::Thorough),
            "plan" => Some(Self::Plan),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    /// The id that is saved and sent.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Quick => "rush",
            Self::Standard => "smart",
            Self::Thorough => "deep",
            Self::Plan => "plan",
            Self::Auto => "auto",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Quick => "Quick",
            Self::Standard => "Standard",
            Self::Thorough => "Thorough",
            Self::Plan => "Plan",
            Self::Auto => "Auto",
        }
    }

    /// Whether every change is asked about first, whatever permission level was chosen.
    pub const fn asks_first(self) -> bool {
        matches!(self, Self::Plan)
    }

    pub const fn helpers(self) -> Helpers {
        match self {
            Self::Quick | Self::Standard => Helpers::None,
            Self::Plan => Helpers::ReadOnly,
            Self::Thorough | Self::Auto => Helpers::Editing,
        }
    }

    /// The most model requests of a whole conversation, helpers included. A mode with helpers needs one.
    pub const fn request_cap(self) -> Option<u32> {
        match self.helpers() {
            Helpers::None => None,
            Helpers::ReadOnly => Some(60),
            Helpers::Editing => Some(120),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Helpers, WorkMode};

    const ALL: [WorkMode; 5] = [
        WorkMode::Quick,
        WorkMode::Standard,
        WorkMode::Thorough,
        WorkMode::Plan,
        WorkMode::Auto,
    ];

    #[test]
    fn a_mode_is_found_by_its_label_and_by_its_id() {
        for mode in ALL {
            assert_eq!(WorkMode::from_name(mode.id()), Some(mode));
            assert_eq!(WorkMode::from_name(mode.label()), Some(mode));
        }
        assert_eq!(WorkMode::from_name("careful"), None);
        assert_eq!(WorkMode::from_name(""), None);
    }

    #[test]
    fn helpers_come_with_a_cap_and_only_plan_asks_first() {
        for mode in ALL {
            assert_eq!(
                mode.request_cap().is_some(),
                mode.helpers() != Helpers::None
            );
            assert_eq!(mode.asks_first(), mode == WorkMode::Plan);
        }
    }
}
