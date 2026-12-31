//! How two trees of a group differ: what a branch changed, or how one is different from another.
//!
//! # Limits
//!
//! - A file that got another name is one that was deleted and one that was added.
//! - Of a file that Git takes for binary the lines are not counted.

use super::super::conflict::{Different, changes_in, compare};
use super::super::snapshot::{SnapshotError, Store, first_line, path_of};
use super::super::{ChangedFileView, between};
use super::{Answer, Of, Side, cannot, kept};
use recode_core::paths::sensitive_project_path;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The largest file of which a difference is shown, in bytes.
const LARGEST_SHOWN: u64 = 8 * 1024 * 1024;

/// Why the difference of a file is not shown: in a word for a program, and in a sentence for a person.
pub(crate) type NotShown = (&'static str, &'static str);
const PRIVATE: NotShown = (
    "private",
    "Its name says that it can hold credentials, so what is in it is not shown.",
);
const LARGE: NotShown = ("large", "It is too large to be shown.");

/// A file that is different in two trees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Changed {
    pub path: PathBuf,
    pub what: What,
    /// Lines. `None` for a binary file.
    pub added: Option<u64>,
    pub removed: Option<u64>,
    pub is_test: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum What {
    Changed,
    Added,
    Deleted,
    /// Whether it can be run.
    Permissions,
}

impl What {
    pub(super) fn of(change: &Different) -> Self {
        match (&change.old, &change.new) {
            (None, _) => Self::Added,
            (_, None) => Self::Deleted,
            (Some((_, old)), Some((_, new))) if old == new => Self::Permissions,
            _ => Self::Changed,
        }
    }
}

/// The files that are different in `to` than in `from`.
pub(crate) async fn changes(of: Of<'_>, from: Side, to: Side) -> Result<Vec<Changed>, Answer> {
    let compared = async {
        let store = of.store().await?;
        let from = kept(&store, &of.name(from)).await?;
        let to = kept(&store, &of.name(to)).await?;
        listed(&store, &from.tree, &to.tree).await
    };
    compared.await.map_err(cannot)
}

/// The files that are different in the tree `new` than in the tree `old`.
pub(super) async fn listed(
    store: &Store,
    old: &str,
    new: &str,
) -> Result<Vec<Changed>, SnapshotError> {
    let changes = changes_in(&store.git(&compare(old, new)).await?)?;
    let count = [
        "diff-tree",
        "-r",
        "-z",
        "--numstat",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        old,
        new,
    ];
    let mut lines = lines_in(&store.git(&count).await?);
    let changed = changes.into_iter().map(|(path, change)| {
        let (added, removed) = lines.remove(&path).unwrap_or((None, None));
        Changed {
            what: What::of(&change),
            added,
            removed,
            is_test: is_test(&path),
            path,
        }
    });
    Ok(changed.collect())
}

/// `<added> TAB <removed> TAB <path>` for each file, with a `-` for what is not counted.
fn lines_in(listed: &[u8]) -> HashMap<PathBuf, (Option<u64>, Option<u64>)> {
    let files = listed.split(|byte| *byte == 0);
    let file = |line: &[u8]| {
        let mut parts = line.splitn(3, |byte| *byte == b'\t');
        let mut number = || std::str::from_utf8(parts.next()?).ok()?.trim().parse().ok();
        let (added, removed) = (number(), number());
        Some((path_of(parts.next()?), (added, removed)))
    };
    files.filter_map(file).collect()
}

/// How the file `path` is different in `to` than in `from`. `Err` says why that cannot be shown, and `None` that it is in
/// neither.
pub(crate) async fn change(
    of: Of<'_>,
    from: Side,
    to: Side,
    path: &Path,
) -> Result<Result<Option<ChangedFileView>, NotShown>, Answer> {
    // What is in it is not read, whatever there is to show.
    if sensitive_project_path(path) {
        return Ok(Err(PRIVATE));
    }
    let compared = async {
        let store = of.store().await?;
        let mut sides = [None, None];
        for (side, text) in [from, to].into_iter().zip(&mut sides) {
            let tree = kept(&store, &of.name(side)).await?.tree;
            *text = match content(&store, &tree, path).await? {
                Some(Ok(content)) => Some(content),
                Some(Err(why)) => return Ok(Err(why)),
                None => None,
            };
        }
        let [before, now] = sides;
        let is_there = before.is_some() || now.is_some();
        let name = path.display().to_string();
        let view = is_there.then(|| between(&name, before.as_deref(), now.as_deref()));
        Ok(Ok(view))
    };
    compared.await.map_err(cannot)
}

/// What `tree` has in the file `path`, or where the link leads.
async fn content(
    store: &Store,
    tree: &str,
    path: &Path,
) -> Result<Option<Result<Vec<u8>, NotShown>>, SnapshotError> {
    let Some(path) = path.to_str() else {
        return Ok(None);
    };
    let found = store.git(&["ls-tree", "-z", tree, "--", path]).await?;
    let found = first_line(&found);
    // `<mode> blob <id>`, a tab, then the path.
    let what: Vec<&str> = found.split(['\t', ' ']).collect();
    let [_, "blob", id, ..] = what[..] else {
        return Ok(None);
    };
    let size = first_line(&store.git(&["cat-file", "-s", id]).await?);
    if size.parse::<u64>().is_ok_and(|size| size > LARGEST_SHOWN) {
        return Ok(Some(Err(LARGE)));
    }
    let content = store.git(&["cat-file", "blob", id]).await?;
    Ok(Some(Ok(content)))
}

/// Whether a file has tests, as its name and the names of its folders say.
pub(super) fn is_test(path: &Path) -> bool {
    const FOLDERS: [&str; 5] = ["test", "tests", "__tests__", "spec", "specs"];
    let mut names = path
        .iter()
        .map(|name| name.to_string_lossy().to_lowercase());
    let Some(file) = names.next_back() else {
        return false;
    };
    let stem = file.split('.').next().unwrap_or_default();
    names.any(|folder| FOLDERS.contains(&folder.as_str()))
        || stem.starts_with("test_")
        || ["_test", "_tests", "_spec"]
            .iter()
            .any(|end| stem.ends_with(end))
        || file.contains(".test.")
        || file.contains(".spec.")
        || matches!(stem, "tests" | "conftest")
}

#[cfg(test)]
mod tests {
    use super::is_test;
    use std::path::Path;

    #[test]
    fn files_with_tests_are_known_by_their_names() {
        for test in [
            "tests/suite/main.rs",
            "src/__tests__/total.js",
            "src/total.test.ts",
            "src/total.spec.tsx",
            "pkg/total_test.go",
            "test_total.py",
            "app/conftest.py",
            "src/tests.rs",
        ] {
            assert!(is_test(Path::new(test)), "{test}");
        }
        for other in ["src/latest.rs", "contest.py", "src/testing.rs", "a.txt", ""] {
            assert!(!is_test(Path::new(other)), "{other}");
        }
    }
}
