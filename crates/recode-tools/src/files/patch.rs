//! Bounded exact replacements across existing files.
//!
//! All edits are prepared before the first write, but this is not a filesystem transaction.
//! Concurrent writers can race the checks; an interrupted or failed replacement can leave a
//! partial result. Do not automatically repeat an uncertain attempt.

use super::{check_path, normalized_file_path, open_read_file, read_open_content};
use crate::command::ExecutionOptions;
use recode_core::ToolOutput;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Maximum number of distinct existing files in one patch.
// Gate approvals list at most eight write paths, so every requested path remains visible.
pub const PATCH_MAX_EDITS: usize = 8;
/// Maximum number of exact replacements across all files in one patch.
pub const PATCH_MAX_REPLACEMENTS: usize = 32;
/// Maximum bytes in any input file or replacement result.
pub const PATCH_MAX_FILE_BYTES: usize = 256 * 1024;
/// Maximum combined bytes of paths and replacement text in a call.
pub const PATCH_MAX_INPUT_BYTES: usize = 512 * 1024;
/// Maximum bytes of the redacted diff body, excluding the truncation notice.
pub const PATCH_MAX_DIFF_BYTES: usize = 24 * 1024;
/// Default bytes returned from one page of a read-only preview.
pub const PATCH_PREVIEW_DEFAULT_BYTES: usize = 2 * 1024;
/// Smallest page size: enough to include any single UTF-8 character.
pub const PATCH_PREVIEW_MIN_BYTES: usize = 4;
/// Format of the content-bound, unauthenticated preview identity.
pub const PATCH_REVIEW_FORMAT: &str = "recode-patch-review@v3";

struct Replacement {
    old: String,
    new: String,
}

struct Edit {
    relative: PathBuf,
    path: PathBuf,
    replacements: Vec<Replacement>,
}

pub(super) struct PreparedPatch {
    edits: Vec<Edit>,
    review_id: Option<String>,
    diff_offset: usize,
    diff_limit: usize,
}

struct Candidate {
    relative: PathBuf,
    path: PathBuf,
    original: String,
    updated: String,
    diff: String,
    metadata: fs::Metadata,
}

fn contains_credential(text: &str) -> bool {
    !recode_tape::redact::redact_string(text).1.is_empty()
}

