//! Asking before every change for a while, and then going back to what the person chose.

use crate::{Agent, AgentError, gate_env};
use recode_core::config::{GateMode, GateSettings};
use recode_gate::Gate;

/// The permission settings the person chose, and their gate while another one takes its place.
pub(crate) struct AskFirst {
    chosen: GateSettings,
    set_aside: Option<Gate>,
}

impl AskFirst {
    pub(crate) const fn new(chosen: GateSettings) -> Self {
        Self {
            chosen,
            set_aside: None,
        }
    }
}

impl Agent {
    /// While `on`, ask before every tool that changes something, whatever permission mode was chosen.
    /// What the person had allowed for the conversation is asked about again. Turned off, their own
    /// choice is back, with what they had allowed. Call it between turns.
    ///
    /// Limit: a rule in their settings that allows a tool allows it here too.
    pub fn set_ask_first(&mut self, on: bool) -> Result<(), AgentError> {
        if on == self.ask_first.set_aside.is_some() {
            return Ok(());
        }
        if let Some(chosen) = self.ask_first.set_aside.take() {
            self.gate = chosen;
            self.allow_saved_outside_sandbox();
        } else {
            let asking = GateSettings {
                mode: GateMode::Ask,
                ..self.ask_first.chosen.clone()
            };
            let asking = Gate::new(&asking, gate_env(&self.root, &self.home))?;
            self.ask_first.set_aside = Some(std::mem::replace(&mut self.gate, asking));
        }
        self.guarded = self.gate.guarded();
        Ok(())
    }
}
