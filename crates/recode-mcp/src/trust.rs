//! Optional trust for loading project-origin MCP settings, separate from server approval.
//!
//! Trust covers a canonical directory path, its observed filesystem identity, and MCP settings
//! only. It does not approve any server, bind the directory's contents, or cover hooks, rack
//! tools, pedals or other project settings.
//! A server still needs its own definition-bound approval. This store uses the same hardened
//! atomic file format as [`Approvals`], but a separate file and a fixed entry name.
//!
//! ## Limits
//!
//! Directory device and inode values are not proof of content identity and can be reused by a
//! filesystem. Checks can race with path replacement. Moving or replacing a project can require
//! trust again. Trust is currently Unix-only.
//! Concurrent writers are not coordinated, and the local file is not authenticated against
//! other code running as the same user. Credential detection is incomplete. Revocation cannot
//! undo requests already sent or stop an already running server.

use crate::{Approvals, McpError};
use serde_json::json;
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const TRUST_ENTRY: &str = "project-mcp-settings";
#[cfg(unix)]
const FORMAT: &str = "recode-mcp-project-trust@v1";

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
        let text = safe_path(project)?;
        let canonical = std::fs::canonicalize(project)
            .map_err(|_| invalid("project directory cannot be resolved"))?;
        let metadata = std::fs::metadata(&canonical)
            .map_err(|_| invalid("project directory cannot be inspected"))?;
        if canonical.as_os_str() != project.as_os_str() || !metadata.is_dir() {
            return Err(invalid("project must be an existing canonical directory"));
        }
        trust_digest(text, &metadata)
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
