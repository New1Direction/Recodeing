//! Starting servers: connecting, listing their tools and storing the connection.

use super::preflight::Preflight;
use super::{Hub, ServerState};
use crate::error::McpError;
use crate::util::lock;
use recode_core::Coded;
use tokio::time::Instant;

impl Hub {
    /// Start every server that may start, all at the same time, and return once each has either
    /// become ready or settled into another state. Never fails: a server that does not come up
    /// is recorded in [`Hub::status`] and the others carry on.
    pub async fn start(&self) {
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            state.started = true;
            state.slots.keys().cloned().collect()
        };
        self.start_many(names).await;
    }

    pub(super) async fn start_many(&self, names: Vec<String>) {
        let mut tasks = tokio::task::JoinSet::new();
        for name in names {
            let hub = self.clone();
            tasks.spawn(async move { hub.start_server(&name).await });
        }
        while tasks.join_next().await.is_some() {}
    }

    pub(super) async fn start_server(&self, name: &str) {
        let Some((def, origin, seen)) = lock(&self.inner.state)
            .slots
            .get(name)
            .map(|slot| (slot.def.clone(), slot.origin, slot.generation))
        else {
            return;
        };
        // Reads the approvals file, so it runs outside the lock.
        let preflight = self.preflight(name, &def, origin);
        // Checking that nothing is running and claiming the start happen under one lock, so two
        // callers can never both start the same server.
        let claimed = {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            // The definition and the approval were read before this lock was taken. If the
            // server was stopped, revoked or redefined since, what was read may no longer hold,
            // and whoever did that decides what happens next.
            if slot.client.is_some()
                || slot.state == ServerState::Starting
                || slot.generation != seen
            {
                return;
            }
            match preflight {
                Preflight::Go { target, filter } => {
                    let saved = slot.state == ServerState::OnDemand;
                    let offered_as = saved.then_some(slot.tool_revision);
                    slot.renew(fresh);
                    slot.offered_as = offered_as;
                    slot.state = ServerState::Starting;
                    slot.error = None;
                    slot.warnings.clear();
                    slot.challenge = None;
                    Some((target, filter, slot.generation))
                }
                other => {
                    Self::apply_preflight(slot, &other);
                    None
                }
            }
        };
        self.bump();
        let Some((target, filter, generation)) = claimed else {
            return;
        };
        // The connector lists capabilities offline. Validate its socket at call time
        // so a user can start marrowd after opening the session.
        let marrow_socket = match &target {
            crate::Target::Stdio(local)
                if origin == crate::Origin::User
                    && recode_ext::mcp_catalog::is_marrow_preset(name, &def) =>
            {
                local.env.get("MARROW_SOCKET").map(std::path::PathBuf::from)
            }
            _ => None,
        };

        let options = &self.inner.options;
        let limit = options.startup_timeout;
        let deadline = Instant::now() + limit;
        let timed_out = || McpError::StartTimeout {
            server: name.to_string(),
            millis: limit.as_millis() as u64,
        };
        let sink = self.sink(name, generation);
        // Dropping the connect future at the deadline is what stops a server that hangs: the
        // connector leaves nothing running when dropped.
        let connected =
            tokio::time::timeout_at(deadline, options.connector.connect(name, &target, sink)).await;
        let client = match connected {
            Ok(Ok(client)) => client,
            Ok(Err(error)) => {
                return self.start_failed(name, generation, error, String::new(), None);
            }
            Err(_) => return self.start_failed(name, generation, timed_out(), String::new(), None),
        };
        let listed = tokio::time::timeout_at(deadline, client.list_tools())
            .await
            .map(|result| result.and_then(|tools| Self::checked_tool_metadata(name, tools)));
        let tools = match listed {
            Ok(Ok(tools)) => tools,
            failed => {
                let error = match failed {
                    Ok(Err(error)) => error,
                    _ => timed_out(),
                };
                let stderr = client.stderr_tail();
                let exit = client.close().await;
                return self.start_failed(name, generation, error, stderr, Some(exit));
            }
        };

        // Record notices received before the connection could be stored.
        let stored = {
            let mut state = lock(&self.inner.state);
            match state.slots.get_mut(name) {
                Some(slot) if slot.generation == generation => {
                    slot.identity = Some(client.identity());
                    slot.client = Some(client.clone());
                    slot.marrow_socket = marrow_socket;
                    slot.listed = Self::filtered(tools, filter.as_ref());
                    slot.filter = filter;
                    slot.state = ServerState::Ready;
                    slot.error = None;
                    slot.stderr_tail.clear();
                    let changed = std::mem::take(&mut slot.relist_again) || slot.tools_uncertain;
                    slot.tools_uncertain = changed;
                    let closed = slot.close_pending;
                    Self::rebuild(&mut state);
                    Some((changed, closed))
                }
                _ => None,
            }
        };
        self.bump();
        match stored {
            // Reloaded or removed while it was starting: this connection belongs to nobody.
            None => {
                client.close().await;
            }
            Some((changed, closed)) => {
                // The notice can arrive before the connection is stored; act on it now.
                if closed || client.is_closed() {
                    let detail = "the connection closed right after it was set up".to_string();
                    self.connection_lost(name, generation, detail).await;
                } else if changed {
                    // The list that was just stored may already be out of date. List again.
                    self.relist(name, generation).await;
                } else {
                    self.save_tools(name).await;
                }
            }
        }
    }

    fn start_failed(
        &self,
        name: &str,
        generation: u64,
        error: McpError,
        stderr: String,
        exit: Option<String>,
    ) {
        tracing::warn!(
            server = name,
            code = error.code(),
            "MCP server did not start: {error}"
        );
        self.update(name, generation, |slot| {
            match &error {
                McpError::NeedsLogin { challenge, .. } => {
                    slot.state = ServerState::NeedsLogin {
                        authorization_url: None,
                    };
                    slot.challenge = challenge.clone();
                }
                _ => slot.state = ServerState::Failed,
            }
            slot.error = Some(error.clone());
            slot.stderr_tail = stderr;
            if exit.is_some() {
                slot.last_exit = exit;
            }
        });
    }
}
