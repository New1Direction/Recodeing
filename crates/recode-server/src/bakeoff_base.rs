//! The commit that both variants of a bake-off start from.
//!
//! It has the files as they are now, also those that are not committed: what the winner changed is compared with
//! them, and comes into the project (`changes_api/winner.rs`). So when Git cannot take all of them, there is no
//! bake-off. There is none in a folder of a larger repository either: the variants would be of the whole repository, and
//! the folder cannot get a repository of its own without taking its files out of that one.

use super::{finish, run_git};
use crate::project_fs::create_project_dir;
use crate::project_git::{copy_index, copy_open_index, look};
use crate::worktree_commit::OWN_NAME;
use crate::worktree_list;
use recode_tape::checkout::git_command;
use std::path::{Component, Path, PathBuf};
use tokio::process::Command;

pub(super) async fn ensure_git_base_sha(
    project: &Path,
    work: &Path,
    _bake_id: &str,
) -> Result<String, String> {
    let held = recode_tools::HeldFolder::open(project).map_err(|err| err.to_string())?;
    let project_path = held.as_ref().to_path_buf();
    let is_new = match (
        held.open_dir(Path::new(".git")),
        held.open_file(Path::new(".git")),
    ) {
        (Ok(_), _) | (_, Ok(_)) => false,
        (Err(dir_err), Err(file_err))
            if dir_err.kind() == std::io::ErrorKind::NotFound
                && file_err.kind() == std::io::ErrorKind::NotFound =>
        {
            true
        }
        (Err(err), _) => return Err(format!("Cannot inspect project .git: {err}")),
    };
    if is_new {
        let has_above = held
            .path()
            .ancestors()
            .skip(1)
            .any(|folder| folder.join(".git").exists());
        if has_above
            && !finish(look(&project_path, &["ls-files"]).await)
                .await?
                .is_empty()
        {
            let top = finish(look(&project_path, &["rev-parse", "--show-toplevel"]).await).await?;
            return Err(format!(
                "Nothing was started: this project is a part of the Git repository in {top}. Open that folder for a bake-off."
            ));
        }
        run_git(&project_path, &["init"]).await?;
    }
    if is_new
        || run_git(&project_path, &["rev-parse", "HEAD"])
            .await
            .is_err()
    {
        run_git(&project_path, &["add", "-A"]).await?;
        let message = "Initial workspace snapshot";
        let commit = ["commit", "--allow-empty", "-m", message];
        run_git(&project_path, &[OWN_NAME, &commit].concat()).await?;
    }
    let head = run_git(&project_path, &["rev-parse", "HEAD"]).await?;

    // Zero-mutation dirty snapshot via temporary GIT_INDEX_FILE in Recodeing's work folder so
    // uncommitted edits are in both variants without touching the system temp folder.
    let scratch = recode_gate::work_folder(work, "recode-bake-idx-").map_err(|why| {
        format!("Your uncommitted changes could not be taken along, so nothing was started: {why}")
    })?;
    let index = scratch.path().join("index");
    let tree = tree_with_changes(&held, &index).await;
    drop(scratch);
    // Without them the variants start from older files, and their changes would be made to those.
    let tree = tree.map_err(|why| {
        format!("Your uncommitted changes could not be taken along, so nothing was started: {why}")
    })?;
    if tree == run_git(&project_path, &["rev-parse", "HEAD^{tree}"]).await? {
        return Ok(head);
    }
    let message = "Bake-off dirty workspace snapshot";
    let commit = ["commit-tree", &tree, "-p", &head, "-m", message];
    run_git(&project_path, &[OWN_NAME, &commit].concat()).await
}

