//! No work of a swarm's members is lost, and none of the project they are merged into.

use super::stop_tests::{Swarm as Live, until, write_program};
use super::tests::{init_git_repo, sample_member};
use super::worktrees::create_worker_worktree;
use super::{MemberState, SwarmManager, WorkspaceMode};
use crate::Shared;
use crate::theirs::PRIVATE;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A swarm in a project with one commit, and its member `builder` with a worktree.
struct Swarm {
    _temp: tempfile::TempDir,
    project: PathBuf,
    state: Arc<Shared>,
    manager: Arc<SwarmManager>,
    id: String,
    folder: PathBuf,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

impl Swarm {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        init_git_repo(&project);
        let mut shared =
            Arc::try_unwrap(crate::tests::test_state("mock", None)).unwrap_or_else(|_| panic!());
        let dirs = crate::tests::temp_dirs(&temp.path().join("home"));
        fs::create_dir_all(&dirs.data).unwrap();
        shared.dirs_override = Some(dirs.clone());
        *shared.project_dir.write().unwrap() = project.clone();
        let state = Arc::new(shared);
        let manager = state.swarm_manager.clone();
        let made = manager.create_swarm(&state, None, "Build it", false, None, None);
        let id = made.unwrap().id;
        let (folder, branch) = create_worker_worktree(&project, &dirs.data, &id, "builder")
            .await
            .unwrap();
        let mut member = sample_member("builder");
        member.workspace = WorkspaceMode::Share;
        member.worktree_path = Some(folder.display().to_string());
        member.branch = Some(branch);
        let mut swarms = manager.swarms.lock().unwrap();
        swarms.get_mut(&id).unwrap().members.push(member);
        drop(swarms);
        Self {
            _temp: temp,
            project,
            state,
            manager,
            id,
            folder,
        }
    }

    async fn action(&self, action: serde_json::Value) -> Result<serde_json::Value, String> {
        self.manager
            .handle_action(&self.state, &self.id, &action)
            .await
            .map_err(|refused| refused.view().to_string())
    }

    async fn merge(&self) -> Result<serde_json::Value, String> {
        self.manager
            .merge_member(&self.state, &self.id, "builder", None)
            .await
            .map_err(|refused| refused.to_string())
    }
}

#[tokio::test]
async fn a_member_whose_changes_cannot_be_read_is_not_merged() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    let index = git(&swarm.folder, &["rev-parse", "--git-path", "index"]);
    fs::write(swarm.folder.join(index), "damaged").unwrap();

    let refused = swarm.merge().await.unwrap_err();

    assert!(
        refused.contains("Git cannot tell what is uncommitted"),
        "{refused}"
    );
    assert!(swarm.folder.join("new.txt").exists());
}

#[tokio::test]
async fn a_member_with_a_repository_in_its_worktree_is_not_merged_without_it() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    let site = swarm.folder.join("site");
    init_git_repo(&site);

    let refused = swarm.merge().await.unwrap_err();

    assert!(refused.contains("`site`"), "{refused}");
    assert!(site.join(".git").exists());
    assert!(!swarm.project.join("site").exists());
    assert_eq!(
        git(&swarm.folder, &["status", "--short"]).lines().count(),
        2
    );
}

#[tokio::test]
async fn the_diff_of_a_member_has_what_it_committed_and_what_it_did_not() {
    let swarm = Swarm::new().await;
    for (file, is_committed) in [("one.txt", true), ("two.txt", false)] {
        fs::write(swarm.folder.join(file), "work\n").unwrap();
        git(&swarm.folder, &["add", "-A"]);
        if is_committed {
            git(&swarm.folder, &["commit", "-qm", file]);
        }
    }

    let diff = swarm
        .manager
        .member_diff(&swarm.state, &swarm.id, "builder");

    let diff = diff.await.unwrap();
    let text = diff["diff"].as_str().unwrap();
    assert!(
        text.contains("one.txt") && text.contains("two.txt"),
        "{text}"
    );
}

