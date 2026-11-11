//! Which project MCP servers the person has approved.
//!
//! A project's settings file can name MCP servers. Starting one runs a program, or sends requests
//! to a URL, that the repository chose, so none of them starts until the person says yes. The
//! answer is stored per user in [`recode_core::paths::Dirs::mcp_approvals_file`] as the server's
//! fingerprint ([`crate::config::fingerprint`]). A definition whose fingerprint no longer matches
//! needs approval again.
//!
//! Approvals are kept per project root. The same name and definition in another checkout is a
//! different program as soon as its command is a relative path, so one project's approval never
//! covers another.
//!
//! ## File format (`recode-mcp-approvals@v1`)
//!
//! ```json
//! {
//!   "version": "recode-mcp-approvals@v1",
//!   "projects": {
//!     "/home/ada/work/app": {
//!       "db": { "fingerprint": "<64 hex>", "approved_ms": 1790000000000 }
//!     }
//!   }
//! }
//! ```
//!
//! ## Limits
//!
//! - Writers are not coordinated across processes. Each write replaces the file atomically, so the
//!   file is never half-written, but two `recode mcp approve` runs at the same instant can lose one
//!   of the two approvals.
//! - The project is identified by the path given, as text. A project reached through two different
//!   paths (a symlink) is two projects.

use crate::error::McpError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Version tag written to the approvals file.
pub const APPROVALS_VERSION: &str = "recode-mcp-approvals@v1";

/// One stored approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// The server's name in the project's settings.
    #[serde(skip)]
    pub server: String,
    /// The fingerprint that was approved.
    pub fingerprint: String,
    /// Milliseconds since the Unix epoch when it was approved.
    #[serde(default)]
    pub approved_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalsFile {
    #[serde(default)]
    version: String,
    #[serde(default)]
    projects: BTreeMap<String, BTreeMap<String, Approval>>,
}

/// The approvals file. Cheap to create; every operation reads the file afresh, so two handles on
/// the same path always agree.
#[derive(Clone, Debug)]
pub struct Approvals {
    path: PathBuf,
}

