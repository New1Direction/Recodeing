//! Project files that act only once the person trusts their exact bytes, for
//! `recode mcp project-trust`: toolbox scripts in `.recode/toolbox/`, which the dashboard runs
//! only when trusted, and sandbox presets in `.recode/sandboxes/` that ask for network access or
//! setup commands. Each is listed with a review ID; trust is recorded in the same file as the
//! other project trust (`recode_mcp::trust`).
//!
//! Files are hashed as bytes, never run, parsed for anything but the preset's own fields, or
//! shown: reviewing them is the person's part, with the files open in front of them.

use anyhow::{Result, bail};
use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_mcp::ProjectTrust;
use serde_json::{Value, json};
use std::path::Path;

/// One file that needs trust, as read now.
pub(super) struct ProjectFile {
    kind: &'static str,
    relative: String,
    contents: Vec<u8>,
    /// `None` when the file cannot be reviewed; `reason` says why.
    review_id: Option<String>,
    reason: Option<&'static str>,
}

/// Every project file that needs trust, and one line for each script that could not be read.
pub(super) fn list(dirs: &Dirs, root: &Path) -> (Vec<ProjectFile>, Vec<String>) {
    let (scripts, warnings) = recode_ext::toolbox::list_scripts(root);
    let toolbox = scripts
        .into_iter()
        .map(|script| ("toolbox_script", script.relative, script.contents));
    let presets = recode_ext::sandboxes::project_files_needing_trust(dirs, root)
        .into_iter()
        .map(|(relative, contents)| ("sandbox_preset", relative, contents));
    let files = toolbox
        .chain(presets)
        .map(|(kind, relative, contents)| {
            let review = ProjectTrust::file_review_id(root, &relative, &contents);
            let reason = review.as_ref().err().map(Coded::code);
            ProjectFile {
                kind,
                review_id: review.ok(),
                reason,
                relative,
                contents,
            }
        })
        .collect();
    let warnings = warnings
        .iter()
        .map(|warning| recode_tape::redact::redact_string(&warning.to_string()).0)
        .collect();
    (files, warnings)
}

/// The listing as JSON, with each file's trust as it is now.
pub(super) fn report(trust: &ProjectTrust, root: &Path, files: &[ProjectFile]) -> Result<Value> {
    files
        .iter()
        .map(|file| {
            let status = match (&file.review_id, file.reason) {
                (None, Some(reason)) => format!("cannot_review ({reason})"),
                (None, None) => "cannot_review".to_string(),
                (Some(_), _) => trust
                    .is_file_trusted(root, &file.relative, &file.contents)
                    .map(|trusted| if trusted { "trusted" } else { "untrusted" }.to_string())
                    .map_err(|error| {
                        anyhow::anyhow!("cannot check project file trust ({})", error.code())
                    })?,
            };
            Ok(json!({
                "path": file.relative,
                "kind": file.kind,
                "review_id": file.review_id,
                "status": status,
            }))
        })
        .collect::<Result<Vec<_>>>()
        .map(Value::Array)
}

/// The files the given review IDs name, each found among `files` as they are now. Nothing is
/// written: an ID that matches no file stops everything.
pub(super) fn matching<'f>(
    files: &'f [ProjectFile],
    ids: &[String],
) -> Result<Vec<&'f ProjectFile>> {
    ids.iter()
        .map(|id| {
            files
                .iter()
                .find(|file| file.review_id.as_deref() == Some(id.as_str()))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "no project file has this review ID now; the file changed or is gone, so read it and inspect again"
                    )
                })
        })
        .collect()
}

/// Record trust in each file, checking each one's review ID again against its bytes. Returns how
/// many were newly trusted.
pub(super) fn grant(trust: &ProjectTrust, root: &Path, files: &[&ProjectFile]) -> Result<usize> {
    let mut granted = 0;
    for file in files {
        let check = || {
            trust
                .is_file_trusted(root, &file.relative, &file.contents)
                .map_err(|error| {
                    anyhow::anyhow!("cannot check project file trust ({})", error.code())
                })
        };
        if check()? {
            continue;
        }
        let Some(id) = &file.review_id else {
            bail!("{} cannot be reviewed", file.relative);
        };
        trust
            .grant_file_reviewed(root, &file.relative, &file.contents, id)
            .map_err(|error| {
                anyhow::anyhow!("cannot record project file trust ({})", error.code())
            })?;
        if !check()? {
            bail!("project file trust was not found after writing; inspect it before trying again");
        }
        granted += 1;
    }
    Ok(granted)
}
