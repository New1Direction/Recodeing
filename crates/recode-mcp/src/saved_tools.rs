//! The tool list each server gave last time, so its tools can be offered before it runs.
//!
//! One file per project and server in [`recode_core::paths::Dirs::cache`]. A saved list decides
//! nothing about permission: trust and approval are checked as always, and before a call is sent
//! the running server must describe the tool exactly as the saved list did.
//!
//! ## File format (`recode-mcp-tools@v1`)
//!
//! `{version, project, server, fingerprint, saved_ms, tools}`, where `tools` is what `tools/list`
//! returned after `include_tools`.
//!
//! ## Limits
//!
//! - A list counts for [`MAX_AGE`] and only for the definition it came from
//!   ([`crate::config::fingerprint`]). Within that time a tool the server has gained since is not
//!   offered until something starts the server.
//! - It is a cache. A file that is missing, damaged, old or too large means that the server starts
//!   at once, as it does the first time.

use crate::approval::write_atomic;
use crate::client::ToolInfo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const VERSION: &str = "recode-mcp-tools@v1";
/// How long a list is used without asking the server again.
pub const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct SavedFile {
    version: String,
    project: String,
    server: String,
    fingerprint: String,
    saved_ms: u64,
    tools: Vec<ToolInfo>,
}

/// The folder of saved lists. Cheap to clone; nothing is read or created until it is used.
#[derive(Clone, Debug)]
pub struct SavedTools {
    dir: PathBuf,
}

impl SavedTools {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn file(&self, project: &Path, server: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(project.to_string_lossy().as_bytes());
        hasher.update([0]);
        hasher.update(server.as_bytes());
        self.dir
            .join(format!("{}.json", hex::encode(hasher.finalize())))
    }

    /// Blocking. The list saved for this server with this definition, if it is recent and names
    /// at least one tool.
    pub(crate) fn read(
        &self,
        project: &Path,
        server: &str,
        fingerprint: &str,
    ) -> Option<Vec<ToolInfo>> {
        let mut text = String::new();
        std::fs::File::open(self.file(project, server))
            .ok()?
            .take(MAX_BYTES)
            .read_to_string(&mut text)
            .ok()?;
        let saved: SavedFile = serde_json::from_str(&text).ok()?;
        // A time in the future is a clock that was wrong, so the age is not known.
        let age = now_ms().checked_sub(saved.saved_ms)?;
        (saved.version == VERSION
            && saved.project == project.to_string_lossy()
            && saved.server == server
            && saved.fingerprint == fingerprint
            && u128::from(age) < MAX_AGE.as_millis()
            && !saved.tools.is_empty())
        .then_some(saved.tools)
    }

    /// Blocking. Replaces what was saved for this server. A list that cannot be saved costs one
    /// start at the beginning of the next conversation, so a failure is only logged.
    pub(crate) fn write(
        &self,
        project: &Path,
        server: &str,
        fingerprint: &str,
        tools: Vec<ToolInfo>,
    ) {
        let saved = SavedFile {
            version: VERSION.into(),
            project: project.to_string_lossy().into_owned(),
            server: server.into(),
            fingerprint: fingerprint.into(),
            saved_ms: now_ms(),
            tools,
        };
        let done = serde_json::to_vec(&saved)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                if bytes.len() as u64 >= MAX_BYTES {
                    return Err("it is too large".into());
                }
                write_atomic(&self.file(project, server), &bytes, Some(0o600))
                    .map_err(|error| error.to_string())
            });
        if let Err(reason) = done {
            tracing::warn!(server, "the MCP tool list was not saved: {reason}");
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> ToolInfo {
        ToolInfo {
            name: name.into(),
            input_schema: serde_json::json!({"type": "object"}),
            ..ToolInfo::default()
        }
    }

    #[test]
    fn a_list_counts_only_for_its_project_server_definition_and_day() {
        let dir = tempfile::tempdir().unwrap();
        let saved = SavedTools::new(dir.path().join("mcp-tools"));
        let (here, there) = (Path::new("/work/app"), Path::new("/work/other"));
        assert!(saved.read(here, "db", "f1").is_none());
        saved.write(here, "db", "f1", vec![tool("query")]);
        assert_eq!(saved.read(here, "db", "f1").unwrap(), [tool("query")]);
        assert!(saved.read(here, "db", "f2").is_none(), "another definition");
        assert!(saved.read(there, "db", "f1").is_none(), "another project");
        assert!(saved.read(here, "db2", "f1").is_none(), "another server");

        let file = saved.file(here, "db");
        let change = |change: &dyn Fn(&mut SavedFile)| {
            let mut text: SavedFile =
                serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            change(&mut text);
            std::fs::write(&file, serde_json::to_vec(&text).unwrap()).unwrap();
            saved.read(here, "db", "f1")
        };
        let day = MAX_AGE.as_millis() as u64;
        assert!(change(&|f| f.saved_ms = now_ms() - day + 60_000).is_some());
        assert!(change(&|f| f.saved_ms = now_ms() - day).is_none(), "old");
        assert!(change(&|f| f.saved_ms = now_ms() + 60_000).is_none());
        assert!(change(&|f| f.saved_ms = now_ms()).is_some());
        assert!(change(&|f| f.version = "v2".into()).is_none());
        std::fs::write(&file, "{").unwrap();
        assert!(saved.read(here, "db", "f1").is_none(), "damaged");
        saved.write(here, "db", "f1", Vec::new());
        assert!(saved.read(here, "db", "f1").is_none(), "nothing to offer");
    }
}
