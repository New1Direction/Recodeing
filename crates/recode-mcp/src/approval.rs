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
//! A file that is damaged approves nothing, and nothing is written over it. The dashboard can set it
//! aside ([`stores`]).
//!
//! ## Limits
//!
//! - An approval and a revocation at the same moment wait for each other, also in two processes
//!   ([`StateFile::hold`]). A Recodeing up to 1.31.0 does not wait.
//! - On a file system that has no locks nothing can be approved or revoked. Both end with an error.
//! - The project is identified by the path given, as text. A project reached through two different
//!   paths (a symlink) is two projects.

use crate::error::McpError;
use recode_core::paths::Dirs;
use recode_ext::state_file::{Held, StateFile, Store};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Version tag written to the approvals file.
pub const APPROVALS_VERSION: &str = "recode-mcp-approvals@v1";
const MAX_APPROVAL_BYTES: u64 = 4 * 1024 * 1024;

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

/// The two files that hold approvals, to set aside when they are damaged. Nothing is approved then.
pub fn stores(dirs: &Dirs) -> [Store; 2] {
    let store = |what, path| Store::of::<ApprovalsFile>(what, StateFile::private(path));
    [
        store("the MCP servers you approved", dirs.mcp_approvals_file()),
        store("the projects you trust", dirs.mcp_project_trust_file()),
    ]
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
        let _held = self.hold()?;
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
        let _held = self.hold()?;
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

    fn hold(&self) -> Result<Held, McpError> {
        let held = StateFile::private(&self.path).hold();
        held.map_err(|error| McpError::io(&self.path, error))
    }

    fn read(&self) -> Result<ApprovalsFile, McpError> {
        use std::io::Read;
        let metadata = match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ApprovalsFile::default());
            }
            Err(error) => return Err(McpError::io(&self.path, error)),
        };
        if !metadata.file_type().is_file() || metadata.len() > MAX_APPROVAL_BYTES {
            return Err(McpError::io(
                &self.path,
                "approval file is not a regular file or is too large",
            ));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = options
            .open(&self.path)
            .map_err(|error| McpError::io(&self.path, error))?;
        let opened = file
            .metadata()
            .map_err(|error| McpError::io(&self.path, error))?;
        if !opened.is_file() || opened.len() > MAX_APPROVAL_BYTES {
            return Err(McpError::io(
                &self.path,
                "approval file is not a regular file or is too large",
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_APPROVAL_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| McpError::io(&self.path, error))?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_APPROVAL_BYTES {
            return Err(McpError::io(&self.path, "approval file is too large"));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| McpError::io(&self.path, "approval file is not UTF-8"))?;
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
        // Project paths and server names are JSON keys, so inspect them explicitly: the common
        // redactor deliberately does not rewrite object keys. Refuse rather than collapse distinct
        // names to one redaction marker or write a recognized secret back to disk.
        let clean = |text: &str| recode_tape::redact::redact_string(text).0 == text;
        if !body.projects.iter().all(|(project, servers)| {
            clean(project)
                && servers
                    .iter()
                    .all(|(name, approval)| clean(name) && clean(&approval.fingerprint))
        }) {
            return Err(McpError::Io {
                path: recode_tape::redact::redact_string(&self.path.to_string_lossy()).0,
                reason: "approval data contains credential-like text".into(),
            });
        }
        let mut text =
            serde_json::to_string_pretty(&body).map_err(|error| McpError::io(&self.path, error))?;
        text.push('\n');
        if u64::try_from(text.len()).unwrap_or(u64::MAX) > MAX_APPROVAL_BYTES {
            return Err(McpError::io(
                &self.path,
                "approval file would exceed its size limit",
            ));
        }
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

/// Puts `bytes` at `path` in one step, making its folder if needed. `mode` sets the Unix permission
/// bits of the new file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), McpError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|error| McpError::io(parent, error))?;
    recode_ext::state_file::replace(path, bytes, mode).map_err(|error| McpError::io(path, error))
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
    fn an_approval_does_not_bring_back_what_is_revoked_at_the_same_moment() {
        let (_dir, approvals) = store();
        let project = Path::new("/work/app");
        for round in 0..100 {
            approvals.approve(project, "old", "f1").unwrap();
            let start = std::sync::Barrier::new(2);
            let new = format!("new-{round}");
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    approvals.approve(project, &new, "g1").unwrap();
                });
                scope.spawn(|| {
                    start.wait();
                    approvals.revoke(project, "old").unwrap();
                });
            });
            let holds = |server, id| approvals.is_approved(project, server, id).unwrap();
            assert!(!holds("old", "f1"), "round {round}: it is approved again");
            assert!(holds(&new, "g1"), "round {round}: the approval is lost");
        }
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

    #[test]
    fn writing_refuses_credential_like_names_and_preserves_existing_data() {
        let (_dir, approvals) = store();
        let secret = format!("ghp_{}", "a".repeat(36));
        let error = approvals
            .approve(Path::new("/work"), &secret, "f1")
            .unwrap_err();
        assert!(!error.to_string().contains(&secret));
        assert!(!approvals.path().exists());

        std::fs::create_dir_all(approvals.path().parent().unwrap()).unwrap();
        let previous = serde_json::json!({
            "version": APPROVALS_VERSION,
            "projects": {
                (format!("/work/{secret}")): {"db": {"fingerprint":"f1","approved_ms":1}}
            }
        })
        .to_string();
        std::fs::write(approvals.path(), &previous).unwrap();
        let error = approvals
            .approve(Path::new("/safe"), "db", "f2")
            .unwrap_err();
        assert!(!error.to_string().contains(&secret));
        assert_eq!(std::fs::read_to_string(approvals.path()).unwrap(), previous);
    }

    #[test]
    fn oversized_and_nonregular_approval_files_fail_closed() {
        let (_dir, approvals) = store();
        std::fs::create_dir_all(approvals.path()).unwrap();
        assert!(approvals.list(Path::new("/work")).is_err());
        assert!(approvals.approve(Path::new("/work"), "db", "f1").is_err());
        assert!(approvals.path().is_dir());
        std::fs::remove_dir(approvals.path()).unwrap();
        let file = std::fs::File::create(approvals.path()).unwrap();
        file.set_len(MAX_APPROVAL_BYTES + 1).unwrap();
        assert!(approvals.list(Path::new("/work")).is_err());
        assert!(approvals.approve(Path::new("/work"), "db", "f1").is_err());
        assert_eq!(
            std::fs::metadata(approvals.path()).unwrap().len(),
            MAX_APPROVAL_BYTES + 1
        );
    }

    #[test]
    fn an_oversized_update_does_not_replace_the_existing_approval_file() {
        let (_dir, approvals) = store();
        approvals.approve(Path::new("/work"), "db", "f1").unwrap();
        let previous = std::fs::read(approvals.path()).unwrap();
        let oversized = "x".repeat(MAX_APPROVAL_BYTES as usize);
        assert!(
            approvals
                .approve(Path::new("/work"), &oversized, "f2")
                .is_err()
        );
        assert_eq!(std::fs::read(approvals.path()).unwrap(), previous);
        assert!(
            approvals
                .is_approved(Path::new("/work"), "db", "f1")
                .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn approval_file_symlinks_are_not_followed_or_replaced() {
        use std::os::unix::fs::symlink;

        let (dir, approvals) = store();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        std::fs::create_dir_all(approvals.path().parent().unwrap()).unwrap();
        symlink(&victim, approvals.path()).unwrap();
        assert!(approvals.list(Path::new("/work")).is_err());
        assert!(approvals.approve(Path::new("/work"), "db", "f1").is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(
            std::fs::symlink_metadata(approvals.path())
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_never_follows_a_preexisting_temp_or_target_symlink() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        let target = dir.path().join("approvals.json");
        let predictable_temp = dir
            .path()
            .join(format!(".approvals.json.{}.tmp", std::process::id()));
        symlink(&victim, &predictable_temp).unwrap();
        symlink(&victim, &target).unwrap();
        write_atomic(&target, b"new data", Some(0o600)).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new data");
        assert!(
            std::fs::symlink_metadata(&predictable_temp)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::symlink_metadata(&target)
                .unwrap()
                .file_type()
                .is_file()
        );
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

    #[test]
    fn a_damaged_file_can_be_set_aside_and_nothing_is_approved_then() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            home: dir.path().to_path_buf(),
            config: dir.path().join("config"),
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
        };
        let project = Path::new("/p");
        for file in [dirs.mcp_approvals_file(), dirs.mcp_project_trust_file()] {
            let approvals = Approvals::new(&file);
            approvals.approve(project, "db", "f").unwrap();
            let stores = stores(&dirs);
            let store = stores.iter().find(|store| store.path() == file).unwrap();
            assert!(store.damage().is_none());
            std::fs::write(&file, "{ not json").unwrap();
            assert!(store.damage().is_some());
            let moved = store.set_aside().unwrap().unwrap();
            assert_eq!(std::fs::read_to_string(moved).unwrap(), "{ not json");
            assert!(!approvals.is_approved(project, "db", "f").unwrap());
            approvals.approve(project, "db", "f").unwrap();
        }
    }
}
