//! [`ChatGptAuth`]: the stored sign-in, kept valid.
//!
//! | Call | What it does |
//! | --- | --- |
//! | [`ChatGptAuth::begin_sign_in`] | Makes sure a host id is saved, then returns a fresh attempt and the address to open |
//! | [`ChatGptAuth::complete_sign_in`] | Checks the redirect, exchanges the code, checks the ID token and the granted scope, saves the tokens |
//! | [`ChatGptAuth::access_token`] | The bearer for a request, refreshed first when it is about to expire |
//! | [`ChatGptAuth::models`] | The plan's model list |
//! | [`ChatGptAuth::disconnect`] | Revokes the refresh token when it can, and removes the tokens either way |
//!
//! # Refreshing
//!
//! A token is refreshed when it has less than five minutes left, but not before
//! `earliest_refresh_at` while it still works. The refresh token changes on every refresh, so
//! only one refresh may run: tasks in one process wait on a mutex, and processes wait on a file
//! lock. Whoever gets in second reads the file again and finds the new token already there. The
//! refresh itself runs on its own task, so a caller that gives up cannot stop it between
//! OpenAI's answer and the save.
//!
//! # Limits
//!
//! - A refresh that fails for a temporary reason keeps the stored tokens. The old access token
//!   is used while it still has thirty seconds left; after that the error is returned.
//! - If the program is killed between OpenAI's answer and the save, the new refresh token is
//!   lost and the next refresh ends the sign-in.

use super::oauth::{self, Attempt, CallbackParams, Identity, PlanModel, TokenReply};
use super::store::{AuthRecord, AuthStore, TokenSet};
use super::{ChatGptError, Endpoints, now_secs};
use crate::conn::Secret;
use crate::http::{HttpOptions, build_client, is_loopback};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Refresh when the access token has less than this left.
const REFRESH_WHEN_LEFT_SECS: u64 = 300;
/// A token with less than this left is not worth sending.
const USABLE_LEFT_SECS: u64 = 30;
/// Longest wait for OpenAI to confirm a revocation before the tokens are removed anyway.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(8);

/// What became of the refresh token when the sign-in was removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Revocation {
    /// There were no tokens to remove.
    NothingStored,
    /// OpenAI confirmed the refresh token is revoked.
    Confirmed,
    /// The tokens were removed here, but OpenAI did not confirm. The person can disconnect the
    /// app in ChatGPT settings to be sure.
    Unconfirmed(ChatGptError),
}

struct Inner {
    endpoints: Endpoints,
    store: AuthStore,
    http: reqwest::Client,
    serial: tokio::sync::Mutex<()>,
}

/// The stored ChatGPT sign-in. Cheap to clone; clones share one refresh queue.
#[derive(Clone)]
pub struct ChatGptAuth {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ChatGptAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatGptAuth")
            .field("api_base_url", &self.inner.endpoints.api_base_url)
            .finish_non_exhaustive()
    }
}

fn needs_refresh(tokens: &TokenSet, now: u64) -> bool {
    if now.saturating_add(REFRESH_WHEN_LEFT_SECS) < tokens.expires_at {
        return false;
    }
    let still_works = now.saturating_add(USABLE_LEFT_SECS) < tokens.expires_at;
    let too_early = tokens.earliest_refresh_at.is_some_and(|at| now < at);
    !(too_early && still_works)
}

fn new_token_set(
    reply: TokenReply,
    refresh_token: String,
    identity: Identity,
    now: u64,
) -> TokenSet {
    TokenSet {
        access_token: reply.access_token,
        refresh_token,
        scope: reply.scope.unwrap_or_default(),
        subject: identity.subject,
        email: identity.email,
        expires_at: now.saturating_add(reply.expires_in),
        earliest_refresh_at: reply.earliest_refresh_at,
        saved_at: now,
    }
}

impl Inner {
    /// Wait for both locks: this process's queue, then the file lock other processes honour.
    async fn locked(
        &self,
    ) -> Result<(tokio::sync::MutexGuard<'_, ()>, super::store::StoreLock), ChatGptError> {
        let guard = self.serial.lock().await;
        let store = self.store.clone();
        let file = tokio::task::spawn_blocking(move || store.lock())
            .await
            .map_err(|_| ChatGptError::Store {
                action: "lock".into(),
                message: "the locking task stopped".into(),
            })??;
        Ok((guard, file))
    }

