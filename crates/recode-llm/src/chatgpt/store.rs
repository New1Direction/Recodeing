//! The ChatGPT sign-in on disk: one JSON file, owner-only, written atomically.
//!
//! The file holds the host id (made once, before the first sign-in), the client id OpenAI issued,
//! and the tokens. Disconnecting removes the tokens and keeps the other two, so a later sign-in
//! reuses the registration.
//!
//! # Limits
//!
//! The tokens are plain text in a `0600` file, like the lockbox. There is no operating-system
//! keychain. On a system without Unix permissions the mode is not set. The lock that keeps two
//! processes from refreshing at once is advisory: it stops other copies of this program, not
//! other programs.

use super::{ChatGptError, PLAN_SCOPE};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The `format` written to the file.
pub const FORMAT: &str = "recode-chatgpt-auth@v1";
const MAX_BYTES: u64 = 256 * 1024;

/// Everything in the file.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthRecord {
    /// Always [`FORMAT`].
    #[serde(default)]
    pub format: String,
    /// `ext_agent_host_id`: an opaque id for this machine's install, `urn:uuid:<v4>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    /// The client id OpenAI issued at first registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// The tokens, while signed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenSet>,
}

/// One set of tokens and what is known about them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    /// Sent as the bearer. Lasts about an hour.
    pub access_token: String,
    /// Exchanged for a new set. Replaced on every refresh.
    pub refresh_token: String,
    /// The scopes OpenAI granted, space-separated.
    pub scope: String,
    /// The account's `sub` from the checked ID token.
    pub subject: String,
    /// The account's email from the checked ID token. For display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// When the access token stops working, in Unix seconds.
    pub expires_at: u64,
    /// The earliest time OpenAI wants a refresh, in Unix seconds, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_refresh_at: Option<u64>,
    /// When this set was saved, in Unix seconds.
    pub saved_at: u64,
}

impl TokenSet {
    /// Whether plan usage was granted.
    pub fn plan_granted(&self) -> bool {
        self.scope.split_whitespace().any(|s| s == PLAN_SCOPE)
    }
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("scope", &self.scope)
            .field("subject", &"<redacted>")
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("expires_at", &self.expires_at)
            .field("earliest_refresh_at", &self.earliest_refresh_at)
            .field("saved_at", &self.saved_at)
            .finish()
    }
}

impl fmt::Debug for AuthRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthRecord")
            .field("format", &self.format)
            .field("host_id", &self.host_id.as_ref().map(|_| "<set>"))
            .field("client_id", &self.client_id.as_ref().map(|_| "<set>"))
            .field("tokens", &self.tokens)
            .finish()
    }
}

impl AuthRecord {
    /// The tokens, when they exist and plan usage was granted.
    pub fn usable_tokens(&self) -> Result<&TokenSet, ChatGptError> {
        let tokens = self.tokens.as_ref().ok_or(ChatGptError::NotSignedIn)?;
        if self.client_id.is_none() {
            return Err(ChatGptError::NotSignedIn);
        }
        if !tokens.plan_granted() {
            return Err(ChatGptError::ScopeMissing);
        }
        Ok(tokens)
    }
}

/// Reads and writes the file at one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthStore {
    path: PathBuf,
}

/// Held while one process refreshes. Dropping it lets the next one in.
#[derive(Debug)]
pub struct StoreLock {
    file: File,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // Closing the file releases the lock as well; unlocking first only makes it prompt.
        let _ = self.file.unlock();
    }
}

fn store_error(action: &str, error: impl fmt::Display) -> ChatGptError {
    ChatGptError::Store {
        action: action.to_string(),
        message: error.to_string(),
    }
}