#[tokio::test]
async fn a_diff_that_git_cannot_make_is_not_shown_as_no_changes() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    let index = git(&swarm.folder, &["rev-parse", "--git-path", "index"]);
    fs::write(swarm.folder.join(index), "damaged").unwrap();

    let diff = swarm
        .manager
        .member_diff(&swarm.state, &swarm.id, "builder");

    let refused = diff.await.unwrap_err();
    assert!(refused.contains("Git cannot show the changes"), "{refused}");
}

#[tokio::test]
async fn nothing_is_merged_into_a_project_whose_state_cannot_be_read() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    fs::write(swarm.project.join("mine.txt"), "uncommitted\n").unwrap();
    // A setting of this folder alone that `git status` stops at, and `git merge` does not.
    git(
        &swarm.project,
        &["config", "extensions.worktreeConfig", "true"],
    );
    let setting = [
        "config",
        "--worktree",
        "status.showUntrackedFiles",
        "perhaps",
    ];
    git(&swarm.project, &setting);

    let refused = swarm.merge().await.unwrap_err();

    assert!(
        refused.contains("Git cannot tell whether your main workspace"),
        "{refused}"
    );
    assert!(!swarm.project.join("new.txt").exists());
}

#[tokio::test]
async fn a_merge_that_could_not_be_undone_is_not_called_undone() {
    use std::os::unix::fs::PermissionsExt;
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    // The project has a commit of its own, so that Git makes one for the merge and asks this hook. The lock it
    // leaves stops the undoing too.
    git(
        &swarm.project,
        &["commit", "-q", "--allow-empty", "-m", "mine"],
    );
    let hook = swarm.project.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = "#!/bin/sh\n: > .git/index.lock\necho refused by the hook >&2\nexit 1\n";
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let refused = swarm.merge().await.unwrap_err();

    assert!(refused.contains("still in the middle"), "{refused}");
    assert!(refused.contains("refused by the hook"), "{refused}");
    git(&swarm.project, &["rev-parse", "--verify", "MERGE_HEAD"]);
}

#[tokio::test]
async fn adding_a_member_whose_name_is_taken_leaves_its_worktree_alone() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();

    let add = json!({ "action": "add", "name": "builder", "brief": "Again", "workspace": "share" });
    let refused = swarm.action(add).await.unwrap_err();

    assert!(refused.contains("already exists"), "{refused}");
    assert!(swarm.folder.join("new.txt").exists());
    let made = fs::read_dir(swarm.folder.parent().unwrap()).unwrap();
    assert_eq!(
        made.count(),
        1,
        "no worktree is made for a member that is refused"
    );
}

#[tokio::test]
async fn a_member_that_can_get_no_worktree_is_not_added_to_your_own_files() {
    let swarm = Swarm::new().await;
    // The second worktree is refused, so that the first one has to go again.
    let hook = swarm.project.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = r#"case "$PWD" in *-2) echo refused by the hook >&2; exit 1;; esac"#;
    write_program(&hook, script);
    let before = git(&swarm.project, &["branch", "--list"]);

    let add =
        json!({ "action": "add", "name": "page", "brief": "Build", "workspace": "share", "n": 2 });
    let refused = swarm.action(add).await.unwrap_err();

    assert!(refused.contains("Nobody was added: @page-2"), "{refused}");
    assert!(refused.contains("refused by the hook"), "{refused}");
    let record = swarm.manager.get_swarm(&swarm.state, &swarm.id).unwrap();
    assert!(
        !record
            .members
            .iter()
            .any(|member| member.name.starts_with("page"))
    );
    assert!(
        swarm
            .state
            .swarm_manager
            .controls
            .lock()
            .unwrap()
            .is_empty()
    );
    let left = fs::read_dir(swarm.folder.parent().unwrap()).unwrap();
    assert_eq!(left.count(), 1, "only the one of `builder`");
    assert_eq!(git(&swarm.project, &["branch", "--list"]), before);
}

