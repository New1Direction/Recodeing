//! What must be true before a server may start: settings that work, project trust and an approval.

use super::{Hub, ServerState, Slot};
use crate::config::{self, Origin, Target};
use crate::error::McpError;
use crate::util::lock;
use globset::GlobSet;
use recode_core::config::McpServer;

/// What must happen before a server may start.
pub(super) enum Preflight {
    Disabled,
    Invalid(McpError),
    /// Project MCP trust is absent or could not be checked.
    AwaitingTrust(Option<McpError>),
    /// Not approved. The error, when there is one, is why the approvals could not be read.
    AwaitingApproval(Option<McpError>),
    Go {
        target: Target,
        filter: Option<GlobSet>,
    },
}

impl Hub {
    pub(super) fn preflight_all(&self) {
        let pending: Vec<(String, McpServer, Origin)> = lock(&self.inner.state)
            .slots
            .iter()
            .map(|(name, slot)| (name.clone(), slot.def.clone(), slot.origin))
            .collect();
        for (name, def, origin) in pending {
            let preflight = self.preflight(&name, &def, origin);
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(&name) {
                Self::apply_preflight(slot, &preflight);
            }
        }
    }

    pub(super) fn preflight(&self, name: &str, def: &McpServer, origin: Origin) -> Preflight {
        if def.disabled {
            return Preflight::Disabled;
        }
        let options = &self.inner.options;
        if origin == Origin::Project
            && let Some(trust) = &options.project_trust
        {
            match trust.is_trusted(&options.project_root) {
                Ok(true) => {}
                Ok(false) => return Preflight::AwaitingTrust(None),
                Err(error) => return Preflight::AwaitingTrust(Some(error)),
            }
        }
        let cwd = (!options.project_root.as_os_str().is_empty())
            .then_some(options.project_root.as_path());
        // Settings mistakes are reported before approval is asked for: nobody should be asked to
        // approve something that cannot run.
        let target = match config::resolve(name, def, options.env.as_ref(), cwd) {
            Ok(target) => target,
            Err(error) => return Preflight::Invalid(error),
        };
        let filter = match config::include_filter(name, def) {
            Ok(filter) => filter,
            Err(error) => return Preflight::Invalid(error),
        };
        if origin == Origin::Project {
            let fingerprint = match config::fingerprint(name, def) {
                Ok(fingerprint) => fingerprint,
                Err(error) => return Preflight::Invalid(error),
            };
            match options
                .approvals
                .is_approved(&options.project_root, name, &fingerprint)
            {
                Ok(true) => {}
                Ok(false) => return Preflight::AwaitingApproval(None),
                // Approvals that cannot be read approve nothing.
                Err(error) => return Preflight::AwaitingApproval(Some(error)),
            }
        }
        Preflight::Go { target, filter }
    }

    pub(super) fn apply_preflight(slot: &mut Slot, preflight: &Preflight) {
        match preflight {
            Preflight::Disabled => {
                slot.state = ServerState::Disabled;
                slot.error = None;
            }
            Preflight::Invalid(error) => {
                slot.state = ServerState::Failed;
                slot.error = Some(error.clone());
            }
            Preflight::AwaitingTrust(error) => {
                slot.state = ServerState::AwaitingTrust;
                slot.error = error.clone();
            }
            Preflight::AwaitingApproval(error) => {
                slot.state = ServerState::AwaitingApproval;
                slot.error = error.clone();
            }
            Preflight::Go { .. } => {
                slot.state = ServerState::Stopped;
                slot.error = None;
            }
        }
    }

    /// Give a server that is not running the resting state its preflight calls for. A server
    /// that is running or starting is left alone: someone started it after the preflight was
    /// worked out, and its state is theirs to set.
    pub(super) fn settle(slot: &mut Slot, preflight: &Preflight) {
        if slot.client.is_none() && slot.state != ServerState::Starting {
            Self::apply_preflight(slot, preflight);
        }
    }
}
