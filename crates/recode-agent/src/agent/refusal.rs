//! On refusal: another model answers when the provider declines a request.
//!
//! With [`OnRefusal::Switch`] set (`recode --on-refusal`, or `routing.on_refusal` in your own
//! settings), a reply that ends with [`StopReason::Refusal`] does not end the turn. The agent says
//! which model declined and which one takes over, drops the declined reply, and sends the same
//! request to the other model, which answers for the rest of the session. Without it, a refusal
//! ends the turn, as it always did.
//!
//! # Limits
//!
//! - The whole conversation so far goes to the other model's provider.
//! - The switch is made once and lasts until the session ends; a new session starts on your own
//!   model again. A refusal from the other model ends the turn.
//! - Helpers (sub-agents, Second Ear) keep the models they were given.
//! - When the other model cannot be used (no key, say), a refusal ends the turn and says why.

use crate::*;

/// The stop reason of a reply that came from a model nobody asked for.
pub(crate) const DIFFERENT_MODEL: &str = "different_model";

/// What the agent does when the provider declines a request.
pub enum OnRefusal {
    /// Send the request to this model and keep it for the rest of the session.
    Switch {
        provider: Arc<dyn Provider>,
        /// The connection's name, for the notice and the take's record.
        connection: String,
        model: String,
    },
    /// The person asked for a model that cannot be used; `reason` says why.
    Unavailable { connection: String, reason: String },
}

impl Agent {
    /// Switch the session's active provider and model for subsequent turns, preserving the
    /// conversation history and updating the active take's model record. Returns what the person is to
    /// be told about the effort, which changes when the model cannot work in the persistent mode.
    #[must_use]
    pub fn switch_model(
        &mut self,
        provider: Arc<dyn Provider>,
        connection: impl Into<String>,
        model: impl Into<String>,
    ) -> Option<String> {
        let connection = connection.into();
        let model = model.into();
        self.provider = provider;
        self.model = model.clone();
        if let Some(session) = self.session.as_mut() {
            session.model = ModelRef::new(connection, model);
        }
        self.leave_persistent()
    }

    /// The connection and model that requests go to now, which a switch changes. `None` when the
    /// provider answered the last turn with a model nobody asked for: which one is not known.
    pub fn model_in_use(&self) -> Option<ModelRef> {
        let substituted = matches!(
            &self.model_stop,
            Some(StopReason::Other { name }) if name == DIFFERENT_MODEL
        );
        (!substituted).then(|| ModelRef::new(self.provider.connection(), &self.model))
    }

    /// What to do when the provider declines a request. `None` ends the turn.
    pub fn set_on_refusal(&mut self, on_refusal: Option<OnRefusal>) {
        self.on_refusal = on_refusal;
    }

    /// Whether a reply that ended with `stop` is answered by switching to another model.
    pub(crate) fn switches_on(&self, stop: &StopReason) -> bool {
        matches!(stop, StopReason::Refusal { .. })
            && matches!(self.on_refusal, Some(OnRefusal::Switch { .. }))
    }

    /// Switch to the other model for the rest of the session, and say so. Does nothing unless
    /// [`Agent::switches_on`] said yes.
    pub(crate) fn switch_after_refusal(
        &mut self,
        stop: &StopReason,
        on_update: &mut impl FnMut(Update<'_>),
    ) {
        let Some(OnRefusal::Switch {
            provider,
            connection,
            model,
        }) = self.on_refusal.take()
        else {
            return;
        };
        let notice = format!(
            "{} declined this request{}. Switching to {connection}/{model} for the rest of this session; the conversation so far goes to {connection}. A new session starts on {} again.",
            self.model,
            category(stop),
            self.model,
        );
        self.provider = provider;
        self.model = model.clone();
        if let Some(session) = self.session.as_mut() {
            session.model = ModelRef::new(connection, model);
        }
        on_update(Update::Withdrawn);
        on_update(Update::Notice(&notice));
        if let Some(told) = self.leave_persistent() {
            on_update(Update::Notice(&told));
        }
    }

    /// What a turn that ended with `stop`, a stop that does not go on, reports.
    pub(crate) fn stop_message(&self, stop: &StopReason) -> Result<String, AgentError> {
        let is_over = matches!(stop, StopReason::Other { name } if name == StopReason::OUT_OF_TIME);
        if is_over {
            return Ok(super::persistent::TIME_IS_OVER.into());
        }
        let StopReason::Refusal { .. } = stop else {
            return clean_text(&format!("{stop:?}"));
        };
        let declined = format!("{} declined this request{}", self.model, category(stop));
        clean_text(&match &self.on_refusal {
            Some(OnRefusal::Unavailable { connection, reason }) => {
                format!("{declined}; the refusal model `{connection}` cannot be used: {reason}")
            }
            _ => declined,
        })
    }
}

/// ` (category)` when the provider named one.
fn category(stop: &StopReason) -> String {
    match stop {
        StopReason::Refusal {
            category: Some(category),
            ..
        } => format!(" ({category})"),
        _ => String::new(),
    }
}
