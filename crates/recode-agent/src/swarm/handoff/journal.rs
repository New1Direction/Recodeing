//! The journal of an application attempt: writing a record, and reading what an attempt did.

use super::{HandoffError, JOURNAL_FORMAT, JOURNAL_NAME, MAX_JOURNAL, clean_path, invalid};
use crate::swarm::{progress, restricted_path, snapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
}

pub(super) fn record(
    file: &mut File,
    event: &str,
    plan_id: Option<&str>,
    project: Option<&str>,
    path: Option<&str>,
) -> Result<(), HandoffError> {
    let entry = Record {
        format: JOURNAL_FORMAT.into(),
        event: event.into(),
        plan_id: plan_id.map(str::to_owned),
        project: project.map(str::to_owned),
        path: path.map(str::to_owned),
    };
    let mut bytes =
        serde_json::to_vec(&entry).map_err(|_| invalid("cannot encode application journal"))?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Read-only state of an application attempt. An unfinished or torn journal is never replayed.
#[derive(Serialize)]
pub struct ApplyStatus {
    pub plan_id: Option<String>,
    pub project: Option<String>,
    pub applied: Vec<String>,
    pub active: Option<String>,
    pub complete: bool,
    pub incomplete_tail: bool,
}

pub fn inspect(workspace: &Path) -> Result<Option<ApplyStatus>, HandoffError> {
    let mut bytes = match progress::read_workspace_file(workspace, JOURNAL_NAME, MAX_JOURNAL) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        Err(progress::ProgressError::Io(error)) => return Err(error.into()),
        Err(_) => return Err(invalid("application journal is not safely readable")),
    };
    let incomplete_tail = !bytes.is_empty() && bytes.last() != Some(&b'\n');
    if incomplete_tail {
        bytes.truncate(
            bytes
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |i| i + 1),
        );
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid application journal"))?;
    let mut status: Option<ApplyStatus> = None;
    let mut seen = HashSet::new();
    for line in text.lines() {
        let item: Record =
            serde_json::from_str(line).map_err(|_| invalid("invalid application journal"))?;
        if item.format != JOURNAL_FORMAT {
            return Err(invalid("unsupported application journal"));
        }
        match (item.event.as_str(), &mut status) {
            ("started", None) if item.path.is_none() => {
                let id = item.plan_id.ok_or_else(|| invalid("missing plan ID"))?;
                let project = item
                    .project
                    .ok_or_else(|| invalid("missing project path"))?;
                if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid("invalid plan ID"));
                }
                if !Path::new(&project).is_absolute() {
                    return Err(invalid("invalid application project path"));
                }
                clean_path(Path::new(&project))?;
                status = Some(ApplyStatus {
                    plan_id: Some(id),
                    project: Some(project),
                    applied: Vec::new(),
                    active: None,
                    complete: false,
                    incomplete_tail,
                });
            }
            ("file_started", Some(state))
                if !state.complete
                    && state.active.is_none()
                    && item.plan_id.is_none()
                    && item.project.is_none() =>
            {
                let path = item
                    .path
                    .ok_or_else(|| invalid("missing application path"))?;
                if snapshot::safe_relative(Path::new(&path)).as_deref() != Some(path.as_str())
                    || restricted_path(Path::new(&path))
                    || !seen.insert(path.clone())
                {
                    return Err(invalid("invalid application path"));
                }
                state.active = Some(path);
            }
            ("file_finished", Some(state))
                if !state.complete
                    && item.plan_id.is_none()
                    && item.project.is_none()
                    && item.path == state.active
                    && state.active.is_some() =>
            {
                if let Some(path) = state.active.take() {
                    state.applied.push(path);
                }
            }
            ("complete", Some(state))
                if !state.complete
                    && state.active.is_none()
                    && item.plan_id.is_none()
                    && item.project.is_none()
                    && item.path.is_none() =>
            {
                state.complete = true;
            }
            _ => return Err(invalid("invalid application journal sequence")),
        }
    }
    Ok(Some(status.unwrap_or(ApplyStatus {
        plan_id: None,
        project: None,
        applied: Vec::new(),
        active: None,
        complete: false,
        incomplete_tail,
    })))
}
