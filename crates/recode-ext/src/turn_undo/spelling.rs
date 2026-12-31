//! A turn that changes the spelling of a name ([`crate::spelling`]) looks like one that deletes a file and makes another,
//! while both paths lead to the same file.

use super::write::Change;
use crate::spelling::{Listed, number};
use std::collections::BTreeMap;
use std::path::Path;

/// Paths of `changes` that are only another spelling, each with the path of `changes` that has the
/// name the file has now. When none has it, because a crash came between the names of two folders, that is
/// the path that is to go. Two hard links are two names, and not in here.
pub(super) fn others<'a>(root: &Path, changes: &'a [Change]) -> BTreeMap<&'a str, &'a str> {
    let mut same = BTreeMap::new();
    for change in changes {
        if let Some(file) = number(&root.join(&change.path)) {
            same.entry(file).or_insert_with(Vec::new).push(change);
        }
    }
    let mut listed = Listed::of(root);
    let mut others = BTreeMap::new();
    for same in same.into_values().filter(|same| same.len() > 1) {
        let (mut real, mut spelled): (Vec<&Change>, Vec<&Change>) = same
            .into_iter()
            .partition(|change| listed.has(Path::new(&change.path)));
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
