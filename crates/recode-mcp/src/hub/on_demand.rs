//! Starting a server when one of its tools is first called.
//!
//! [`Hub::start_on_demand`] offers the tools a server listed last time ([`crate::saved_tools`]) and
//! leaves it alone ([`ServerState::OnDemand`]). The first call starts it, after the caller's
//! permission check, and is sent only if the running server describes the tool exactly as it was
//! offered. A server without a usable saved list is started at once.

use super::preflight::Preflight;
use super::*;
use crate::config;
use recode_core::CancellationToken;
use recode_core::config::McpStart;

impl Hub {
    /// Start the servers the way the settings say (`mcp.start`). See [`Hub::start`] and
    /// [`Hub::start_on_demand`].
    pub async fn start_as_set(&self) {
        match self.inner.options.settings.start {
            McpStart::OnDemand => self.start_on_demand().await,
            McpStart::Now => self.start().await,
        }
    }

    /// Offer the tools of every server that may start and whose tools are known from last time,
    /// without starting it. Start the others, and return once each of those has settled.
    pub async fn start_on_demand(&self) {
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            state.started = true;
            state.slots.keys().cloned().collect()
        };
        let (hub, all) = (self.clone(), names.clone());
        let rest = tokio::task::spawn_blocking(move || {
            all.into_iter()
                .filter(|name| !hub.offer_saved(name))
                .collect()
        })
        .await;
        self.start_many(rest.unwrap_or(names)).await;
    }

    /// Blocking. Whether the server's saved tools are now on offer. `false` leaves the server as
    /// it was; starting it then says what is wrong, if anything is.
    fn offer_saved(&self, name: &str) -> bool {
        let options = &self.inner.options;
        let Some((def, origin, seen)) = lock(&self.inner.state)
            .slots
            .get(name)
            .map(|slot| (slot.def.clone(), slot.origin, slot.generation))
        else {
            return false;
        };
        let Preflight::Go { filter, .. } = self.preflight(name, &def, origin) else {
            return false;
        };
        let Some(tools) = options.saved_tools.as_ref().and_then(|saved| {
            let fingerprint = config::fingerprint(name, &def).ok()?;
            let tools = saved.read(&options.project_root, name, &fingerprint)?;
            Self::checked_tool_metadata(name, tools).ok()
        }) else {
            return false;
        };
        {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return false;
            };
            if slot.state != ServerState::Stopped || slot.generation != seen {
                return false;
            }
            slot.renew(fresh);
            slot.state = ServerState::OnDemand;
            slot.listed = Self::filtered(tools, filter.as_ref());
            slot.filter = filter;
            Self::rebuild(&mut state);
        }
        self.bump();
        true
    }

    /// Save the server's tools for next time. A list that is uncertain, or from which a tool was
    /// left out, is not saved, so the next conversation asks the server.
    pub(super) async fn save_tools(&self, name: &str) {
        let options = &self.inner.options;
        let Some(saved) = options.saved_tools.clone() else {
            return;
        };
        let current = lock(&self.inner.state)
            .slots
            .get(name)
            .filter(|slot| slot.state == ServerState::Ready && slot.settled())
            .map(|slot| (slot.def.clone(), slot.listed.clone()));
        let Some((def, tools)) = current else {
            return;
        };
        let (project, name) = (options.project_root.clone(), name.to_string());
        let written = tokio::task::spawn_blocking(move || {
            if let Ok(fingerprint) = config::fingerprint(&name, &def) {
                saved.write(&project, &name, &fingerprint, tools);
            }
        });
        // A worker that stopped saved nothing, which is safe.
        let _ = written.await;
    }

    /// Start the server if so far only its saved tools were offered, and wait until it has
    /// settled. Does nothing for any other server. When `cancel` ends the wait, the start goes on
    /// in the background, bounded by its own deadline.
    pub(super) async fn start_if_on_demand(
        &self,
        server: &str,
        cancel: &CancellationToken,
    ) -> Result<(), McpError> {
        // Taken first, so that no change is missed between looking and waiting.
        let mut changes = self.subscribe();
        let cancelled = || McpError::Cancelled {
            server: server.into(),
        };
        if self.slot_is(server, |slot| slot.state == ServerState::OnDemand) {
            let (hub, name) = (self.clone(), server.to_string());
            let start = tokio::spawn(async move { hub.start_server(&name).await });
            tokio::select! {
                _ = start => {}
                _ = cancel.cancelled() => return Err(cancelled()),
            }
            if !self.slot_is(server, |slot| slot.state == ServerState::Ready) {
                // The saved tools go with the server that did not come up.
                Self::rebuild(&mut lock(&self.inner.state));
                self.bump();
            }
        }
        // Another call may have started it.
        while self.slot_is(server, |slot| {
            slot.state == ServerState::Starting && slot.offered_as.is_some()
        }) {
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { break },
                _ = cancel.cancelled() => return Err(cancelled()),
            }
        }
        Ok(())
    }

    fn slot_is(&self, server: &str, check: impl FnOnce(&Slot) -> bool) -> bool {
        lock(&self.inner.state).slots.get(server).is_some_and(check)
    }

    /// What a call made against `expected` may be sent as. A tool that was offered from the saved
    /// list is the same tool only if the running server describes it in exactly the same way.
    pub(super) fn offer_now(
        &self,
        server: &str,
        expected: ToolRevision,
        current: ToolRevision,
    ) -> Result<ToolRevision, McpError> {
        let from_saved = self.slot_is(server, |slot| slot.offered_as == Some(expected.revision));
        if !from_saved {
            return Ok(expected);
        }
        if expected.spec == current.spec {
            return Ok(current);
        }
        Err(McpError::ToolChanged {
            server: server.into(),
            tool: expected.remote_name,
        })
    }

    /// Whether calling a tool of this server would start it.
    pub(crate) fn starts_on_call(&self, server: &str) -> bool {
        self.slot_is(server, |slot| slot.state == ServerState::OnDemand)
    }
}
