//! Making a plan: reading both retained copies, refusing what cannot be handed off, and the plan ID.

use super::check::{check_matches_current_proposal, check_progress};
use super::target::check_target;
use super::{
    CONTEXT_MAX_BYTES, CONTEXT_MAX_FILES, Change, ChangeKind, CheckState, CopiedContextFile,
    HandoffError, MAX_CHANGES, MAX_DIFF, MAX_FILE_BYTES, MAX_TOTAL_READ, PLAN_FORMAT, Plan,
    clean_path, clean_text_bytes, guarded, invalid,
};
use crate::swarm::{restricted_path, snapshot};
use recode_core::paths::Dirs;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[derive(Serialize)]
struct Seal<'a> {
    format: &'static str,
    workspace: &'a str,
    project: &'a str,
    check: CheckState,
    check_matches_current_proposal: Option<bool>,
    copied_context: &'a [CopiedContextFile],
    changes: Vec<SealChange<'a>>,
}

pub(super) struct ContextFingerprintBudget {
    pub(super) remaining_files: usize,
    pub(super) remaining_bytes: u64,
}

impl ContextFingerprintBudget {
    pub(super) fn capture(&mut self, bytes: &[u8]) -> Option<String> {
        let size = u64::try_from(bytes.len()).ok()?;
        if self.remaining_files == 0 || size > self.remaining_bytes {
            return None;
        }
        self.remaining_files -= 1;
        self.remaining_bytes -= size;
        // Never hash unscanned, binary or credential-like retained content.
        clean_text_bytes(bytes).ok()?;
        Some(hex::encode(recode_ffi::sha256(bytes)))
    }
}

#[derive(Serialize)]
struct SealChange<'a> {
    path: &'a str,
    before_sha256: Option<String>,
    after_sha256: String,
    new_mode: u32,
}

/// Compare the retained proposal with an explicitly selected project, without changing either.
/// This checks only files the proposal changes; other project files may have changed.
pub fn plan(
    workspace: &Path,
    project: &Path,
    home: &Path,
    dirs: Option<&Dirs>,
) -> Result<Plan, HandoffError> {
    plan_inner(workspace, project, home, dirs, || {}, || {}, || {})
}

