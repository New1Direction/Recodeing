//! The OpenAI Responses API (`POST /v1/responses`), family `openai-responses`.
//!
//! # Limits
//!
//! Text and function calls are supported. Responses are buffered rather than streamed. Images,
//! documents, server tools, provider switching mid-conversation, and live API validation are not
//! supported yet. Stateless reasoning items are requested with encrypted content for replay.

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
        self.spec.completed(model, caps::caps(model))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        crate::openai_responses_impl::stream(&self.spec, &self.transport, request, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::config::ConnectionKind;
    use recode_core::{Channel, Message};

    #[tokio::test]
    async fn missing_key_is_reported_without_sending_a_request() {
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
        assert!(matches!(error, LlmError::NoCredentials { .. }));
    }
}
