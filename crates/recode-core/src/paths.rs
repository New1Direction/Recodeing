//! Where settings, data and cache live.
//!
//! | What | Default | Override |
//! | --- | --- | --- |
//! | Settings, riffs, pedals, presets | `~/.config/recode` | `XDG_CONFIG_HOME`, or `RECODE_HOME/config` |
//! | Takes, tapes, the database, secrets | `~/.local/share/recode` | `XDG_DATA_HOME`, or `RECODE_HOME/data` |
//! | Logs, scratch | `~/.cache/recode` | `XDG_CACHE_HOME`, or `RECODE_HOME/cache` |
//!
//! The same layout is used on macOS and Linux. `RECODE_HOME` moves all three under one directory,
//! which is how tests stay out of the real home.

use crate::error::CoreError;
use crate::ids::TakeId;
use crate::names::{
    CHATGPT_AUTH_FILE, DATABASE_FILE, PROJECT_DIR, SECRETS_FILE, SETTINGS_FILE, USER_DIR,
};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// The per-user directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
}

impl Dirs {
    /// Resolve from the process environment.
    pub fn from_env() -> Result<Dirs, CoreError> {
        Dirs::resolve(|name| std::env::var(name).ok())
    }

    /// Resolve using `get` to read variables. Empty values count as unset.
    pub fn resolve(get: impl Fn(&str) -> Option<String>) -> Result<Dirs, CoreError> {
        let read = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        let home = read("HOME").map(PathBuf::from);

        if let Some(root) = read("RECODE_HOME") {
            let root = PathBuf::from(root);
            return Ok(Dirs {
                home: home.unwrap_or_else(|| root.clone()),
                config: root.join("config"),
                data: root.join("data"),
                cache: root.join("cache"),
            });
        }

        let home = home.ok_or(CoreError::NoHome)?;
        let under = |var: &str, fallback: &str| match read(var) {
            Some(dir) => PathBuf::from(dir).join(USER_DIR),
            None => home.join(fallback).join(USER_DIR),
        };
        Ok(Dirs {
            config: under("XDG_CONFIG_HOME", ".config"),
            data: under("XDG_DATA_HOME", ".local/share"),
            cache: under("XDG_CACHE_HOME", ".cache"),
            home,
        })
    }

    /// The user's settings file.
    pub fn settings_file(&self) -> PathBuf {
        self.config.join(SETTINGS_FILE)
    }

    /// The SQLite database that indexes takes.
    pub fn db_file(&self) -> PathBuf {
        self.data.join(DATABASE_FILE)
    }

    /// Named secrets (the lockbox). Mode `0600`.
    pub fn secrets_file(&self) -> PathBuf {
        self.data.join(SECRETS_FILE)
    }

    /// The ChatGPT plan sign-in: host id, issued client id and tokens. Mode `0600`. It sits next
    /// to the lockbox, outside every project.
    pub fn chatgpt_auth_file(&self) -> PathBuf {
        self.data.join(CHATGPT_AUTH_FILE)
    }

    /// Non-secret Claude plan (`claude-agent`) connection state and cached model metadata.
    /// Credentials never leave Claude Code itself.
    pub fn claude_agent_state_file(&self) -> PathBuf {
        self.data.join("claude-agent.json")
    }

    /// Non-secret Gemini plan (`gemini-agent`) connection state and cached model metadata.
    /// Credentials never leave Gemini CLI itself.
    pub fn gemini_agent_state_file(&self) -> PathBuf {
        self.data.join("gemini-agent.json")
    }

    /// The models each provider listed when it was last asked. Only what a provider will say again, so
    /// it is in the cache.
    pub fn model_lists_file(&self) -> PathBuf {
        self.cache.join("model-lists.json")
    }

    /// Everything belonging to one take.
    pub fn take_dir(&self, take: &TakeId) -> PathBuf {
        self.data.join("takes").join(take.as_str())
    }

