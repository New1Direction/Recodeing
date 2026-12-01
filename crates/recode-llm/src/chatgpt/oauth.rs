//! The requests of the sign-in flow, one function each. Nothing here touches the disk.
//!
//! | Step | Function |
//! | --- | --- |
//! | Start an attempt (state, nonce, PKCE verifier) | [`Attempt::new`] |
//! | The address to open in the browser | [`Attempt::authorize_url`] |
//! | Check what came back on the loopback redirect | [`Attempt::check_callback`] |
//! | Exchange the code | [`exchange_code`] |
//! | Check the ID token (RS256 signature, issuer, audience, expiry, nonce) | [`verify_id_token`] |
//! | Refresh | [`refresh`] |
//! | List the plan's models | [`list_models`] |
//! | Revoke on disconnect | [`revoke`] |
//!
//! # Limits
//!
//! - The shapes of OpenAI's error bodies are not documented for the token endpoint. Both
//!   `{"error": "code"}` and `{"error": {"code": "code"}}` are read; anything else is reported
//!   by HTTP status only.
//! - Only RS256 ID tokens are accepted, the algorithm OpenAI's sign-in pages show.
//! - Keys are fetched for each sign-in and not cached.

use super::{
    AGENT_NAME, ChatGptError, Endpoints, FIRST_CLIENT_ID, PLAN_SCOPE, RESOURCE, SCOPES, now_secs,
};
use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use std::fmt;
use std::time::Duration;

/// Longest wait for one sign-in request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest reply body that is read.
const MAX_REPLY_BYTES: usize = 512 * 1024;
/// The plan's model list carries long per-model text, and the real reply is larger than the
/// sign-in replies. Only `slug`, `display_name` and `visibility` are kept from it.
const MAX_MODELS_REPLY_BYTES: usize = 8 * 1024 * 1024;
/// Seconds of clock difference allowed when checking an ID token's expiry.
const CLOCK_TOLERANCE_SECS: u64 = 5;
/// Refresh errors that mean the refresh token can never be used again.
pub const TERMINAL_REFRESH_CODES: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];

/// `bytes` random bytes as unpadded base64url.
pub(crate) fn random_token(bytes: usize) -> Result<String, ChatGptError> {
    let mut buffer = vec![0_u8; bytes];
    aws_lc_rs::rand::fill(&mut buffer).map_err(|_| ChatGptError::Random)?;
    Ok(URL_SAFE_NO_PAD.encode(buffer))
}

/// A fresh host id: `urn:uuid:<random version-4 UUID>`. It identifies the install, not the person.
pub fn new_host_id() -> Result<String, ChatGptError> {
    let mut b = [0_u8; 16];
    aws_lc_rs::rand::fill(&mut b).map_err(|_| ChatGptError::Random)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// The PKCE challenge for a verifier: unpadded base64url of its SHA-256.
pub fn code_challenge(verifier: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.as_ref())
}

fn same_bytes(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

fn valid_client_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// One sign-in in progress. Made fresh for every attempt and never written to disk.
#[derive(Clone)]
pub struct Attempt {
    /// Echoed back on the redirect; proves the redirect belongs to this attempt.
    pub state: String,
    /// Echoed back inside the ID token.
    pub nonce: String,
    verifier: String,
    /// The exact loopback address the browser is sent back to.
    pub redirect_uri: String,
    /// The client id this attempt uses: the issued one, or [`FIRST_CLIENT_ID`].
    pub client_id: String,
    /// The install's host id.
    pub host_id: String,
}

impl fmt::Debug for Attempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attempt")
            .field("redirect_uri", &self.redirect_uri)
            .field("first_registration", &self.first_registration())
            .finish_non_exhaustive()
    }
}

/// What the loopback redirect carried.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CallbackParams {
    pub state: Option<String>,
    pub code: Option<String>,
    pub error: Option<String>,
    pub client_id: Option<String>,
}

impl fmt::Debug for CallbackParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallbackParams")
            .field("has_state", &self.state.is_some())
            .field("has_code", &self.code.is_some())
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// A callback that passed [`Attempt::check_callback`].
#[derive(Clone)]
pub struct Grant {
    code: String,
    /// The client id to exchange the code with and to keep.
    pub client_id: String,
}

