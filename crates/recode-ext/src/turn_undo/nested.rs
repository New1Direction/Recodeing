//! Projects in one another. A folder and one inside it each have a list of turns and a lock of their
//! own, but the files inside belong to both. So files move in one only while no turn runs in the other.
//!
//! The folders around a project are asked by their names. For the ones inside it, each turn notes in the
//! file `root` beside its list which folder it is about.
//!
//! # Limits
//!
//! - A turn that begins in the other folder while files move does not wait for that, and can take what
//!   moves for its own work.
//! - A turn whose note could not be written, as on a full disk, is not seen from a folder around it.

use super::opened::lock;
use super::{create_private_dir, project_bucket_dir, unfinished};
use crate::state_file::{StateFileError, replace};
use std::fs;
use std::io;
use std::path::Path;

const ROOT: &str = "root";
const ONLY_ITS_OWNER: u32 = 0o600;

/// Notes that the turns in `bucket` are about the folder `root`.
pub(super) fn note(bucket: &Path, root: &Path) -> io::Result<()> {
    let root = fs::canonicalize(root)?;
    let (file, root) = (bucket.join(ROOT), root.to_string_lossy());
    if fs::read_to_string(&file).is_ok_and(|known| known == root) {
        return Ok(());
    }
    create_private_dir(bucket)?;
    replace(&file, root.as_bytes(), Some(ONLY_ITS_OWNER))
}

/// A folder around `root` or inside it in which a turn runs, when there is one. `bucket` is the one of
/// `root` itself.
pub(super) fn running(bucket: &Path, root: &Path) -> Result<Option<String>, StateFileError> {
    let (Some(undo), Ok(root)) = (bucket.parent(), fs::canonicalize(root)) else {
        return Ok(None);
    };
    for around in root.ancestors().skip(1) {
        if is_running(&project_bucket_dir(undo, around))? {
            return Ok(Some(around.to_string_lossy().into_owned()));
        }
    }
    let root = root.to_string_lossy();
    for other in fs::read_dir(undo).into_iter().flatten().flatten() {
        let other = other.path();
        let folder = fs::read_to_string(other.join(ROOT)).ok();
        let inside = folder.filter(|folder| Path::new(folder).starts_with(&*root));
        if let Some(inside) = inside
            && other != bucket
            && is_running(&other)?
        {
            return Ok(Some(inside));
        }
    }
    Ok(None)
}

/// Under the lock of that project, because [`unfinished::is_running`] holds the record of a turn that was
/// cut off for a moment, and somebody who enters it then would pass it over.
fn is_running(bucket: &Path) -> Result<bool, StateFileError> {
    if !unfinished::is_any(bucket) {
        return Ok(false);
    }
    let _lock = lock(bucket)?;
    Ok(unfinished::is_running(bucket))
}
