//! Stopping servers, and starting them again with the same or with new settings.

use super::{Hub, ServerState};
use crate::error::McpError;
use crate::util::lock;
use recode_core::config::McpSettings;
use std::collections::BTreeSet;

impl Hub {
    /// Stop one server. Its tools disappear at once; its process is then stopped in stages.
    pub(super) async fn stop_server(&self, name: &str) {
        let client = {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            slot.renew(fresh);
            slot.listed.clear();
            slot.identity = None;
            if matches!(
                slot.state,
                ServerState::Ready
                    | ServerState::OnDemand
                    | ServerState::Starting
                    | ServerState::Failed
                    | ServerState::NeedsLogin { .. }
            ) {
                slot.state = ServerState::Stopped;
                slot.error = None;
            }
            let client = slot.client.take();
            Self::rebuild(&mut state);
            client
        };
        self.bump();
        if let Some(client) = client {
            let stderr = client.stderr_tail();
            let exit = client.close().await;
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(name) {
                slot.last_exit = Some(exit);
                slot.stderr_tail = stderr;
            }
        }
    }

    async fn stop_many(&self, names: Vec<String>) {
        let mut tasks = tokio::task::JoinSet::new();
        for name in names {
            let hub = self.clone();
            tasks.spawn(async move { hub.stop_server(&name).await });
        }
        while tasks.join_next().await.is_some() {}
    }

    /// Stop one server, start it again and list its tools afresh.
    pub async fn reload(&self, name: &str) -> Result<(), McpError> {
        self.known(name)?;
        self.stop_server(name).await;
        self.start_server(name).await;
        Ok(())
    }

    /// Stop every server, start them all again and list their tools afresh.
    pub async fn reload_all(&self) {
        let names: Vec<String> = lock(&self.inner.state).slots.keys().cloned().collect();
        self.stop_many(names.clone()).await;
        lock(&self.inner.state).started = true;
        self.start_many(names).await;
    }

    /// Stop every server, take a new set of definitions, and start again. For when the settings
    /// files changed. Servers no longer named are stopped and forgotten.
    pub async fn reload_with(
        &self,
        settings: McpSettings,
        project_servers: impl IntoIterator<Item = impl Into<String>>,
    ) {
        let project: BTreeSet<String> = project_servers.into_iter().map(Into::into).collect();
        let old: Vec<String> = lock(&self.inner.state).slots.keys().cloned().collect();
        self.stop_many(old).await;
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            let mut slots = Self::slots_for(&settings, &project);
            // Every slot starts a new life with a generation of its own, so nothing left over
            // from an earlier definition under the same name (a connect still under way, a
            // late notice) can be mistaken for news about this one.
            for (name, slot) in slots.iter_mut() {
                slot.generation = state.fresh_generation();
                if let Some(previous) = state.slots.get(name) {
                    slot.last_exit = previous.last_exit.clone();
                }
            }
            state.slots = slots;
            state.started = true;
            Self::rebuild(&mut state);
            state.slots.keys().cloned().collect()
        };
        self.start_many(names).await;
        self.bump();
    }

    /// Stop every server and wait until each process is gone. The hub can be started again.
    pub async fn shutdown(&self) {
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            state.started = false;
            state.slots.keys().cloned().collect()
        };
        self.stop_many(names).await;
    }
}
