//! What a branch made, in a folder of its own: the files that all branches began with, and of the branch what is kept.
//!
//! In the folder where an agent worked there can be more than that. What Git ignores, such as an installed dependency, and
//! what is in `.git` is in no list of changes, so a check that ran there could pass for a reason that nobody gets to see.
//!
//! # Limits
//!
//! - What an agent built or installed where Git ignores it is not there. Neither is a file that [`super::end`](mod@super::end)
//!   names as missing.

use super::super::conflict::{changes_in, compare};
use super::super::snapshot::{self, SnapshotError};
use super::end::tree_with;
use super::{Answer, Of, Side, cannot, kept};
use recode_ext::spelling::Listed;
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Give `folder`, a copy of the one that [`lay_out`](super::lay_out) made, what the branch `n` changed. Nobody else knows of
/// that folder. After an error it is of no use.
pub(crate) async fn make(of: Of<'_>, n: u32, folder: &Path) -> Result<(), Answer> {
    let made = async {
        let store = of.store().await?;
        let start = kept(&store, &of.name(Side::Start)).await?;
        let end = kept(&store, &of.name(Side::Branch(n))).await?;
        let listed = store.git(&compare(&start.tree, &end.tree)).await?;
        let changes = changes_in(&listed)?;
        let new = changes.iter();
        let new = new.filter_map(|(path, change)| Some((path, change.new.as_ref()?)));
        let needed = new.clone().flat_map(|(path, _)| path.ancestors().skip(1));
        let needed: HashSet<&Path> = needed.collect();
        // These go first, because a file can be where a folder was.
        let old = changes.iter().filter(|(_, change)| change.old.is_some());
        let about =
            |path: &Path, error| SnapshotError::Files(format!("`{}`: {error}", path.display()));
        for (path, _) in old {
            remove(folder, path, &needed).map_err(|error| about(path, error))?;
        }
        let tree = tree_with(&store, new.clone()).await?;
        let nothing = snapshot::save_only(&store, folder, &[]).await?;
        let there = store.aside(folder)?;
        let plan = snapshot::plan_to(&there, nothing, &tree, end.modes, &[]).await?;
        snapshot::fill(&there, &plan).await?;
        // A folder that still had something in it kept its name, which can be another spelling of the new one.
        let mut listed = Listed::of(folder);
        for (path, _) in new {
            listed.respell(path).map_err(|error| about(path, error))?;
        }
        Ok(())
    };
    made.await.map_err(cannot)
}

/// Remove the file `path` of `folder`, and the folders that it was the last one in, but for those that are `needed`.
fn remove(folder: &Path, path: &PathBuf, needed: &HashSet<&Path>) -> io::Result<()> {
    match std::fs::remove_file(folder.join(path)) {
        // Where upper and lower case are not told apart, two names can be one file.
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let above = path.ancestors().skip(1);
    let above = above.take_while(|above| above.parent().is_some() && !needed.contains(above));
    for folder in above.map(|above| folder.join(above)) {
        // Fails for one that still has something in it.
        if std::fs::remove_dir(folder).is_err() {
            break;
        }
    }
    Ok(())
}