impl Attempt {
    /// Start an attempt. `issued_client_id` is the one saved from an earlier sign-in, if any.
    pub fn new(
        host_id: &str,
        issued_client_id: Option<&str>,
        redirect_uri: &str,
    ) -> Result<Self, ChatGptError> {
        Ok(Self {
            state: random_token(32)?,
            nonce: random_token(32)?,
            verifier: random_token(64)?,
            redirect_uri: redirect_uri.to_string(),
            client_id: issued_client_id.unwrap_or(FIRST_CLIENT_ID).to_string(),
            host_id: host_id.to_string(),
        })
    }

    /// Whether OpenAI has yet to issue a client id.
    pub fn first_registration(&self) -> bool {
        self.client_id == FIRST_CLIENT_ID
    }

    /// The address to open in the system browser. It holds the state, the nonce and the PKCE
    /// challenge; none of them is a credential, and the verifier is not in it.
    pub fn authorize_url(&self, endpoints: &Endpoints) -> Result<String, ChatGptError> {
        let challenge = code_challenge(&self.verifier);
        let mut pairs: Vec<(&str, &str)> = vec![("client_id", self.client_id.as_str())];
        if self.first_registration() {
            pairs.push(("agent_name_hint", AGENT_NAME));
        }
        pairs.extend([
            ("ext_agent_host_id", self.host_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", self.state.as_str()),
            ("nonce", self.nonce.as_str()),
            ("code_challenge_method", "S256"),
            ("code_challenge", challenge.as_str()),
        ]);
        url::Url::parse_with_params(&endpoints.authorize_url, pairs)
            .map(String::from)
            .map_err(|_| ChatGptError::Protocol("the authorize address is not a URL".into()))
    }

    /// Decide what a redirect means. The state is checked first, so a request that does not
    /// belong to this attempt can neither finish it nor fail it.
    pub fn check_callback(&self, params: &CallbackParams) -> Result<Grant, ChatGptError> {
        match params.state.as_deref() {
            Some(state) if same_bytes(state, &self.state) => {}
            _ => return Err(ChatGptError::StateMismatch),
        }
        if let Some(error) = params.error.as_deref() {
            return Err(ChatGptError::Declined {
                code: plain_code(error).unwrap_or_else(|| "unknown_error".to_string()),
            });
        }
        let code = params
            .code
            .as_deref()
            .filter(|code| !code.is_empty())
            .ok_or_else(|| ChatGptError::Protocol("the redirect carried no code".into()))?;
        let returned = params.client_id.as_deref().filter(|id| !id.is_empty());
        let client_id = if self.first_registration() {
            match returned {
                Some(id) if valid_client_id(id) && id != FIRST_CLIENT_ID => id.to_string(),
                _ => {
                    return Err(ChatGptError::Protocol(
                        "OpenAI did not return a client id, so the registration is incomplete"
                            .into(),
                    ));
                }
            }
        } else {
            match returned {
                Some(id) if id != self.client_id => {
                    return Err(ChatGptError::Protocol(
                        "the redirect named a different client id from the saved one".into(),
                    ));
                }
                _ => self.client_id.clone(),
            }
        };
        Ok(Grant {
            code: code.to_string(),
            client_id,
        })
    }
}

/// What the token endpoint returned. Never printed.
#[derive(Clone)]
pub struct TokenReply {
    pub access_token: String,
    /// Absent only when OpenAI sent none; a refresh then keeps the old one.
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    /// Seconds the access token lasts.
    pub expires_in: u64,
    /// The granted scopes, when the reply listed them.
    pub scope: Option<String>,
    /// Unix seconds before which no refresh should be tried, when the reply said.
    pub earliest_refresh_at: Option<u64>,
}

impl TokenReply {
    /// Whether the reply says plan usage was granted. A reply that lists no scopes says nothing.
    pub fn plan_granted(&self) -> bool {
        self.scope
            .as_deref()
            .is_some_and(|scope| scope.split_whitespace().any(|s| s == PLAN_SCOPE))
    }
}

/// The account behind a checked ID token.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    /// The `sub` claim.
    pub subject: String,
    /// The `email` claim. For display only; it authorizes nothing.
    pub email: Option<String>,
}

/// One model the plan offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanModel {
    /// The id to send as `model`.
    pub slug: String,
    /// The name to show.
    pub display_name: String,
}

/// Keep an OAuth or API error code only if it is a short plain identifier.
pub(crate) fn plain_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()
        && trimmed.len() <= 80
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')))
    .then(|| trimmed.to_string())
}

/// The error code in a body shaped `{"error": "code"}` or `{"error": {"code": "code"}}`.
pub(crate) fn error_code(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error")?;
    error
        .as_str()
        .or_else(|| error.get("code").and_then(Value::as_str))
        .and_then(plain_code)
}

