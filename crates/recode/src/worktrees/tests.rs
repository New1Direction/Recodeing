//! Which worktrees `recode worktrees` finds and which it removes.

use super::*;
use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

fn init_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    run(&["config", "user.name", "Recode Test"]);
    run(&["config", "user.email", "test@local"]);
    fs::write(dir.join("README.md"), "hello\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);
}

#[test]
fn a_worktree_that_git_cannot_read_and_commits_that_are_nowhere_else_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let git = |folder: &Path, args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(folder).output();
        let out = out.unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {said}");
        String::from_utf8(out.stdout).unwrap()
    };
    let root = repo.join(".recode/worktrees");
    for name in ["broken", "alone", "hidden", "work"] {
        let [folder, branch] = [root.join(name), format!("recode/{name}").into()];
        let [folder, branch] = [folder, branch].map(|text| text.display().to_string());
        git(&repo, &["worktree", "add", "-q", "-b", &branch, &folder]);
    }
    // An unregistered directory inside `.recode/worktrees` cannot be inspected safely.
    fs::create_dir_all(root.join("orphan")).unwrap();
    fs::write(root.join("orphan/new.txt"), "unregistered").unwrap();
    fs::write(root.join("broken/new.txt"), "work in progress").unwrap();
    fs::write(root.join("broken/.git"), "gitdir: nowhere").unwrap();
    fs::write(root.join("alone/new.txt"), "work in progress").unwrap();
    fs::remove_file(root.join("alone/.git")).unwrap();
    git(&repo, &["config", "status.showUntrackedFiles", "no"]);
    fs::write(root.join("hidden/new.txt"), "work in progress").unwrap();
    fs::write(root.join("work/new.txt"), "done").unwrap();
    git(&root.join("work"), &["add", "-A"]);
    let commit = ["commit", "-q", "--no-gpg-sign", "-m", "only here"];
    git(&root.join("work"), &commit);

    let prune = |force| {
        let report = prune_managed_worktrees(&repo, Some(0), false, false, force, None);
        let items = report.unwrap().items.into_iter();
        let items = items.map(|item| (item.name, item.status));
        items.collect::<std::collections::BTreeMap<_, _>>()
    };
    let items = prune(false);
    assert_eq!(items["orphan"], "skipped_unknown");
    // Registered worktrees whose `.git` was tampered or deleted are resolved from the project side,
    // so their uncommitted files are still detected without reading `<worktree>/.git`.
    assert_eq!(items["broken"], "skipped_dirty");
    assert_eq!(items["alone"], "skipped_dirty");
    assert_eq!(items["hidden"], "skipped_dirty");
    assert_eq!(items["work"], "pruned");
    for name in ["orphan", "broken", "alone", "hidden"] {
        assert!(root.join(name).join("new.txt").is_file(), "{name}");
    }
    assert!(!root.join("work").exists());
    let kept = git(&repo, &["show", "recode/work:new.txt"]);
    assert_eq!(kept, "done");
    assert_eq!(prune(true).len(), 4);
    assert!(!root.join("broken").exists());
    assert!(!root.join("alone").exists());
    assert!(!root.join("orphan").exists());
}

/// A project with a worktree for each of `names`, whose branch is `recode/<name>`.
fn project_with(names: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    init_repo(&project);
    for name in names {
        let [folder, branch] = [
            format!(".recode/worktrees/{name}"),
            format!("recode/{name}"),
        ];
        git(&project, &["worktree", "add", "-q", "-b", &branch, &folder]);
    }
    (temp, project)
}

fn git(folder: &Path, args: &[&str]) -> String {
    checkout::git(folder, args).unwrap().trim().to_owned()
}

fn commit(folder: &Path, file: &str) {
    fs::write(folder.join(file), "work").unwrap();
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "--no-gpg-sign", "-m", file]);
}

/// The state that each worktree has after `prune` without `--force`, by its name.
fn pruned(project: &Path, days: Option<u16>, merged: bool) -> BTreeMap<String, String> {
    for is_dry in [true, false] {
        let report = prune_managed_worktrees(project, days, merged, is_dry, false, None).unwrap();
        let states = report
            .items
            .into_iter()
            .map(|item| (item.name, item.status));
        if !is_dry {
            return states.collect();
        }
        for (name, state) in states {
            assert!(state != "pruned", "{name} in a dry run");
        }
    }
    unreachable!()
}

