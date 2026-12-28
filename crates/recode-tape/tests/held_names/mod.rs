//! The names that a folder is known by, and a repository that a link leads to.

use std::fs;
use std::path::{Path, PathBuf};

/// `folder` by its path, and by the name that leads through no link, where the system knows the word for that, as macOS
/// does. Recodeing goes by such a name to a folder that it holds.
pub fn names_of(folder: &Path) -> Vec<PathBuf> {
    let strict = PathBuf::from(format!("/.nofollow{}", folder.display()));
    let names = [folder.to_path_buf(), strict];
    names.into_iter().filter(|name| name.exists()).collect()
}

/// Moves the repository of `project` to `kept`, which a link leads to from then on, as for a person who keeps the
/// repositories on another disk.
pub fn keep_repository_at(project: &Path, kept: &Path) {
    let usual = project.join(".git");
    fs::rename(&usual, kept).unwrap();
    std::os::unix::fs::symlink(kept, usual).unwrap();
}
