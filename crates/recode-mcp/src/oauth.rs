//! OAuth login for remote MCP servers, on top of the SDK's authorization support.
//!
//! A remote server that answers `401` with a `WWW-Authenticate` challenge "needs a login". The
//! login is the standard authorization-code flow with PKCE:
//!
//! 1. Listen on `127.0.0.1` on a free port. The redirect URI is `http://127.0.0.1:<port>/callback`.
//! 2. Discover the authorization server (protected-resource metadata first), then obtain a client
//!    id: a pre-registered one when the caller has it, otherwise dynamic client registration.
//! 3. Hand the authorization URL to the caller, who shows it or opens a browser.
//! 4. Wait for the browser to come back to the loopback address, check `state`, and exchange the
//!    code for tokens.
//! 5. Store the tokens in one file per server under the data directory, mode `0600`.
//!
//! On the next connect the stored tokens sign every request and are refreshed when they expire.
//!
//! ## Token file (`recode-mcp-login@v1`)
//!
//! `{"version", "server", "url", "credentials"}`. The tokens are only ever used for the exact
//! `url` they were issued for: change a server's URL and its stored login is ignored.
//!
//! ## Limits
//!
//! - The token file is protected by file permissions only. It is not encrypted and there is no
//!   keychain integration.
//! - The loopback listener speaks just enough HTTP to read one `GET`. It accepts connections
//!   from this machine only.
//! - Client ID Metadata Documents are not used (this client has no public HTTPS identity to
//!   point at). Servers that offer neither dynamic registration nor a pre-registered client id
//!   cannot be logged in to.
//! - A server configured with an `Authorization` header never uses a stored login.

use crate::approval::write_atomic;
use crate::error::McpError;
use crate::naming::sanitize;
use async_trait::async_trait;
use recode_core::CancellationToken;
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, CredentialStore, OAuthState,
    StoredCredentials,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Version tag written to a token file.
pub const LOGIN_VERSION: &str = "recode-mcp-login@v1";

/// The directory under the data directory that holds the token files.
pub const TOKENS_DIR: &str = recode_core::names::MCP_LOGINS_DIR;

/// How a login should be carried out.
#[derive(Clone, Debug)]
pub struct LoginOptions {
    /// How long to wait for the browser to come back.
    pub timeout: Duration,
    /// The name shown on the authorization server's consent page.
    pub client_name: String,
    /// Scopes to ask for. Empty lets the server's metadata decide.
    pub scopes: Vec<String>,
    /// A client id registered with the authorization server out of band. `None` registers one
    /// dynamically.
    pub client_id: Option<String>,
}

impl Default for LoginOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(300),
            client_name: recode_core::names::PRODUCT.to_string(),
            scopes: Vec::new(),
            client_id: None,
        }
    }
}

/// Where the tokens for `server` are kept inside `dir`.
pub fn token_file(dir: &Path, server: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(server.as_bytes());
    let hash = hex::encode(hasher.finalize());
    dir.join(format!("{}-{}.json", sanitize(server), &hash[..8]))
}

#[derive(Serialize, Deserialize)]
struct TokenFile {
    version: String,
    server: String,
    url: String,
    credentials: StoredCredentials,
}

/// Keeps one server's OAuth credentials in a `0600` file.
#[derive(Clone, Debug)]
pub(crate) struct FileCredentialStore {
    path: PathBuf,
    server: String,
    url: String,
}

impl FileCredentialStore {
    pub(crate) fn new(dir: &Path, server: &str, url: &str) -> Self {
        Self {
            path: token_file(dir, server),
            server: server.to_string(),
            url: url.to_string(),
        }
    }

    fn read(&self) -> Result<Option<StoredCredentials>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("could not read `{}`: {error}", self.path.display())),
        };
        let file: TokenFile = serde_json::from_str(&text)
            .map_err(|error| format!("`{}` is not a login file: {error}", self.path.display()))?;
        if file.version != LOGIN_VERSION {
            return Err(format!(
                "`{}` has version `{}`, and this build reads `{LOGIN_VERSION}`",
                self.path.display(),
                file.version
            ));
        }
        // Tokens belong to the URL they were issued for and go nowhere else.
        if file.url != self.url {
            return Ok(None);
        }
        Ok(Some(file.credentials))
    }

    /// Whether tokens for this exact URL are on disk.
    pub(crate) fn has_tokens(&self) -> Result<bool, String> {
        Ok(self
            .read()?
            .is_some_and(|credentials| credentials.token_response.is_some()))
    }
}

