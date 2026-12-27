//! The connection a request may use: ready, current, still approved, and within its time.

use super::{Hub, ServerState, State, ToolRevision};
use crate::client::McpClient;
use crate::config::{self, Origin};
use crate::error::McpError;
use crate::util::lock;
use recode_core::CancellationToken;
use recode_core::config::McpServer;
use std::sync::Arc;
use tokio::time::Instant;

impl Hub {
    pub(super) fn ready_client(&self, server: &str) -> Result<Arc<dyn McpClient>, McpError> {
        let state = lock(&self.inner.state);
        let slot = state
            .slots
            .get(server)
            .ok_or_else(|| McpError::UnknownServer(server.to_string()))?;
        match (&slot.client, &slot.state) {
            (Some(client), ServerState::Ready) if !slot.close_pending && !client.is_closed() => {
                Ok(client.clone())
            }
            (_, ServerState::NeedsLogin { .. }) => Err(McpError::NeedsLogin {
                server: server.to_string(),
                challenge: None,
            }),
            _ => Err(McpError::NotReady {
                server: server.to_string(),
                state: match &slot.error {
                    Some(error) => format!("{} ({error})", slot.state.as_str()),
                    None => slot.state.as_str().to_string(),
                },
            }),
        }
    }

    fn revision_matches(state: &State, server: &str, expected: &ToolRevision) -> bool {
        let Some(slot) = state.slots.get(server) else {
            return false;
        };
        if slot.tool_revision != expected.revision
            || slot.tools_uncertain
            || slot.relisting
            || slot.relist_again
        {
            return false;
        }
        state
            .catalog
            .by_name
            .get(&expected.spec.name)
            .and_then(|index| state.catalog.entries.get(*index))
            .is_some_and(|entry| {
                entry.server == server
                    && entry.tool == expected.remote_name
                    && entry.revision == expected.revision
                    && entry.spec == expected.spec
            })
    }

    pub(super) fn checked_client_now(
        &self,
        server: &str,
        expected: Option<&ToolRevision>,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        let client = self.ready_client(server)?;
        let (def, origin, generation) = {
            let state = lock(&self.inner.state);
            let slot = state
                .slots
                .get(server)
                .ok_or_else(|| McpError::UnknownServer(server.into()))?;
            if slot.state != ServerState::Ready
                || !slot
                    .client
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &client))
            {
                return Err(McpError::NotReady {
                    server: server.into(),
                    state: "server changed before the request".into(),
                });
            }
            if expected.is_some_and(|expected| !Self::revision_matches(&state, server, expected)) {
                return Err(McpError::NotReady {
                    server: server.into(),
                    state: "tool list changed or is being refreshed; obtain a new tool list".into(),
                });
            }
            (slot.def.clone(), slot.origin, slot.generation)
        };
        if origin == Origin::Project {
            self.check_project_access(server, &def)?;
        }
        let state = lock(&self.inner.state);
        let still_current = state.slots.get(server).is_some_and(|slot| {
            slot.state == ServerState::Ready
                && slot.generation == generation
                && !slot.close_pending
                && !client.is_closed()
                && slot
                    .client
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &client))
        });
        if !still_current
            || expected.is_some_and(|expected| !Self::revision_matches(&state, server, expected))
        {
            return Err(McpError::NotReady {
                server: server.into(),
                state: "server changed before the request".into(),
            });
        }
        Ok(client)
    }

    pub(super) fn check_project_access(
        &self,
        server: &str,
        def: &McpServer,
    ) -> Result<(), McpError> {
        if let Some(trust) = &self.inner.options.project_trust {
            let trusted = trust
                .is_trusted(&self.inner.options.project_root)
                .map_err(|_| McpError::NotReady {
                    server: server.into(),
                    state: "project trust could not be verified".into(),
                })?;
            if !trusted {
                return Err(McpError::NotReady {
                    server: server.into(),
                    state: "awaiting-trust".into(),
                });
            }
        }
        let fingerprint = config::fingerprint(server, def)?;
        let approved = self
            .inner
            .options
            .approvals
            .is_approved(&self.inner.options.project_root, server, &fingerprint)
            .map_err(|_| McpError::NotReady {
                server: server.into(),
                state: "project approval could not be verified".into(),
            })?;
        if !approved {
            return Err(McpError::NotReady {
                server: server.into(),
                state: "awaiting-approval".into(),
            });
        }
        Ok(())
    }

    pub(super) async fn checked_client(
        &self,
        server: &str,
        cancel: &CancellationToken,
        deadline: Instant,
        timeout_ms: u64,
        expected: Option<ToolRevision>,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        if cancel.is_cancelled() {
            return Err(McpError::Cancelled {
                server: server.into(),
            });
        }
        self.start_if_on_demand(server, cancel).await?;
        let hub = self.clone();
        let name = server.to_string();
        let worker =
            tokio::task::spawn_blocking(move || hub.checked_client_now(&name, expected.as_ref()));
        tokio::select! {
            result = worker => result.map_err(|_| McpError::NotReady {
                server: server.into(), state: "approval check worker stopped".into()
            })?,
            _ = cancel.cancelled() => Err(McpError::Cancelled { server: server.into() }),
            _ = tokio::time::sleep_until(deadline) => Err(McpError::Timeout {
                server: server.into(), millis: timeout_ms
            }),
        }
    }

    pub(super) fn call_deadline(&self, server: &str) -> Result<(Instant, u64), McpError> {
        let limit = self.inner.options.call_timeout;
        let invalid = || McpError::Config {
            server: server.into(),
            reason: "call timeout is too large".into(),
        };
        let millis = u64::try_from(limit.as_millis()).map_err(|_| invalid())?;
        let deadline = Instant::now().checked_add(limit).ok_or_else(invalid)?;
        Ok((deadline, millis))
    }

    pub(super) fn ensure_time(
        server: &str,
        deadline: Instant,
        timeout_ms: u64,
    ) -> Result<(), McpError> {
        if Instant::now() >= deadline {
            return Err(McpError::Timeout {
                server: server.into(),
                millis: timeout_ms,
            });
        }
        Ok(())
    }
}