fn network(action: &str, error: reqwest::Error) -> ChatGptError {
    // The URL is dropped from the text; a body or header is never part of it.
    ChatGptError::Network {
        action: action.to_string(),
        message: error.without_url().to_string(),
    }
}

async fn read_reply(
    action: &str,
    request: reqwest::RequestBuilder,
) -> Result<(u16, Vec<u8>), ChatGptError> {
    read_reply_up_to(action, request, MAX_REPLY_BYTES).await
}

/// Reads a reply a piece at a time and stops as soon as it passes `max_bytes`, so an
/// oversized reply is never held in memory whole.
async fn read_reply_up_to(
    action: &str,
    request: reqwest::RequestBuilder,
    max_bytes: usize,
) -> Result<(u16, Vec<u8>), ChatGptError> {
    let mut response = request
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|error| network(action, error))?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    while let Some(piece) = response
        .chunk()
        .await
        .map_err(|error| network(action, error))?
    {
        if body.len() + piece.len() > max_bytes {
            return Err(ChatGptError::Protocol(format!(
                "the reply to {action} was too large"
            )));
        }
        body.extend_from_slice(&piece);
    }
    Ok((status, body))
}

async fn post_form(
    http: &reqwest::Client,
    url: &str,
    action: &str,
    pairs: &[(&str, &str)],
) -> Result<(u16, Vec<u8>), ChatGptError> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let request = http
        .post(url)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(ACCEPT, "application/json")
        .body(body);
    read_reply(action, request).await
}

/// `earliest_refresh_at` as Unix seconds. A number that large is taken as milliseconds.
fn unix_seconds(value: &Value) -> Option<u64> {
    let number = value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))?;
    Some(if number >= 1_000_000_000_000 {
        number / 1000
    } else {
        number
    })
}

fn token_reply(action: &str, body: &[u8]) -> Result<TokenReply, ChatGptError> {
    // A parse error is not passed on: it can quote part of the body, which holds tokens.
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| ChatGptError::Protocol(format!("the reply to {action} was not JSON")))?;
    let text = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let access_token = text("access_token")
        .ok_or_else(|| ChatGptError::Protocol(format!("the reply to {action} had no token")))?;
    let expires_in = value
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| {
            ChatGptError::Protocol(format!(
                "the reply to {action} did not say how long the token lasts"
            ))
        })?;
    Ok(TokenReply {
        access_token,
        refresh_token: text("refresh_token"),
        id_token: text("id_token"),
        expires_in,
        scope: text("scope"),
        earliest_refresh_at: value.get("earliest_refresh_at").and_then(unix_seconds),
    })
}

/// Exchange the code from the redirect for tokens. Sent once; a failure is never retried, since
/// a code can be used only once.
pub async fn exchange_code(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    attempt: &Attempt,
    grant: &Grant,
) -> Result<TokenReply, ChatGptError> {
    let action = "exchange the sign-in code";
    let (status, body) = post_form(
        http,
        &endpoints.token_url,
        action,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", grant.client_id.as_str()),
            ("code", grant.code.as_str()),
            ("code_verifier", attempt.verifier.as_str()),
            ("redirect_uri", attempt.redirect_uri.as_str()),
            ("resource", RESOURCE),
        ],
    )
    .await?;
    if status == 200 {
        return token_reply(action, &body);
    }
    Err(match error_code(&body) {
        Some(code) if code == "invalid_client" => ChatGptError::Client { code },
        code => ChatGptError::Http {
            action: action.to_string(),
            status,
            code,
        },
    })
}

/// Exchange a refresh token for a new set. `scope` is left out, so the grant stays as it is.
///
/// [`ChatGptError::SignInEnded`] means the refresh token is dead and the caller must remove the
/// stored tokens. Every other error leaves them alone.
pub async fn refresh(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    client_id: &str,
    refresh_token: &str,
) -> Result<TokenReply, ChatGptError> {
    let action = "refresh the ChatGPT sign-in";
    let (status, body) = post_form(
        http,
        &endpoints.token_url,
        action,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("resource", RESOURCE),
        ],
    )
    .await?;
    if status == 200 {
        return token_reply(action, &body);
    }
    Err(match error_code(&body) {
        Some(code) if TERMINAL_REFRESH_CODES.contains(&code.as_str()) => {
            ChatGptError::SignInEnded { code }
        }
        Some(code) if code == "invalid_client" => ChatGptError::Client { code },
        code => ChatGptError::Http {
            action: action.to_string(),
            status,
            code,
        },
    })
}