/// A folder in `temp` and a branch for each variant, both at `base_sha`. When one cannot be made, neither is left.
pub(super) async fn add_worktrees(
    temp: &Path,
    project: &Path,
    bake_id: &str,
    base_sha: &str,
) -> Result<[(PathBuf, String); 2], String> {
    // The person can keep temporary files on another disk, behind a link. Any other link was made by a command.
    let temp = temp.canonicalize();
    let temp = temp.map_err(|error| format!("the folder for temporary files: {error}"))?;
    let root = create_project_dir(&temp, &Path::new(worktree_list::OF_BAKEOFFS).join(bake_id))?;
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
async fn tree_with_changes(
    held: &recode_tools::HeldFolder,
    index: &Path,
) -> Result<String, String> {
    let project = held.as_ref();
    let own = run_git(project, &["rev-parse", "--git-path", "index"]).await?;
    let own_path = PathBuf::from(own);
    let inside_project = own_path.is_relative()
        && own_path
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    if inside_project {
        match held.open_file(&own_path) {
            Ok(file) => copy_open_index(file, index).map_err(|error| error.to_string())?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
    } else {
        let abs = if own_path.is_absolute() {
            own_path
        } else {
            let raw = run_git(
                project,
                &["rev-parse", "--path-format=absolute", "--git-path", "index"],
            )
            .await?;
            resolve_git_path_output(&raw, held.path())
        };
        match copy_index(&abs, index) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    let with_index = |arguments: &[&str]| {
        let mut command = Command::from(git_command());
        command.current_dir(project).args(arguments);
        command.env("GIT_INDEX_FILE", index);
        finish(command)
    };
    with_index(&["add", "-A"]).await?;
    with_index(&["write-tree"]).await
}

/// Git < 2.31 echoes `--path-format=absolute` on the first line before a relative path.
fn resolve_git_path_output(raw: &str, project_root: &Path) -> PathBuf {
    let parsed = raw
        .strip_prefix("--path-format=absolute\n")
        .or_else(|| raw.strip_prefix("--path-format=absolute\r\n"))
        .unwrap_or(raw);
    let path = Path::new(parsed);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
    }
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
        let work = tempfile::tempdir().unwrap();
        let folder = project.path();
        let id = format!("test-second-{}", std::process::id());
        run_git(folder, &["init"]).await.unwrap();
        run_git(folder, &["config", "core.trustctime", "false"])
            .await
            .unwrap();
        let second = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let in_that_second = |file: &Path| {
            let file = std::fs::File::options().append(true).open(file).unwrap();
            file.set_modified(second).unwrap();
        };
        let file = folder.join("app.js");
        std::fs::write(&file, "one\n").unwrap();
        in_that_second(&file);
        ensure_git_base_sha(folder, work.path(), &id).await.unwrap();
        in_that_second(&folder.join(".git/index"));
        std::fs::write(&file, "two\n").unwrap();
        in_that_second(&file);
        let base = ensure_git_base_sha(folder, work.path(), &id).await.unwrap();
        let taken = format!("{base}:app.js");
        assert_eq!(run_git(folder, &["show", &taken]).await.unwrap(), "two");
    }

    #[tokio::test]
    async fn a_bake_off_starts_from_the_files_as_they_are_or_not_at_all() {
        let project = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder = project.path();
        std::fs::write(folder.join("app.js"), "one\n").unwrap();
        let id = format!("test-{}", std::process::id());
        let first = ensure_git_base_sha(folder, work.path(), &id).await.unwrap();
        assert_eq!(
            ensure_git_base_sha(folder, work.path(), &id).await.unwrap(),
            first
        );

        std::fs::write(folder.join("app.js"), "two\n").unwrap();
        let base = ensure_git_base_sha(folder, work.path(), &id).await.unwrap();
        let taken = format!("{base}:app.js");
        assert_eq!(run_git(folder, &["show", &taken]).await.unwrap(), "two");
        let staged = run_git(folder, &["diff", "--cached", "--name-only"]).await;
        assert_eq!(staged.unwrap(), "");

        // Git cannot take a repository that has no commit, and leaves the rest out then too.
        let inner = folder.join("inner");
        std::fs::create_dir(&inner).unwrap();
        run_git(&inner, &["init"]).await.unwrap();
        std::fs::write(inner.join("b.js"), "b\n").unwrap();
        let error = ensure_git_base_sha(folder, work.path(), &id)
            .await
            .unwrap_err();
        assert!(error.contains("could not be taken along"), "{error}");

        let fresh = tempfile::tempdir().unwrap();
        std::fs::write(fresh.path().join("app.js"), "one\n").unwrap();
        let inner = fresh.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        run_git(&inner, &["init"]).await.unwrap();
        assert!(
            ensure_git_base_sha(fresh.path(), work.path(), &id)
                .await
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_git_folder_is_refused_without_initializing_its_target() {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().canonicalize().unwrap();
        let (project, outside, work) = (
            root.join("project"),
            root.join("outside"),
            root.join("work"),
        );
        for dir in [&project, &outside, &work] {
            std::fs::create_dir(dir).unwrap();
        }
        std::os::unix::fs::symlink(&outside, project.join(".git")).unwrap();
        assert!(
            ensure_git_base_sha(&project, &work, "bake_link")
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn resolve_git_path_output_handles_git_before_2_31_and_absolute_paths() {
        let root = Path::new("/tmp/repo/sub");
        assert_eq!(
            resolve_git_path_output("/abs/git/index", root),
            PathBuf::from("/abs/git/index")
        );
        assert_eq!(
            resolve_git_path_output("--path-format=absolute\n../.git/modules/sub/index", root),
            PathBuf::from("/tmp/repo/sub/../.git/modules/sub/index")
        );
        assert_eq!(
            resolve_git_path_output("--path-format=absolute\r\n../.git/modules/sub/index", root),
            PathBuf::from("/tmp/repo/sub/../.git/modules/sub/index")
        );
    }
}
