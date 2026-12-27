//! OAuth logins of remote servers.

use super::preflight::Preflight;
use super::{Hub, ServerState};
use crate::config::{self, Transport};
use crate::error::McpError;
use crate::oauth;
use crate::util::lock;
use recode_core::CancellationToken;

impl Hub {
    /// Log in to the remote server `name` with OAuth and start it.
    ///
    /// `on_url` is called once with the page the person must open. The server's state shows the
    /// same URL while the login is under way. Returns when the browser has come back and the
    /// tokens are stored, or with the reason it did not get that far.
    pub async fn login(
        &self,
        name: &str,
        on_url: &(dyn Fn(&str) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<(), McpError> {
        let (def, origin, challenge) = {
            let state = lock(&self.inner.state);
            let slot = state
                .slots
                .get(name)
                .ok_or_else(|| McpError::UnknownServer(name.to_string()))?;
            (slot.def.clone(), slot.origin, slot.challenge.clone())
        };
        let options = &self.inner.options;
        let not_possible = |reason: &str| McpError::Login {
            server: name.to_string(),
            reason: reason.to_string(),
        };
        // A login sends requests to the server's URL and offers the person a page that the
        // server chose. A server that may not start gets neither: not a disabled one, and not
        // a project server nobody has approved.
        let may_not_start = |state: ServerState, error: Option<McpError>| McpError::NotReady {
            server: name.to_string(),
            state: match error {
                Some(error) => format!("{} ({error})", state.as_str()),
                None => state.as_str().to_string(),
            },
        };
        match self.preflight(name, &def, origin) {
            Preflight::Go { .. } => {}
            Preflight::Disabled => return Err(may_not_start(ServerState::Disabled, None)),
            Preflight::AwaitingTrust(error) => {
                return Err(may_not_start(ServerState::AwaitingTrust, error));
            }
            Preflight::AwaitingApproval(error) => {
                return Err(may_not_start(ServerState::AwaitingApproval, error));
            }
            Preflight::Invalid(error) => return Err(error),
        }
        let Some(tokens_dir) = &options.tokens_dir else {
            return Err(not_possible(
                "this hub was built without a place to store logins",
            ));
        };
        let url = match config::transport_of(&def) {
            Some(Transport::Http) => def.url.clone().unwrap_or_default().trim().to_string(),
            _ => return Err(not_possible("only a `url` server can be logged in to")),
        };
        let hub = self.clone();
        let server = name.to_string();
        let show = move |authorization_url: &str| {
            {
                let mut state = lock(&hub.inner.state);
                if let Some(slot) = state.slots.get_mut(&server)
                    && slot.client.is_none()
                {
                    slot.state = ServerState::NeedsLogin {
                        authorization_url: Some(authorization_url.to_string()),
                    };
                }
            }
            hub.bump();
            on_url(authorization_url);
        };
        let outcome = oauth::login(
            tokens_dir,
            name,
            &url,
            challenge.as_deref(),
            &options.login,
            &show,
            cancel,
        )
        .await;
        if let Err(error) = outcome {
            // The page that was shown is dead now: its listener is gone.
            {
                let mut state = lock(&self.inner.state);
                if let Some(slot) = state.slots.get_mut(name)
                    && matches!(slot.state, ServerState::NeedsLogin { .. })
                {
                    slot.state = ServerState::NeedsLogin {
                        authorization_url: None,
                    };
                }
            }
            self.bump();
            return Err(error);
        }
        self.reload(name).await
    }

    /// Forget the stored login of `name` and restart it. Returns whether there was a login.
    pub async fn logout(&self, name: &str) -> Result<bool, McpError> {
        self.known(name)?;
        let Some(tokens_dir) = &self.inner.options.tokens_dir else {
            return Ok(false);
        };
        let removed = oauth::forget_login(tokens_dir, name)?;
        if removed && lock(&self.inner.state).started {
            self.reload(name).await?;
        }
        Ok(removed)
    }
}
