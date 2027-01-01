//! [`ChatGptProvider`]: the `chatgpt` connection. It speaks the same Responses wire format as the
//! `openai` connection, with the bearer token taken from the stored ChatGPT sign-in.
//!
//! What differs from `openai`:
//!
//! | | `openai` | `chatgpt` |
//! | --- | --- | --- |
//! | Credential | `OPENAI_API_KEY` | the plan's access token, refreshed as needed |
//! | Extra headers from settings | sent | never sent |
//! | Request body | as built | `store: false`, `stream: true`, and no field the plan route rejects |
//! | HTTP 429 | retried | never retried |
//! | Plan refusals | not applicable | `LlmError::Plan`, code `plan_refused`, never retried |
//! | Price | from the model table | a plan has none: its tokens are counted at list price |
//! | Persistent mode | with GPT-6.3 Astra | never: OpenAI refuses it with a plan |
//!
//! # Limits
//!
//! - There is no fallback. With no usable sign-in the request fails with `NoCredentials`; an API
//!   key that happens to be set is not used.
//! - The output limit a caller asks for is not sent, because the plan route rejects the field.
//! - The reply must be a stream. A plain JSON reply is refused.
//! - Reasoning items are requested encrypted for replay (`include`), as for `openai`. The plan route
//!   took that field on 2027-01-01. No reasoning came with those replies, so sending some back has not
//!   been tried.
//! - Messages written through `openai` are replayed as they are. Encrypted reasoning made under
//!   an API key may be refused by the plan route, and the other way round.

use super::{CONNECTION, ChatGptAuth, ChatGptError};
use crate::caps;
use crate::http::{HttpOptions, Transport};
use async_trait::async_trait;
use recode_core::{
    CancellationToken, Effort, EventStream, LlmError, ModelCaps, ModelRequest, Provider,
};

/// The `chatgpt` connection.
#[derive(Debug)]
pub struct ChatGptProvider {
    auth: ChatGptAuth,
    transport: Transport,
    dashboard: bool,
}

impl ChatGptProvider {
    /// Build the provider around a stored sign-in. Makes no request and does not need tokens yet.
    pub fn new(auth: ChatGptAuth, http: &HttpOptions) -> Result<Self, LlmError> {
        let transport = Transport::new(CONNECTION, &auth.endpoints().api_base_url, http)?;
        Ok(Self {
            auth,
            transport,
            dashboard: false,
        })
    }

    /// Say whether the program has the dashboard, where an ended sign-in can be renewed as well.
    pub fn with_dashboard(self, dashboard: bool) -> Self {
        Self { dashboard, ..self }
    }

    fn sign_in_error(&self, error: ChatGptError) -> LlmError {
        match error.into_llm_error() {
            LlmError::NoCredentials { connection, hint } if self.dashboard => {
                LlmError::NoCredentials {
                    connection,
                    hint: format!("{hint}, or do that in the dashboard's Models panel"),
                }
            }
            error => error,
        }
    }

    /// The sign-in this provider reads its token from.
    pub fn auth(&self) -> &ChatGptAuth {
        &self.auth
    }
}

#[async_trait]
impl Provider for ChatGptProvider {
    fn family(&self) -> &'static str {
        crate::openai_responses::FAMILY
    }

    fn connection(&self) -> &str {
        CONNECTION
    }

    fn caps(&self, model: &str) -> ModelCaps {
        let mut known = caps::caps(model);
        // OpenAI refuses it with a plan: see `caps::PERSISTENT_IS_AT`.
        known.efforts.retain(|effort| *effort != Effort::Persistent);
        ModelCaps {
            // A plan has no price for a token. What is counted for it comes from the list prices.
            price: None,
            // The plan route rejects `max_output_tokens`, so it is never sent.
            ignores_output_cap: true,
            // Nor does it take `max_tool_calls`, the only limit on searches there is.
            ignores_search_cap: true,
            ..known
        }
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let token = self
            .auth
            .access_token()
            .await
            .map_err(|error| self.sign_in_error(error))?;
        crate::openai_responses_impl::stream_plan(
            &self.auth.endpoints().api_base_url,
            &self.transport,
            &token,
            request,
            cancel,
        )
        .await
    }
}