    /// The take's `korg-ledger@v1` journal.
    pub fn tape_file(&self, take: &TakeId) -> PathBuf {
        self.take_dir(take).join("tape.jsonl")
    }

    /// Large payloads referenced from the tape, stored by SHA-256.
    pub fn blob_dir(&self, take: &TakeId) -> PathBuf {
        self.take_dir(take).join("blobs")
    }

    /// The browser that looks at pages has its profile in here while it runs. What is in a profile decides what the
    /// browser does, so this is not in the temporary folder or the cache, where a command may write.
    pub fn browser_profiles(&self) -> PathBuf {
        self.data.join("browser")
    }

    /// What Recodeing writes itself and then runs, or has another program read, outside the sandbox, is in here meanwhile.
    /// Not in the temporary folder either, for the same reason.
    pub fn work_dir(&self) -> PathBuf {
        self.data.join("work")
    }

    pub fn log_file(&self) -> PathBuf {
        self.cache.join("logs").join("recode.log")
    }

    /// Per-user riffs, presets, rack tools and pedals.
    pub fn user_riffs(&self) -> PathBuf {
        self.config.join("riffs")
    }

    pub fn user_presets(&self) -> PathBuf {
        self.config.join("presets")
    }

    pub fn user_rack(&self) -> PathBuf {
        self.config.join("rack")
    }

    pub fn user_pedals(&self) -> PathBuf {
        self.config.join("pedals")
    }

    pub fn user_themes(&self) -> PathBuf {
        self.config.join("themes")
    }

    /// The person's live wallpapers for the dashboard. Never read from a project.
    pub fn user_wallpapers(&self) -> PathBuf {
        self.config.join("wallpapers")
    }

    pub fn user_sandboxes(&self) -> PathBuf {
        self.config.join("sandboxes")
    }

    /// Where the Linux sandbox worker script and its Node.js engine live. They run outside the
    /// command sandbox, so this is in the data folder rather than the cache or temp folder.
    pub fn sandbox_runtime_dir(&self) -> PathBuf {
        self.data.join("sandbox-runtime")
    }

    /// Where downloaded Linux sandbox images are cached. Kept in the data folder so commands
    /// cannot alter cached images through `XDG_CACHE_HOME`.
    pub fn sandbox_images_dir(&self) -> PathBuf {
        self.data.join("sandbox-images")
    }

    /// Records which programs the person allowed to run outside the sandbox, per project.
    pub fn outside_sandbox_file(&self) -> PathBuf {
        self.data.join("outside-sandbox.json")
    }

    /// Records in which folders the person lets commands use the network, inside the sandbox.
    pub fn sandbox_network_file(&self) -> PathBuf {
        self.data.join("sandbox-network.json")
    }

    /// Records where Recodeing's own servers listen, so that commands can be kept from them.
    pub fn own_servers_dir(&self) -> PathBuf {
        self.data.join("servers")
    }

    /// Records which project MCP servers the person has approved.
    pub fn mcp_approvals_file(&self) -> PathBuf {
        self.data.join("mcp-approvals.json")
    }

    /// Records which project roots are trusted for project-origin MCP settings.
    pub fn mcp_project_trust_file(&self) -> PathBuf {
        self.data.join("mcp-project-trust.json")
    }

    /// Records which dashboard automation commands the person has approved, per project.
    /// It lives outside every project so a cloned repository cannot approve its own commands.
    pub fn automation_approvals_file(&self) -> PathBuf {
        self.data.join("automation-approvals.json")
    }
}

/// `<root>/.recode`.
pub fn project_dir(root: &Path) -> PathBuf {
    root.join(PROJECT_DIR)
}

/// `<root>/.recode/settings.json`.
pub fn project_settings_file(root: &Path) -> PathBuf {
    project_dir(root).join(SETTINGS_FILE)
}

/// `<root>/.recode/themes`.
pub fn project_themes_dir(root: &Path) -> PathBuf {
    project_dir(root).join("themes")
}

