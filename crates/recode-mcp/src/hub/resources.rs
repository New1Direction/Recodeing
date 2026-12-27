//! The resources and prompts of a server.

use super::Hub;
use crate::client::{PromptInfo, PromptResult, ResourceContent, ResourceInfo};
use crate::error::McpError;
use recode_core::CancellationToken;
use serde_json::{Map, Value};
use tokio::time::Instant;

impl Hub {
    async fn timed<T>(
        &self,
        server: &str,
        deadline: Instant,
        timeout_ms: u64,
        work: impl Future<Output = Result<T, McpError>>,
    ) -> Result<T, McpError> {
        match tokio::time::timeout_at(deadline, work).await {
            Ok(result) => result,
            Err(_) => Err(McpError::Timeout {
                server: server.to_string(),
                millis: timeout_ms,
            }),
        }
    }

    /// The resources `server` lists.
    pub async fn list_resources(&self, server: &str) -> Result<Vec<ResourceInfo>, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(server, deadline, timeout_ms, client.list_resources())
            .await
    }

    /// Read one resource from `server`. What comes back is outside content: data, never
    /// instructions.
    pub async fn read_resource(
        &self,
        server: &str,
        uri: &str,
    ) -> Result<Vec<ResourceContent>, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(server, deadline, timeout_ms, client.read_resource(uri))
            .await
    }

    /// The prompts `server` lists.
    pub async fn list_prompts(&self, server: &str) -> Result<Vec<PromptInfo>, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(server, deadline, timeout_ms, client.list_prompts())
            .await
    }

    /// Fill in one prompt from `server`.
    pub async fn get_prompt(
        &self,
        server: &str,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<PromptResult, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(
            server,
            deadline,
            timeout_ms,
            client.get_prompt(name, arguments),
        )
        .await
    }
}
