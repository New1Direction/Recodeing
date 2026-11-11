//! The OpenAI Responses API (`POST /v1/responses`), family `openai-responses`.
//!
//! **Placeholder.** The type, its constructor and its `Provider` implementation have the final
//! signatures the router calls, so the rest of the crate compiles and routes to it. `stream`
//! returns `LlmError::Routing("adapter not built")` until the adapter is written.
//!
//! For whoever writes it: read `INTERFACE.md` in this directory first. The pieces to reuse are
//! [`crate::http::Transport::post_json`] (the send-once rule), [`crate::http::decode_sse`] with a
//! [`crate::http::FrameDecoder`] (framing, repair, idle timeout, cancellation),
//! [`crate::json::ToolInputBuffer`] (tool-call input fragments), [`crate::caps`] (model limits
//! and effort clamping) and [`crate::conn::ConnectionSpec::require_key`] (the credential error).
//!
//! # Limits
//!
//! Nothing works yet. Every request fails with a routing error that says so.

use crate::caps;
use crate::conn::ConnectionSpec;
use crate::http::{HttpOptions, Transport};
use async_trait::async_trait;
use recode_core::{CancellationToken, EventStream, LlmError, ModelCaps, ModelRequest, Provider};

/// The wire family name.
pub const FAMILY: &str = "openai-responses";

/// A connection to a server that speaks the OpenAI Responses API (OpenAI, xAI).
#[derive(Debug)]
pub struct OpenAiResponsesProvider {
    spec: ConnectionSpec,
    transport: Transport,
}

impl OpenAiResponsesProvider {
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
impl Provider for OpenAiResponsesProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        &self.spec.name
    }

    fn caps(&self, model: &str) -> ModelCaps {
        caps::caps(model)
    }

    async fn stream(
        &self,
        _request: ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        Err(LlmError::Routing("adapter not built".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::config::ConnectionKind;
    use recode_core::{Channel, Message};

    #[tokio::test]
    async fn placeholder_says_it_is_not_built() {
        let spec = ConnectionSpec::new(
            "openai",
            ConnectionKind::OpenaiResponses,
            "http://127.0.0.1:9",
        );
        let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
        assert_eq!(provider.family(), "openai-responses");
        assert_eq!(provider.connection(), "openai");
        let request = ModelRequest::simple("m", Channel::Main, "s", vec![Message::user("hi")]);
        let error = provider
            .stream(request, CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(error, LlmError::Routing("adapter not built".to_string()));
    }
}
