//! A small append-only phase journal. It deliberately contains no task or model text.

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const FORMAT: &str = "recode-swarm-progress@v1";
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Investigation,
    Build,
    Check,
    Compare,
    Review,
    Repair,
    Run,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Started,
    Finished,
    Failed,
    Complete,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    format: String,
    pub phase: Phase,
    pub status: Status,
}

pub struct Summary {
    pub records: Vec<Record>,
    pub active: Option<Phase>,
    pub complete: bool,
    /// A non-newline-terminated tail may have been interrupted before it was durable.
    pub incomplete_tail: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ProgressError {
    #[error("cannot read or write the phase journal: {0}")]
    Io(#[from] std::io::Error),
    #[error("the phase journal is malformed, unsupported, or too large")]
    Invalid,
    #[error("cannot preview the workspace: {0}")]
    Preview(String),
}

impl Coded for ProgressError {
    fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "swarm_progress_io",
            Self::Invalid => "swarm_progress_invalid",
            Self::Preview(_) => "swarm_preview_invalid",
        }
    }
}

/// A read-only preview of retained copies. This is not a resume or a verified checkpoint.
pub struct Preview {
    pub paths: Vec<String>,
    pub diff: String,
    pub truncated: bool,
}

/// Reconstruct a redacted diff even when the coordinator stopped before writing its report.
pub fn preview(workspace: &Path) -> Result<Preview, ProgressError> {
    // Require a valid journal first; an interrupted or torn final record remains acceptable.
    inspect(workspace)?;
    let changes =
        super::snapshot::changes_between(&workspace.join("base"), &workspace.join("work"))
            .map_err(ProgressError::Preview)?;
    let diff = crate::clean_text(&changes.diff)
        .map_err(|_| ProgressError::Preview("redaction failed".into()))?;
    Ok(Preview {
        paths: changes.paths,
        diff,
        truncated: changes.truncated,
    })
}

pub(super) struct Writer {
    file: File,
    path: PathBuf,
}

impl Writer {
    pub(super) fn create(workspace: &Path) -> Result<Self, ProgressError> {
        let path = workspace.join("progress.jsonl");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.sync_all()?;
        Ok(Self { file, path })
    }

    pub(super) fn record(&mut self, phase: Phase, status: Status) -> Result<(), ProgressError> {
        let record = Record {
            format: FORMAT.to_string(),
            phase,
            status,
        };
        let mut encoded = serde_json::to_vec(&record).map_err(|_| ProgressError::Invalid)?;
        encoded.push(b'\n');
        self.file.write_all(&encoded)?;
        self.file.sync_data()?;
        Ok(())
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

/// Inspect a workspace's journal without starting agents or replaying any effects.
pub fn inspect(workspace: &Path) -> Result<Summary, ProgressError> {
    let path = workspace.join("progress.jsonl");
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_BYTES {
        return Err(ProgressError::Invalid);
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(ProgressError::Invalid);
    }
    let incomplete_tail = !bytes.is_empty() && bytes.last() != Some(&b'\n');
    if incomplete_tail {
        let end = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |n| n + 1);
        bytes.truncate(end);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| ProgressError::Invalid)?;
    let mut records = Vec::new();
    let mut active = None;
    let mut complete = false;
    for line in text.lines() {
        let record: Record = serde_json::from_str(line).map_err(|_| ProgressError::Invalid)?;
        if record.format != FORMAT || complete {
            return Err(ProgressError::Invalid);
        }
        match (record.phase, record.status) {
            (Phase::Run, Status::Complete) if active.is_none() => complete = true,
            (Phase::Run, _) | (_, Status::Complete) => return Err(ProgressError::Invalid),
            (phase, Status::Started) if active.is_none() => active = Some(phase),
            (phase, Status::Finished | Status::Failed) if active == Some(phase) => active = None,
            _ => return Err(ProgressError::Invalid),
        }
        records.push(record);
    }
    Ok(Summary {
        records,
        active,
        complete,
        incomplete_tail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_phase_is_unknown_and_a_torn_tail_is_not_accepted_as_complete() {
        let temp = tempfile::tempdir().unwrap();
        let mut journal = Writer::create(temp.path()).unwrap();
        journal
            .record(Phase::Investigation, Status::Started)
            .unwrap();
        journal
            .record(Phase::Investigation, Status::Finished)
            .unwrap();
        journal.record(Phase::Build, Status::Started).unwrap();
        let summary = inspect(temp.path()).unwrap();
        assert_eq!(summary.active, Some(Phase::Build));
        assert!(!summary.complete);
        journal
            .file
            .write_all(b"{\"format\":\"recode-swarm")
            .unwrap();
        let torn = inspect(temp.path()).unwrap();
        assert!(torn.incomplete_tail);
        assert_eq!(torn.active, Some(Phase::Build));
    }

    #[test]
    fn invalid_order_does_not_claim_a_run_completed() {
        let temp = tempfile::tempdir().unwrap();
        let mut journal = Writer::create(temp.path()).unwrap();
        journal.record(Phase::Build, Status::Finished).unwrap();
        assert!(matches!(inspect(temp.path()), Err(ProgressError::Invalid)));
    }

    #[test]
    fn interrupted_run_can_preview_changes_without_replaying_any_action() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("base")).unwrap();
        std::fs::create_dir(temp.path().join("work")).unwrap();
        std::fs::write(temp.path().join("base/file"), "old\n").unwrap();
        std::fs::write(temp.path().join("work/file"), "new\n").unwrap();
        let mut journal = Writer::create(temp.path()).unwrap();
        journal.record(Phase::Build, Status::Started).unwrap();
        let preview = preview(temp.path()).unwrap();
        assert_eq!(preview.paths, vec!["file"]);
        assert!(preview.diff.contains("-old"));
        assert!(preview.diff.contains("+new"));
        assert_eq!(inspect(temp.path()).unwrap().active, Some(Phase::Build));
        assert_eq!(
            std::fs::read_to_string(temp.path().join("work/file")).unwrap(),
            "new\n"
        );
    }
}
