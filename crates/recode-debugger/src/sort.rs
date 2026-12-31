//! What a message in a request is, for whoever wants to know what a model was given.

use crate::event::numbered;
use recode_core::{Message, MessageKind, Role};
use serde::{Deserialize, Serialize};

/// How the messages begin with which an agent hands on the rules in the files of a project and of the person.
pub const GUIDANCE_MARKERS: [&str; 2] = [
    "[Recodeing guidance snapshot]",
    "[Recodeing nested guidance]",
];

numbered! {
    /// What a message is.
    Sort {
        /// What the person wrote, or what a helper was told to do.
        You = 0,
        /// What the model said, with the calls it asked for.
        Reply = 1,
        /// What calls answered.
        Results = 2,
        /// A shorter text in the place of older messages.
        Summary = 3,
        /// Rules from the files of the project and of the person.
        Guidance = 4,
        /// Something Recodeing added, such as a reminder.
        Note = 5,
        /// Something a hook or a plugin added.
        Added = 6,
        /// What a helper in the background found.
        Report = 7,
    }
}

impl Sort {
    /// What `message` is.
    pub fn of(message: &Message) -> Self {
        match (message.role, message.meta.kind) {
            (Role::Assistant, _) => Self::Reply,
            (Role::System, _) => Self::of_note(message),
            (Role::User, kind) => match kind {
                MessageKind::Normal | MessageKind::PunchIn | MessageKind::LineUp => Self::You,
                MessageKind::ToolResults => Self::Results,
                MessageKind::BounceSummary => Self::Summary,
                MessageKind::Harness => Self::of_note(message),
                MessageKind::Pedal => Self::Added,
                MessageKind::HelperReport => Self::Report,
            },
        }
    }

    fn of_note(message: &Message) -> Self {
        let text = message.blocks.first().and_then(|block| block.as_text());
        let is_guidance = text.is_some_and(|text| {
            GUIDANCE_MARKERS
                .iter()
                .any(|marker| text.starts_with(marker))
        });
        if is_guidance {
            Self::Guidance
        } else {
            Self::Note
        }
    }
}