pub(super) fn plan_inner(
    workspace: &Path,
    project: &Path,
    home: &Path,
    dirs: Option<&Dirs>,
    after_check: impl FnOnce(),
    after_changes: impl FnOnce(),
    after_work_comparison: impl FnOnce(),
) -> Result<Plan, HandoffError> {
    if !cfg!(unix) {
        return Err(invalid("handoff currently requires Unix metadata checks"));
    }
    let workspace = workspace
        .canonicalize()
        .map_err(|_| invalid("cannot open the swarm workspace"))?;
    let project = project
        .canonicalize()
        .map_err(|_| invalid("cannot open the target project"))?;
    clean_path(&workspace)?;
    clean_path(&project)?;
    if !workspace.is_dir()
        || !project.is_dir()
        || workspace.starts_with(&project)
        || project.starts_with(&workspace)
    {
        return Err(invalid(
            "workspace and project must be separate directories",
        ));
    }
    let check = check_progress(&workspace)?;
    after_check();
    let guard = guarded(&project, home, dirs)?;
    let base = workspace.join("base");
    let work = workspace.join("work");
    for root in [&base, &work] {
        let meta = fs::symlink_metadata(root).map_err(|_| invalid("a retained copy is missing"))?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(invalid("a retained copy is not a directory"));
        }
    }
    let base_root = recode_ffi::open_directory(&base)
        .map_err(|_| invalid("cannot open the retained baseline"))?;
    let work_root = recode_ffi::open_directory(&work)
        .map_err(|_| invalid("cannot open the retained proposal"))?;
    let before = snapshot::files(&base).map_err(invalid)?;
    let after = snapshot::files(&work).map_err(invalid)?;
    let names: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
    let mut total = 0usize;
    let mut changes = Vec::new();
    let mut copied_context = Vec::new();
    let mut context_budget = ContextFingerprintBudget {
        remaining_files: CONTEXT_MAX_FILES,
        remaining_bytes: CONTEXT_MAX_BYTES,
    };
    let mut diff = String::new();
    let mut diff_truncated = false;
    for name in names {
        let relative = Path::new(&name);
        let old_entry = if before.contains_key(&name) {
            Some(
                snapshot::read_file_beneath(&base_root, relative, MAX_FILE_BYTES)
                    .map_err(invalid)?,
            )
        } else {
            None
        };
        let new_entry = if after.contains_key(&name) {
            Some(
                snapshot::read_file_beneath(&work_root, relative, MAX_FILE_BYTES)
                    .map_err(invalid)?,
            )
        } else {
            None
        };
        #[cfg(unix)]
        if let (Some((_, old_permissions)), Some((_, new_permissions))) = (&old_entry, &new_entry) {
            use std::os::unix::fs::PermissionsExt;
            if old_permissions.mode() & 0o7777 != new_permissions.mode() & 0o7777 {
                return Err(invalid(
                    "permission changes for existing files are unsupported",
                ));
            }
        }
        let (old, old_permissions) = match old_entry {
            Some((bytes, permissions)) => (Some(bytes), Some(permissions)),
            None => (None, None),
        };
        let (new, new_permissions) = match new_entry {
            Some((bytes, permissions)) => (Some(bytes), Some(permissions)),
            None => (None, None),
        };
        total = total
            .checked_add(old.as_ref().map_or(0, Vec::len))
            .and_then(|n| n.checked_add(new.as_ref().map_or(0, Vec::len)))
            .ok_or_else(|| invalid("retained copies exceed the read limit"))?;
        if total > MAX_TOTAL_READ {
            return Err(invalid("retained copies exceed the read limit"));
        }
        if old == new {
            if let (Some(bytes), Some(permissions)) = (&old, &old_permissions) {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    permissions.mode() & 0o7777
                };
                #[cfg(not(unix))]
                return Err(invalid("handoff requires Unix-style permissions"));
                let normal = recode_gate::paths::normalize(&project.join(relative), &project);
                let before_sha256 = if restricted_path(relative) || guard.check(&normal).is_some() {
                    None
                } else {
                    context_budget.capture(bytes)
                };
                copied_context.push(CopiedContextFile {
                    path: name,
                    before_sha256,
                    mode,
                });
            }
            continue;
        }
        snapshot::check_large_diff_lines(
            old.as_deref().unwrap_or_default(),
            new.as_deref().unwrap_or_default(),
        )
        .map_err(invalid)?;
        if changes.len() == MAX_CHANGES {
            return Err(invalid("more than 200 files changed"));
        }
        if snapshot::safe_relative(relative).as_deref() != Some(name.as_str())
            || restricted_path(relative)
        {
            return Err(invalid("a proposed path is protected or unsupported"));
        }
        let target = project.join(relative);
        let normal = recode_gate::paths::normalize(&target, &project);
        if guard.check(&normal).is_some() {
            return Err(invalid("a proposed path is protected"));
        }
        let new = new.ok_or_else(|| invalid("file deletions are not supported by handoff"))?;
        if let Some(old) = &old {
            clean_text_bytes(old)?;
        }
        clean_text_bytes(&new)?;
        #[cfg(unix)]
        let new_mode = {
            use std::os::unix::fs::PermissionsExt;
            let permissions =
                new_permissions.ok_or_else(|| invalid("a proposed file is missing"))?;
            if permissions.mode() & 0o7000 != 0 {
                return Err(invalid("special permission bits are unsupported"));
            }
            permissions.mode() & 0o777
        };
        #[cfg(not(unix))]
        return Err(invalid("handoff requires Unix-style permissions"));
        let old_label = if old.is_some() {
            format!("a/{name}")
        } else {
            "/dev/null".to_string()
        };
        let new_label = format!("b/{name}");
        let patch = recode_ffi::diff_unified(
            old.as_deref().unwrap_or_default(),
            &new,
            &old_label,
            &new_label,
        )
        .map_err(|_| invalid("cannot prepare the diff"))?;
        let text = if patch.text.is_empty() {
            format!("[{name}: empty file created]\n")
        } else {
            patch.text
        };
        if diff.len().saturating_add(text.len()) > MAX_DIFF {
            diff_truncated = true;
        } else if !diff_truncated {
            diff.push_str(&text);
        }
        let kind = if old.is_some() {
            ChangeKind::Update
        } else {
            ChangeKind::Create
        };
        let change = Change {
            path: name,
            kind,
            before: old,
            after: new,
            new_mode,
        };
        check_target(&project, &change)?;
        changes.push(change);
    }
    after_changes();
    let check_matches_current_proposal =
        check_matches_current_proposal(&workspace, check, &changes, after_work_comparison);
    let seal = Seal {
        format: PLAN_FORMAT,
        workspace: clean_path(&workspace)?,
        project: clean_path(&project)?,
        check,
        check_matches_current_proposal,
        copied_context: &copied_context,
        changes: changes
            .iter()
            .map(|change| SealChange {
                path: &change.path,
                before_sha256: change
                    .before
                    .as_ref()
                    .map(|bytes| hex::encode(recode_ffi::sha256(bytes))),
                after_sha256: hex::encode(recode_ffi::sha256(&change.after)),
                new_mode: change.new_mode,
            })
            .collect(),
    };
    let encoded =
        serde_json::to_vec(&seal).map_err(|_| invalid("cannot encode the handoff plan"))?;
    crate::require_clean(&Value::String(diff.clone()))
        .map_err(|_| invalid("the proposed diff contains credential-like text"))?;
    let id = hex::encode(recode_ffi::sha256(&encoded));
    Ok(Plan {
        id,
        workspace,
        project,
        check,
        check_matches_current_proposal,
        changes,
        copied_context,
        diff,
        diff_truncated,
    })
}
