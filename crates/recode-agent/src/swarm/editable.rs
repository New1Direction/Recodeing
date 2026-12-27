//! The copy of the project in which an editing helper works.

use super::{
    EDIT_SOURCE_COMPARE_BYTES, EDIT_SOURCE_COMPARE_SECONDS, SnapshotStats,
    copies::compare_source_paths_with_limits, snapshot,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// A temporary editable helper copy, with its source and frozen baseline kept for scope checks.
pub(crate) struct EditableCopy(pub(super) snapshot::Snapshot);

impl EditableCopy {
    pub(crate) fn work(&self) -> &std::path::Path {
        &self.0.work
    }

    pub(crate) fn source(&self) -> &std::path::Path {
        &self.0.project
    }

    pub(crate) fn baseline(&self) -> &std::path::Path {
        &self.0.base
    }

    pub(crate) fn stats(&self) -> &SnapshotStats {
        &self.0.stats
    }

    /// Every file of the baseline with its contents: at most 8 MiB.
    pub(crate) fn baseline_files(&self) -> Result<BTreeMap<String, Vec<u8>>, String> {
        let read = |(name, path): (String, PathBuf)| match std::fs::read(&path) {
            Ok(bytes) => Ok((name, bytes)),
            Err(error) => Err(format!("cannot read `{name}` of the baseline: {error}")),
        };
        snapshot::files(self.baseline())?
            .into_iter()
            .map(read)
            .collect()
    }

    pub(crate) fn changes(&self) -> Result<(Vec<String>, String, bool), String> {
        let changes = snapshot::changes(&self.0)?;
        Ok((changes.paths, changes.diff, changes.truncated))
    }

    /// Compare only the paths included in the bounded proposal, before its copies are removed.
    pub(crate) fn source_check(&self, paths: &[String], max_paths: usize) -> Value {
        compare_source_paths_with_limits(
            self.baseline(),
            self.source(),
            paths,
            max_paths,
            EDIT_SOURCE_COMPARE_BYTES,
            Duration::from_secs(EDIT_SOURCE_COMPARE_SECONDS),
        )
    }

    /// Clone the unmodified work copy before dispatch; later edits stay separate.
    pub(crate) fn into_parallel(self, count: usize) -> Result<Vec<Self>, String> {
        if !(2..=3).contains(&count) {
            return Err("an editable batch needs two or three copies".into());
        }
        let mut extra = Vec::with_capacity(count - 1);
        for index in 1..count {
            extra.push(Self(snapshot::editable_sibling(&self.0, index)?));
        }
        let mut copies = Vec::with_capacity(count);
        copies.push(self);
        copies.extend(extra);
        Ok(copies)
    }
}
