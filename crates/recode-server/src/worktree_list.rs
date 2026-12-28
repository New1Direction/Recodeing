//! Git's list of worktrees, changed by one at a time, without holding a thread that others need.
//!
//! They lie where the commands of other agents may write, so a link on the way to one is not followed: Git would make or
//! remove one where it leads.

use crate::worktree_commit::aside;
use recode_tape::checkout;
pub(crate) use recode_tools::check_place;
use std::path::Path;

/// Where the worktrees of threads and Walk Away runs are, in their project.
pub(crate) const IN_PROJECT: &str = ".recode/worktrees";
/// Where the two worktrees of each bake-off are, in the folder for temporary files.
pub(crate) const OF_BAKEOFFS: &str = "recode-bakeoffs";
/// Where the worktree of each remote agent on this computer is, in the same folder.
pub(crate) const OF_ORBS: &str = "recode-orbs";
/// Where the worktrees of each swarm are, in Recodeing's folder for its data. The name of each begins with [`OF_MEMBER`].
pub(crate) const OF_SWARMS: &str = "swarms";
pub(crate) const OF_MEMBER: &str = "wt-";

/// Whether `folder` is one that Recodeing makes a worktree in. A project can be a part of a repository further up, and a
/// worktree is none.
pub(crate) fn is_for_a_worktree(folder: &Path) -> bool {
    let is_in = |place: &str, above: usize| {
        let around = folder.ancestors().nth(above);
        around.is_some_and(|around| around.ends_with(place))
    };
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    is_in(IN_PROJECT, 1)
        || is_in(OF_ORBS, 1)
        || is_in(OF_BAKEOFFS, 2)
        || (is_in(OF_SWARMS, 2) && name.starts_with(OF_MEMBER))
}

/// Removes the worktree in `folder` with all that is in it, and takes it off the list. It can be gone already.
pub(crate) async fn remove(project: &Path, folder: &Path) -> Result<(), String> {
    let (project, folder) = (project.to_path_buf(), folder.to_path_buf());
    aside(move || {
        check_place(&folder)?;
        let path = folder.to_string_lossy();
        checkout::change_worktrees(&project, &["remove", "--force", &path]).map(drop)
    })
    .await
}

/// [`checkout::add_worktree`]
pub(crate) async fn add(
    project: &Path,
    branch: &str,
    folder: &Path,
    start: &str,
) -> Result<(), String> {
    let (project, folder) = (project.to_path_buf(), folder.to_path_buf());
    let [branch, start] = [branch, start].map(str::to_owned);
    aside(move || {
        check_place(&folder)?;
        checkout::add_worktree(&project, &branch, &folder, &start)
    })
    .await
}

/// [`checkout::drop_unused_worktree`]
pub(crate) async fn drop_unused(project: &Path, branch: &str, folder: &Path) {
    let (project, folder, branch) = (
        project.to_path_buf(),
        folder.to_path_buf(),
        branch.to_owned(),
    );
    let done = aside(move || {
        check_place(&folder)?;
        checkout::drop_unused_worktree(&project, &branch, &folder);
        Ok(())
    });
    // The worktree stays when this fails.
    let _: Result<(), String> = done.await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::{add, is_for_a_worktree};
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn a_folder_for_a_worktree_is_known_by_where_it_is() {
        for folder in [
            "/p/.recode/worktrees/w",
            "/tmp/recode-bakeoffs/bake_1/a",
            "/data/swarms/sw_1/wt-ada",
            "/tmp/recode-orbs/orb_1",
        ] {
            assert!(is_for_a_worktree(Path::new(folder)), "{folder}");
        }
        for folder in [
            "/",
            "/p",
            "/p/.recode/worktrees",
            "/p/.recode/worktrees/w/app",
            "/worktrees/w",
            "/data/swarms/sw_1",
            "/tmp/recode-orbs",
            "/tmp/recode-orbs/orb_1/app",
            "/code/swarms/games/tetris",
        ] {
            assert!(!is_for_a_worktree(Path::new(folder)), "{folder}");
        }
    }

    #[tokio::test]
    async fn worktrees_are_made_one_after_another() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let shell = |script: &str| {
            let mut shell = Command::new("sh");
            shell.args(["-ec", script]).current_dir(temp.path());
            assert!(shell.output().unwrap().status.success(), "{script}");
        };
        // Git runs the hook while it makes a worktree. It notes when another one is being made.
        shell(
            r#"git init -q project
            git -C project -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m start
            mkdir -p project/.git/hooks
            cat > draft <<END
#!/bin/sh
if mkdir '$PWD/busy'; then sleep 1; rmdir '$PWD/busy'; else : > '$PWD/overlap'; fi
END
            install -m 755 draft project/.git/hooks/post-checkout"#,
        );

        let [one, other] = ["one", "other"].map(|name| (name, temp.path().join(name)));
        let (one, other) = tokio::join!(
            add(&project, one.0, &one.1, "HEAD"),
            add(&project, other.0, &other.1, "HEAD"),
        );

        assert!(one.is_ok() && other.is_ok(), "{one:?} {other:?}");
        assert!(!temp.path().join("overlap").exists());
    }
}
