//! "Continue with ChatGPT": use a ChatGPT plan instead of an API key.
//!
//! This follows OpenAI's documented flow for open-source apps
//! (`developers.openai.com/siwc/token-sharing-open-source`): sign in through the system browser
//! with PKCE and a loopback redirect, keep the tokens in an owner-only file, refresh them, and
//! send requests to the Responses API with the access token as the bearer.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`store`] | The file on disk: host id, issued client id, tokens. `0600`, written atomically |
//! | [`oauth`] | The authorize URL, the code exchange, refresh, ID-token checks, revocation |
//! | [`auth`] | [`ChatGptAuth`]: hands out a valid access token, refreshing one at a time |
//! | [`callback`] | The local listener the browser comes back to, and the sign-in from a terminal |
//! | [`provider`] | [`ChatGptProvider`]: the `chatgpt` connection |
//! | [`codex`] | The persistent mode, through the person's own Codex program |
//!
//! The connection is separate from `openai` (API key). Nothing here ever uses an API key, and
//! no other connection ever receives the plan's token.
//!
//! Every address comes from [`Endpoints`]. [`Endpoints::openai`] is the real service; tests pass
//! [`Endpoints::at`] with a local server. No environment variable changes an address.
//!
//! # Limits
//!
//! - OpenAI describes this as a preview and can change or end it. Against the real service only
//!   signing in, a few short chats and one small task in the persistent mode were tried
//!   (2027-01-01); every test uses a local fake.
//! - Whether a given account, plan or this app is eligible is only known once a real sign-in is
//!   tried.
//! - There is no device-code flow. The browser must run on the same machine.
//! - `earliest_refresh_at` is read as Unix seconds (or milliseconds when the number is that
//!   large). OpenAI's pages name the field without saying its type.
//! - The ID token is not kept, so `id_token_hint` is never sent and the account chooser is shown
//!   on each sign-in.

pub mod auth;
pub mod callback;
pub mod codex;
pub mod oauth;
pub mod provider;
pub mod store;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

pub use auth::{ChatGptAuth, Revocation};
pub use oauth::{Attempt, CallbackParams, Identity, PlanModel};
pub use provider::ChatGptProvider;
pub use store::{AuthRecord, AuthStore, TokenSet};

use recode_core::{Coded, LlmError};

/// The connection and provider id.
pub const CONNECTION: &str = "chatgpt";
/// The issuer of every token, and the host that serves sign-in.
pub const ISSUER: &str = "https://auth.openai.com";
/// Where the browser is sent to sign in.
pub const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
/// Where a code or a refresh token is exchanged.
pub const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
/// The keys that sign ID tokens.
pub const JWKS_URL: &str = "https://auth.openai.com/.well-known/jwks.json";
/// The discovery document. Only its `revocation_endpoint` is read.
pub const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
/// The API that takes the access token.
pub const API_BASE_URL: &str = "https://api.openai.com/v1";
/// The `resource` every token is asked for. It names the API; it is not where requests go.
pub const RESOURCE: &str = "https://api.openai.com/v1";
/// The client id used only for the first sign-in, before OpenAI issues one.
pub const FIRST_CLIENT_ID: &str = "dynamic_agent_client";
/// The name shown on OpenAI's consent screen at first registration.
pub const AGENT_NAME: &str = "Recodeing";
/// Everything that is asked for.
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The scope without which the plan may not be used.
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The loopback port of the first sign-in. Later ones may use another.
pub const CALLBACK_PORT: u16 = 1455;
/// The path of the loopback redirect.
pub const CALLBACK_PATH: &str = "/auth/callback";

/// The addresses the flow talks to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    /// The `iss` every ID token must carry.
    pub issuer: String,
    /// Opened in the browser.
    pub authorize_url: String,
    /// Code exchange and refresh.
    pub token_url: String,
    /// The signing keys.
    pub jwks_url: String,
    /// The discovery document.
    pub discovery_url: String,
    /// The Responses API base, ending in `/v1`. The access token is sent here and nowhere else.
    pub api_base_url: String,
}

impl Endpoints {
    /// OpenAI's own hosts.
    pub fn openai() -> Self {
        Self {
            issuer: ISSUER.to_string(),
            authorize_url: AUTHORIZE_URL.to_string(),
            token_url: TOKEN_URL.to_string(),
            jwks_url: JWKS_URL.to_string(),
            discovery_url: DISCOVERY_URL.to_string(),
            api_base_url: API_BASE_URL.to_string(),
        }
    }

    /// The same paths on other hosts. `auth_base` and `api_base` have no trailing slash; the API
    /// base gets `/v1` added. This is the seam tests use.
    pub fn at(auth_base: &str, api_base: &str) -> Self {
        let auth = auth_base.trim_end_matches('/');
        Self {
            issuer: auth.to_string(),
            authorize_url: format!("{auth}/api/accounts/authorize"),
            token_url: format!("{auth}/api/accounts/oauth/token"),
            jwks_url: format!("{auth}/.well-known/jwks.json"),
            discovery_url: format!("{auth}/.well-known/openid-configuration"),
            api_base_url: format!("{}/v1", api_base.trim_end_matches('/')),
        }
    }

