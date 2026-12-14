//! Owner-only (`0600`) provider credential lockbox under `~/.local/share/recode/secrets.json`.
//!
//! Environment variables always take precedence over saved lockbox entries so existing workflows
//! and CI sandboxes stay unchanged while interactive users never need shell exports.

use crate::fsutil::{ReadError, read_text};
use recode_core::paths::Dirs;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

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

fn ensure_owner_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("Could not create lockbox directory: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|err| format!("Could not secure lockbox directory permissions: {err}"))?;
    }
    Ok(())
}

/// Store or remove one allowlisted credential atomically in `0600` `secrets.json`.
pub fn set(dirs: &Dirs, key: &str, value: Option<&str>) -> Result<(), String> {
    if !valid_key(key) {
        return Err(format!("Unsupported credential key `{key}`."));
    }
    let path = dirs.secrets_file();
    if let Some(parent) = path.parent() {
        ensure_owner_dir(parent)?;
    }

    let mut map = match read_text(&path, MAX_SECRETS_BYTES) {
        Ok(file) if !file.truncated => {
            serde_json::from_str::<BTreeMap<String, String>>(&file.text).unwrap_or_default()
        }
        Ok(_) => return Err("Lockbox file exceeds size limit.".into()),
        Err(ReadError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(_) => return Err("Could not read existing lockbox file.".into()),
    };

    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(secret) => {
            if secret.len() > 4096 || secret.chars().any(char::is_control) {
                return Err(
                    "Credential contains invalid characters or exceeds length limit.".into(),
                );
            }
            map.insert(key.to_string(), secret.to_string());
        }
        None => {
            map.remove(key);
        }
    }

    let serialized = serde_json::to_string_pretty(&map)
        .map_err(|err| format!("Could not serialize lockbox: {err}"))?;

    let tmp_path = path.with_extension("json.tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|err| format!("Could not write temporary lockbox file: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(serialized.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_all())
        .map_err(|err| format!("Could not flush lockbox file: {err}"))?;
    drop(file);

    std::fs::rename(&tmp_path, &path)
        .map_err(|err| format!("Could not update lockbox file: {err}"))?;
    Ok(())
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
