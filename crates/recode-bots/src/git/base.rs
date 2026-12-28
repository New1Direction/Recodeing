//! Moving the base branch forward to a release, also when somebody has it checked out.
//!
//! Only to move the branch would leave the files of that checkout as they were: Git would show the release
//! there as changes that take it back, and the person's next commit would have them. So the checkout goes along
//! (`git merge --ff-only`). Git then changes files before the branch, stops at a file that somebody changed, and
//! keeps every other change.
//!
//! # Limits
//!
//! - A checkout with changes that are not committed stops the release before anything is pushed, also when the
//!   release has other files. New files that Git does not know stop it only when the release has files of that name.
//! - Git does not take the folder of a submodule along, so a release that moves one stops where that folder is filled.
//! - A push takes time. What somebody does to the checkout meanwhile can still keep the branch where it is: then
//!   the release is on `origin`, nothing of theirs was changed, and the error says both.
//! - Where nobody has the branch checked out, somebody who goes to it in the very moment in which it is moved can
//!   get the files from before.

use super::{
    git, git_checkout, has_remote, open_checkout, push_checked, rev_parse, rev_parse_checkout,
    valid_branch,
};
use crate::error::{BotsError, Result};
use recode_tape::checkout::Checkout;
use recode_tape::outgoing;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Names in one message.
const MAX_NAMES: usize = 5;

/// Push `commit` to `<base_branch>` at `origin`, if there is such a remote, and then move the local branch of
/// that name forward to it, with the folder in which it is checked out. When that branch has a commit that is not
/// in `commit`, someone worked on it since, and nothing is pushed or moved: that commit would be on no branch any
/// more. Nor is it when the folder has changes that are not committed.
pub fn advance_base_and_push(
    worktree: &Path,
    repo: &Path,
    base_branch: &str,
    commit: &str,
) -> Result<()> {
    if !valid_branch(base_branch) {
        return Err(BotsError::Git(format!(
            "unsafe base branch `{base_branch}`"
        )));
    }
    let wt = open_checkout(repo, worktree)?;
    let commit = rev_parse_checkout(&wt, commit)?;
    let name = format!("refs/heads/{base_branch}");
    let now = git(repo, &["for-each-ref", "--format=%(objectname)", &name])?;
    let now = now.trim();
    let is_in = |a: &str, b: &str| git(repo, &["merge-base", "--is-ancestor", a, b]).is_ok();
    let is_there = !now.is_empty() && is_in(&commit, now);
    if !is_there && !now.is_empty() && !is_in(now, &commit) {
        return Err(BotsError::Git(format!(
            "`{base_branch}` has commits that this release does not have, so it was not moved and nothing was pushed"
        )));
    }
    let base = Base {
        repo,
        name: &name,
        now,
        commit: &commit,
    };
    if !is_there {
        base.can_move().map_err(|why| {
            BotsError::BaseInUse(format!(
                "`{base_branch}` was not moved and nothing was pushed: {why}"
            ))
        })?;
    }
    // First, so that a commit that may not be pushed does not become the local base branch either.
    let is_pushed = has_remote(repo, "origin");
    if is_pushed {
        push_checked(&outgoing::check_as_checkout(
            &wt,
            &commit,
            base_branch,
            "origin",
        )?)?;
    }
    if is_there {
        return Ok(());
    }
    base.advance().map_err(|error| {
        let pushed = match is_pushed {
            true => "the release was pushed to `origin`, but",
            false => "nothing was pushed, and",
        };
        BotsError::BaseInUse(format!(
            "{pushed} `{base_branch}` on this computer was not moved, and no change of yours was touched ({error}). `git stash` puts changes aside, and `git stash pop` brings them back"
        ))
    })
}

/// A branch, where it is and where it goes.
struct Base<'a> {
    repo: &'a Path,
    /// With `refs/heads/`.
    name: &'a str,
    /// Empty when there is no such branch yet.
    now: &'a str,
    commit: &'a str,
}

