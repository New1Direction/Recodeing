//! A small append-only phase journal. It deliberately contains no task or model text.

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const FORMAT: &str = "recode-swarm-progress@v1";
const MAX_BYTES: u64 = 64 * 1024;
const LEGACY_SUMMARY_FORMAT: &str = "recode-swarm-summary@v1";
const SUMMARY_FORMAT: &str = "recode-swarm-summary@v2";
const MAX_SUMMARY_BYTES: u64 = 8 * 1024;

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

/// Counts observed for a completed role. A tool error may cover an entire worker batch.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleSummary {
    pub tool_errors: usize,
    pub worker_statuses_observed: usize,
    pub worker_statuses_omitted: usize,
}

impl From<&super::RoleReport> for RoleSummary {
    fn from(report: &super::RoleReport) -> Self {
        Self {
            tool_errors: report.tool_errors,
            worker_statuses_observed: report
                .worker_statuses
                .len()
                .saturating_add(report.worker_statuses_omitted),
            worker_statuses_omitted: report.worker_statuses_omitted,
        }
    }
}

/// The latest explicitly requested check, without its command or output.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckSummary {
    pub is_error: bool,
    pub completed: bool,
    pub stale: bool,
    /// A retained host-check input copy, if this run recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_stage: Option<CheckedSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckedSnapshot {
    Initial,
    Recheck,
}

impl CheckedSnapshot {
    pub(super) fn directory(self) -> &'static str {
        match self {
            Self::Initial => "check-reference",
            Self::Recheck => "check-after-repair-reference",
        }
    }
}

impl From<&super::CheckReport> for CheckSummary {
    fn from(report: &super::CheckReport) -> Self {
        Self {
            is_error: report.is_error,
            completed: report.completed,
            stale: report.stale,
            snapshot_stage: report.snapshot_stage,
        }
    }
}

/// Content-free observations from a completed run, not an authenticated record or a replay log.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSummary {
    format: String,
    pub investigator: RoleSummary,
    pub test_scout: RoleSummary,
    pub builder: RoleSummary,
    #[serde(deserialize_with = "required_option")]
    pub first_review: Option<RoleSummary>,
    pub reviewer: RoleSummary,
    #[serde(deserialize_with = "required_option")]
    pub check: Option<CheckSummary>,
}

fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

