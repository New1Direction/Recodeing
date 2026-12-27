//! Two spellings of one name. Most disks of a Mac or of Windows do not tell `Readme.md` and `README.md`
//! apart, nor `é` as one character and as two. A turn that changes the spelling then looks like one that
//! deletes a file and makes another, while both paths lead to the same file.
//!
//! The name a file really has is the one its folder lists.

use super::write::Change;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What two paths to one file have in common.
#[cfg(unix)]
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn identity(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

/// The names in folders, each folder read once.
#[derive(Default)]
struct Listed(HashMap<PathBuf, BTreeSet<OsString>>);

impl Listed {
    /// Whether `path` in `root` is spelled as the folders on the way list it.
    fn has(&mut self, root: &Path, path: &str) -> bool {
        let mut folder = root.to_path_buf();
        Path::new(path).components().all(|part| {
            let names = self.0.entry(folder.clone()).or_insert_with(|| {
                let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
                entries.map(|entry| entry.file_name()).collect()
            });
            folder.push(part);
            names.contains(part.as_os_str())
        })
    }
}

/// Paths of `changes` that are only another spelling, each with the path of `changes` that has the
/// name the file has now. When none has it, because a crash came between the names of two folders, that is
/// the path that is to go. Two hard links are two names, and not in here.
pub(super) fn others<'a>(root: &Path, changes: &'a [Change]) -> BTreeMap<&'a str, &'a str> {
    let mut same = BTreeMap::new();
    for change in changes {
        if let Some(file) = identity(&root.join(&change.path)) {
            same.entry(file).or_insert_with(Vec::new).push(change);
        }
    }
    let mut listed = Listed::default();
    let mut others = BTreeMap::new();
    for same in same.into_values().filter(|same| same.len() > 1) {
        let (mut real, mut spelled): (Vec<&Change>, Vec<&Change>) = same
            .into_iter()
            .partition(|change| listed.has(root, &change.path));
        if real.is_empty() {
            (real, spelled) = spelled
                .into_iter()
                .partition(|change| change.target.blob.is_none());
        }
        if let [real] = real[..] {
            let spelled = spelled.into_iter().map(|change| change.path.as_str());
            others.extend(spelled.map(|path| (path, real.path.as_str())));
        }
    }
    others
}

/// Gives the file `from` the spelling `to`, and its folders too. Both lead to it already.
pub(super) fn respell(root: &Path, from: &str, to: &str) -> io::Result<()> {
    let mut folder = root.to_path_buf();
    for (from, to) in Path::new(from).components().zip(Path::new(to).components()) {
        if from != to {
            fs::rename(folder.join(from), folder.join(to))?;
        }
        folder.push(to);
    }
    Ok(())
}
