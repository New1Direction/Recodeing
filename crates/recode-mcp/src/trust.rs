//! The person's trust in a project, kept apart from server approval. Two records live in one
//! per-user file, each under its own fixed entry name:
//!
//! | Record | What its review ID binds | What it lets a caller do |
//! | --- | --- | --- |
//! | MCP trust | The canonical directory path and its observed filesystem identity | Load project-origin MCP settings. Each server still needs its own definition-bound approval. |
//! | Settings trust | The same, plus a SHA-256 of the project settings file's exact bytes | Apply project settings that run programs, loosen the gate or choose where data goes (see `recode_ext::settings::TRUSTED_PROJECT_SETTINGS`). |
//!
//! A changed settings file has a different digest, so it needs trust again. MCP trust does not
//! bind the directory's contents. Neither record approves a server.
//! This store uses the same hardened atomic file format as [`Approvals`], but a separate file.
//!
//! ## Limits
//!
//! Directory device and inode values are not proof of content identity and can be reused by a
//! filesystem. Checks can race with path replacement. Moving or replacing a project can require
//! trust again. Trust is currently Unix-only.
//! Concurrent writers are not coordinated, and the local file is not authenticated against
//! other code running as the same user. Credential detection is incomplete. Revocation cannot
//! undo requests already sent or stop an already running server. Settings trust binds the
//! settings file only: it does not bind the programs a hook names or the files they read.

use crate::{Approvals, McpError};
use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::settings::{AppliedSettings, LoadedSettings, ProjectSettingsTrust, SettingsError};
use serde_json::json;
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const TRUST_ENTRY: &str = "project-mcp-settings";
const SETTINGS_ENTRY: &str = "project-settings";
#[cfg(unix)]
const FORMAT: &str = "recode-mcp-project-trust@v1";
#[cfg(unix)]
const SETTINGS_FORMAT: &str = "recode-project-settings-trust@v1";

/// A per-user, separate store for project MCP trust decisions.
#[derive(Clone, Debug)]
pub struct ProjectTrust {
    approvals: Approvals,
}

impl ProjectTrust {
    /// Create a handle to a separate trust file. Nothing is read or written yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            approvals: Approvals::new(path),
        }
    }

    /// A review ID for this exact canonical directory, its filesystem identity and MCP-only scope.
    pub fn review_id(project: &Path) -> Result<String, McpError> {
        let (text, metadata) = canonical_dir(project)?;
        trust_digest(text, &metadata)
    }

    /// A review ID for the project settings file: this canonical directory, its filesystem
    /// identity, and a digest of `contents`, the file's bytes exactly as they were read.
    pub fn settings_review_id(project: &Path, contents: &[u8]) -> Result<String, McpError> {
        let (text, metadata) = canonical_dir(project)?;
        settings_digest(text, &metadata, contents)
    }

    /// Check trust again from disk. Missing or unreadable trust never grants it.
    pub fn is_trusted(&self, project: &Path) -> Result<bool, McpError> {
        let id = Self::review_id(project)?;
        self.approvals.is_approved(project, TRUST_ENTRY, &id)
    }

    /// Record trust after the caller has obtained the person's authorization.
    pub fn grant(&self, project: &Path) -> Result<(), McpError> {
        let id = Self::review_id(project)?;
        self.approvals.approve(project, TRUST_ENTRY, &id)
    }

    /// Record trust only if the current directory still matches the person's reviewed ID.
    /// If the directory changes before the file is written, the stored old ID will not match it.
    pub fn grant_reviewed(&self, project: &Path, expected: &str) -> Result<(), McpError> {
        let id = Self::review_id(project)?;
        if expected != id {
            return Err(invalid("project trust review ID no longer matches"));
        }
        self.approvals.approve(project, TRUST_ENTRY, &id)
    }

    /// Remove trust, including for a project directory that has since disappeared.
    pub fn revoke(&self, project: &Path) -> Result<bool, McpError> {
        safe_path(project)?;
        self.approvals.revoke(project, TRUST_ENTRY)
    }

    /// Check settings trust again from disk for these exact file bytes. Missing or unreadable
    /// trust never grants it, and trust recorded for other contents does not count.
    pub fn is_settings_trusted(&self, project: &Path, contents: &[u8]) -> Result<bool, McpError> {
        let id = Self::settings_review_id(project, contents)?;
        self.approvals.is_approved(project, SETTINGS_ENTRY, &id)
    }

    /// Record settings trust for these exact bytes. Call it only when the person authorized
    /// them: for example, the dashboard's editor wrote them on the person's request.
    pub fn grant_settings(&self, project: &Path, contents: &[u8]) -> Result<(), McpError> {
        let id = Self::settings_review_id(project, contents)?;
        self.approvals.approve(project, SETTINGS_ENTRY, &id)
    }

    /// Record settings trust only if `contents` and the directory still match the reviewed ID.
    pub fn grant_settings_reviewed(
        &self,
        project: &Path,
        contents: &[u8],
        expected: &str,
    ) -> Result<(), McpError> {
        let id = Self::settings_review_id(project, contents)?;
        if expected != id {
            return Err(invalid("project settings review ID no longer matches"));
        }
        self.approvals.approve(project, SETTINGS_ENTRY, &id)
    }

    /// Remove settings trust, including for a project directory that has since disappeared.
    pub fn revoke_settings(&self, project: &Path) -> Result<bool, McpError> {
        safe_path(project)?;
        self.approvals.revoke(project, SETTINGS_ENTRY)
    }
}

