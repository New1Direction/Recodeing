//! Approving a project server, and taking an approval back.

use super::Hub;
use crate::approval::Approval;
use crate::config::{self, Origin};
use crate::error::McpError;
use crate::util::lock;

impl Hub {
    /// Record that the person approves the project server `name` as it is defined now. If the
    /// hub has been started and the server was waiting for approval, it is started.
    ///
    /// Approving a server from the user's own settings changes nothing: those never needed it.
    pub async fn approve(&self, name: &str) -> Result<(), McpError> {
        let (def, origin, started) = {
            let state = lock(&self.inner.state);
            let slot = state
                .slots
                .get(name)
                .ok_or_else(|| McpError::UnknownServer(name.to_string()))?;
            (slot.def.clone(), slot.origin, state.started)
        };
        if origin != Origin::Project {
            return Ok(());
        }
        let options = &self.inner.options;
        options.approvals.approve(
            &options.project_root,
            name,
            &config::fingerprint(name, &def)?,
        )?;
        if started {
            self.start_server(name).await;
        } else {
            let preflight = self.preflight(name, &def, origin);
            if let Some(slot) = lock(&self.inner.state).slots.get_mut(name) {
                Self::settle(slot, &preflight);
            }
            self.bump();
        }
        Ok(())
    }

    /// Take back the approval of the project server `name` and stop it if it is running.
    /// Returns whether there was an approval to take back.
    pub async fn revoke(&self, name: &str) -> Result<bool, McpError> {
        let origin = {
            let state = lock(&self.inner.state);
            state
                .slots
                .get(name)
                .ok_or_else(|| McpError::UnknownServer(name.to_string()))?
                .origin
        };
        let options = &self.inner.options;
        let removed = options.approvals.revoke(&options.project_root, name)?;
        if origin == Origin::Project {
            self.stop_server(name).await;
            let def = lock(&self.inner.state)
                .slots
                .get(name)
                .map(|slot| slot.def.clone());
            if let Some(def) = def {
                let preflight = self.preflight(name, &def, origin);
                if let Some(slot) = lock(&self.inner.state).slots.get_mut(name) {
                    Self::settle(slot, &preflight);
                }
            }
            self.bump();
        }
        Ok(removed)
    }

    /// Every approval stored for this project, sorted by server name. Includes approvals of
    /// servers that are no longer in the settings, so they can be seen and revoked.
    pub fn approvals(&self) -> Result<Vec<Approval>, McpError> {
        let options = &self.inner.options;
        options.approvals.list(&options.project_root)
    }
}