    /// The same endpoints with the API base replaced. For a gateway named in the user's own
    /// settings file; a project's settings never reach this.
    ///
    /// The plan's bearer token is sent to this address, so it must be `https`, or `http` to this
    /// computer. Anything else is refused and the built-in address stays in use.
    pub fn with_api_base_url(mut self, base_url: &str) -> Result<Self, ChatGptError> {
        let trimmed = base_url.trim().trim_end_matches('/');
        let parsed = url::Url::parse(trimmed).map_err(|_| {
            ChatGptError::Settings(
                "the ChatGPT plan address in your settings is not a URL".to_string(),
            )
        })?;
        let is_this_computer = matches!(
            parsed.host(),
            Some(url::Host::Ipv4(ip)) if ip.is_loopback()
        ) || matches!(parsed.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
            || parsed.host_str() == Some("localhost");
        let allowed = parsed.scheme() == "https" || (parsed.scheme() == "http" && is_this_computer);
        if !allowed {
            return Err(ChatGptError::Settings(
                "the ChatGPT plan address in your settings must use https, or http to this computer"
                    .to_string(),
            ));
        }
        self.api_base_url = trimmed.to_string();
        Ok(self)
    }

    /// `<api base>/<path>`, adding `/v1` when the base does not end with it.
    pub(crate) fn api_url(&self, path: &str) -> String {
        let base = self.api_base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/{path}")
        } else {
            format!("{base}/v1/{path}")
        }
    }
}

/// What can go wrong signing in, refreshing or reading the stored sign-in. No message ever
/// contains a token, a code or a verifier.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChatGptError {
    /// Nothing usable is stored.
    #[error("not signed in to ChatGPT")]
    NotSignedIn,
    /// OpenAI said the refresh token can no longer be used. The stored tokens were removed.
    #[error("the ChatGPT sign-in has ended ({code}); sign in again")]
    SignInEnded { code: String },
    /// The person, or OpenAI, declined the sign-in. `code` is the OAuth error.
    #[error("the sign-in was not completed ({code})")]
    Declined { code: String },
    /// The callback did not belong to the sign-in that was started.
    #[error("the sign-in reply did not match the sign-in that was started")]
    StateMismatch,
    /// ChatGPT signed the person in but did not grant plan usage.
    #[error(
        "ChatGPT did not allow plan usage for this app (scope `chatgpt.tokens.use.direct` was not granted)"
    )]
    ScopeMissing,
    /// A second sign-in was a different account from the one already connected.
    #[error("a different ChatGPT account signed in; disconnect the current one first")]
    AccountMismatch,
    /// The ID token failed a check.
    #[error("the ID token was rejected: {0}")]
    IdToken(String),
    /// OpenAI rejected the registered client.
    #[error("OpenAI rejected this app's registration ({code})")]
    Client { code: String },
    /// A reply that could not be understood.
    #[error("OpenAI's reply could not be used: {0}")]
    Protocol(String),
    /// The request did not reach OpenAI, or no answer came back.
    #[error("could not reach OpenAI to {action}: {message}")]
    Network { action: String, message: String },
    /// OpenAI answered with an error status that is not one of the cases above.
    #[error("OpenAI answered HTTP {status} when asked to {action}{}", code.as_ref().map(|code| format!(" ({code})")).unwrap_or_default())]
    Http {
        action: String,
        status: u16,
        code: Option<String>,
    },
    /// The sign-in file could not be read or written.
    #[error("could not {action} the ChatGPT sign-in file: {message}")]
    Store { action: String, message: String },
    /// The operating system gave no random bytes.
    #[error("the operating system gave no random bytes")]
    Random,
    /// A setting for the ChatGPT plan cannot be used.
    #[error("{0}")]
    Settings(String),
}

impl Coded for ChatGptError {
    fn code(&self) -> &'static str {
        match self {
            ChatGptError::Settings(_) => "chatgpt_settings",
            ChatGptError::NotSignedIn => "chatgpt_not_signed_in",
            ChatGptError::SignInEnded { .. } => "chatgpt_sign_in_ended",
            ChatGptError::Declined { .. } => "chatgpt_declined",
            ChatGptError::StateMismatch => "chatgpt_state_mismatch",
            ChatGptError::ScopeMissing => "chatgpt_scope_missing",
            ChatGptError::AccountMismatch => "chatgpt_account_mismatch",
            ChatGptError::IdToken(_) => "chatgpt_id_token_rejected",
            ChatGptError::Client { .. } => "chatgpt_client_rejected",
            ChatGptError::Protocol(_) => "chatgpt_protocol_error",
            ChatGptError::Network { .. } => "chatgpt_network_error",
            ChatGptError::Http { .. } => "chatgpt_http_error",
            ChatGptError::Store { .. } => "chatgpt_store_error",
            ChatGptError::Random => "chatgpt_random_unavailable",
        }
    }

    /// Only failures where nothing was changed and a later try may work.
    fn retryable(&self) -> bool {
        match self {
            ChatGptError::Network { .. } => true,
            ChatGptError::Http { status, .. } => *status >= 500,
            ChatGptError::NotSignedIn
            | ChatGptError::SignInEnded { .. }
            | ChatGptError::Declined { .. }
            | ChatGptError::StateMismatch
            | ChatGptError::ScopeMissing
            | ChatGptError::AccountMismatch
            | ChatGptError::IdToken(_)
            | ChatGptError::Client { .. }
            | ChatGptError::Protocol(_)
            | ChatGptError::Store { .. }
            | ChatGptError::Settings(_)
            | ChatGptError::Random => false,
        }
    }
}