impl Base<'_> {
    /// An error says what is in the way and what to do about it.
    fn can_move(&self) -> std::result::Result<(), String> {
        let said = |error: BotsError| {
            format!("Git could not tell what a folder with it has ({error}). See to that first")
        };
        let folders = git(self.repo, &["worktree", "list", "--porcelain"]).map_err(said)?;
        let folders = checkouts(&folders);
        for (folder, _) in folders.iter().filter(|(folder, _)| folder.exists()) {
            if is_rebased(self.repo, folder, self.name).map_err(said)? {
                let place = folder.display();
                return Err(format!(
                    "it is being rebased in {place}. `git rebase --abort` there stops that. A finished one changes the branch, and this release does not fit on it then"
                ));
            }
        }
        let folders = with_branch(folders, self.name);
        let folder = match &folders[..] {
            [] => return Ok(()),
            [folder] => folder,
            several => return Err(in_several(several)),
        };
        let place = folder.display();
        if !folder.exists() {
            return Err(format!(
                "it is checked out in {place}, which is not there now. Bring that folder back, or forget it with `git worktree remove --force`"
            ));
        }
        let checkout = open_checkout(self.repo, folder).map_err(said)?;
        // What was changed inside a submodule is its own, and a merge does not go there.
        let changed = [
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--ignore-submodules=dirty",
        ];
        if !git_checkout(&checkout, &changed)
            .map_err(said)?
            .trim()
            .is_empty()
        {
            return Err(format!(
                "it is checked out in {place}, with changes that are not committed. `git stash` there puts them aside, and `git stash pop` brings them back afterwards"
            ));
        }
        let moved = self.submodules().map_err(said)?;
        let is_filled = |name: &&String| folder.join(name).join(".git").exists();
        if let Some(submodule) = moved.iter().find(is_filled) {
            return Err(format!(
                "it is checked out in {place}, and the release moves the submodule {submodule}, which does not go along by itself. `git switch --detach` there lets the branch go; afterwards go back to it and run `git submodule update`"
            ));
        }
        let hidden = self.written_over(&checkout).map_err(said)?;
        if hidden.is_empty() {
            return Ok(());
        }
        let count = hidden.len();
        let names: Vec<_> = hidden.into_iter().take(MAX_NAMES).collect();
        Err(format!(
            "it is checked out in {place}, and {count} file(s) there that Git does not know would be written over: {}. Move them away",
            names.join(", ")
        ))
    }

    /// Submodules that the release adds, moves to another commit or takes away.
    fn submodules(&self) -> Result<Vec<String>> {
        if self.now.is_empty() {
            return Ok(Vec::new());
        }
        let changes = ["diff", "--raw", "-z", "--no-renames", self.now, self.commit];
        Ok(links(&git(self.repo, &changes)?))
    }

    /// Files in `checkout` that no commit has, ignored ones too, and that the release has new files of the same name for.
    fn written_over(&self, checkout: &Checkout) -> Result<Vec<String>> {
        let added = match self.now {
            "" => git(
                self.repo,
                &["ls-tree", "-r", "-z", "--name-only", self.commit],
            ),
            now => git(
                self.repo,
                &[
                    "diff",
                    "-z",
                    "--name-only",
                    "--no-renames",
                    "--diff-filter=A",
                    now,
                    self.commit,
                ],
            ),
        }?;
        let added: BTreeSet<&str> = added.split('\0').filter(|name| !name.is_empty()).collect();
        if added.is_empty() {
            return Ok(Vec::new());
        }
        let unknown = git_checkout(checkout, &["ls-files", "-z", "--others"])?;
        let unknown = unknown.split('\0').filter(|name| added.contains(name));
        Ok(unknown.map(str::to_owned).collect())
    }

    /// Asked again after a push, which can have taken a while.
    fn advance(&self) -> Result<()> {
        let folders = git(self.repo, &["worktree", "list", "--porcelain"])?;
        let folders = with_branch(checkouts(&folders), self.name);
        match &folders[..] {
            [] => {
                // Only if it is still where it was.
                let nowhere = "0".repeat(self.commit.len());
                let before = if self.now.is_empty() {
                    nowhere.as_str()
                } else {
                    self.now
                };
                git(self.repo, &["update-ref", self.name, self.commit, before])?;
                Ok(())
            }
            [folder] => {
                let checkout = open_checkout(self.repo, folder)?;
                git_checkout(
                    &checkout,
                    &[
                        // It would put changes aside, and could bring them back with conflicts.
                        "-c",
                        "merge.autoStash=false",
                        "merge",
                        "--quiet",
                        "--ff-only",
                        "--no-overwrite-ignore",
                        self.commit,
                    ],
                )?;
                if rev_parse(self.repo, self.name)? == self.commit {
                    return Ok(());
                }
                Err(BotsError::Git(format!(
                    "somebody went to another branch in {} at the same moment, which may have the release now",
                    folder.display()
                )))
            }
            several => Err(BotsError::Git(in_several(several))),
        }
    }
}

fn in_several(folders: &[PathBuf]) -> String {
    let count = folders.len();
    let folders: Vec<_> = folders.iter().take(MAX_NAMES).collect();
    let places: Vec<_> = folders.iter().map(|it| it.display().to_string()).collect();
    format!(
        "it is checked out in {count} folders ({}), and only one can go along. Go to another branch in the others",
        places.join(", ")
    )
}

/// Every folder of `git worktree list --porcelain`, with the branch that is checked out there.
fn checkouts(listed: &str) -> Vec<(PathBuf, Option<String>)> {
    let folders = listed.split("\n\n").filter_map(|entry| {
        let mut lines = entry.lines();
        let folder = lines.find_map(|line| line.strip_prefix("worktree "))?;
        let branch = lines.find_map(|line| line.strip_prefix("branch "));
        Some((PathBuf::from(folder), branch.map(str::to_owned)))
    });
    folders.collect()
}

/// The names in `git diff --raw -z --no-renames` that are a link to a commit, before or after.
fn links(changes: &str) -> Vec<String> {
    let mut parts = changes.split('\0');
    let mut found = Vec::new();
    while let (Some(about), Some(name)) = (parts.next(), parts.next()) {
        let mut modes = about.trim_start_matches(':').split(' ').take(2);
        if modes.any(|mode| mode == "160000") {
            found.push(name.to_owned());
        }
    }
    found
}

fn with_branch(folders: Vec<(PathBuf, Option<String>)>, name: &str) -> Vec<PathBuf> {
    let has_it = folders
        .into_iter()
        .filter(|(_, branch)| branch.as_deref() == Some(name));
    has_it.map(|(folder, _)| folder).collect()
}

/// Whether a rebase of the branch `name` waits in `folder`. No branch is checked out then, and the end of the
/// rebase moves this one.
fn is_rebased(repo: &Path, folder: &Path, name: &str) -> Result<bool> {
    let checkout = open_checkout(repo, folder)?;
    for file in ["rebase-merge/head-name", "rebase-apply/head-name"] {
        match checkout.open_admin_file(Path::new(file)) {
            Ok(mut handle) => {
                let mut branch = String::new();
                handle.read_to_string(&mut branch)?;
                if branch.trim() == name {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