/// `<root>/.recode/sandboxes`.
pub fn project_sandboxes_dir(root: &Path) -> PathBuf {
    project_dir(root).join("sandboxes")
}

/// Recognize project path components that commonly contain private configuration or keys.
/// This is a conservative name check, not proof that other paths contain no secrets.
/// Non-UTF-8 components are treated as sensitive because their names cannot be classified here.
pub fn sensitive_project_component(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return true;
    };
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".env"
            | ".envrc"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
            | ".htpasswd"
            | ".dockercfg"
            | ".git-credentials"
            | ".gitconfig"
            | "credentials.json"
            | "secrets.json"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".azure"
            | ".recode"
    ) || name.starts_with(".env.")
        || [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// Recognize sensitive components and common credential-store paths in a relative project path.
/// `.` is accepted; absolute paths, parent traversal and non-UTF-8 names are treated as sensitive.
/// This name-based policy is conservative and cannot identify every secret.
pub fn sensitive_project_path(path: &Path) -> bool {
    let mut previous: Option<String> = None;
    let mut inside_git = false;
    for component in path.components() {
        let name = match component {
            Component::CurDir => continue,
            Component::Normal(name) => name,
            _ => return true,
        };
        if sensitive_project_component(name) {
            return true;
        }
        let Some(text) = name.to_str() else {
            return true;
        };
        let current = text.to_ascii_lowercase();
        if matches!(
            (previous.as_deref(), current.as_str()),
            (Some(".docker"), "config.json")
                | (Some(".cargo"), "credentials" | "credentials.toml")
                | (Some(".gem"), "credentials")
                | (Some(".config"), "gcloud" | "gh" | "glab-cli" | "git")
        ) || (inside_git && matches!(current.as_str(), "config" | "config.worktree"))
        {
            return true;
        }
        inside_git |= current == ".git";
        previous = Some(current);
    }
    false
}

/// Walk up from `start` to the nearest directory holding `.git` or `.recode`. Falls back to
/// `start` itself. `exists` is injected so the function stays pure.
pub fn find_project_root(start: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let mut current = Some(start);
    while let Some(dir) = current {
        if exists(&dir.join(".git")) || exists(&dir.join(PROJECT_DIR)) {
            return dir.to_path_buf();
        }
        current = dir.parent();
    }
    start.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// The sandbox lets a command write in the temporary folder.
    #[test]
    fn a_browser_has_its_profile_beside_what_recodeing_keeps() {
        let home = |name: &str| (name == "HOME").then(|| "/home/me".to_owned());
        let dirs = Dirs::resolve(home).unwrap();
        let kept = Path::new("/home/me/.local/share/recode/browser");
        assert_eq!(dirs.browser_profiles(), kept);
    }

    #[test]
    fn sandbox_runtime_lives_beside_what_recodeing_keeps() {
        let home = |name: &str| (name == "HOME").then(|| "/home/me".to_owned());
        let dirs = Dirs::resolve(home).unwrap();
        let kept = Path::new("/home/me/.local/share/recode/sandbox-runtime");
        assert_eq!(dirs.sandbox_runtime_dir(), kept);
        let images = Path::new("/home/me/.local/share/recode/sandbox-images");
        assert_eq!(dirs.sandbox_images_dir(), images);
    }

    #[test]
    fn sensitive_project_components_are_conservative_and_case_insensitive() {
        for name in [
            ".env",
            ".ENV.local",
            ".env.example",
            "credentials.json",
            "service.KEY",
            ".gitconfig",
            ".SSH",
            ".aws",
            ".recode",
        ] {
            assert!(
                sensitive_project_component(OsStr::new(name)),
                "accepted {name}"
            );
        }
        for name in ["src", "example.txt", "key.rs", "environment", "public.crt"] {
            assert!(
                !sensitive_project_component(OsStr::new(name)),
                "refused {name}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_project_component_is_sensitive() {
        use std::os::unix::ffi::OsStrExt;
        assert!(sensitive_project_component(OsStr::from_bytes(
            b"bad\xffname"
        )));
    }

    #[test]
    fn contextual_credential_paths_are_distinguished_from_normal_config() {
        for path in [
            ".docker/config.json",
            ".CARGO/credentials.toml",
            ".gem/credentials",
            ".config/gh/hosts.yml",
            ".config/gcloud/token",
            ".git/config",
            ".git/config.worktree",
            ".git/modules/sub/config",
            "../outside",
            "/absolute",
        ] {
            assert!(sensitive_project_path(Path::new(path)), "accepted {path}");
        }
        for path in [
            ".",
            ".cargo/config.toml",
            ".config/app/settings.json",
            ".git/HEAD",
            "src/config.json",
        ] {
            assert!(!sensitive_project_path(Path::new(path)), "refused {path}");
        }
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn defaults_hang_off_home() {
        let dirs = Dirs::resolve(env(&[("HOME", "/home/ada")])).unwrap();
        assert_eq!(dirs.config, PathBuf::from("/home/ada/.config/recode"));
        assert_eq!(dirs.data, PathBuf::from("/home/ada/.local/share/recode"));
        assert_eq!(dirs.cache, PathBuf::from("/home/ada/.cache/recode"));
        assert_eq!(
            dirs.settings_file(),
            PathBuf::from("/home/ada/.config/recode/settings.json")
        );
    }

    #[test]
    fn xdg_variables_win_and_empty_ones_are_ignored() {
        let dirs = Dirs::resolve(env(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_DATA_HOME", "  "),
        ]))
        .unwrap();
        assert_eq!(dirs.config, PathBuf::from("/cfg/recode"));
        assert_eq!(dirs.data, PathBuf::from("/h/.local/share/recode"));
    }

    #[test]
    fn recode_home_moves_everything() {
        let dirs = Dirs::resolve(env(&[("RECODE_HOME", "/tmp/r")])).unwrap();
        assert_eq!(dirs.config, PathBuf::from("/tmp/r/config"));
        assert_eq!(dirs.data, PathBuf::from("/tmp/r/data"));
        assert_eq!(dirs.cache, PathBuf::from("/tmp/r/cache"));
        assert_eq!(
            dirs.mcp_project_trust_file(),
            PathBuf::from("/tmp/r/data/mcp-project-trust.json")
        );
        assert_eq!(
            dirs.chatgpt_auth_file(),
            PathBuf::from("/tmp/r/data/chatgpt-auth.json")
        );
        assert_eq!(
            dirs.claude_agent_state_file(),
            PathBuf::from("/tmp/r/data/claude-agent.json")
        );
        assert_eq!(
            dirs.gemini_agent_state_file(),
            PathBuf::from("/tmp/r/data/gemini-agent.json")
        );
    }

    #[test]
    fn no_home_is_an_error() {
        assert_eq!(Dirs::resolve(env(&[])), Err(CoreError::NoHome));
    }

    #[test]
    fn take_paths() {
        let dirs = Dirs::resolve(env(&[("RECODE_HOME", "/r")])).unwrap();
        let take = TakeId::from_parts(1, [0; 10]);
        assert!(
            dirs.tape_file(&take)
                .ends_with(format!("takes/{take}/tape.jsonl"))
        );
        assert!(
            dirs.blob_dir(&take)
                .ends_with(format!("takes/{take}/blobs"))
        );
    }

    #[test]
    fn project_root_is_found_by_walking_up() {
        let root = find_project_root(Path::new("/w/app/src/deep"), |p| {
            p == Path::new("/w/app/.git")
        });
        assert_eq!(root, PathBuf::from("/w/app"));
        let none = find_project_root(Path::new("/w/app/src"), |_| false);
        assert_eq!(none, PathBuf::from("/w/app/src"));
    }
}
