//! `/access`: how much the agent may do without asking, changed while the session runs.

use crate::state::{AppState, UiAction};
use recode_agent::Agent;
use std::sync::Arc;

/// What is in force after a change, for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessNow {
    pub gate: String,
    pub booth: String,
    pub notice: String,
}

impl AccessNow {
    pub(crate) fn show(self, state: &mut AppState) {
        state.status.gate_mode = self.gate;
        state.status.booth = Some(self.booth);
        state.push_notice(&self.notice, false);
        if state.status.asks_first() {
            state.push_notice(
                "Plan still asks before every change. /mode leaves it.",
                false,
            );
        }
    }
}

type AccessFn = dyn Fn(&mut Agent, &str) -> Result<AccessNow, String> + Send + Sync + 'static;

/// Changes the running agent, and keeps the choice. The program that starts the terminal gives it.
#[derive(Clone, Default)]
pub struct AccessHook(Option<Arc<AccessFn>>);

impl AccessHook {
    pub fn new<F>(change: F) -> Self
    where
        F: Fn(&mut Agent, &str) -> Result<AccessNow, String> + Send + Sync + 'static,
    {
        Self(Some(Arc::new(change)))
    }

    pub(crate) fn apply(&self, agent: &mut Agent, state: &mut AppState, level: &str) {
        let Some(change) = &self.0 else {
            state.push_notice("Access cannot be changed in this session.", true);
            return;
        };
        match change(agent, level) {
            Ok(now) => now.show(state),
            Err(why) => state.push_notice(&why, true),
        }
    }
}

impl std::fmt::Debug for AccessHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AccessHook({})", self.0.is_some())
    }
}

impl AppState {
    /// `/access` alone says what is in force; with a level it asks for the change.
    pub(crate) fn access_slash(&mut self, level: &str) -> UiAction {
        let level = level.trim();
        if level.is_empty() {
            let booth = self.status.booth.as_deref().unwrap_or("not known");
            let now = format!(
                "Permissions: {}; sandbox: {booth}. /access ask: asks before every change. /access project: free in the project, commands in the sandbox. /access full: no questions and no sandbox.",
                self.status.gate_in_force()
            );
            self.push_notice(&now, false);
            return UiAction::None;
        }
        if self.status.running {
            self.push_notice(
                "Wait for the turn to finish, or stop it, before changing access.",
                true,
            );
            return UiAction::None;
        }
        UiAction::SetAccess(level.to_owned())
    }
}