impl AuthStore {
    /// A store for the file at `path`. Nothing is read or created yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The file's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the file. A missing file is an empty record. A file that cannot be read or parsed is
    /// an error, never treated as "signed out".
    pub fn load(&self) -> Result<AuthRecord, ChatGptError> {
        let metadata = match std::fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AuthRecord::default());
            }
            Err(error) => return Err(store_error("read", error)),
        };
        if metadata.len() > MAX_BYTES {
            return Err(store_error("read", "the file is too large"));
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| store_error("read", e))?;
        // The parse error is not passed on: it can quote part of the file.
        let record: AuthRecord = serde_json::from_str(&text)
            .map_err(|_| store_error("read", "the file is not valid JSON of the expected shape"))?;
        if !record.format.is_empty() && record.format != FORMAT {
            return Err(store_error("read", "the file has an unknown format"));
        }
        Ok(record)
    }

    /// Replace the file with `record`: write a `0600` temporary file beside it, flush it, then
    /// rename it over the old one.
    pub fn save(&self, record: &AuthRecord) -> Result<(), ChatGptError> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| store_error("write", "the path has no directory"))?;
        ensure_owner_dir(parent)?;
        let mut record = record.clone();
        record.format = FORMAT.to_string();
        let text = serde_json::to_string_pretty(&record).map_err(|e| store_error("write", e))?;
        let name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("chatgpt-auth.json");
        let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
        let result = write_owner_only(&temporary, text.as_bytes())
            .and_then(|()| std::fs::rename(&temporary, &self.path));
        if let Err(error) = result {
            let _ = std::fs::remove_file(&temporary);
            return Err(store_error("write", error));
        }
        Ok(())
    }

    /// Remove the tokens and keep the host id and the issued client id. Returns what is left.
    pub fn clear_tokens(&self) -> Result<AuthRecord, ChatGptError> {
        let mut record = self.load()?;
        if record.tokens.is_some() {
            record.tokens = None;
            self.save(&record)?;
        }
        Ok(record)
    }

    /// Wait for the lock that serializes refreshes between processes. Blocks; call it from a
    /// blocking thread.
    pub fn lock(&self) -> Result<StoreLock, ChatGptError> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| store_error("lock", "the path has no directory"))?;
        ensure_owner_dir(parent)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(self.path.with_extension("lock"))
            .map_err(|e| store_error("lock", e))?;
        file.lock().map_err(|e| store_error("lock", e))?;
        Ok(StoreLock { file })
    }
}

fn ensure_owner_dir(dir: &Path) -> Result<(), ChatGptError> {
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| store_error("write", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| store_error("write", e))?;
    }
    Ok(())
}

fn write_owner_only(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.write_all(b"\n")?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens() -> TokenSet {
        TokenSet {
            access_token: "access-SECRET-1".into(),
            refresh_token: "refresh-SECRET-1".into(),
            scope: "openid chatgpt.tokens.use.direct".into(),
            subject: "user-1".into(),
            email: Some("person@example.com".into()),
            expires_at: 2_000,
            earliest_refresh_at: Some(1_500),
            saved_at: 1_000,
        }
    }

    #[test]
    fn round_trips_with_owner_only_mode_and_keeps_registration_on_clear() {
        let dir = tempfile::tempdir().unwrap();
        let store = AuthStore::new(dir.path().join("data").join("chatgpt-auth.json"));
        assert_eq!(store.load().unwrap(), AuthRecord::default());
        let record = AuthRecord {
            format: String::new(),
            host_id: Some("urn:uuid:1".into()),
            client_id: Some("oaiapp_1".into()),
            tokens: Some(tokens()),
        };
        store.save(&record).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.format, FORMAT);
        assert_eq!(loaded.tokens, record.tokens);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        // No temporary file is left behind.
        let names: Vec<String> = std::fs::read_dir(store.path().parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["chatgpt-auth.json".to_string()]);

        let left = store.clear_tokens().unwrap();
        assert_eq!(left.tokens, None);
        assert_eq!(left.host_id.as_deref(), Some("urn:uuid:1"));
        assert_eq!(left.client_id.as_deref(), Some("oaiapp_1"));
        assert_eq!(
            store.load().unwrap().usable_tokens(),
            Err(ChatGptError::NotSignedIn)
        );
    }

    #[test]
    fn debug_output_never_shows_a_token_or_the_account() {
        let record = AuthRecord {
            format: FORMAT.into(),
            host_id: Some("urn:uuid:HOSTID".into()),
            client_id: Some("oaiapp_CLIENT".into()),
            tokens: Some(tokens()),
        };
        let printed = format!("{record:?}");
        for hidden in ["SECRET", "person@example.com", "user-1", "HOSTID", "CLIENT"] {
            assert!(!printed.contains(hidden), "{printed}");
        }
    }

    #[test]
    fn a_broken_file_is_an_error_that_quotes_nothing() {
        use recode_core::Coded;
        let dir = tempfile::tempdir().unwrap();
        let store = AuthStore::new(dir.path().join("chatgpt-auth.json"));
        std::fs::write(store.path(), "{\"tokens\": {\"access_token\": \"LEAK\"").unwrap();
        let error = store.load().unwrap_err();
        assert_eq!(error.code(), "chatgpt_store_error");
        assert!(!error.to_string().contains("LEAK"), "{error}");
    }

    #[test]
    fn tokens_without_the_plan_scope_are_not_usable() {
        let mut set = tokens();
        set.scope = "openid profile email".into();
        let record = AuthRecord {
            format: FORMAT.into(),
            host_id: None,
            client_id: Some("oaiapp_1".into()),
            tokens: Some(set),
        };
        assert_eq!(record.usable_tokens(), Err(ChatGptError::ScopeMissing));
    }
}