#[async_trait]
impl CredentialStore for FileCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        self.read().map_err(AuthError::CredentialStoreError)
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let file = TokenFile {
            version: LOGIN_VERSION.to_string(),
            server: self.server.clone(),
            url: self.url.clone(),
            credentials,
        };
        let text = serde_json::to_string_pretty(&file)
            .map_err(|error| AuthError::CredentialStoreError(error.to_string()))?;
        if let Some(parent) = self.path.parent() {
            make_private_dir(parent).map_err(AuthError::CredentialStoreError)?;
        }
        write_atomic(&self.path, text.as_bytes(), Some(0o600))
            .map_err(|error| AuthError::CredentialStoreError(error.to_string()))
    }

    async fn clear(&self) -> Result<(), AuthError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(AuthError::CredentialStoreError(format!(
                "could not remove `{}`: {error}",
                self.path.display()
            ))),
        }
    }
}

fn make_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("could not create `{}`: {error}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("could not restrict `{}`: {error}", dir.display()))?;
    }
    Ok(())
}

fn login_error(server: &str, reason: impl std::fmt::Display) -> McpError {
    McpError::Login {
        server: server.to_string(),
        reason: reason.to_string(),
    }
}

/// An HTTP client that signs requests with the stored login for `server`, when there is one for
/// exactly this `url`. `None` means no login is stored.
pub(crate) async fn stored_login(
    dir: &Path,
    server: &str,
    url: &str,
    http: &reqwest::Client,
) -> Result<Option<AuthClient<reqwest::Client>>, McpError> {
    let store = FileCredentialStore::new(dir, server, url);
    if !store
        .has_tokens()
        .map_err(|reason| login_error(server, reason))?
    {
        return Ok(None);
    }
    let mut manager = AuthorizationManager::new(url)
        .await
        .map_err(|error| login_error(server, error))?;
    manager.set_credential_store(store);
    match manager.initialize_from_store().await {
        Ok(true) => Ok(Some(AuthClient::new(http.clone(), manager))),
        Ok(false) => Ok(None),
        Err(error) => Err(login_error(
            server,
            format!("the stored login could not be used: {error}"),
        )),
    }
}

/// Forget the stored login for `server`. Returns whether there was one.
pub fn forget_login(dir: &Path, server: &str) -> Result<bool, McpError> {
    let path = token_file(dir, server);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(McpError::io(&path, error)),
    }
}

/// Whether a login for `server` at `url` is stored.
pub fn has_login(dir: &Path, server: &str, url: &str) -> Result<bool, McpError> {
    FileCredentialStore::new(dir, server, url)
        .has_tokens()
        .map_err(|reason| login_error(server, reason))
}

/// Run the whole login for one remote server and store the tokens.
///
/// `on_url` is called once with the authorization URL as soon as it is known; the caller shows it
/// to the person or opens a browser. The function then waits for the browser to return to the
/// loopback address, up to `options.timeout`, or until `cancel` fires.
pub async fn login(
    dir: &Path,
    server: &str,
    url: &str,
    challenge: Option<&str>,
    options: &LoginOptions,
    on_url: &(dyn Fn(&str) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<(), McpError> {
    let fail = |reason: String| login_error(server, reason);
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| fail(format!("could not listen on 127.0.0.1: {error}")))?;
    let port = listener
        .local_addr()
        .map_err(|error| fail(format!("could not read the listening port: {error}")))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");

    let mut manager = AuthorizationManager::new(url)
        .await
        .map_err(|error| fail(error.to_string()))?;
    manager.set_credential_store(FileCredentialStore::new(dir, server, url));
    let mut state = OAuthState::Unauthorized(manager);

    let mut request =
        AuthorizationRequest::new(redirect.clone()).with_client_name(options.client_name.clone());
    if !options.scopes.is_empty() {
        request = request.with_scopes(options.scopes.clone());
    }
    if let Some(client_id) = &options.client_id {
        request = request.with_preregistered_client(client_id.clone());
    }
    if let Some(challenge) = challenge {
        request = request.with_challenge(challenge);
    }
    state
        .start_authorization(request)
        .await
        .map_err(|error| fail(format!("could not start the authorization: {error}")))?;
    let authorization_url = state
        .get_authorization_url()
        .await
        .map_err(|error| fail(error.to_string()))?;
    on_url(&authorization_url);

    let callback = tokio::select! {
        result = tokio::time::timeout(options.timeout, wait_for_callback(&listener)) => match result {
            Ok(Ok(path)) => path,
            Ok(Err(reason)) => return Err(fail(reason)),
            Err(_) => return Err(fail(format!(
                "nobody came back from the browser within {} s",
                options.timeout.as_secs()
            ))),
        },
        _ = cancel.cancelled() => return Err(fail("the login was cancelled".into())),
    };
    state
        .handle_callback_url(&format!("http://127.0.0.1:{port}{callback}"))
        .await
        .map_err(|error| {
            fail(format!(
                "the authorization server refused the login: {error}"
            ))
        })?;
    Ok(())
}

const DONE_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Recodeing</title>\
<p>Login complete. You can close this tab and go back to the terminal.</p>";
const FAILED_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Recodeing</title>\
<p>The login did not complete. Go back to the terminal for details.</p>";

/// Accept connections until one is the redirect back from the authorization server. Returns the
/// request target (`/callback?code=...&state=...`).
async fn wait_for_callback(listener: &TcpListener) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|error| format!("the loopback listener failed: {error}"))?;
        let mut head = Vec::new();
        let mut buffer = [0u8; 1024];
        // The request line is all that matters. Stop at the end of the headers or at 8 KiB.
        while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < 8 * 1024 {
            match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer)).await {
                Ok(Ok(read)) if read > 0 => head.extend_from_slice(&buffer[..read]),
                _ => break,
            }
        }
        let text = String::from_utf8_lossy(&head);
        let mut words = text.lines().next().unwrap_or_default().split_whitespace();
        let (method, target) = (
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
        );
        let is_callback =
            method == "GET" && (target == "/callback" || target.starts_with("/callback?"));
        if !is_callback {
            respond(&mut stream, "404 Not Found", "").await;
            continue;
        }
        let query = target
            .split_once('?')
            .map(|(_, query)| query)
            .unwrap_or_default();
        let denied = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "error")
            .map(|(_, value)| value.into_owned());
        if let Some(error) = denied {
            respond(&mut stream, "200 OK", FAILED_PAGE).await;
            return Err(format!("the authorization server answered `{error}`"));
        }
        respond(&mut stream, "200 OK", DONE_PAGE).await;
        return Ok(target.to_string());
    }
}