    async fn refresh_serialized(&self) -> Result<Secret, ChatGptError> {
        let _locks = self.locked().await?;
        // Read again: whoever held the lock before may have refreshed already.
        let record = self.store.load()?;
        let tokens = record.usable_tokens()?;
        let now = now_secs();
        if !needs_refresh(tokens, now) {
            return Ok(Secret::new(tokens.access_token.clone()));
        }
        let client_id = record
            .client_id
            .as_deref()
            .ok_or(ChatGptError::NotSignedIn)?;
        match oauth::refresh(
            &self.http,
            &self.endpoints,
            client_id,
            &tokens.refresh_token,
        )
        .await
        {
            Ok(reply) => {
                let refresh_token = reply
                    .refresh_token
                    .clone()
                    .unwrap_or_else(|| tokens.refresh_token.clone());
                // A refresh that lists no scopes keeps the grant it had.
                let scope = reply.scope.clone().unwrap_or_else(|| tokens.scope.clone());
                let identity = Identity {
                    subject: tokens.subject.clone(),
                    email: tokens.email.clone(),
                };
                let mut fresh = new_token_set(reply, refresh_token, identity, now);
                fresh.scope = scope;
                let access = Secret::new(fresh.access_token.clone());
                let granted = fresh.plan_granted();
                self.store.save(&AuthRecord {
                    tokens: Some(fresh),
                    ..record.clone()
                })?;
                if granted {
                    Ok(access)
                } else {
                    Err(ChatGptError::ScopeMissing)
                }
            }
            Err(ended @ ChatGptError::SignInEnded { .. }) => {
                self.store.clear_tokens()?;
                Err(ended)
            }
            // Anything else may pass: the tokens stay, and a token that still works is used.
            Err(_) if now.saturating_add(USABLE_LEFT_SECS) < tokens.expires_at => {
                Ok(Secret::new(tokens.access_token.clone()))
            }
            Err(other) => Err(other),
        }
    }

    async fn save_sign_in(
        &self,
        client_id: String,
        reply: TokenReply,
        identity: Identity,
    ) -> Result<(), ChatGptError> {
        let _locks = self.locked().await?;
        let mut record = self.store.load()?;
        if record
            .tokens
            .as_ref()
            .is_some_and(|current| current.subject != identity.subject)
        {
            return Err(ChatGptError::AccountMismatch);
        }
        // The registration is kept even when plan usage was refused, so the next try reuses it.
        record.client_id = Some(client_id);
        if !reply.plan_granted() {
            self.store.save(&record)?;
            return Err(ChatGptError::ScopeMissing);
        }
        let Some(refresh_token) = reply.refresh_token.clone() else {
            self.store.save(&record)?;
            return Err(ChatGptError::Protocol(
                "OpenAI sent no refresh token".into(),
            ));
        };
        record.tokens = Some(new_token_set(reply, refresh_token, identity, now_secs()));
        self.store.save(&record)
    }
}