impl RunSummary {
    pub(super) fn from_reports(
        investigator: &super::RoleReport,
        test_scout: &super::RoleReport,
        builder: &super::RoleReport,
        first_review: Option<&super::RoleReport>,
        reviewer: &super::RoleReport,
        check: Option<&super::CheckReport>,
    ) -> Self {
        Self {
            format: SUMMARY_FORMAT.into(),
            investigator: investigator.into(),
            test_scout: test_scout.into(),
            builder: builder.into(),
            first_review: first_review.map(Into::into),
            reviewer: reviewer.into(),
            check: check.map(Into::into),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProgressError {
    #[error("cannot read or write swarm progress data: {0}")]
    Io(#[from] std::io::Error),
    #[error("the swarm progress data is malformed, unsupported, or too large")]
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

/// Store only bounded counts and check flags, even when conversations are not saved.
pub(super) fn write_summary(workspace: &Path, summary: &RunSummary) -> Result<(), ProgressError> {
    let encoded = serde_json::to_vec(summary).map_err(|_| ProgressError::Invalid)?;
    if encoded.len() as u64 > MAX_SUMMARY_BYTES {
        return Err(ProgressError::Invalid);
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(workspace.join("summary.json"))?;
    file.write_all(&encoded)?;
    file.sync_all()?;
    Ok(())
}

/// Read one local record through a pinned workspace directory and reject observed file changes.
/// A missing final file is distinct from an unreadable, linked, or changing one.
pub(super) fn read_workspace_file(
    workspace: &Path,
    name: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, ProgressError> {
    // Preserve the existing ability to inspect a workspace reached through a directory symlink.
    let resolved = fs::canonicalize(workspace)?;
    let directory = recode_ffi::open_directory(&resolved).map_err(|_| ProgressError::Invalid)?;
    let file = match recode_ffi::open_regular_beneath(&directory, Path::new(name)) {
        Ok(file) => file,
        Err(recode_ffi::NativeError::Native { os_error, .. })
            if os_error != 0
                && std::io::Error::from_raw_os_error(os_error).kind()
                    == std::io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(_) => return Err(ProgressError::Invalid),
    };
    let (bytes, _) = super::snapshot::read_open_with_metadata(file, max_bytes)
        .map_err(|_| ProgressError::Invalid)?;
    Ok(Some(bytes))
}

/// Read an optional, unauthenticated summary without checking the journal.
/// Callers must inspect the journal before treating it as a completed run; older or interrupted
/// runs may have no summary, or may have one written before the completion record.
pub fn read_summary(workspace: &Path) -> Result<Option<RunSummary>, ProgressError> {
    let Some(bytes) = read_workspace_file(workspace, "summary.json", MAX_SUMMARY_BYTES)? else {
        return Ok(None);
    };
    let summary: RunSummary = serde_json::from_slice(&bytes).map_err(|_| ProgressError::Invalid)?;
    let roles = [
        Some(&summary.investigator),
        Some(&summary.test_scout),
        Some(&summary.builder),
        summary.first_review.as_ref(),
        Some(&summary.reviewer),
    ];
    if !matches!(
        summary.format.as_str(),
        SUMMARY_FORMAT | LEGACY_SUMMARY_FORMAT
    ) || (summary.format == LEGACY_SUMMARY_FORMAT
        && summary
            .check
            .as_ref()
            .is_some_and(|check| check.snapshot_stage.is_some()))
        || roles
            .into_iter()
            .flatten()
            .any(|role| role.worker_statuses_omitted > role.worker_statuses_observed)
    {
        return Err(ProgressError::Invalid);
    }
    Ok(Some(summary))
}

/// Inspect a workspace's journal without starting agents or replaying any effects.
pub fn inspect(workspace: &Path) -> Result<Summary, ProgressError> {
    let mut bytes = read_workspace_file(workspace, "progress.jsonl", MAX_BYTES)?
        .ok_or_else(|| ProgressError::Io(std::io::Error::from(std::io::ErrorKind::NotFound)))?;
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
    let mut terminal_failure = false;
    let mut built = false;
    let mut reviewed_after_change = false;
    for line in text.lines() {
        let record: Record = serde_json::from_str(line).map_err(|_| ProgressError::Invalid)?;
        if record.format != FORMAT || complete {
            return Err(ProgressError::Invalid);
        }
        match (record.phase, record.status) {
            (Phase::Run, Status::Complete)
                if active.is_none() && !terminal_failure && built && reviewed_after_change =>
            {
                complete = true;
            }
            (Phase::Run, _) | (_, Status::Complete) => return Err(ProgressError::Invalid),
            (phase, Status::Started) if active.is_none() => active = Some(phase),
            (phase, Status::Finished) if active == Some(phase) => {
                active = None;
                match phase {
                    Phase::Build => {
                        built = true;
                        reviewed_after_change = false;
                    }
                    Phase::Repair => reviewed_after_change = false,
                    Phase::Review if built => reviewed_after_change = true,
                    _ => {}
                }
            }
            (phase, Status::Failed) if active == Some(phase) => {
                active = None;
                // Checks may fail and still be reviewed or repaired; other failed phases stop the run.
                if phase != Phase::Check {
                    terminal_failure = true;
                }
            }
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

    fn role_summary() -> RoleSummary {
        RoleSummary {
            tool_errors: 1,
            worker_statuses_observed: 3,
            worker_statuses_omitted: 1,
        }
    }

    fn finish(journal: &mut Writer, phase: Phase) {
        journal.record(phase, Status::Started).unwrap();
        journal.record(phase, Status::Finished).unwrap();
    }

    #[test]
    fn summary_is_optional_bounded_and_rejects_unrecognized_content() {
        let temp = tempfile::tempdir().unwrap();
        assert!(read_summary(temp.path()).unwrap().is_none());
        let summary = RunSummary {
            format: SUMMARY_FORMAT.into(),
            investigator: role_summary(),
            test_scout: role_summary(),
            builder: role_summary(),
            first_review: None,
            reviewer: role_summary(),
            check: Some(CheckSummary {
                is_error: false,
                completed: true,
                stale: false,
                snapshot_stage: Some(CheckedSnapshot::Initial),
            }),
        };
        write_summary(temp.path(), &summary).unwrap();
        assert_eq!(
            read_summary(temp.path())
                .unwrap()
                .unwrap()
                .builder
                .tool_errors,
            1
        );
        assert!(write_summary(temp.path(), &summary).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(temp.path().join("summary.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        let path = temp.path().join("summary.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut legacy = value.clone();
        legacy["format"] = serde_json::json!(LEGACY_SUMMARY_FORMAT);
        legacy["check"]
            .as_object_mut()
            .unwrap()
            .remove("snapshot_stage");
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(
            read_summary(temp.path())
                .unwrap()
                .unwrap()
                .check
                .unwrap()
                .snapshot_stage
                .is_none()
        );
        legacy["check"]["snapshot_stage"] = serde_json::json!("initial");
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(matches!(
            read_summary(temp.path()),
            Err(ProgressError::Invalid)
        ));
        for field in ["first_review", "check"] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            fs::write(&path, serde_json::to_vec(&missing).unwrap()).unwrap();
            assert!(matches!(
                read_summary(temp.path()),
                Err(ProgressError::Invalid)
            ));
        }
        value["extra"] = serde_json::json!("untrusted text");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(matches!(
            read_summary(temp.path()),
            Err(ProgressError::Invalid)
        ));
        fs::write(&path, vec![b'x'; MAX_SUMMARY_BYTES as usize + 1]).unwrap();
        assert!(matches!(
            read_summary(temp.path()),
            Err(ProgressError::Invalid)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn summary_never_reads_a_symlink() {
        let temp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("elsewhere", temp.path().join("summary.json")).unwrap();
        assert!(matches!(
            read_summary(temp.path()),
            Err(ProgressError::Invalid)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn hardlinked_summary_is_not_treated_as_completed_run_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let summary = RunSummary {
            format: SUMMARY_FORMAT.into(),
            investigator: role_summary(),
            test_scout: role_summary(),
            builder: role_summary(),
            first_review: None,
            reviewer: role_summary(),
            check: None,
        };
        write_summary(temp.path(), &summary).unwrap();
        fs::hard_link(temp.path().join("summary.json"), temp.path().join("alias")).unwrap();
        assert!(read_summary(temp.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn hardlinked_progress_is_not_treated_as_completed_run_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let mut journal = Writer::create(temp.path()).unwrap();
        finish(&mut journal, Phase::Build);
        finish(&mut journal, Phase::Review);
        journal.record(Phase::Run, Status::Complete).unwrap();
        assert!(inspect(temp.path()).unwrap().complete);
        fs::hard_link(
            temp.path().join("progress.jsonl"),
            temp.path().join("alias"),
        )
        .unwrap();
        assert!(inspect(temp.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn inspection_accepts_a_workspace_directory_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut journal = Writer::create(&workspace).unwrap();
        finish(&mut journal, Phase::Build);
        finish(&mut journal, Phase::Review);
        journal.record(Phase::Run, Status::Complete).unwrap();
        let alias = temp.path().join("workspace-link");
        std::os::unix::fs::symlink(&workspace, &alias).unwrap();
        assert!(inspect(&alias.join(".")).unwrap().complete);
        assert!(read_summary(&alias).unwrap().is_none());
    }

    #[test]
    fn missing_workspace_is_not_mistaken_for_a_missing_summary() {
        let temp = tempfile::tempdir().unwrap();
        assert!(read_summary(&temp.path().join("missing")).is_err());
    }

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
    fn failed_non_check_phase_cannot_be_followed_by_a_completed_run() {
        for failed in [
            Phase::Investigation,
            Phase::Build,
            Phase::Compare,
            Phase::Review,
            Phase::Repair,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let mut journal = Writer::create(temp.path()).unwrap();
            journal.record(failed, Status::Started).unwrap();
            journal.record(failed, Status::Failed).unwrap();
            assert!(!inspect(temp.path()).unwrap().complete);
            journal.record(Phase::Run, Status::Complete).unwrap();
            assert!(matches!(inspect(temp.path()), Err(ProgressError::Invalid)));
        }
    }

    #[test]
    fn completion_requires_a_build_and_a_review_after_the_last_change() {
        let sequences: &[&[Phase]] = &[
            &[],
            &[Phase::Build],
            &[Phase::Review, Phase::Build],
            &[Phase::Build, Phase::Review, Phase::Repair],
            &[Phase::Build, Phase::Review, Phase::Build],
        ];
        for phases in sequences {
            let temp = tempfile::tempdir().unwrap();
            let mut journal = Writer::create(temp.path()).unwrap();
            for phase in *phases {
                journal.record(*phase, Status::Started).unwrap();
                journal.record(*phase, Status::Finished).unwrap();
            }
            journal.record(Phase::Run, Status::Complete).unwrap();
            assert!(matches!(inspect(temp.path()), Err(ProgressError::Invalid)));
        }
    }

    #[test]
    fn a_failed_check_can_be_recorded_in_a_completed_run() {
        let temp = tempfile::tempdir().unwrap();
        let mut journal = Writer::create(temp.path()).unwrap();
        finish(&mut journal, Phase::Build);
        journal.record(Phase::Check, Status::Started).unwrap();
        journal.record(Phase::Check, Status::Failed).unwrap();
        finish(&mut journal, Phase::Review);
        journal.record(Phase::Run, Status::Complete).unwrap();
        assert!(inspect(temp.path()).unwrap().complete);
    }

    #[test]
    fn a_failed_check_can_be_followed_by_a_successful_recheck() {
        let temp = tempfile::tempdir().unwrap();
        let mut journal = Writer::create(temp.path()).unwrap();
        finish(&mut journal, Phase::Build);
        journal.record(Phase::Check, Status::Started).unwrap();
        journal.record(Phase::Check, Status::Failed).unwrap();
        finish(&mut journal, Phase::Review);
        finish(&mut journal, Phase::Repair);
        finish(&mut journal, Phase::Check);
        finish(&mut journal, Phase::Review);
        journal.record(Phase::Run, Status::Complete).unwrap();
        assert!(inspect(temp.path()).unwrap().complete);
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