fn id_token_error(reason: &str) -> ChatGptError {
    ChatGptError::IdToken(reason.to_string())
}

fn decode_part(part: &str) -> Result<Vec<u8>, ChatGptError> {
    URL_SAFE_NO_PAD
        .decode(part.trim_end_matches('='))
        .map_err(|_| id_token_error("it is not valid base64url"))
}

/// Check an ID token and return the account it names.
///
/// Checked: the header says RS256; the signature verifies against a key from the JWKS address
/// (matched by `kid`); `iss` is the issuer; `aud` is `client_id`; `exp` is in the future, with
/// five seconds of tolerance; `nonce` equals the attempt's; `sub` is not empty.
pub async fn verify_id_token(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    id_token: &str,
    client_id: &str,
    nonce: &str,
) -> Result<Identity, ChatGptError> {
    let mut parts = id_token.split('.');
    let (Some(head), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(id_token_error("it does not have three parts"));
    };
    let header: Value = serde_json::from_slice(&decode_part(head)?)
        .map_err(|_| id_token_error("its header is not JSON"))?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(id_token_error("it is not signed with RS256"));
    }
    let kid = header.get("kid").and_then(Value::as_str);
    let signature = decode_part(signature)?;

    let action = "fetch OpenAI's signing keys";
    let (status, body) = read_reply(
        action,
        http.get(&endpoints.jwks_url)
            .header(ACCEPT, "application/json"),
    )
    .await?;
    if status != 200 {
        return Err(ChatGptError::Http {
            action: action.to_string(),
            status,
            code: None,
        });
    }
    let jwks: Value = serde_json::from_slice(&body)
        .map_err(|_| ChatGptError::Protocol("the signing keys were not JSON".into()))?;
    let keys: Vec<&Value> = jwks
        .get("keys")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter(|key| key.get("kty").and_then(Value::as_str) == Some("RSA"))
                .collect()
        })
        .unwrap_or_default();
    let key = match kid {
        Some(kid) => keys
            .iter()
            .find(|key| key.get("kid").and_then(Value::as_str) == Some(kid)),
        // A token that names no key is checked only when there is exactly one to check against.
        None if keys.len() == 1 => keys.first(),
        None => None,
    }
    .ok_or_else(|| id_token_error("no published key matches it"))?;
    let component = |name: &str| {
        key.get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| id_token_error("the matching key is incomplete"))
            .and_then(decode_part)
    };
    let public = RsaPublicKeyComponents {
        n: component("n")?,
        e: component("e")?,
    };
    let signed = &id_token.as_bytes()[..head.len() + 1 + payload.len()];
    public
        .verify(&RSA_PKCS1_2048_8192_SHA256, signed, &signature)
        .map_err(|_| id_token_error("its signature does not verify"))?;

    let claims: Value = serde_json::from_slice(&decode_part(payload)?)
        .map_err(|_| id_token_error("its claims are not JSON"))?;
    let claim = |name: &str| claims.get(name).and_then(Value::as_str);
    if claim("iss") != Some(endpoints.issuer.as_str()) {
        return Err(id_token_error("it was issued by someone else"));
    }
    let audience_matches = match claims.get("aud") {
        Some(Value::String(audience)) => audience == client_id,
        Some(Value::Array(list)) => list.iter().any(|item| item.as_str() == Some(client_id)),
        _ => false,
    };
    if !audience_matches {
        return Err(id_token_error("it was issued for another app"));
    }
    let expires = claims
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or_else(|| id_token_error("it has no expiry"))?;
    if expires.saturating_add(CLOCK_TOLERANCE_SECS) < now_secs() {
        return Err(id_token_error("it has expired"));
    }
    if !claim("nonce").is_some_and(|value| same_bytes(value, nonce)) {
        return Err(id_token_error("it belongs to a different sign-in"));
    }
    let subject = claim("sub")
        .filter(|subject| !subject.is_empty())
        .ok_or_else(|| id_token_error("it names no account"))?;
    let email = claim("email")
        .map(str::trim)
        .filter(|email| {
            !email.is_empty() && email.len() <= 254 && !email.chars().any(char::is_control)
        })
        .map(str::to_string);
    Ok(Identity {
        subject: subject.to_string(),
        email,
    })
}

