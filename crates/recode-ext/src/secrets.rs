//! Owner-only (`0600`) provider credential lockbox under `~/.local/share/recode/secrets.json`.
//!
//! Environment variables always take precedence over saved lockbox entries so existing workflows
//! and CI sandboxes stay unchanged while interactive users never need shell exports.

use crate::fsutil::read_text;
use crate::state_file::{StateFile, StateFileError, Store};
use recode_core::paths::Dirs;
use std::collections::BTreeMap;

const MAX_SECRETS_BYTES: u64 = 64 * 1024;

/// Allowlisted provider credential environment keys managed by the lockbox.
pub const ALLOWED_SECRET_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "DEEPSEEK_API_KEY",
    "OPENROUTER_API_KEY",
    "LOCAL_API_KEY",
];

fn lockbox_file(dirs: &Dirs) -> StateFile {
    StateFile::private(dirs.secrets_file())
}

pub fn store(dirs: &Dirs) -> Store {
    Store::of::<BTreeMap<String, String>>("the saved provider keys", lockbox_file(dirs))
}

fn valid_key(key: &str) -> bool {
    ALLOWED_SECRET_KEYS.contains(&key)
}

/// Load allowlisted secret entries from `dirs.secrets_file()`. Returns an empty map if absent
/// or unreadable.
pub fn load(dirs: &Dirs) -> BTreeMap<String, String> {
    let path = dirs.secrets_file();
    let Ok(file) = read_text(&path, MAX_SECRETS_BYTES) else {
        return BTreeMap::new();
    };
    if file.truncated {
        return BTreeMap::new();
    }
    let Ok(raw) = serde_json::from_str::<BTreeMap<String, String>>(&file.text) else {
        return BTreeMap::new();
    };
    raw.into_iter()
        .filter(|(k, v)| valid_key(k) && !v.trim().is_empty())
        .map(|(k, v)| (k, v.trim().to_owned()))
        .collect()
}

/// Resolve a credential: non-empty process environment wins over saved lockbox storage.
pub fn resolve(dirs: Option<&Dirs>, key: &str) -> Option<String> {
    if !valid_key(key) {
        return None;
    }
    if let Ok(val) = std::env::var(key) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let dirs = dirs?;
    load(dirs).get(key).cloned()
}

/// Mask a credential for display (never return full secret material).
pub fn mask(value: &str) -> String {
    let chars: Vec<char> = value.trim().chars().collect();
    if chars.len() < 12 {
        return "••••••••".into();
    }
    let prefix: String = chars.iter().take(4).collect();
    let suffix: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{prefix}…{suffix}")
}

/// Store or remove one allowlisted credential in the owner-only `secrets.json`. A lockbox that
/// cannot be read or understood is left as it is, so the other credentials in it are not lost.
pub fn set(dirs: &Dirs, key: &str, value: Option<&str>) -> Result<(), String> {
    if !valid_key(key) {
        return Err(format!("Unsupported credential key `{key}`."));
    }
    let secret = value.map(str::trim).filter(|v| !v.is_empty());
    if secret.is_some_and(|v| v.len() > 4096 || v.chars().any(char::is_control)) {
        return Err("Credential contains invalid characters or exceeds length limit.".into());
    }
    let path = dirs.secrets_file();
    if std::fs::metadata(&path).is_ok_and(|file| file.len() > MAX_SECRETS_BYTES) {
        return Err("Lockbox file exceeds size limit.".into());
    }
    lockbox_file(dirs)
        .update(|lockbox: &mut BTreeMap<String, String>| {
            match secret {
                Some(secret) => lockbox.insert(key.to_owned(), secret.to_owned()),
                None => lockbox.remove(key),
            };
            Ok::<(), StateFileError>(())
        })
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn dirs_in(tmp: &TempDir) -> Dirs {
        Dirs {
            home: tmp.path().to_path_buf(),
            config: tmp.path().join("config"),
            data: tmp.path().join("data"),
            cache: tmp.path().join("cache"),
        }
    }

    #[test]
    fn a_damaged_lockbox_is_not_replaced_by_the_one_new_key() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        set(&dirs, "OPENAI_API_KEY", Some("sk-proj-1234567890abcd")).unwrap();
        let path = dirs.secrets_file();
        // One comma too many, as after an edit by hand.
        let edited = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\n}", ",\n}");
        std::fs::write(&path, &edited).unwrap();

        let error = set(&dirs, "GEMINI_API_KEY", Some("AIza-1234567890abcd")).unwrap_err();
        assert!(!error.contains("sk-proj"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
    }

    #[test]
    fn round_trips_and_enforces_0600_mode() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        set(&dirs, "OPENAI_API_KEY", Some("sk-proj-1234567890abcd")).unwrap();

        let map = load(&dirs);
        assert_eq!(map.get("OPENAI_API_KEY").unwrap(), "sk-proj-1234567890abcd");
        assert_eq!(mask("sk-proj-1234567890abcd"), "sk-p…abcd");
        assert_eq!(mask("short"), "••••••••");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dirs.secrets_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        set(&dirs, "OPENAI_API_KEY", None).unwrap();
        assert!(!load(&dirs).contains_key("OPENAI_API_KEY"));
    }

    #[test]
    fn rejects_disallowed_keys() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        assert!(set(&dirs, "PATH", Some("/bad")).is_err());
    }
}