fn unsafe_path_text(text: &str) -> bool {
    text.chars().any(|ch| {
        ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

pub(super) fn prepare(input: &Value, root: &Path) -> Result<PreparedPatch, String> {
    let object = input.as_object().ok_or("input must be an object")?;
    if !object.contains_key("edits")
        || object
            .keys()
            .any(|key| !["edits", "review_id", "diff_offset", "diff_limit"].contains(&key.as_str()))
    {
        return Err("unexpected patch input field".into());
    }
    let review_id = match object.get("review_id") {
        None => None,
        Some(Value::String(id))
            if id.len() == 64
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
        {
            Some(id.clone())
        }
        _ => return Err("review_id must be 64 lowercase hexadecimal characters".into()),
    };
    let diff_offset = match object.get("diff_offset") {
        None => 0,
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or("diff_offset must be a non-negative integer")?,
    };
    if diff_offset > 0 && review_id.is_none() {
        return Err("a nonzero diff_offset requires a review_id".into());
    }
    let diff_limit = match object.get("diff_limit") {
        None => PATCH_PREVIEW_DEFAULT_BYTES,
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|limit| (PATCH_PREVIEW_MIN_BYTES..=PATCH_MAX_DIFF_BYTES).contains(limit))
            .ok_or("diff_limit is outside the supported page size")?,
    };
    let entries = object["edits"].as_array().ok_or("edits must be an array")?;
    if entries.is_empty() || entries.len() > PATCH_MAX_EDITS {
        return Err(format!("provide between 1 and {PATCH_MAX_EDITS} edits"));
    }
    let mut edits: Vec<Edit> = Vec::with_capacity(entries.len());
    let mut total = 0usize;
    let mut replacement_count = 0usize;
    for entry in entries {
        let object = entry.as_object().ok_or("each edit must be an object")?;
        let path = object
            .get("path")
            .ok_or("each edit needs a path")?
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("path must be a non-empty string")?;
        total = total
            .checked_add(path.len())
            .ok_or("patch input size overflowed")?;
        if total > PATCH_MAX_INPUT_BYTES {
            return Err(format!("patch input exceeds {PATCH_MAX_INPUT_BYTES} bytes"));
        }
        if unsafe_path_text(path) || contains_credential(path) {
            return Err("patch contains unsafe or credential-like text".into());
        }
        let replacements = if object.len() == 3
            && object.contains_key("old_text")
            && object.contains_key("new_text")
        {
            vec![parse_replacement(
                &object["old_text"],
                &object["new_text"],
                &mut total,
            )?]
        } else if object.len() == 2 && object.contains_key("replacements") {
            let entries = object["replacements"]
                .as_array()
                .ok_or("replacements must be an array")?;
            if entries.is_empty() || entries.len() > PATCH_MAX_REPLACEMENTS {
                return Err(format!(
                    "provide between 1 and {PATCH_MAX_REPLACEMENTS} replacements per file"
                ));
            }
            let mut replacements = Vec::with_capacity(entries.len());
            for entry in entries {
                let replacement = entry
                    .as_object()
                    .ok_or("each replacement must be an object")?;
                if replacement.len() != 2
                    || !replacement.contains_key("old_text")
                    || !replacement.contains_key("new_text")
                {
                    return Err("each replacement needs only old_text and new_text".into());
                }
                replacements.push(parse_replacement(
                    &replacement["old_text"],
                    &replacement["new_text"],
                    &mut total,
                )?);
            }
            replacements
        } else {
            return Err(
                "each edit needs path and either old_text and new_text or replacements".into(),
            );
        };
        replacement_count += replacements.len();
        if replacement_count > PATCH_MAX_REPLACEMENTS {
            return Err(format!(
                "provide at most {PATCH_MAX_REPLACEMENTS} replacements in total"
            ));
        }
        let requested = Path::new(path);
        if requested.is_absolute() {
            return Err("patch paths must be project-relative".into());
        }
        let relative = normalized_file_path(requested)?;
        if edits.iter().any(|edit| edit.relative == relative) {
            return Err("patch paths must be distinct after normalization".into());
        }
        let path = root.join(&relative);
        check_path(root, &path).map_err(|_| "a patch path cannot be used safely")?;
        edits.push(Edit {
            relative,
            path,
            replacements,
        });
    }
    Ok(PreparedPatch {
        edits,
        review_id,
        diff_offset,
        diff_limit,
    })
}

fn parse_replacement(old: &Value, new: &Value, total: &mut usize) -> Result<Replacement, String> {
    let old = old
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("old_text must be a non-empty string")?;
    let new = new.as_str().ok_or("new_text must be a string")?;
    if old == new {
        return Err("old_text and new_text must differ".into());
    }
    *total = total
        .checked_add(old.len())
        .and_then(|n| n.checked_add(new.len()))
        .ok_or("patch input size overflowed")?;
    if *total > PATCH_MAX_INPUT_BYTES {
        return Err(format!("patch input exceeds {PATCH_MAX_INPUT_BYTES} bytes"));
    }
    if old.contains('\0') || new.contains('\0') {
        return Err("binary edit text is not supported".into());
    }
    if contains_credential(old) || contains_credential(new) {
        return Err("patch contains unsafe or credential-like text".into());
    }
    Ok(Replacement {
        old: old.to_owned(),
        new: new.to_owned(),
    })
}

fn cancelled(options: &ExecutionOptions) -> bool {
    options
        .cancel
        .as_ref()
        .is_some_and(|cancel| cancel.is_cancelled())
}

fn safe_label(path: &Path) -> Result<String, String> {
    let text = path.to_str().ok_or("patch path is not UTF-8")?;
    crate::encode_display_text(text)
}

impl PreparedPatch {
    pub(super) fn paths(&self) -> Vec<PathBuf> {
        self.edits.iter().map(|edit| edit.path.clone()).collect()
    }

    fn candidates(
        &self,
        root: &Path,
        options: &ExecutionOptions,
    ) -> Result<Vec<Candidate>, String> {
        let mut candidates = Vec::with_capacity(self.edits.len());
        #[cfg(unix)]
        let mut identities = Vec::with_capacity(self.edits.len());
        for edit in &self.edits {
            if cancelled(options) {
                return Err("patch cancelled before writing".into());
            }
            let label = safe_label(&edit.relative)?;
            check_path(root, &edit.path).map_err(|_| format!("cannot safely inspect {label}"))?;
            let file = open_read_file(root, &edit.path)
                .map_err(|_| format!("cannot open {label} as an unlinked regular file"))?;
            let metadata = file
                .metadata()
                .map_err(|_| format!("cannot inspect {label}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.mode() & 0o7000 != 0 {
                    return Err(format!("{label} has unsupported special permission bits"));
                }
                let identity = (metadata.dev(), metadata.ino());
                if identities.contains(&identity) {
                    return Err("two patch paths refer to the same file".into());
                }
                identities.push(identity);
            }
            if !attributes_clear(&file) {
                return Err(format!(
                    "cannot safely preserve visible attributes or ACLs on {label}"
                ));
            }
            let original = read_open_content(file, PATCH_MAX_FILE_BYTES)
                .map_err(|_| format!("cannot read {label} as a bounded UTF-8 file"))?;
            if contains_credential(&original) {
                return Err(format!("{label} contains recognized credential-like text"));
            }
            // Locate every replacement in the same original snapshot. This forbids dependent
            // edits and ensures the result does not change with the order of disjoint requests.
            let mut matches = Vec::with_capacity(edit.replacements.len());
            for replacement in &edit.replacements {
                if cancelled(options) {
                    return Err("patch cancelled before writing".into());
                }
                let start = original
                    .find(&replacement.old)
                    .ok_or_else(|| format!("old_text did not match {label}"))?;
                let first_char = replacement
                    .old
                    .chars()
                    .next()
                    .ok_or("old_text is empty")?
                    .len_utf8();
                if original[start + first_char..].contains(&replacement.old) {
                    return Err(format!("old_text matched more than once in {label}"));
                }
                matches.push((start, start + replacement.old.len(), replacement));
            }
            matches.sort_by_key(|item| item.0);
            if matches.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return Err(format!("replacement ranges overlap in {label}"));
            }
            let mut size = original.len();
            for (_, _, replacement) in &matches {
                size = size
                    .checked_sub(replacement.old.len())
                    .and_then(|n| n.checked_add(replacement.new.len()))
                    .ok_or("patched file size overflowed")?;
            }
            if size > PATCH_MAX_FILE_BYTES {
                return Err(format!(
                    "patched {label} exceeds {PATCH_MAX_FILE_BYTES} bytes"
                ));
            }
            let mut updated = String::with_capacity(size);
            let mut cursor = 0;
            for (start, end, replacement) in matches {
                updated.push_str(&original[cursor..start]);
                updated.push_str(&replacement.new);
                cursor = end;
            }
            updated.push_str(&original[cursor..]);
            if updated == original {
                return Err(format!("replacements would not change {label}"));
            }
            if contains_credential(&updated) {
                return Err(format!(
                    "patched {label} contains recognized credential-like text"
                ));
            }
            let diff = recode_ffi::diff_unified(
                original.as_bytes(),
                updated.as_bytes(),
                "before",
                "after",
            )
            .map_err(|_| format!("cannot prepare a diff for {label}"))?;
            let diff = crate::redact_complete_output(&diff.text)?;
            candidates.push(Candidate {
                relative: edit.relative.clone(),
                path: edit.path.clone(),
                original,
                updated,
                diff,
                metadata,
            });
        }
        Ok(candidates)
    }

    pub(super) fn run(&self, root: &Path, options: &ExecutionOptions) -> ToolOutput {
        self.run_with_writer(root, options, |candidate| write_existing(root, candidate))
    }

    pub(super) fn preview(&self, root: &Path, options: &ExecutionOptions) -> ToolOutput {
        let candidates = match self.candidates(root, options) {
            Ok(candidates) => candidates,
            Err(message) => return known_error(message, cancelled(options)),
        };
        for candidate in &candidates {
            if cancelled(options) {
                return known_error("preview cancelled; no file contents were written", true);
            }
            if !unchanged(root, candidate) {
                return known_error("a preview target changed or became unavailable", false);
            }
        }
        let diff = match full_preview(&candidates, "Previewed") {
            Ok(preview) => preview,
            Err(_) => return known_error("cannot safely prepare the patch preview", false),
        };
        let review_id = match self.review_identity(root, &candidates, &diff) {
            Ok(id) => id,
            Err(_) => return known_error("cannot safely bind the preview to its inputs", false),
        };
        if self
            .review_id
            .as_ref()
            .is_some_and(|expected| expected != &review_id)
        {
            return known_error_code(
                "the reviewed patch or target changed; review it again",
                "patch_review_changed",
                false,
            );
        }
        if self.diff_offset >= diff.len() || !diff.is_char_boundary(self.diff_offset) {
            return known_error_code(
                "diff_offset is outside the preview or not on a UTF-8 boundary",
                "patch_preview_offset",
                false,
            );
        }
        let mut end = self
            .diff_offset
            .saturating_add(self.diff_limit)
            .min(diff.len());
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        let page = &diff[self.diff_offset..end];
        let next = (end < diff.len()).then_some(end);
        let truncated = self.diff_offset > 0 || next.is_some();
        let continuation = match next {
            Some(next) => format!("Next diff offset: {next} (supply this review ID)."),
            None => "No later diff page.".to_owned(),
        };
        let coverage = if truncated {
            "This page omits other diff bytes."
        } else {
            "This page contains the full diff."
        };
        ToolOutput::ok(format!(
            "No file contents were written.\nReview ID: {review_id}\nDiff bytes {}..{end} of {}. {coverage} {continuation}\n{page}",
            self.diff_offset, diff.len()
        ))
        .with_data(json!({"format":PATCH_REVIEW_FORMAT, "review_id":review_id,
                "files_previewed":candidates.len(), "diff_truncated":truncated,
                "diff_offset":self.diff_offset, "diff_end":end, "diff_total_bytes":diff.len(),
                "next_diff_offset":next, "diff_page":page,
                "authenticated":false, "outcome_unknown":false}))
    }

    #[cfg(unix)]
    fn review_identity(
        &self,
        root: &Path,
        candidates: &[Candidate],
        diff: &str,
    ) -> Result<String, String> {
        use std::os::unix::fs::MetadataExt;

        let root = root.to_str().ok_or("project path is not UTF-8")?;
        if unsafe_path_text(root)
            || contains_credential(root)
            || self.edits.len() != candidates.len()
        {
            return Err("project path or review scope cannot be safely bound".into());
        }
        let mut rows = Vec::with_capacity(candidates.len());
        for (edit, candidate) in self.edits.iter().zip(candidates) {
            let path = candidate
                .relative
                .to_str()
                .ok_or("patch path is not UTF-8")?;
            rows.push(json!([
                path,
                edit.replacements
                    .iter()
                    .map(|r| json!([r.old, r.new]))
                    .collect::<Vec<_>>(),
                candidate.original,
                candidate.updated,
                candidate.metadata.dev(),
                candidate.metadata.ino(),
                candidate.metadata.mode(),
                candidate.metadata.uid(),
                candidate.metadata.gid()
            ]));
        }
        // Arrays avoid assigning credential semantics to field names. Scan the complete identity
        // before serializing or hashing; neither redaction nor this digest authenticates the data.
        let identity = json!([PATCH_REVIEW_FORMAT, root, rows, diff]);
        if !recode_tape::redact::scan(&identity).is_empty() {
            return Err("review input contains recognized credential-like text".into());
        }
        let encoded = serde_json::to_vec(&identity).map_err(|_| "cannot encode review identity")?;
        Ok(hex::encode(recode_ffi::sha256(&encoded)))
    }

    #[cfg(not(unix))]
    fn review_identity(
        &self,
        _root: &Path,
        _candidates: &[Candidate],
        _diff: &str,
    ) -> Result<String, String> {
        Err("bound patch reviews are supported only on Unix".into())
    }

    fn run_with_writer(
        &self,
        root: &Path,
        options: &ExecutionOptions,
        mut write: impl FnMut(&Candidate) -> Result<(), String>,
    ) -> ToolOutput {
        let candidates = match self.candidates(root, options) {
            Ok(candidates) => candidates,
            Err(message) => return known_error(message, cancelled(options)),
        };
        // Recheck every file before the first write, then each file immediately before replacing
        // it. These comparisons cannot prevent a concurrent change after the last check.
        for candidate in &candidates {
            if cancelled(options) {
                return known_error("patch cancelled before writing", true);
            }
            if !unchanged(root, candidate) {
                return known_error(
                    "a patch target changed or became unavailable; no files were written",
                    false,
                );
            }
        }
        if let Some(expected) = &self.review_id {
            let actual = full_preview(&candidates, "Previewed")
                .and_then(|diff| self.review_identity(root, &candidates, &diff));
            match actual {
                Ok(actual) if &actual == expected => {}
                Ok(_) => {
                    return known_error_code(
                        "the reviewed patch or target changed; review it again",
                        "patch_review_changed",
                        false,
                    );
                }
                Err(_) => {
                    return known_error_code(
                        "cannot verify the reviewed patch; no files were written",
                        "patch_review_unverified",
                        false,
                    );
                }
            }
        }
        let (preview, truncated) = match preview(&candidates, "Updated") {
            Ok(preview) => preview,
            Err(_) => {
                return known_error(
                    "cannot safely prepare the patch preview; no files were written",
                    false,
                );
            }
        };
        let mut written = 0usize;
        for candidate in &candidates {
            if cancelled(options) || !unchanged(root, candidate) {
                return if written == 0 {
                    known_error(
                        "patch stopped before writing; inspect the targets",
                        cancelled(options),
                    )
                } else {
                    unknown_error(written)
                };
            }
            // Once a write is attempted, an I/O error cannot prove that nothing changed.
            if write(candidate).is_err() {
                return unknown_error(written);
            }
            written += 1;
        }
        ToolOutput::ok(preview).with_data(
            json!({"files_updated":written, "diff_truncated":truncated, "outcome_unknown":false}),
        )
    }
}

fn unchanged(root: &Path, candidate: &Candidate) -> bool {
    if check_path(root, &candidate.path).is_err() {
        return false;
    }
    let Ok(file) = open_read_file(root, &candidate.path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|current| same_metadata(&current, &candidate.metadata))
        || !attributes_clear(&file)
    {
        return false;
    }
    read_open_content(file, PATCH_MAX_FILE_BYTES).is_ok_and(|current| current == candidate.original)
}

#[cfg(unix)]
fn same_metadata(current: &fs::Metadata, expected: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    current.is_file()
        && current.dev() == expected.dev()
        && current.ino() == expected.ino()
        && current.nlink() == 1
        && current.mode() == expected.mode()
        && current.uid() == expected.uid()
        && current.gid() == expected.gid()
}

#[cfg(not(unix))]
fn same_metadata(current: &fs::Metadata, expected: &fs::Metadata) -> bool {
    current.is_file() && current.permissions().readonly() == expected.permissions().readonly()
}

#[cfg(unix)]
fn attributes_clear(file: &fs::File) -> bool {
    matches!(recode_ffi::file_has_visible_xattrs(file), Ok(false))
}

#[cfg(not(unix))]
fn attributes_clear(_file: &fs::File) -> bool {
    false
}

fn full_preview(candidates: &[Candidate], verb: &str) -> Result<String, String> {
    let mut text = format!(
        "{verb} {} file(s) with exact replacements.\n",
        candidates.len()
    );
    for candidate in candidates {
        text.push_str(&format!(
            "\n{}\n{}",
            safe_label(&candidate.relative)?,
            candidate.diff
        ));
    }
    // Redact the complete preview before shortening it so truncation cannot expose a partial key.
    crate::redact_complete_output(&text)
}

fn preview(candidates: &[Candidate], verb: &str) -> Result<(String, bool), String> {
    let text = full_preview(candidates, verb)?;
    let mut end = text.len().min(PATCH_MAX_DIFF_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < text.len();
    let mut preview = text[..end].to_owned();
    if truncated {
        preview.push_str("\n[diff truncated; inspect the files for all changes]");
    }
    Ok((preview, truncated))
}

fn write_existing(root: &Path, candidate: &Candidate) -> Result<(), String> {
    let parent = candidate.path.parent().ok_or("file has no parent")?;
    let metadata = fs::symlink_metadata(&candidate.path).map_err(|_| "cannot inspect target")?;
    if !same_metadata(&metadata, &candidate.metadata) {
        return Err("target metadata changed".into());
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "cannot create temporary file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let temp_metadata = temporary
            .as_file()
            .metadata()
            .map_err(|_| "cannot inspect temporary file")?;
        if temp_metadata.uid() != metadata.uid() || temp_metadata.gid() != metadata.gid() {
            return Err("cannot preserve ownership".into());
        }
    }
    if !attributes_clear(temporary.as_file()) {
        return Err("cannot safely preserve temporary file attributes".into());
    }
    temporary
        .write_all(candidate.updated.as_bytes())
        .map_err(|_| "cannot write temporary file")?;
    temporary
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(|_| "cannot preserve permissions")?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| "cannot sync temporary file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let temp_metadata = temporary
            .as_file()
            .metadata()
            .map_err(|_| "cannot inspect temporary file")?;
        if temp_metadata.uid() != metadata.uid()
            || temp_metadata.gid() != metadata.gid()
            || temp_metadata.mode() != metadata.mode()
        {
            return Err("cannot preserve target ownership or mode".into());
        }
    }
    if !attributes_clear(temporary.as_file()) || !unchanged(root, candidate) {
        return Err("target or temporary file changed".into());
    }
    temporary
        .persist(&candidate.path)
        .map_err(|_| "cannot replace target")?;
    Ok(())
}

fn known_error(message: impl Into<String>, cancelled: bool) -> ToolOutput {
    known_error_code(message, "patch_not_applied", cancelled)
}

fn known_error_code(message: impl Into<String>, code: &str, cancelled: bool) -> ToolOutput {
    ToolOutput::error(message)
        .with_data(json!({"error":code, "cancelled":cancelled, "outcome_unknown":false}))
}

fn unknown_error(written: usize) -> ToolOutput {
    ToolOutput::error("patch stopped after files may have changed; inspect the project before retrying")
        .with_data(json!({"error":"patch_outcome_unknown", "files_confirmed_written":written, "outcome_unknown":true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn review_identity_changes_if_the_rendered_diff_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "before").unwrap();
        let patch = prepare(
            &json!({"edits":[{"path":"a", "old_text":"before", "new_text":"after"}]}),
            &root,
        )
        .unwrap();
        let candidates = patch
            .candidates(&root, &ExecutionOptions::default())
            .unwrap();
        let diff = full_preview(&candidates, "Previewed").unwrap();
        let first = patch.review_identity(&root, &candidates, &diff).unwrap();
        let changed = patch
            .review_identity(&root, &candidates, &(diff + "\n"))
            .unwrap();
        assert_ne!(first, changed);
    }

    #[test]
    fn a_write_error_after_replacement_reports_an_unknown_partial_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "second").unwrap();
        let patch = prepare(
            &json!({"edits":[
                {"path":"a", "old_text":"first", "new_text":"one"},
                {"path":"b", "old_text":"second", "new_text":"two"}
            ]}),
            &root,
        )
        .unwrap();
        let mut calls = 0;
        let result = patch.run_with_writer(&root, &ExecutionOptions::default(), |candidate| {
            calls += 1;
            write_existing(&root, candidate)?;
            if calls == 2 {
                Err("simulated lost acknowledgement".into())
            } else {
                Ok(())
            }
        });
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], true);
        assert_eq!(result.data["files_confirmed_written"], 1);
        // The failed call did change the second file. It must not be reported as unwritten.
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "two");
    }

    #[test]
    fn a_changed_later_target_is_not_overwritten_after_an_earlier_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "second").unwrap();
        let patch = prepare(
            &json!({"edits":[
                {"path":"a", "old_text":"first", "new_text":"one"},
                {"path":"b", "old_text":"second", "new_text":"two"}
            ]}),
            &root,
        )
        .unwrap();
        let result = patch.run_with_writer(&root, &ExecutionOptions::default(), |candidate| {
            write_existing(&root, candidate)?;
            fs::write(root.join("b"), "external change").map_err(|error| error.to_string())?;
            Ok(())
        });
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], true);
        assert_eq!(result.data["files_confirmed_written"], 1);
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(root.join("b")).unwrap(),
            "external change"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_later_mode_is_not_overwritten_after_an_earlier_write() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "second").unwrap();
        fs::set_permissions(root.join("b"), fs::Permissions::from_mode(0o644)).unwrap();
        let patch = prepare(
            &json!({"edits":[
                {"path":"a", "old_text":"first", "new_text":"one"},
                {"path":"b", "old_text":"second", "new_text":"two"}
            ]}),
            &root,
        )
        .unwrap();
        let result = patch.run_with_writer(&root, &ExecutionOptions::default(), |candidate| {
            write_existing(&root, candidate)?;
            fs::set_permissions(root.join("b"), fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
            Ok(())
        });
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], true);
        assert_eq!(result.data["files_confirmed_written"], 1);
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "second");
        assert_eq!(
            fs::metadata(root.join("b")).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
