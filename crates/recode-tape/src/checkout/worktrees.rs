//! Making a worktree, and changing Git's list of them by one at a time.
//!
//! Git does not lock that list. An `add` that reads it while another one is half done stops with "failed to read
//! .git/worktrees/NAME/commondir", and a `prune` at such a moment can delete the entry that is being made. Agents
//! that work side by side get their worktrees at once.
//!
//! # Limits
//!
//! - The lock is one for this process. Another Recodeing, or Git in a terminal, can still come in between.
//! - It is one for all projects, and an `add` holds it until the files are there.

use super::pin::{PinnedDir, check_in_place};
use super::{Checkout, CheckoutError, git};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

static CHANGE: Mutex<()> = Mutex::new(());

pub(super) fn alone() -> MutexGuard<'static, ()> {
    // It guards no value that a panic could have left half changed.
    CHANGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `git worktree` with `args` in `project`, once no other one is at work in this process.
///
/// # Errors
///
/// As [`git`].
pub fn change_worktrees<Argument: AsRef<OsStr>>(
    project: &Path,
    args: &[Argument],
) -> Result<String, String> {
    let args = args.iter().map(AsRef::as_ref);
    let args: Vec<&OsStr> = std::iter::once(OsStr::new("worktree"))
        .chain(args)
        .collect();
    let _alone = alone();
    git(project, &args)
}

/// Makes the branch `branch` at `start`, and a worktree of it in `folder`. Neither may be there yet.
///
/// `start` is a commit, or `HEAD`. What is not committed in `project` does not come along: who wants it there makes
/// a commit of it first.
///
/// # Errors
///
/// Why Git refused, as [`git`] says it. Nothing is left of the worktree then, also when it was made and a hook of
/// the project failed after that: nobody has worked in it. A branch or a folder that was there before stays.
pub fn add_worktree(
    project: &Path,
    branch: &str,
    folder: &Path,
    start: &str,
) -> Result<(), String> {
    let _alone = alone();
    let has_folder = project.join(folder).symlink_metadata().is_ok();
    let full = format!("refs/heads/{branch}");
    // When Git cannot say, the branch may be somebody's, and it stays.
    let has_no_branch = git(project, &["for-each-ref", &full]).is_ok_and(|found| found.is_empty());
    let path = folder.to_string_lossy();
    let added = git(project, &["worktree", "add", "-b", branch, &path, start]);
    if added.is_err() {
        // Git may have made neither. Why it stopped is what the caller has to know.
        if !has_folder {
            let _ = git(project, &["worktree", "remove", "--force", &path]);
        }
        if has_no_branch {
            let _ = git(project, &["branch", "-D", branch]);
        }
    }
    added.map(drop)
}

/// Removes the worktree in `folder` and its branch `branch`, which [`add_worktree`] made for something that then did
/// not begin. Only for one that nobody has worked in: what is in it is lost. What Git cannot remove stays.
pub fn drop_unused_worktree(project: &Path, branch: &str, folder: &Path) {
    let _alone = alone();
    let path = folder.to_string_lossy();
    let _ = git(project, &["worktree", "remove", "--force", &path]);
    let _ = git(project, &["branch", "-D", branch]);
}

/// Removes a registered linked worktree of `project` safely, refusing symlink swaps and handling
/// the case where a Linux sandboxed command deleted or tampered with `<worktree>/.git` (which makes
/// `git worktree remove --force` fail Git's own back-pointer validation).
pub fn remove_worktree(project: &Path, folder: &Path) -> Result<(), CheckoutError> {
    let _alone = alone();
    let checkout = Checkout::open_worktree(project, folder)?;
    if checkout.is_locked() {
        return Err(CheckoutError::Git("worktree is locked".to_owned()));
    }
    let real_folder = checkout.work_tree_pin().real_path().to_path_buf();
    let path_str = real_folder.to_string_lossy().into_owned();
    drop(checkout);
    let project_pin = PinnedDir::open(project)?;
    match git(
        project_pin.as_ref(),
        &["worktree", "remove", "--force", &path_str],
    ) {
        Ok(_) => Ok(()),
        Err(why) if why.contains("validation failed") => {
            check_in_place(folder)?;
            let meta = fs::symlink_metadata(&real_folder).map_err(|err| CheckoutError::Io {
                path: real_folder.clone(),
                why: err.to_string(),
            })?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(CheckoutError::Replaced(folder.to_path_buf()));
            }
            fs::remove_dir_all(&real_folder).map_err(|err| CheckoutError::Io {
                path: real_folder,
                why: err.to_string(),
            })?;
            git(project_pin.as_ref(), &["worktree", "prune"]).map_err(CheckoutError::Git)?;
            Ok(())
        }
        Err(why) => Err(CheckoutError::Git(why)),
    }
}