/// The models the signed-in plan offers: entries of `.models[]` whose `visibility` is `list`, in
/// the server's order.
pub async fn list_models(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    access_token: &str,
) -> Result<Vec<PlanModel>, ChatGptError> {
    let action = "list the plan's models";
    let mut bearer = reqwest::header::HeaderValue::from_str(&format!("Bearer {access_token}"))
        .map_err(|_| ChatGptError::Protocol("the stored token cannot be sent".into()))?;
    bearer.set_sensitive(true);
    let (status, body) = read_reply_up_to(
        action,
        http.get(endpoints.api_url("models"))
            .header(AUTHORIZATION, bearer)
            .header(ACCEPT, "application/json"),
        MAX_MODELS_REPLY_BYTES,
    )
    .await?;
    if status != 200 {
        return Err(ChatGptError::Http {
            action: action.to_string(),
            status,
            code: error_code(&body),
        });
    }
    let value: Value = serde_json::from_slice(&body)
        .map_err(|_| ChatGptError::Protocol("the model list was not JSON".into()))?;
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| ChatGptError::Protocol("the model list had no `models` array".into()))?;
    let clean = |text: &str, limit: usize| {
        let text = text.trim();
        (!text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control))
            .then(|| text.to_string())
    };
    Ok(models
        .iter()
        .filter(|model| model.get("visibility").and_then(Value::as_str) == Some("list"))
        .filter_map(|model| {
            let slug = model
                .get("slug")
                .and_then(Value::as_str)
                .and_then(|s| clean(s, 256))?;
            let display_name = model
                .get("display_name")
                .and_then(Value::as_str)
                .and_then(|name| clean(name, 128))
                .unwrap_or_else(|| slug.clone());
            Some(PlanModel { slug, display_name })
        })
        .collect())
}