/// Whether the project settings file at `project` (a directory that holds `.recode/`) is trusted
/// for exactly `contents`, using the person's trust file in `dirs`. The directory is resolved to
/// its canonical form first, as `recode mcp project-trust` does.
pub fn project_settings_trusted(
    dirs: &Dirs,
    project: &Path,
    contents: &[u8],
) -> Result<bool, McpError> {
    let canonical = std::fs::canonicalize(project)
        .map_err(|_| invalid("project directory cannot be resolved"))?;
    ProjectTrust::new(dirs.mcp_project_trust_file()).is_settings_trusted(&canonical, contents)
}

/// How far the person trusts the project settings file that `loaded` merged from `project`,
/// checked against the exact bytes that were merged. A trust file that cannot be read, or a
/// platform without trust, gives [`ProjectSettingsTrust::Unchecked`] with the reason's code:
/// treated as not trusted, and said so.
pub fn settings_trust(
    dirs: &Dirs,
    project: &Path,
    loaded: &LoadedSettings,
) -> ProjectSettingsTrust {
    let Some(text) = loaded.project_text() else {
        return ProjectSettingsTrust::NotTrusted;
    };
    match project_settings_trusted(dirs, project, text.as_bytes()) {
        Ok(true) => ProjectSettingsTrust::Trusted,
        Ok(false) => ProjectSettingsTrust::NotTrusted,
        Err(error) => ProjectSettingsTrust::Unchecked {
            code: error.code().to_string(),
        },
    }
}

/// The settings to act on: [`LoadedSettings::applied`] with the trust [`settings_trust`] finds.
pub fn applied_settings(
    dirs: &Dirs,
    project: &Path,
    loaded: &LoadedSettings,
) -> Result<AppliedSettings, SettingsError> {
    loaded.applied(settings_trust(dirs, project, loaded))
}

fn canonical_dir(project: &Path) -> Result<(&str, std::fs::Metadata), McpError> {
    let text = safe_path(project)?;
    let canonical = std::fs::canonicalize(project)
        .map_err(|_| invalid("project directory cannot be resolved"))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|_| invalid("project directory cannot be inspected"))?;
    if canonical.as_os_str() != project.as_os_str() || !metadata.is_dir() {
        return Err(invalid("project must be an existing canonical directory"));
    }
    Ok((text, metadata))
}