impl ChatGptAuth {
    /// The sign-in stored at `store_path`, talking to `endpoints`. Makes no request and reads
    /// nothing yet.
    pub fn new(
        endpoints: Endpoints,
        store_path: impl Into<PathBuf>,
        http: &HttpOptions,
    ) -> Result<Self, ChatGptError> {
        // A loopback address (tests) is never sent through a proxy.
        let client = build_client(http, is_loopback(&endpoints.token_url))
            .map_err(|error| ChatGptError::Protocol(error.to_string()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                endpoints,
                store: AuthStore::new(store_path),
                http: client,
                serial: tokio::sync::Mutex::new(()),
            }),
        })
    }

    /// The addresses in use.
    pub fn endpoints(&self) -> &Endpoints {
        &self.inner.endpoints
    }

    /// The file behind this sign-in.
    pub fn store(&self) -> &AuthStore {
        &self.inner.store
    }

    /// The signed-in account's email, when tokens that allow plan usage are stored. `Ok(None)`
    /// means signed in with no email known. Reads the file; makes no request.
    pub fn account(&self) -> Result<Option<String>, ChatGptError> {
        let record = self.inner.store.load()?;
        Ok(record.usable_tokens()?.email.clone())
    }

    /// Start a sign-in that will come back to `redirect_uri`. The host id is created and saved
    /// first if there is none. Returns the attempt and the address to open in the browser.
    pub async fn begin_sign_in(
        &self,
        redirect_uri: &str,
    ) -> Result<(Attempt, String), ChatGptError> {
        let record = {
            let _locks = self.inner.locked().await?;
            let mut record = self.inner.store.load()?;
            if record.host_id.is_none() {
                record.host_id = Some(oauth::new_host_id()?);
                self.inner.store.save(&record)?;
            }
            record
        };
        let host_id = record.host_id.as_deref().ok_or(ChatGptError::Random)?;
        let attempt = Attempt::new(host_id, record.client_id.as_deref(), redirect_uri)?;
        let url = attempt.authorize_url(&self.inner.endpoints)?;
        Ok((attempt, url))
    }

    /// Finish a sign-in from what the redirect carried. On success the tokens are saved and the
    /// account is returned. On [`ChatGptError::StateMismatch`] nothing was sent anywhere.
    pub async fn complete_sign_in(
        &self,
        attempt: &Attempt,
        params: &CallbackParams,
    ) -> Result<Identity, ChatGptError> {
        let grant = attempt.check_callback(params)?;
        let inner = &self.inner;
        let reply = oauth::exchange_code(&inner.http, &inner.endpoints, attempt, &grant).await?;
        let id_token = reply
            .id_token
            .clone()
            .ok_or_else(|| ChatGptError::Protocol("OpenAI sent no ID token".into()))?;
        let identity = oauth::verify_id_token(
            &inner.http,
            &inner.endpoints,
            &id_token,
            &grant.client_id,
            &attempt.nonce,
        )
        .await?;
        inner
            .save_sign_in(grant.client_id.clone(), reply, identity.clone())
            .await?;
        Ok(identity)
    }

    /// A bearer token that works now. Refreshes first when the stored one is about to expire.
    ///
    /// [`ChatGptError::SignInEnded`] means OpenAI refused the refresh token for good; the stored
    /// tokens are gone and the person must sign in again.
    pub async fn access_token(&self) -> Result<Secret, ChatGptError> {
        let record = self.inner.store.load()?;
        let tokens = record.usable_tokens()?;
        if !needs_refresh(tokens, now_secs()) {
            return Ok(Secret::new(tokens.access_token.clone()));
        }
        // On its own task: a caller that is dropped must not stop a refresh half-way.
        let inner = self.inner.clone();
        tokio::spawn(async move { inner.refresh_serialized().await })
            .await
            .map_err(|_| ChatGptError::Protocol("the refresh task stopped".into()))?
    }

    /// The models the plan offers, in OpenAI's order.
    pub async fn models(&self) -> Result<Vec<PlanModel>, ChatGptError> {
        let token = self.access_token().await?;
        oauth::list_models(&self.inner.http, &self.inner.endpoints, token.expose()).await
    }

    /// Remove the tokens, keeping the host id and the issued client id. OpenAI is asked to
    /// revoke the refresh token first; the tokens are removed whether or not it confirms.
    pub async fn disconnect(&self) -> Result<Revocation, ChatGptError> {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let _locks = inner.locked().await?;
            let record = inner.store.load()?;
            let Some(tokens) = record.tokens.as_ref() else {
                return Ok(Revocation::NothingStored);
            };
            let revoked = match record.client_id.as_deref() {
                Some(client_id) => tokio::time::timeout(
                    REVOKE_TIMEOUT,
                    oauth::revoke(
                        &inner.http,
                        &inner.endpoints,
                        client_id,
                        &tokens.refresh_token,
                    ),
                )
                .await
                .unwrap_or_else(|_| {
                    Err(ChatGptError::Network {
                        action: "revoke the ChatGPT sign-in".into(),
                        message: "no answer in time".into(),
                    })
                }),
                None => Err(ChatGptError::NotSignedIn),
            };
            inner.store.clear_tokens()?;
            Ok(match revoked {
                Ok(()) => Revocation::Confirmed,
                Err(error) => Revocation::Unconfirmed(error),
            })
        })
        .await
        .map_err(|_| ChatGptError::Protocol("the disconnect task stopped".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(expires_at: u64, earliest: Option<u64>) -> TokenSet {
        TokenSet {
            access_token: "a".into(),
            refresh_token: "r".into(),
            scope: super::super::PLAN_SCOPE.into(),
            subject: "s".into(),
            email: None,
            expires_at,
            earliest_refresh_at: earliest,
            saved_at: 0,
        }
    }

    #[test]
    fn refresh_waits_for_the_last_five_minutes() {
        assert!(!needs_refresh(&tokens(10_000, None), 9_000));
        assert!(needs_refresh(&tokens(10_000, None), 9_700));
        assert!(needs_refresh(&tokens(10_000, None), 10_500));
    }

    #[test]
    fn refresh_respects_the_earliest_time_while_the_token_still_works() {
        // Inside the last five minutes, but OpenAI asked to wait until 9_900.
        assert!(!needs_refresh(&tokens(10_000, Some(9_900)), 9_800));
        assert!(needs_refresh(&tokens(10_000, Some(9_900)), 9_900));
        // A token that no longer works is refreshed whatever the earliest time says.
        assert!(needs_refresh(&tokens(10_000, Some(20_000)), 9_990));
        assert!(needs_refresh(&tokens(10_000, Some(20_000)), 11_000));
    }
}
