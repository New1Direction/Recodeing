//! The tools on offer, for whoever registers them.

use super::*;
use crate::tool::McpTool;

impl Slot {
    /// Whether this server's tools can be offered as they are listed: it runs with a current
    /// list, or has not started and its saved list is offered, and no tool had to be left out. A
    /// server that is switched off is settled too: it offers nothing.
    pub(super) fn settled(&self) -> bool {
        match self.state {
            ServerState::Disabled => true,
            ServerState::OnDemand => self.warnings.is_empty(),
            ServerState::Ready => {
                self.client
                    .as_ref()
                    .is_some_and(|client| !client.is_closed())
                    && !self.tools_uncertain
                    && !self.relisting
                    && !self.relist_again
                    && self.warnings.is_empty()
            }
            _ => false,
        }
    }
}

impl Hub {
    /// Every MCP tool on offer as a callable [`McpTool`], sorted by name.
    pub fn tools(&self) -> Vec<McpTool> {
        self.tools_in(&lock(&self.inner.state))
    }

    /// Capture tools only when every configured server is ready, on demand or disabled and its
    /// tool list is current, with no reported tool-list warnings. Project approval and configured
    /// project trust are read again. This performs blocking filesystem I/O and must not be called
    /// on a latency-sensitive async worker. A server may change after this returns; handles check
    /// again before dispatch.
    pub fn ready_tools(&self) -> Result<Vec<McpTool>, McpError> {
        self.ready_tools_except(&BTreeSet::new())
    }

    /// [`Hub::ready_tools`] without the servers named in `off`: their tools are left out and
    /// their state is not checked, so a server that is not ready can be set aside for one
    /// conversation. Nothing is stopped.
    pub fn ready_tools_except(&self, off: &BTreeSet<String>) -> Result<Vec<McpTool>, McpError> {
        let (projects, versions, tools) = {
            let state = lock(&self.inner.state);
            let on = || state.slots.iter().filter(|(name, _)| !off.contains(*name));
            if let Some((name, _)) = on().find(|(_, slot)| !slot.settled()) {
                return Err(McpError::NotReady {
                    server: name.clone(),
                    state: "server or tool list is not ready".into(),
                });
            }
            let projects: Vec<_> = on()
                .filter(|(_, slot)| {
                    slot.origin == Origin::Project && slot.state != ServerState::Disabled
                })
                .map(|(name, slot)| (name.clone(), slot.def.clone()))
                .collect();
            let versions: Vec<_> = on()
                .map(|(name, slot)| {
                    (
                        name.clone(),
                        slot.state.clone(),
                        slot.generation,
                        slot.tool_revision,
                    )
                })
                .collect();
            let tools: Vec<McpTool> = self
                .tools_in(&state)
                .into_iter()
                .filter(|tool| !off.contains(tool.server()))
                .collect();
            (projects, versions, tools)
        };
        for (name, def) in &projects {
            self.check_project_access(name, def)?;
        }
        let state = lock(&self.inner.state);
        let on_now = state
            .slots
            .keys()
            .filter(|name| !off.contains(*name))
            .count();
        if on_now != versions.len() {
            return Err(McpError::NotReady {
                server: "project".into(),
                state: "server list changed during the project access check".into(),
            });
        }
        for (name, previous_state, generation, revision) in &versions {
            let current = state.slots.get(name).is_some_and(|slot| {
                slot.state == *previous_state
                    && slot.generation == *generation
                    && slot.tool_revision == *revision
                    && slot.settled()
            });
            if !current {
                return Err(McpError::NotReady {
                    server: name.clone(),
                    state: "server changed during the project access check".into(),
                });
            }
        }
        Ok(tools)
    }

    fn tools_in(&self, state: &State) -> Vec<McpTool> {
        state
            .catalog
            .entries
            .iter()
            .map(|entry| {
                McpTool::new(
                    self.clone(),
                    entry.spec.clone(),
                    &entry.server,
                    &entry.tool,
                    entry.revision,
                )
            })
            .collect()
    }
}
