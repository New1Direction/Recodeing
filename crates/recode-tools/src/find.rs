//! Bounded, ignore-aware path discovery.
//!
//! # Limits
//! Walks do not follow symlinks, do not read file contents, and are bounded by entries, depth,
//! output and a deadline checked between entries. A blocked filesystem operation, directory sort
//! or complex match can exceed the deadline. Root identity is checked before and after traversal,
//! but the path-based walk is not atomic and can race concurrent filesystem changes.

use crate::command::ExecutionOptions;
use ignore::WalkBuilder;
use recode_core::ToolOutput;
use serde_json::{Map, Value};
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;
const MAX_PATH_BYTES: usize = 4096;
const MAX_OUTPUT_BYTES: usize = 24 * 1024;
const DEADLINE: Duration = Duration::from_secs(20);

pub(crate) struct FindOptions {
    pattern: String,
    limit: usize,
}

impl FindOptions {
    pub fn parse(input: &Map<String, Value>) -> Result<Self, String> {
        let pattern = input
            .get("glob")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("`glob` must be a non-empty string")?;
        if pattern.len() > 1024 || pattern.chars().any(char::is_control) {
            return Err("`glob` must be at most 1024 bytes without control characters".into());
        }
        if pattern.starts_with('/') || pattern.split('/').any(|part| part == "..") {
            return Err("`glob` must be relative and cannot traverse a parent directory".into());
        }
        let limit = match input.get("limit") {
            None => 100,
            Some(value) => value
                .as_u64()
                .filter(|number| (1..=1000).contains(number))
                .ok_or("`limit` must be an integer between 1 and 1000")?
                as usize,
        };
        Ok(Self {
            pattern: pattern.into(),
            limit,
        })
    }
}

pub(crate) fn find_files(
    find: &FindOptions,
    path: &Path,
    root: &Path,
    options: &ExecutionOptions,
) -> ToolOutput {
    match find_inner(find, path, root, options) {
        Ok(text) => ToolOutput::ok(text),
        Err(error) => ToolOutput::error(error),
    }
}

fn find_inner(
    find: &FindOptions,
    path: &Path,
    root: &Path,
    options: &ExecutionOptions,
) -> Result<String, String> {
    let directory = recode_ffi::open_directory(root)
        .map_err(|_| "cannot open the project directory without following links")?;
    let root_identity = directory
        .metadata()
        .map_err(|_| "cannot inspect the project directory")?;
    if !root_still_matches(root, &root_identity) {
        return Err("the project directory changed; file discovery was not run".into());
    }
    if !path.is_dir() {
        return Err("find_files path must be an existing directory".into());
    }
    let glob = recode_ffi::Glob::new(&find.pattern).map_err(|error| error.to_string())?;
    let scope = path.to_path_buf();
    let allowed = options.read_allowed.clone();
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .follow_links(false)
        .require_git(false)
        .git_global(false)
        .parents(false)
        .max_depth(Some(MAX_DEPTH))
        .sort_by_file_path(|left, right| left.cmp(right))
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let candidate = entry.path();
            (candidate.starts_with(&scope) || scope.starts_with(candidate))
                && allowed.as_ref().is_none_or(|check| check(candidate))
        });

    let start = Instant::now();
    let mut scanned = 0;
    let mut skipped = 0;
    let mut depth_limited = false;
    let mut stopped = None;
    let mut results = Vec::new();
    let mut result_bytes = 0;
    for entry in walk.build() {
        if start.elapsed() >= DEADLINE {
            stopped = Some("the 20-second limit");
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        scanned += 1;
        if scanned > MAX_ENTRIES {
            stopped = Some("the 100000-entry limit");
            break;
        }
        if entry.depth() == MAX_DEPTH && entry.file_type().is_some_and(|kind| kind.is_dir()) {
            depth_limited = true;
        }
        if !entry.file_type().is_some_and(|kind| kind.is_file()) || !entry.path().starts_with(path)
        {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| "found a path outside the project")?;
        let in_scope = entry
            .path()
            .strip_prefix(path)
            .map_err(|_| "found a path outside the requested directory")?;
        let (Some(relative), Some(in_scope)) = (relative.to_str(), in_scope.to_str()) else {
            skipped += 1;
            continue;
        };
        if relative.len() > MAX_PATH_BYTES
            || !recode_tape::redact::scan(&Value::String(relative.to_owned())).is_empty()
        {
            skipped += 1;
            continue;
        }
        if !glob.matches(in_scope).map_err(|error| error.to_string())? {
            continue;
        }
        let quoted = crate::encode_display_text(relative)?;
        if results.len() == find.limit || result_bytes + quoted.len() + 1 > MAX_OUTPUT_BYTES - 256 {
            stopped = Some("the result or output limit");
            break;
        }
        result_bytes += quoted.len() + 1;
        results.push(quoted);
    }
    if results.is_empty() {
        results.push("no matching files".into());
    }
    if let Some(reason) = stopped {
        results.push(format!(
            "[search stopped at {reason}; results may be incomplete]"
        ));
    }
    if skipped > 0 {
        results.push(format!(
            "[{skipped} inaccessible or unsupported path(s) skipped; results may be incomplete]"
        ));
    }
    if depth_limited {
        results.push(format!(
            "[directories deeper than {MAX_DEPTH} levels were not searched; results may be incomplete]"
        ));
    }
    if !root_still_matches(root, &root_identity) {
        return Err(
            "the project directory changed during file discovery; results were omitted".into(),
        );
    }
    Ok(results.join("\n"))
}

#[cfg(unix)]
fn root_still_matches(root: &Path, opened: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    std::fs::symlink_metadata(root).is_ok_and(|current| {
        current.is_dir()
            && current.dev() == opened.dev()
            && current.ino() == opened.ino()
            && current.mode() == opened.mode()
    })
}

#[cfg(not(unix))]
fn root_still_matches(root: &Path, _opened: &std::fs::Metadata) -> bool {
    std::fs::symlink_metadata(root).is_ok_and(|current| current.is_dir())
}

#[cfg(all(test, unix))]
mod tests {
    use super::root_still_matches;

    #[test]
    fn root_identity_rejects_a_different_directory_at_the_same_path() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let directory = recode_ffi::open_directory(&root).unwrap();
        let original = directory.metadata().unwrap();
        assert!(root_still_matches(&root, &original));
        std::fs::rename(&root, temp.path().join("moved-project")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(!root_still_matches(&root, &original));
    }
}
