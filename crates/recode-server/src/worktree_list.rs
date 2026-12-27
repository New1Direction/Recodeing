//! Git's list of worktrees, changed by one at a time, without holding a thread that others need.

use crate::worktree_commit::aside;
use recode_tape::checkout;
use std::path::Path;

/// [`checkout::change_worktrees`]
pub(crate) async fn change(project: &Path, args: &[&str]) -> Result<String, String> {
    let project = project.to_path_buf();
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    aside(move || checkout::change_worktrees(&project, &args)).await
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
    aside(move || checkout::add_worktree(&project, &branch, &folder, &start)).await
}

/// [`checkout::drop_unused_worktree`]
pub(crate) async fn drop_unused(project: &Path, branch: &str, folder: &Path) {
    let (project, folder, branch) = (
        project.to_path_buf(),
        folder.to_path_buf(),
        branch.to_owned(),
    );
    let done = aside(move || {
        checkout::drop_unused_worktree(&project, &branch, &folder);
        Ok(())
    });
    // It can only fail with the thread it ran on, and the worktree then stays.
    let _: Result<(), String> = done.await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::change;
    use std::process::Command;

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

        let (one, other) = tokio::join!(
            change(&project, &["add", "-b", "one", "../one"]),
            change(&project, &["add", "-b", "other", "../other"]),
        );

        assert!(one.is_ok() && other.is_ok(), "{one:?} {other:?}");
        assert!(!temp.path().join("overlap").exists());
    }
}