#[tokio::test]
async fn ending_a_member_or_a_swarm_says_first_what_would_be_lost() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    init_git_repo(&swarm.folder.join("site"));
    let kill = json!({ "action": "kill", "name": "builder" });

    let refused = swarm.action(kill.clone()).await.unwrap_err();
    for part in [
        "unsaved_work",
        "@builder has 2 uncommitted file(s)",
        "`site`",
    ] {
        assert!(refused.contains(part), "{refused}");
    }
    let state = &swarm.state;
    let deleted = swarm.manager.delete_swarm(state, &swarm.id, false).await;
    let refused = deleted.unwrap_err().to_string();
    assert!(refused.contains("@builder has 2 uncommitted"), "{refused}");
    assert!(swarm.folder.join("new.txt").exists());
    let record = swarm.manager.get_swarm(state, &swarm.id).unwrap();
    let builder = record
        .members
        .iter()
        .find(|member| member.name == "builder");
    assert_ne!(builder.unwrap().state, MemberState::Killed);

    let agreed = json!({ "action": "kill", "name": "builder", "discard_work": true });
    swarm.action(agreed).await.unwrap();
    assert!(!swarm.folder.exists());
}

#[tokio::test]
async fn a_member_whose_work_is_on_its_branch_ends_without_a_question() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    git(&swarm.folder, &["add", "-A"]);
    git(&swarm.folder, &["commit", "-qm", "not merged yet"]);
    let branch = git(&swarm.folder, &["branch", "--show-current"]);

    let kill = json!({ "action": "kill", "name": "builder" });
    swarm.action(kill).await.unwrap();

    assert!(!swarm.folder.exists());
    let kept = git(&swarm.project, &["show", &format!("{branch}:new.txt")]);
    assert_eq!(kept, "work");
}

#[tokio::test]
async fn members_share_a_folder_that_has_no_commit_and_no_other() {
    let swarm = Swarm::new().await;
    let folder = tempfile::tempdir().unwrap();
    *swarm.state.project_dir.write().unwrap() = folder.path().to_path_buf();
    let add = |name: &str| json!({ "action": "add", "name": name, "brief": "Build", "workspace": "share" });

    let added = swarm.action(add("one")).await.unwrap();
    let members = added["swarm"]["members"].as_array().unwrap();
    let one = members.iter().find(|member| member["name"] == "one");
    assert_eq!(one.unwrap()["workspace"], "inherit");

    // A repository that Git cannot read is not one without a commit.
    fs::create_dir(folder.path().join(".git")).unwrap();
    fs::write(folder.path().join(".git/HEAD"), "damaged").unwrap();
    let refused = swarm.action(add("two")).await.unwrap_err();
    assert!(refused.contains("Nobody was added: @two"), "{refused}");
}

#[tokio::test]
async fn a_name_used_again_leaves_the_branch_of_the_ended_member_alone() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    git(&swarm.folder, &["add", "-A"]);
    git(&swarm.folder, &["commit", "-qm", "not merged yet"]);
    let branch = git(&swarm.folder, &["branch", "--show-current"]);
    let kill = json!({ "action": "kill", "name": "builder" });
    swarm.action(kill).await.unwrap();

    let add = json!({ "action": "add", "name": "builder", "brief": "Again", "workspace": "share" });
    let added = swarm.action(add).await.unwrap();

    let members = added["swarm"]["members"].as_array().unwrap();
    let again = members.iter().find(|member| member["name"] == "builder");
    assert_ne!(again.unwrap()["branch"], json!(branch));
    assert!(again.unwrap()["worktree_path"].is_string());
    let kept = git(&swarm.project, &["show", &format!("{branch}:new.txt")]);
    assert_eq!(kept, "work");
}

#[tokio::test]
async fn a_member_whose_worktree_is_gone_does_not_work_in_your_own_files() {
    let swarm = Live::new();
    let gone = swarm.temp.path().join("gone").display().to_string();
    swarm.change_member(|member| {
        member.worktree_path = Some(gone.clone());
        member.branch = Some("recode/builder".into());
    });
    let post = json!({ "action": "post", "author": "user", "body": "@builder go on" });
    swarm.action(post).await;
    let said = || {
        let mut said = String::new();
        swarm.change_member(|member| said = member.last_summary.clone());
        said
    };
    until("the turn ends", || !said().is_empty()).await;
    assert!(said().contains("is gone"), "{}", said());
    assert!(swarm.started().is_empty(), "no worker was started");
}