impl Approvals {
    /// Use the approvals file at `path`. Nothing is read or created until an operation runs.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Where the approvals are stored.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every approval stored for `project`, sorted by server name.
    pub fn list(&self, project: &Path) -> Result<Vec<Approval>, McpError> {
        let file = self.read()?;
        Ok(file
            .projects
            .get(&project_key(project))
            .map(|servers| {
                servers
                    .iter()
                    .map(|(name, approval)| Approval {
                        server: name.clone(),
                        ..approval.clone()
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Whether `server` is approved for `project` with exactly this fingerprint.
    pub fn is_approved(
        &self,
        project: &Path,
        server: &str,
        fingerprint: &str,
    ) -> Result<bool, McpError> {
        let file = self.read()?;
        Ok(file
            .projects
            .get(&project_key(project))
            .and_then(|servers| servers.get(server))
            .is_some_and(|approval| approval.fingerprint == fingerprint))
    }

    /// Record that the person approved `server` for `project` with this fingerprint. Replaces any
    /// earlier approval of the same name.
    pub fn approve(&self, project: &Path, server: &str, fingerprint: &str) -> Result<(), McpError> {
        let mut file = self.read()?;
        file.projects
            .entry(project_key(project))
            .or_default()
            .insert(
                server.to_string(),
                Approval {
                    server: String::new(),
                    fingerprint: fingerprint.to_string(),
                    approved_ms: now_ms(),
                },
            );
        self.write(&file)
    }

    /// Forget the approval of `server` for `project`. Returns whether there was one.
    pub fn revoke(&self, project: &Path, server: &str) -> Result<bool, McpError> {
        let mut file = self.read()?;
        let key = project_key(project);
        let Some(servers) = file.projects.get_mut(&key) else {
            return Ok(false);
        };
        let removed = servers.remove(server).is_some();
        if servers.is_empty() {
            file.projects.remove(&key);
        }
        if removed {
            self.write(&file)?;
        }
        Ok(removed)
    }

    fn read(&self) -> Result<ApprovalsFile, McpError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ApprovalsFile::default());
            }
            Err(error) => return Err(McpError::io(&self.path, error)),
        };
        if text.trim().is_empty() {
            return Ok(ApprovalsFile::default());
        }
        let file: ApprovalsFile = serde_json::from_str(&text)
            .map_err(|error| McpError::io(&self.path, format!("it is not valid JSON: {error}")))?;
        if file.version != APPROVALS_VERSION {
            // A file from a build this one does not know is not read as if it were empty: that
            // would let the next write throw away approvals the person gave.
            return Err(McpError::io(
                &self.path,
                format!(
                    "its version is `{}`, and this build reads `{APPROVALS_VERSION}`",
                    file.version
                ),
            ));
        }
        Ok(file)
    }

    fn write(&self, file: &ApprovalsFile) -> Result<(), McpError> {
        let body = ApprovalsFile {
            version: APPROVALS_VERSION.to_string(),
            projects: file
                .projects
                .iter()
                .map(|(project, servers)| (project.clone(), servers.clone()))
                .collect(),
        };
        let mut text =
            serde_json::to_string_pretty(&body).map_err(|error| McpError::io(&self.path, error))?;
        text.push('\n');
        write_atomic(&self.path, text.as_bytes(), None)
    }
}

fn project_key(project: &Path) -> String {
    project.to_string_lossy().into_owned()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Write `bytes` to `path` by writing a sibling temporary file and renaming it over `path`, so a
/// reader never sees half a file. `mode` sets the Unix permission bits of the new file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), McpError> {
    use std::io::Write;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent).map_err(|error| McpError::io(parent, error))?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let temp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let result = (|| {
        let mut handle = options.open(&temp)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            // `mode` on open is filtered by the umask and ignored when the file already existed.
            use std::os::unix::fs::PermissionsExt;
            handle.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        handle.write_all(bytes)?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&temp, path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(McpError::io(path, error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::Coded;

    fn store() -> (tempfile::TempDir, Approvals) {
        let dir = tempfile::tempdir().unwrap();
        let approvals = Approvals::new(dir.path().join("data").join("mcp-approvals.json"));
        (dir, approvals)
    }

    #[test]
    fn nothing_is_approved_before_anyone_says_so() {
        let (_dir, approvals) = store();
        let project = Path::new("/work/app");
        assert!(!approvals.is_approved(project, "db", "f1").unwrap());
        assert!(approvals.list(project).unwrap().is_empty());
        assert!(!approvals.revoke(project, "db").unwrap());
        assert!(
            !approvals.path().exists(),
            "reading must not create the file"
        );
    }

    #[test]
    fn an_approval_persists_and_is_tied_to_the_fingerprint() {
        let (_dir, approvals) = store();
        let project = Path::new("/work/app");
        approvals.approve(project, "db", "f1").unwrap();

        // A second handle on the same file sees it: the approval is on disk.
        let again = Approvals::new(approvals.path());
        assert!(again.is_approved(project, "db", "f1").unwrap());
        assert!(
            !again.is_approved(project, "db", "f2").unwrap(),
            "changed definition"
        );
        assert!(!again.is_approved(project, "other", "f1").unwrap());

        let listed = again.list(project).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].server, "db");
        assert_eq!(listed[0].fingerprint, "f1");
        assert!(listed[0].approved_ms > 0);
    }

    #[test]
    fn approvals_do_not_leak_between_projects() {
        let (_dir, approvals) = store();
        approvals
            .approve(Path::new("/work/app"), "db", "f1")
            .unwrap();
        assert!(
            !approvals
                .is_approved(Path::new("/work/evil"), "db", "f1")
                .unwrap()
        );
        assert!(approvals.list(Path::new("/work/evil")).unwrap().is_empty());
    }

    #[test]
    fn approving_again_replaces_and_revoking_removes() {
        let (_dir, approvals) = store();
        let project = Path::new("/work/app");
        approvals.approve(project, "db", "f1").unwrap();
        approvals.approve(project, "db", "f2").unwrap();
        approvals.approve(project, "web", "g1").unwrap();
        assert!(!approvals.is_approved(project, "db", "f1").unwrap());
        assert!(approvals.is_approved(project, "db", "f2").unwrap());
        let names: Vec<String> = approvals
            .list(project)
            .unwrap()
            .into_iter()
            .map(|a| a.server)
            .collect();
        assert_eq!(names, ["db", "web"]);

        assert!(approvals.revoke(project, "db").unwrap());
        assert!(!approvals.revoke(project, "db").unwrap());
        assert!(!approvals.is_approved(project, "db", "f2").unwrap());
        assert!(approvals.is_approved(project, "web", "g1").unwrap());
    }

    #[test]
    fn the_file_carries_its_version_and_no_stray_fields() {
        let (_dir, approvals) = store();
        approvals.approve(Path::new("/p"), "db", "f1").unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(approvals.path()).unwrap()).unwrap();
        assert_eq!(value["version"], APPROVALS_VERSION);
        assert_eq!(value["projects"]["/p"]["db"]["fingerprint"], "f1");
        assert!(value["projects"]["/p"]["db"].get("server").is_none());
    }

    #[test]
    fn a_damaged_or_foreign_file_is_an_error_not_an_empty_list() {
        let (_dir, approvals) = store();
        std::fs::create_dir_all(approvals.path().parent().unwrap()).unwrap();
        std::fs::write(approvals.path(), "{ not json").unwrap();
        let error = approvals
            .is_approved(Path::new("/p"), "db", "f")
            .unwrap_err();
        assert_eq!(error.code(), "mcp_io");
        assert!(approvals.approve(Path::new("/p"), "db", "f").is_err());
        assert_eq!(
            std::fs::read_to_string(approvals.path()).unwrap(),
            "{ not json",
            "a file we could not read is left as it was"
        );

        std::fs::write(
            approvals.path(),
            r#"{"version":"recode-mcp-approvals@v9","projects":{}}"#,
        )
        .unwrap();
        let error = approvals.list(Path::new("/p")).unwrap_err();
        assert!(error.to_string().contains("v9"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_applies_the_mode_and_leaves_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("secret.json");
        write_atomic(&path, b"one", Some(0o600)).unwrap();
        write_atomic(&path, b"two", Some(0o600)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["secret.json"]);
    }
}
