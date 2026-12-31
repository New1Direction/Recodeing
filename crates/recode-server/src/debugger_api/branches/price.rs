//! The most that a request of a branch can cost. The branch's agent sends one only when as much is left of its limit.
//!
//! It is worked out as the agent does it ([`recode_llm::worst_case`]): a token for every byte, at the dearest rate, and a
//! reply as long as it can be.
//!
//! # Limits
//!
//! - Most requests cost a small part of it. A plan (`claude-agent`, `gemini-agent`, `chatgpt`) is counted at list prices
//!   and with the longest reply of its model, because its program takes no cap on a reply.
//! - What a branch will ask is taken from what the chat asked at that step. A branch that has other tools or instructions
//!   than the chat had can ask for more.
//! - What a connection says of a model is asked of it as it is set up now, without a request.

use super::group::WorstCase;
use crate::Shared;
use crate::oracle_model::caps_of;
use recode_core::{ModelCaps, ModelRef, Tempo};
use recode_llm::connect::Choice;
use recode_llm::worst_case::{USUAL_OUTPUT, worst_case_of};
use std::sync::Arc;

/// What is added to the chat's request, in tokens: the note on where the branch goes on, and the longer name of its folder.
const MORE: u64 = 4_000;
/// What a chat grows by while a task is worked on, in tokens as they are counted here: a few files, and the output of
/// some commands.
const GROWTH: u64 = 60_000;

/// What is known of the price of a model.
#[derive(Clone, Debug)]
pub(super) enum Price {
    Known(Box<Priced>),
    /// Nobody has a price for it, so no limit can hold.
    Missing,
    /// Its connection is not known here or not set up, so nobody can say. Its agent will.
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) struct Priced {
    model: String,
    caps: ModelCaps,
}

impl Priced {
    fn most(&self, tokens: u64) -> Option<u64> {
        worst_case_of(&self.model, &self.caps, tokens, USUAL_OUTPUT, Tempo::Steady)
    }
}

impl Price {
    /// What the connection of `model`, which is named `connection/model`, says.
    pub async fn of(state: &Arc<Shared>, model: &str) -> Self {
        let state = Arc::clone(state);
        let model = ModelRef::parse(model);
        let found = tokio::task::spawn_blocking(move || {
            let model = model.ok()?;
            let choice = Choice::parse(&model.connection)?;
            let caps = caps_of(&state, choice, &model.model)?;
            let model = model.model;
            Some(Priced { model, caps })
        });
        match found.await.ok().flatten() {
            Some(priced) if priced.most(0).is_none() => Self::Missing,
            Some(priced) => Self::Known(Box::new(priced)),
            None => Self::Unknown,
        }
    }

    /// Whether there is one. `None` when nobody can say.
    pub fn is_there(&self) -> Option<bool> {
        match self {
            Self::Known(_) => Some(true),
            Self::Missing => Some(false),
            Self::Unknown => None,
        }
    }

    /// The most for a branch of a chat whose request counts as `tokens`.
    pub fn worst(&self, tokens: u64) -> Option<WorstCase> {
        let Self::Known(priced) = self else {
            return None;
        };
        let tokens = tokens.saturating_add(MORE);
        Some(WorstCase {
            next: priced.most(tokens)?,
            later: priced.most(tokens.saturating_add(GROWTH))?,
        })
    }
}