/// The folder for Recodeing's own data can be on another disk. No command of an agent can change anything there, so what
/// a link on the way to it leads to is the right one.
#[cfg(unix)]
#[tokio::test]
async fn a_member_is_checked_and_merged_where_the_data_folder_is_behind_a_link() {
    let swarm = Swarm::new().await;
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    let home = swarm.project.with_file_name("home");
    let disk = swarm.project.with_file_name("disk");
    fs::rename(&home, &disk).unwrap();
    std::os::unix::fs::symlink(&disk, &home).unwrap();

    let (state, id) = (&swarm.state, &swarm.id);
    let shown = swarm.manager.member_diff(state, id, "builder").await;
    let check = Some("test -f new.txt");
    let merged = swarm.manager.merge_member(state, id, "builder", check);
    let merged = merged.await.map_err(|refused| refused.to_string());

    assert_eq!(shown.unwrap()["stat"], "?? new.txt");
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        assert!(merged.unwrap_err().contains("Pre-merge check failed"));
        return;
    }
    merged.unwrap();
    assert!(swarm.project.join("new.txt").exists());
}

/// Recodeing's folder for data can be in a home folder that is a repository itself.
/// Deleting or tampering `<worktree>/.git` never touches `home` or leaks `PRIVATE`, and an
/// unregistered worktree directory is refused outright.
#[tokio::test]
async fn a_member_whose_worktree_lost_its_git_is_not_taken_for_a_repository_around_it() {
    let swarm = Swarm::new().await;
    let home = swarm._temp.path().join("home");
    init_git_repo(&home);
    fs::write(home.join("shared.txt"), PRIVATE).unwrap();
    fs::write(swarm.folder.join("new.txt"), "work\n").unwrap();
    // Point `<worktree>/.git` at `home/.git`, then remove it: project-anchored resolution ignores `.git`.
    fs::write(
        swarm.folder.join(".git"),
        format!("gitdir: {}\n", home.join(".git").display()),
    )
    .unwrap();
    let commits = git(&home, &["for-each-ref"]);

    let state = &swarm.state;
    let shown = swarm
        .manager
        .member_diff(state, &swarm.id, "builder")
        .await
        .unwrap();
    assert_eq!(shown["stat"], "?? new.txt");
    assert!(!shown.to_string().contains(PRIVATE), "{shown}");

    // Delete `<worktree>/.git`: kill without discard still detects unsaved `new.txt`, and `home` stays untouched.
    fs::remove_file(swarm.folder.join(".git")).unwrap();
    let kill = json!({ "action": "kill", "name": "builder" });
    let ended = swarm.action(kill).await.unwrap_err();
    assert!(
        ended.contains("builder") && !ended.contains(PRIVATE),
        "{ended}"
    );
    assert_eq!(git(&home, &["for-each-ref"]), commits);
    assert_eq!(git(&home, &["diff", "--name-only"]), "shared.txt");
    assert!(swarm.folder.join("new.txt").exists());

    // Unregistering the worktree from `project/.git/worktrees` refuses diff, merge, and kill cleanly.
    fs::remove_dir_all(
        swarm
            .project
            .join(".git/worktrees")
            .join(swarm.folder.file_name().unwrap()),
    )
    .unwrap();
    let shown = swarm.manager.member_diff(state, &swarm.id, "builder").await;
    let merged = swarm.merge().await;
    let ended = swarm
        .action(json!({ "action": "kill", "name": "builder" }))
        .await;
    for answer in [shown, merged, ended] {
        let refused = answer.unwrap_err();
        assert!(
            refused.contains("not a registered worktree") && !refused.contains(PRIVATE),
            "{refused}"
        );
    }
    assert_eq!(git(&home, &["for-each-ref"]), commits);
    assert_eq!(git(&home, &["diff", "--name-only"]), "shared.txt");
    assert!(swarm.folder.join("new.txt").exists());
}
