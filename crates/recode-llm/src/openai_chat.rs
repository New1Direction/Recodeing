//! Live SSE streaming and buffered JSON adapter for OpenAI-compatible Chat Completions.
//!
//! # Limits
//!
//! Documents, server tools, non-default request tempo, and legacy function calls are
//! unsupported. Compatibility varies across servers; local scripted HTTP tests do not
//! establish behavior against a real model or gateway.

use crate::caps;
use crate::conn::ConnectionSpec;
use crate::http::{HttpOptions, Transport};
use async_trait::async_trait;
use recode_core::{
    CancellationToken, Effort, EventStream, LlmError, ModelCaps, ModelRequest, Provider,
};

/// The wire family name.
pub const FAMILY: &str = "openai-chat";

/// A connection to a server that speaks OpenAI Chat Completions.
#[derive(Debug)]
pub struct OpenAiChatProvider {
    spec: ConnectionSpec,
    transport: Transport,
}

impl OpenAiChatProvider {
    /// Build the adapter. Makes no request and does not need a key yet.
    pub fn new(spec: ConnectionSpec, http: &HttpOptions) -> Result<Self, LlmError> {
        let transport = Transport::new(&spec.name, &spec.base_url, http)?;
        Ok(Self { spec, transport })
    }

    /// The connection this adapter was built for.
    pub fn spec(&self) -> &ConnectionSpec {
        &self.spec
    }

    /// The transport requests will go through.
    pub fn transport(&self) -> &Transport {
        &self.transport
    }
}

#[async_trait]
impl Provider for OpenAiChatProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        &self.spec.name
    }

    fn caps(&self, model: &str) -> ModelCaps {
        let mut caps = self.spec.completed(model, caps::caps(model));
        // Only the Responses API has it.
        caps.efforts.retain(|effort| *effort != Effort::Persistent);
        caps
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        crate::openai_chat_impl::stream(&self.spec, &self.transport, request, cancel).await
    }
}
