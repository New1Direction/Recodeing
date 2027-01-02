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
//! | Persistent mode | with GPT-6.3 Astra | the same, through the Codex program: see [`super::codex`] |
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

use super::codex::Codex;
use super::{CONNECTION, ChatGptAuth, ChatGptError};
use crate::caps;
use crate::http::{HttpOptions, Transport};
use async_trait::async_trait;
use recode_core::{
    CancellationToken, Channel, Effort, EventStream, LlmError, ModelCaps, ModelRequest, Provider,
};
use std::path::PathBuf;

/// The `chatgpt` connection.
#[derive(Debug)]
pub struct ChatGptProvider {
    auth: ChatGptAuth,
    transport: Transport,
    dashboard: bool,
    /// The way for the persistent mode. Without the program there is none.
    codex: Option<Codex>,
}

impl ChatGptProvider {
    /// Build the provider around a stored sign-in. Makes no request and does not need tokens yet.
    pub fn new(auth: ChatGptAuth, http: &HttpOptions) -> Result<Self, LlmError> {
        let transport = Transport::new(CONNECTION, &auth.endpoints().api_base_url, http)?;
        Ok(Self {
            auth,
            transport,
            dashboard: false,
            codex: None,
        })
    }

    /// Say where the person's Codex program is, which the persistent mode goes through.
    pub fn with_codex(self, program: Option<PathBuf>) -> Self {
        let codex = program.map(Codex::new);
        Self { codex, ..self }
    }

    /// How long that program may say nothing after a call. Tests do not wait as long as a person.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_silence(self, silence: std::time::Duration) -> Self {
        let codex = self.codex.map(|codex| codex.with_silence(silence));
        Self { codex, ..self }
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
        // OpenAI refuses it to other programs than Codex: see `caps::PERSISTENT_IS_AT`.
        if self.codex.is_none() {
            known.efforts.retain(|effort| *effort != Effort::Persistent);
        }
        ModelCaps {
            // Codex gets Recodeing's tools and no others, and tells the time itself.
            persistent_without_server_tools: true,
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
        if let Some(codex) = &self.codex {
            if request.effort == Some(Effort::Persistent) {
                let account = self.auth.account();
                let account = account.map_err(|error| self.sign_in_error(error))?;
                return codex.stream(request, account.as_deref(), cancel).await;
            }
            if matches!(request.channel, Channel::Main) {
                // The chat goes on without it.
                codex.forget(request.take.as_ref());
            }
        }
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
