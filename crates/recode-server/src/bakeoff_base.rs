//! The commit that both variants of a bake-off start from.
//!
//! It has the files as they are now, also those that are not committed: what the winner changed is compared with
//! them, and comes into the project (`changes_api/winner.rs`). So when Git cannot take all of them, there is no
//! bake-off. There is none in a folder of a larger repository either: the variants would be of the whole repository, and
//! the folder cannot get a repository of its own without taking its files out of that one.

use super::{finish, run_git};
use crate::project_git::copy_index;
use crate::worktree_commit::OWN_NAME;
use crate::worktree_list;
use recode_tape::checkout::repository_above;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub(super) async fn ensure_git_base_sha(project: &Path, bake_id: &str) -> Result<String, String> {
    let is_new = !project.join(".git").exists();
    if is_new {
        let folder = project.to_path_buf();
        let above = tokio::task::spawn_blocking(move || repository_above(&folder)).await;
        if let Some(top) = above.map_err(|error| error.to_string())?? {
            let top = top.display();
            return Err(format!(
                "Nothing was started: this project is a part of the Git repository in {top}. Open that folder for a bake-off."
            ));
        }
        run_git(project, &["init"]).await?;
    }
    if is_new || run_git(project, &["rev-parse", "HEAD"]).await.is_err() {
        run_git(project, &["add", "-A"]).await?;
        let message = "Initial workspace snapshot";
        let commit = ["commit", "--allow-empty", "-m", message];
        run_git(project, &[OWN_NAME, &commit].concat()).await?;
    }
    let head = run_git(project, &["rev-parse", "HEAD"]).await?;

    // Zero-mutation dirty snapshot via temporary GIT_INDEX_FILE so uncommitted edits are in both variants.
    let index = std::env::temp_dir().join(format!("recode-bake-idx-{bake_id}"));
    let tree = tree_with_changes(project, &index).await;
    let _ = fs::remove_file(&index);
    // Without them the variants start from older files, and their changes would be made to those.
    let tree = tree.map_err(|why| {
        format!("Your uncommitted changes could not be taken along, so nothing was started: {why}")
    })?;
    if tree == run_git(project, &["rev-parse", "HEAD^{tree}"]).await? {
        return Ok(head);
    }
    let message = "Bake-off dirty workspace snapshot";
    let commit = ["commit-tree", &tree, "-p", &head, "-m", message];
    run_git(project, &[OWN_NAME, &commit].concat()).await
}

/// A folder and a branch for each variant, both at `base_sha`. When one cannot be made, neither is left.
pub(super) async fn add_worktrees(
    project: &Path,
    bake_id: &str,
    base_sha: &str,
) -> Result<[(PathBuf, String); 2], String> {
    let root = std::env::temp_dir().join("recode-bakeoffs").join(bake_id);
    fs::create_dir_all(&root).map_err(|error| format!("{}: {error}", root.display()))?;
    let sides = ["a", "b"].map(|side| (root.join(side), format!("bakeoff/{bake_id}-{side}")));
    for made in 0..sides.len() {
        let (folder, branch) = &sides[made];
        if let Err(why) = worktree_list::add(project, branch, folder, base_sha).await {
            drop_worktrees(project, &sides[..made]).await;
            return Err(why);
        }
    }
    Ok(sides)
}

/// Removes the worktrees of a bake-off that did not begin.
pub(super) async fn drop_worktrees(project: &Path, sides: &[(PathBuf, String)]) {
    for (folder, branch) in sides {
        worktree_list::drop_unused(project, branch, folder).await;
    }
}

/// The files of `project` as they are now, as a tree. Only the index at `index` is written.
async fn tree_with_changes(project: &Path, index: &Path) -> Result<String, String> {
    let own = run_git(project, &["rev-parse", "--git-path", "index"]).await?;
    let own = project.join(PathBuf::from(own));
    if own.is_file() {
        copy_index(&own, index).map_err(|error| error.to_string())?;
    }
    let with_index = |arguments: &[&str]| {
        let mut command = Command::new("git");
        command.arg("-C").arg(project).args(arguments);
        command.env("GIT_INDEX_FILE", index);
        finish(command)
    };
    with_index(&["add", "-A"]).await?;
    with_index(&["write-tree"]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git warns of each file whose line ends it will change, and says after that what is wrong.
    #[cfg(unix)]
    #[tokio::test]
    async fn why_git_failed_is_told_after_many_warnings_and_without_a_login() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        run_git(folder, &["init"]).await.unwrap();
        let alias = "!for n in $(seq 200); do echo warning: file $n; done >&2; \
            echo no answer from https://someone:not-a-real-one@example.invalid/x >&2; exit 1";
        let set = ["config", "alias.fail", alias];
        run_git(folder, &set).await.unwrap();
        let said = run_git(folder, &["fail"]).await.unwrap_err();
        assert!(said.contains("no answer from https://"), "{said}");
        assert!(!said.contains("not-a-real-one"), "{said}");
    }

    /// Its length and time are what the index has, as when it is made in the second of a `git add`.
    #[tokio::test]
    async fn an_edit_that_only_its_content_shows_is_taken_along() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        let id = format!("test-second-{}", std::process::id());
        run_git(folder, &["init"]).await.unwrap();
        run_git(folder, &["config", "core.trustctime", "false"])
            .await
            .unwrap();
        let second = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let in_that_second = |file: &Path| {
            let file = fs::File::options().append(true).open(file).unwrap();
            file.set_modified(second).unwrap();
        };
        let file = folder.join("app.js");
        fs::write(&file, "one\n").unwrap();
        in_that_second(&file);
        ensure_git_base_sha(folder, &id).await.unwrap();
        in_that_second(&folder.join(".git/index"));
        fs::write(&file, "two\n").unwrap();
        in_that_second(&file);
        let base = ensure_git_base_sha(folder, &id).await.unwrap();
        let taken = format!("{base}:app.js");
        assert_eq!(run_git(folder, &["show", &taken]).await.unwrap(), "two");
    }

    #[tokio::test]
    async fn a_bake_off_starts_from_the_files_as_they_are_or_not_at_all() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        fs::write(folder.join("app.js"), "one\n").unwrap();
        let id = format!("test-{}", std::process::id());
        let first = ensure_git_base_sha(folder, &id).await.unwrap();
        assert_eq!(ensure_git_base_sha(folder, &id).await.unwrap(), first);

        fs::write(folder.join("app.js"), "two\n").unwrap();
        let base = ensure_git_base_sha(folder, &id).await.unwrap();
        let taken = format!("{base}:app.js");
        assert_eq!(run_git(folder, &["show", &taken]).await.unwrap(), "two");
        let staged = run_git(folder, &["diff", "--cached", "--name-only"]).await;
        assert_eq!(staged.unwrap(), "");

        // Git cannot take a repository that has no commit, and leaves the rest out then too.
        let inner = folder.join("inner");
        fs::create_dir(&inner).unwrap();
        run_git(&inner, &["init"]).await.unwrap();
        fs::write(inner.join("b.js"), "b\n").unwrap();
        let error = ensure_git_base_sha(folder, &id).await.unwrap_err();
        assert!(error.contains("could not be taken along"), "{error}");

        let fresh = tempfile::tempdir().unwrap();
        fs::write(fresh.path().join("app.js"), "one\n").unwrap();
        let inner = fresh.path().join("inner");
        fs::create_dir(&inner).unwrap();
        run_git(&inner, &["init"]).await.unwrap();
        assert!(ensure_git_base_sha(fresh.path(), &id).await.is_err());
    }
}