/// Ask OpenAI to revoke a refresh token. The address comes from the discovery document and is
/// used only when it is on the same host as that document, so a tampered document cannot send
/// the token elsewhere. An empty `200` is success, also for a token that was already dead.
pub async fn revoke(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    client_id: &str,
    refresh_token: &str,
) -> Result<(), ChatGptError> {
    let action = "find the revocation address";
    let (status, body) = read_reply(
        action,
        http.get(&endpoints.discovery_url)
            .header(ACCEPT, "application/json"),
    )
    .await?;
    if status != 200 {
        return Err(ChatGptError::Http {
            action: action.to_string(),
            status,
            code: None,
        });
    }
    let unusable =
        || ChatGptError::Protocol("the discovery document named no usable address".into());
    let document: Value = serde_json::from_slice(&body).map_err(|_| unusable())?;
    let address = document
        .get("revocation_endpoint")
        .and_then(Value::as_str)
        .ok_or_else(unusable)?;
    let target = url::Url::parse(address).map_err(|_| unusable())?;
    let source = url::Url::parse(&endpoints.discovery_url).map_err(|_| unusable())?;
    if target.origin() != source.origin() {
        return Err(unusable());
    }
    let action = "revoke the ChatGPT sign-in";
    let (status, _) = post_form(
        http,
        target.as_str(),
        action,
        &[
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
            ("client_id", client_id),
        ],
    )
    .await?;
    if status == 200 {
        Ok(())
    } else {
        Err(ChatGptError::Http {
            action: action.to_string(),
            status,
            code: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(client: Option<&str>) -> Attempt {
        Attempt::new(
            "urn:uuid:host",
            client,
            "http://127.0.0.1:1455/auth/callback",
        )
        .unwrap()
    }

    fn query(url: &str) -> std::collections::BTreeMap<String, String> {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn pkce_challenge_matches_the_rfc_example() {
        // RFC 7636, appendix B.
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn host_ids_are_version_four_uuids() {
        let id = new_host_id().unwrap();
        let uuid = id.strip_prefix("urn:uuid:").unwrap();
        assert_eq!(uuid.len(), 36);
        assert_eq!(uuid.as_bytes()[14], b'4');
        assert!(matches!(uuid.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(id, new_host_id().unwrap());
    }

    #[test]
    fn first_sign_in_asks_with_the_shared_client_id_and_a_name_hint() {
        let attempt = attempt(None);
        let url = attempt.authorize_url(&Endpoints::openai()).unwrap();
        assert!(url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
        let q = query(&url);
        assert_eq!(q["client_id"], "dynamic_agent_client");
        assert_eq!(q["agent_name_hint"], "Recodeing");
        assert_eq!(q["ext_agent_host_id"], "urn:uuid:host");
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
        assert_eq!(q["scope"], SCOPES);
        assert_eq!(q["resource"], "https://api.openai.com/v1");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], code_challenge(&attempt.verifier));
        assert_eq!(q["state"], attempt.state);
        assert_eq!(q["nonce"], attempt.nonce);
        assert!(!url.contains(&attempt.verifier));
        assert!(!format!("{attempt:?}").contains(&attempt.verifier));
        assert!(!format!("{attempt:?}").contains(&attempt.state));
    }

    #[test]
    fn a_later_sign_in_uses_the_issued_client_id_and_no_name_hint() {
        let attempt = attempt(Some("oaiapp_abc"));
        let q = query(&attempt.authorize_url(&Endpoints::openai()).unwrap());
        assert_eq!(q["client_id"], "oaiapp_abc");
        assert!(!q.contains_key("agent_name_hint"));
    }

    #[test]
    fn the_state_is_checked_before_anything_else() {
        let attempt = attempt(None);
        let wrong = CallbackParams {
            state: Some("not-it".into()),
            error: Some("access_denied".into()),
            ..CallbackParams::default()
        };
        assert_eq!(
            attempt.check_callback(&wrong).err(),
            Some(ChatGptError::StateMismatch)
        );
        assert_eq!(
            attempt.check_callback(&CallbackParams::default()).err(),
            Some(ChatGptError::StateMismatch)
        );
        let denied = CallbackParams {
            state: Some(attempt.state.clone()),
            error: Some("access_denied".into()),
            code: Some("ignored".into()),
            ..CallbackParams::default()
        };
        assert_eq!(
            attempt.check_callback(&denied).err(),
            Some(ChatGptError::Declined {
                code: "access_denied".into()
            })
        );
    }

    #[test]
    fn a_first_registration_needs_the_issued_client_id() {
        let attempt = attempt(None);
        let mut params = CallbackParams {
            state: Some(attempt.state.clone()),
            code: Some("the-code".into()),
            ..CallbackParams::default()
        };
        assert!(matches!(
            attempt.check_callback(&params),
            Err(ChatGptError::Protocol(_))
        ));
        params.client_id = Some("dynamic_agent_client".into());
        assert!(attempt.check_callback(&params).is_err());
        params.client_id = Some("oaiapp_new".into());
        assert_eq!(
            attempt.check_callback(&params).unwrap().client_id,
            "oaiapp_new"
        );
    }

    #[test]
    fn a_later_sign_in_keeps_its_client_id_and_rejects_another() {
        let attempt = attempt(Some("oaiapp_abc"));
        let mut params = CallbackParams {
            state: Some(attempt.state.clone()),
            code: Some("the-code".into()),
            ..CallbackParams::default()
        };
        assert_eq!(
            attempt.check_callback(&params).unwrap().client_id,
            "oaiapp_abc"
        );
        params.client_id = Some("oaiapp_other".into());
        assert!(matches!(
            attempt.check_callback(&params),
            Err(ChatGptError::Protocol(_))
        ));
    }

    #[test]
    fn error_codes_are_read_from_both_shapes_and_nothing_else() {
        assert_eq!(
            error_code(br#"{"error":"invalid_grant","error_description":"x"}"#).as_deref(),
            Some("invalid_grant")
        );
        assert_eq!(
            error_code(br#"{"error":{"code":"refresh_token_reused","message":"x"}}"#).as_deref(),
            Some("refresh_token_reused")
        );
        assert_eq!(error_code(br#"{"error":"has spaces and <html>"}"#), None);
        assert_eq!(error_code(b"not json"), None);
    }

    #[test]
    fn earliest_refresh_time_is_read_as_seconds() {
        let reply = token_reply(
            "test",
            br#"{"access_token":"a","expires_in":3600,"earliest_refresh_at":1900000000}"#,
        )
        .unwrap();
        assert_eq!(reply.earliest_refresh_at, Some(1_900_000_000));
        let millis = token_reply(
            "test",
            br#"{"access_token":"a","expires_in":3600,"earliest_refresh_at":1900000000000}"#,
        )
        .unwrap();
        assert_eq!(millis.earliest_refresh_at, Some(1_900_000_000));
        // A reply that does not say how long the token lasts is not guessed at.
        let error = token_reply("test", br#"{"access_token":"SECRET-A"}"#)
            .err()
            .unwrap();
        assert!(!error.to_string().contains("SECRET-A"));
    }
}