impl ChatGptError {
    /// The same failure as a model-request error for the `chatgpt` connection.
    pub fn into_llm_error(self) -> LlmError {
        let connection = CONNECTION.to_string();
        // The sign-in is renewed before the request goes out.
        let passes = match &self {
            ChatGptError::Network { .. } => true,
            ChatGptError::Http { status, .. } => *status >= 500,
            _ => false,
        };
        if passes {
            return LlmError::NotConnected {
                connection,
                message: self.to_string(),
            };
        }
        match self {
            ChatGptError::NotSignedIn
            | ChatGptError::SignInEnded { .. }
            | ChatGptError::ScopeMissing => LlmError::NoCredentials {
                connection,
                hint: format!(
                    "{self}; run `recode setup` and choose ChatGPT plan (Continue with ChatGPT)"
                ),
            },
            other => LlmError::Routing(format!("the ChatGPT sign-in cannot be used: {other}")),
        }
    }
}

/// Seconds since the Unix epoch.
pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_endpoints_are_the_documented_ones() {
        let real = Endpoints::openai();
        assert_eq!(
            real.authorize_url,
            "https://auth.openai.com/api/accounts/authorize"
        );
        assert_eq!(
            real.token_url,
            "https://auth.openai.com/api/accounts/oauth/token"
        );
        assert_eq!(
            real.api_url("responses"),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(real.api_url("models"), "https://api.openai.com/v1/models");
    }

    #[test]
    fn test_endpoints_keep_the_same_paths() {
        let fake = Endpoints::at("http://127.0.0.1:9/", "http://127.0.0.1:8");
        assert_eq!(fake.issuer, "http://127.0.0.1:9");
        assert_eq!(
            fake.token_url,
            "http://127.0.0.1:9/api/accounts/oauth/token"
        );
        assert_eq!(fake.api_url("responses"), "http://127.0.0.1:8/v1/responses");
        let gateway = fake
            .clone()
            .with_api_base_url("https://gw.example/")
            .unwrap();
        assert_eq!(gateway.api_url("models"), "https://gw.example/v1/models");
    }

    #[test]
    fn the_plan_token_is_never_sent_in_the_clear_to_another_computer() {
        let openai = Endpoints::openai();
        for refused in [
            "http://gw.example/v1",
            "ftp://gw.example",
            "not a url",
            "gw.example",
        ] {
            assert!(
                openai.clone().with_api_base_url(refused).is_err(),
                "{refused}"
            );
        }
        for allowed in [
            "https://gw.example/v1",
            "http://127.0.0.1:8080/v1",
            "http://localhost:8080",
            "http://[::1]:8080",
        ] {
            assert!(
                openai.clone().with_api_base_url(allowed).is_ok(),
                "{allowed}"
            );
        }
    }

    #[test]
    fn sign_in_errors_become_no_credentials_for_the_chatgpt_connection() {
        let error = ChatGptError::SignInEnded {
            code: "invalid_grant".into(),
        }
        .into_llm_error();
        let LlmError::NoCredentials { connection, hint } = error else {
            panic!("wrong error");
        };
        assert_eq!(connection, "chatgpt");
        assert!(hint.contains("Continue with ChatGPT"), "{hint}");
        assert!(!hint.contains("ashboard"), "not every build has it: {hint}");
        assert_eq!(ChatGptError::ScopeMissing.code(), "chatgpt_scope_missing");
        assert!(!ChatGptError::ScopeMissing.retryable());
    }

    /// The sign-in is renewed before a request goes out, so without it nothing was sent to a model.
    #[test]
    fn a_sign_in_that_cannot_be_renewed_now_means_that_nothing_was_sent() {
        let action = || "renew the ChatGPT sign-in".to_string();
        let gone = ChatGptError::Network {
            action: action(),
            message: "no route to host".into(),
        };
        let answered = |status| ChatGptError::Http {
            action: action(),
            status,
            code: None,
        };
        for passes in [gone, answered(503)] {
            let error = passes.into_llm_error();
            assert_eq!(error.code(), "network_error", "{error}");
            assert_eq!(error.failure_cost_micro_usd(), Some(0), "{error}");
            assert!(error.to_string().contains("nothing was sent"), "{error}");
        }
        assert_eq!(answered(400).into_llm_error().code(), "routing_error");
    }
}