#[test]
fn a_repository_that_an_agent_made_in_its_worktree_stays() {
    let (_temp, project) = project_with(&["site"]);
    let folder = project.join(".recode/worktrees/site");
    fs::create_dir(folder.join("app")).unwrap();
    init_repo(&folder.join("app"));
    // Then Git has a link to it, and says that nothing is uncommitted.
    commit(&folder, "new.txt");

    assert_eq!(
        pruned(&project, Some(0), false)["site"],
        "skipped_repository"
    );
    assert!(folder.join("app/README.md").is_file());

    let forced = prune_managed_worktrees(&project, Some(0), false, false, true, None);
    assert_eq!(forced.unwrap().items[0].status, "pruned");
}

#[test]
fn a_commit_that_is_on_no_branch_and_a_lock_keep_a_worktree() {
    let (_temp, project) = project_with(&["alone", "tagged", "locked"]);
    git(&project, &["worktree", "lock", ".recode/worktrees/locked"]);
    for name in ["alone", "tagged"] {
        let folder = project.join(".recode/worktrees").join(name);
        git(&folder, &["checkout", "-q", "--detach"]);
        commit(&folder, name);
    }
    let tagged = project.join(".recode/worktrees/tagged");
    git(&tagged, &["tag", "kept"]);

    let states = pruned(&project, Some(0), false);

    assert_eq!(states["alone"], "skipped_commits");
    assert_eq!(states["locked"], "skipped_locked");
    assert_eq!(states["tagged"], "pruned");
    assert!(project.join(".recode/worktrees/alone/alone").is_file());
    assert!(project.join(".recode/worktrees/locked").is_dir());
}

#[test]
fn merged_means_that_there_was_something_to_merge() {
    let (_temp, project) = project_with(&["done", "fresh"]);
    commit(&project.join(".recode/worktrees/done"), "new.txt");
    git(&project, &["merge", "-q", "recode/done"]);

    // `fresh` can be the folder of a thread that is running.
    let states = pruned(&project, None, true);

    assert_eq!(states["done"], "pruned");
    assert!(!states.contains_key("fresh"), "{states:?}");
    assert!(project.join(".recode/worktrees/fresh").is_dir());
}

#[test]
fn list_dry_run_dirty_guard_and_prune_work_on_managed_worktrees() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "keep").unwrap();
    init_repo(&repo);

    let wt_root = repo.join(".recode").join("worktrees");
    fs::create_dir_all(&wt_root).unwrap();

    let add_wt = |name: &str, branch: &str| {
        let path = wt_root.join(name);
        let out = Command::new("git")
            .args([
                "worktree",
                "add",
                "-b",
                branch,
                &path.to_string_lossy(),
                "HEAD",
            ])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success());
        path
    };

    let clean_wt = add_wt("thr-clean", "recode/thr-clean");
    let dirty_wt = add_wt("thr-dirty", "recode/thr-dirty");
    fs::write(dirty_wt.join("uncommitted.txt"), "work in progress").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, wt_root.join("escape-link")).unwrap();
    }

    // Scan ignores symlinks and detects dirty vs clean.
    let listed = scan_managed_worktrees(&repo);
    assert_eq!(listed.len(), 2);
    let dirty_entry = listed.iter().find(|w| w.name == "thr-dirty").unwrap();
    assert!(dirty_entry.dirty);
    assert!(dirty_entry.bytes > 0);
    let clean_entry = listed.iter().find(|w| w.name == "thr-clean").unwrap();
    assert!(!clean_entry.dirty);

    // Dry run keeps everything on disk.
    let dry = prune_managed_worktrees(&repo, Some(0), false, true, false, None).unwrap();
    assert!(clean_wt.exists());
    assert!(dirty_wt.exists());
    assert!(
        dry.items
            .iter()
            .any(|i| i.name == "thr-clean" && i.status == "would_prune")
    );
    assert!(
        dry.items
            .iter()
            .any(|i| i.name == "thr-dirty" && i.status == "skipped_dirty")
    );

    // Real prune with days=0 removes clean worktree, skips dirty without --force, never touches symlink target.
    let report = prune_managed_worktrees(&repo, Some(0), false, false, false, None).unwrap();
    assert!(!clean_wt.exists());
    assert!(dirty_wt.exists());
    assert!(outside.join("secret.txt").exists());
    assert!(
        report
            .items
            .iter()
            .any(|i| i.name == "thr-clean" && i.status == "pruned")
    );
    assert!(
        report
            .items
            .iter()
            .any(|i| i.name == "thr-dirty" && i.status == "skipped_dirty")
    );

    // Force removes dirty worktree too.
    let forced = prune_managed_worktrees(&repo, Some(0), false, false, true, None).unwrap();
    assert!(!dirty_wt.exists());
    assert!(
        forced
            .items
            .iter()
            .any(|i| i.name == "thr-dirty" && i.status == "pruned")
    );
}
