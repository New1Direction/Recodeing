//! What a running server announces: a changed tool list, or the end of its connection.

use super::{Hub, Inner, ServerState};
use crate::client::{ClientEvent, EventSink};
use crate::error::McpError;
use crate::util::lock;
use std::sync::{Arc, Weak};

impl Hub {
    pub(super) fn sink(&self, name: &str, generation: u64) -> EventSink {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let name = name.to_string();
        Arc::new(move |event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let hub = Hub { inner };
            // Invalidate the catalog before scheduling any asynchronous follow-up. A model or
            // already-held tool handle must not use it while the follow-up is waiting to run.
            let schedule = {
                let mut state = lock(&hub.inner.state);
                let Some(slot) = state.slots.get_mut(&name) else {
                    return;
                };
                if slot.generation != generation {
                    return;
                }
                slot.tools_uncertain = true;
                match &event {
                    ClientEvent::ToolsChanged
                        if slot.relisting || slot.state == ServerState::Starting =>
                    {
                        slot.relist_again = true;
                        false
                    }
                    ClientEvent::ToolsChanged => true,
                    ClientEvent::Closed { .. } => {
                        slot.close_pending = true;
                        true
                    }
                }
            };
            hub.bump();
            if !schedule {
                return;
            }
            // Events arrive on the connection's own tasks; the follow-up work gets its own.
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let name = name.clone();
            runtime.spawn(async move {
                match event {
                    ClientEvent::ToolsChanged => hub.relist(&name, generation).await,
                    ClientEvent::Closed { detail } => {
                        hub.connection_lost(&name, generation, detail).await
                    }
                }
            });
        })
    }

    /// List the tools of the connection of `generation` again, because its server said they
    /// changed.
    ///
    /// One listing runs at a time per connection. An announcement that arrives while one is
    /// running asks for one more afterwards, however many announcements there are: a server
    /// that announces changes in a loop costs one request at a time, not one task each. An
    /// announcement that arrives before the connection is stored is kept for
    /// [`Hub::start_server`] to act on.
    pub(super) async fn relist(&self, name: &str, generation: u64) {
        let client = {
            let mut state = lock(&self.inner.state);
            let revision = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            if slot.generation != generation {
                return;
            }
            slot.tool_revision = revision;
            slot.tools_uncertain = true;
            match &slot.client {
                Some(_) if slot.relisting => {
                    slot.relist_again = true;
                    return;
                }
                Some(client) => {
                    slot.relisting = true;
                    client.clone()
                }
                None => {
                    if slot.state == ServerState::Starting {
                        slot.relist_again = true;
                    }
                    return;
                }
            }
        };
        loop {
            let listed =
                tokio::time::timeout(self.inner.options.startup_timeout, client.list_tools())
                    .await
                    .map(|result| {
                        result.and_then(|tools| Self::checked_tool_metadata(name, tools))
                    });
            match &listed {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    tracing::warn!(server = name, "could not list MCP tools again: {error}");
                }
                Err(_) => tracing::warn!(server = name, "listing MCP tools again timed out"),
            }
            let again = {
                let mut state = lock(&self.inner.state);
                let Some(slot) = state.slots.get_mut(name) else {
                    return;
                };
                if slot.generation != generation {
                    // The connection was stopped or replaced; its flags went with it.
                    return;
                }
                let again = std::mem::take(&mut slot.relist_again);
                slot.relisting = again;
                slot.tools_uncertain = again || slot.close_pending || !matches!(&listed, Ok(Ok(_)));
                slot.error = if matches!(&listed, Ok(Err(McpError::SensitiveToolMetadata { .. }))) {
                    Some(McpError::SensitiveToolMetadata {
                        server: recode_tape::redact::redact_string(name).0,
                    })
                } else {
                    None
                };
                // A listing that failed keeps what was there.
                if let Ok(Ok(tools)) = listed
                    && slot.state == ServerState::Ready
                {
                    slot.listed = Self::filtered(tools, slot.filter.as_ref());
                    Self::rebuild(&mut state);
                }
                again
            };
            self.bump();
            if !again {
                self.save_tools(name).await;
                return;
            }
        }
    }

    pub(super) async fn connection_lost(&self, name: &str, generation: u64, detail: String) {
        let client = {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            if slot.generation != generation || slot.client.is_none() {
                return;
            }
            let client = slot.client.take();
            let mut reason = detail;
            if let Some(client) = &client {
                slot.stderr_tail = client.stderr_tail();
                let quoted = last_chars(slot.stderr_tail.trim(), 400);
                if !quoted.is_empty() {
                    reason.push_str(&format!("; its stderr ended with: {quoted}"));
                }
            }
            slot.state = ServerState::Failed;
            slot.error = Some(McpError::Transport {
                server: name.to_string(),
                reason,
            });
            slot.listed.clear();
            slot.renew(fresh);
            Self::rebuild(&mut state);
            client
        };
        self.bump();
        if let Some(client) = client {
            let exit = client.close().await;
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(name) {
                slot.last_exit = Some(exit);
            }
        }
    }
}

/// The last `max` characters of `text`.
pub(super) fn last_chars(text: &str, max: usize) -> &str {
    match text.char_indices().rev().nth(max.saturating_sub(1)) {
        Some((index, _)) if max > 0 => &text[index..],
        _ if max == 0 => "",
        _ => text,
    }
}