async fn respond(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\n\
         cache-control: no-store\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_files_are_named_after_the_server_without_colliding() {
        let dir = Path::new("/data/mcp-logins");
        let plain = token_file(dir, "linear");
        assert!(plain.starts_with(dir));
        let name = plain.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("linear-") && name.ends_with(".json"),
            "{name}"
        );
        assert_ne!(token_file(dir, "a/b"), token_file(dir, "a_b"));
        let odd = token_file(dir, "../../etc/passwd");
        assert_eq!(
            odd.parent(),
            Some(dir),
            "a server name cannot leave the directory"
        );
    }

    #[tokio::test]
    async fn the_store_is_empty_until_something_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileCredentialStore::new(dir.path(), "srv", "https://example.test/mcp");
        assert!(store.load().await.unwrap().is_none());
        assert!(!store.has_tokens().unwrap());
        store.clear().await.unwrap();
        assert!(!has_login(dir.path(), "srv", "https://example.test/mcp").unwrap());
        assert!(!forget_login(dir.path(), "srv").unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn saved_credentials_are_private_and_bound_to_the_url() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tokens = dir.path().join(TOKENS_DIR);
        let url = "https://example.test/mcp";
        let store = FileCredentialStore::new(&tokens, "srv", url);
        let credentials =
            StoredCredentials::new("client-1".into(), None, vec!["read".into()], None);
        store.save(credentials).await.unwrap();

        let path = token_file(&tokens, "srv");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = std::fs::metadata(&tokens).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let loaded = store.load().await.unwrap().unwrap();
        assert_eq!(loaded.client_id, "client-1");
        assert_eq!(loaded.granted_scopes, ["read"]);
        assert!(
            !store.has_tokens().unwrap(),
            "a client id alone is not a login"
        );

        let elsewhere = FileCredentialStore::new(&tokens, "srv", "https://evil.test/mcp");
        assert!(
            elsewhere.load().await.unwrap().is_none(),
            "another URL sees nothing"
        );

        assert!(forget_login(&tokens, "srv").unwrap());
        assert!(store.load().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_damaged_token_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileCredentialStore::new(dir.path(), "srv", "https://example.test/mcp");
        std::fs::write(token_file(dir.path(), "srv"), "not json").unwrap();
        assert!(matches!(
            store.load().await,
            Err(AuthError::CredentialStoreError(_))
        ));
        assert!(has_login(dir.path(), "srv", "https://example.test/mcp").is_err());
    }

    #[tokio::test]
    async fn the_loopback_listener_returns_the_callback_and_ignores_other_requests() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(async move { wait_for_callback(&listener).await });

        let http = reqwest::Client::new();
        let stray = http
            .get(format!("http://127.0.0.1:{port}/favicon.ico"))
            .send()
            .await
            .unwrap();
        assert_eq!(stray.status().as_u16(), 404);
        let done = http
            .get(format!(
                "http://127.0.0.1:{port}/callback?code=abc&state=xyz"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(done.status().as_u16(), 200);
        assert!(done.text().await.unwrap().contains("Login complete"));
        assert_eq!(
            waiting.await.unwrap().unwrap(),
            "/callback?code=abc&state=xyz"
        );
    }

    #[tokio::test]
    async fn a_refusal_from_the_authorization_server_is_reported() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(async move { wait_for_callback(&listener).await });
        let response = reqwest::Client::new()
            .get(format!(
                "http://127.0.0.1:{port}/callback?error=access_denied&state=xyz"
            ))
            .send()
            .await
            .unwrap();
        assert!(response.text().await.unwrap().contains("did not complete"));
        let error = waiting.await.unwrap().unwrap_err();
        assert!(error.contains("access_denied"), "{error}");
    }
}