#[cfg(unix)]
fn trust_digest(text: &str, metadata: &std::fs::Metadata) -> Result<String, McpError> {
    use std::os::unix::fs::MetadataExt;
    let value = json!([
        FORMAT,
        "mcp-settings-only",
        text,
        metadata.dev(),
        metadata.ino()
    ]);
    let bytes = serde_json::to_vec(&value).map_err(|_| invalid("cannot encode project trust"))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

#[cfg(not(unix))]
fn trust_digest(_text: &str, _metadata: &std::fs::Metadata) -> Result<String, McpError> {
    Err(invalid(
        "project MCP trust is not supported on this platform",
    ))
}

#[cfg(unix)]
fn settings_digest(
    text: &str,
    metadata: &std::fs::Metadata,
    contents: &[u8],
) -> Result<String, McpError> {
    use std::os::unix::fs::MetadataExt;
    let value = json!([
        SETTINGS_FORMAT,
        "project-settings-file",
        text,
        metadata.dev(),
        metadata.ino(),
        hex::encode(Sha256::digest(contents)),
    ]);
    let bytes = serde_json::to_vec(&value).map_err(|_| invalid("cannot encode project trust"))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

#[cfg(not(unix))]
fn settings_digest(
    _text: &str,
    _metadata: &std::fs::Metadata,
    _contents: &[u8],
) -> Result<String, McpError> {
    Err(invalid(
        "project settings trust is not supported on this platform",
    ))
}

fn safe_path(project: &Path) -> Result<&str, McpError> {
    let normalized: PathBuf = project.components().collect();
    if !project.is_absolute()
        || project.parent().is_none()
        || normalized.as_os_str() != project.as_os_str()
    {
        return Err(invalid(
            "project path must be absolute, normalized and not the filesystem root",
        ));
    }
    let text = project
        .to_str()
        .ok_or_else(|| invalid("project path is not UTF-8"))?;
    if !recode_tape::redact::scan(&json!(text)).is_empty() {
        return Err(invalid("project path contains credential-like text"));
    }
    Ok(text)
}

fn invalid(reason: &str) -> McpError {
    McpError::Config {
        server: "project-trust".into(),
        reason: reason.into(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn trust_is_scoped_to_the_canonical_path_and_can_be_revoked_after_removal() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let other = dir.path().join("other");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&other).unwrap();
        let project = project.canonicalize().unwrap();
        let other = other.canonicalize().unwrap();
        let store = ProjectTrust::new(dir.path().join("trust.json"));
        assert!(!store.is_trusted(&project).unwrap());
        assert_ne!(
            ProjectTrust::review_id(&project).unwrap(),
            ProjectTrust::review_id(&other).unwrap()
        );
        store.grant(&project).unwrap();
        assert!(store.is_trusted(&project).unwrap());
        assert!(!store.is_trusted(&other).unwrap());
        assert!(ProjectTrust::review_id(&project.join(".")).is_err());
        let reviewed = ProjectTrust::review_id(&project).unwrap();
        std::fs::rename(&project, dir.path().join("old-project")).unwrap();
        std::fs::create_dir(&project).unwrap();
        assert!(
            !store.is_trusted(&project).unwrap(),
            "a replacement inherited trust"
        );
        assert!(store.grant_reviewed(&project, &reviewed).is_err());
        assert!(!store.is_trusted(&project).unwrap());
        let current = ProjectTrust::review_id(&project).unwrap();
        store.grant_reviewed(&project, &current).unwrap();
        assert!(store.is_trusted(&project).unwrap());
        std::fs::remove_dir(&project).unwrap();
        assert!(store.is_trusted(&project).is_err());
        assert!(store.revoke(&project).unwrap());
        assert!(!store.revoke(&project).unwrap());
    }

    #[test]
    fn settings_trust_is_bound_to_the_exact_file_contents_and_kept_apart_from_mcp_trust() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let store = ProjectTrust::new(dir.path().join("trust.json"));
        let reviewed = br#"{"gate":{"hooks":[{"event":"Stop","command":"cargo check"}]}}"#;
        let changed = br#"{"gate":{"hooks":[{"event":"Stop","command":"cargo check "}]}}"#;

        let id = ProjectTrust::settings_review_id(&project, reviewed).unwrap();
        assert_ne!(id, ProjectTrust::review_id(&project).unwrap());
        assert_ne!(
            id,
            ProjectTrust::settings_review_id(&project, changed).unwrap()
        );
        assert!(!store.is_settings_trusted(&project, reviewed).unwrap());

        // A review of other contents does not authorize these.
        let stale = ProjectTrust::settings_review_id(&project, changed).unwrap();
        assert!(
            store
                .grant_settings_reviewed(&project, reviewed, &stale)
                .is_err()
        );
        assert!(!store.is_settings_trusted(&project, reviewed).unwrap());

        store
            .grant_settings_reviewed(&project, reviewed, &id)
            .unwrap();
        assert!(store.is_settings_trusted(&project, reviewed).unwrap());
        assert!(!store.is_settings_trusted(&project, changed).unwrap());
        assert!(
            !store.is_trusted(&project).unwrap(),
            "settings trust is not MCP trust"
        );

        store.grant(&project).unwrap();
        assert!(store.revoke_settings(&project).unwrap());
        assert!(!store.is_settings_trusted(&project, reviewed).unwrap());
        assert!(store.is_trusted(&project).unwrap(), "MCP trust is kept");

        store.grant_settings(&project, changed).unwrap();
        assert!(store.is_settings_trusted(&project, changed).unwrap());
    }

    #[test]
    fn the_settings_helper_resolves_the_directory_and_reads_the_persons_trust_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let recode_home = root.join("recode-home");
        let dirs = recode_core::paths::Dirs::resolve(|name| match name {
            "HOME" => Some(root.display().to_string()),
            "RECODE_HOME" => Some(recode_home.display().to_string()),
            _ => None,
        })
        .unwrap();
        let contents = b"{}";
        assert!(!project_settings_trusted(&dirs, &project.join("."), contents).unwrap());
        ProjectTrust::new(dirs.mcp_project_trust_file())
            .grant_settings(&project, contents)
            .unwrap();
        assert!(project_settings_trusted(&dirs, &project.join("."), contents).unwrap());
        assert!(project_settings_trusted(&dirs, &root.join("missing"), contents).is_err());
    }

    #[test]
    fn malformed_or_unsafe_stores_do_not_grant_trust() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap();
        let file = dir.path().join("trust.json");
        std::fs::write(&file, "{invalid private fixture").unwrap();
        let store = ProjectTrust::new(&file);
        assert!(store.is_trusted(&project).is_err());
        assert!(store.grant(&project).is_err());
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            "{invalid private fixture"
        );
        assert!(ProjectTrust::review_id(Path::new("relative")).is_err());
    }

    #[test]
    fn credential_like_project_paths_are_not_hashed_or_stored() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
        let project = dir.path().join(name);
        std::fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let file = dir.path().join("trust.json");
        let store = ProjectTrust::new(&file);
        assert!(ProjectTrust::review_id(&project).is_err());
        assert!(store.grant(&project).is_err());
        assert!(!file.exists());
    }

    #[test]
    fn symlinked_trust_file_is_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("trust.json");
        std::fs::write(&target, "unchanged").unwrap();
        symlink(&target, &link).unwrap();
        let store = ProjectTrust::new(link);
        assert!(store.is_trusted(&project).is_err());
        assert!(store.grant(&project).is_err());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "unchanged");
    }
}
